//! Common ancestor heights of the clades of a summary tree.

use std::sync::Arc;

use ahash::AHashMap;
use anyhow::Result;
use rayon::prelude::*;

use super::super::bitset::CladeId;
use super::super::stats_acc::MetricAccumulator;
use super::partial::prune_tree_to_taxa;
use super::{CHUNK_SIZE, FilePlan, GlobalCladeTable, build_taxon_index, compute_node_heights};
use crate::helper::progress::ProgressReporter;
use crate::parser::tree::{
    NodeId, ParseOptions, TaxonTable, Tree, TreeFmt, read_trees_chunked_par,
};

// ---------- Pass 2: O(N log N) Euler-Tour + Sparse-Table RMQ Common Ancestor Heights ----------

pub(super) struct SummaryGuide<'a> {
    pub(super) tree: &'a Tree,
    pub(super) postorder: Vec<NodeId>,
    pub(super) leaf_taxon: Vec<Option<usize>>,
    pub(super) node_clade_ids: Vec<Option<CladeId>>,
    pub(super) root: NodeId,
    pub(super) n_nodes: usize,
    pub(super) n_clades: usize,
    pub(super) n_taxa: usize,
}

impl<'a> SummaryGuide<'a> {
    pub(super) fn new(
        summary: &'a Tree,
        node_clade_ids: &[Option<CladeId>],
        taxa: &TaxonTable,
        n_clades: usize,
    ) -> Result<Self> {
        let n_nodes = summary.len();
        let mut leaf_taxon = vec![None; n_nodes];
        for id in summary.leaves() {
            let lbl = summary
                .label(id)
                .ok_or_else(|| anyhow::anyhow!("Summary tree has unlabeled tip"))?;
            let tid = taxa
                .get_index_of(lbl)
                .map(|t| t.index())
                .ok_or_else(|| anyhow::anyhow!("Summary tip '{}' missing from TaxonTable", lbl))?;
            leaf_taxon[id.index()] = Some(tid);
        }
        Ok(Self {
            tree: summary,
            postorder: summary.postorder().collect(),
            leaf_taxon,
            node_clade_ids: node_clade_ids.to_vec(),
            root: summary.root(),
            n_nodes,
            n_clades,
            n_taxa: taxa.len(),
        })
    }
}

pub(super) struct CaChunkAccum {
    pub(super) clade_ca: Vec<MetricAccumulator>,
    pub(super) tip_ca: Vec<MetricAccumulator>,
    pub(super) root_ca: MetricAccumulator,
}

impl CaChunkAccum {
    pub(super) fn new(n_clades: usize, n_taxa: usize, store_samples: bool) -> Self {
        Self {
            clade_ca: (0..n_clades)
                .map(|_| MetricAccumulator::new(store_samples))
                .collect(),
            tip_ca: (0..n_taxa)
                .map(|_| MetricAccumulator::new(store_samples))
                .collect(),
            root_ca: MetricAccumulator::new(store_samples),
        }
    }
}

/// Populate `ca_heights` on `table` in $O(N \log N)$ per input tree (in-memory slice).
pub(crate) fn compute_ca_heights_in_memory(
    trees: &[Tree],
    burnin_skip: usize,
    summary: &Tree,
    node_clade_ids: &[Option<CladeId>],
    table: &mut GlobalCladeTable,
    store_samples: bool,
) -> Result<()> {
    let retained = &trees[burnin_skip..];
    let guide = SummaryGuide::new(summary, node_clade_ids, &table.taxa, table.clades.len())?;
    let taxon_index = build_taxon_index(&table.taxa);

    let chunks: Vec<CaChunkAccum> = retained
        .par_chunks(CHUNK_SIZE)
        .map(|slice| compute_ca_slice(slice, &guide, &taxon_index, store_samples))
        .collect::<Result<Vec<_>>>()?;

    merge_ca_chunks(chunks, table);
    Ok(())
}

/// Populate `ca_heights` on `table` in $O(N \log N)$ per input tree across files.
#[allow(clippy::too_many_arguments)]
pub(crate) fn compute_ca_heights_files(
    plans: &[FilePlan],
    input_fmt: TreeFmt,
    parse_opts: &ParseOptions,
    summary: &Tree,
    node_clade_ids: &[Option<CladeId>],
    table: &mut GlobalCladeTable,
    store_samples: bool,
    prune_to_shared: bool,
    progress: Option<&dyn ProgressReporter>,
) -> Result<()> {
    let taxa_arc = Arc::clone(&table.taxa);
    let guide = SummaryGuide::new(summary, node_clade_ids, &taxa_arc, table.clades.len())?;
    let taxon_index = build_taxon_index(&taxa_arc);

    for plan in plans {
        read_trees_chunked_par(
            &plan.path,
            input_fmt,
            parse_opts,
            plan.burnin_skip,
            CHUNK_SIZE,
            progress,
            |_, mut trees| {
                if prune_to_shared {
                    trees = trees
                        .into_par_iter()
                        .map(|t| prune_tree_to_taxa(&t, &taxa_arc))
                        .collect::<Result<Vec<_>>>()?;
                }
                let chunks: Vec<CaChunkAccum> = trees
                    .par_chunks(64)
                    .map(|slice| compute_ca_slice(slice, &guide, &taxon_index, store_samples))
                    .collect::<Result<Vec<_>>>()?;
                merge_ca_chunks(chunks, table);
                Ok(())
            },
        )?;
    }

    Ok(())
}

pub(super) fn merge_ca_chunks(chunks: Vec<CaChunkAccum>, table: &mut GlobalCladeTable) {
    for c in chunks {
        table.root_stats.ca_heights.merge(c.root_ca);
        for (i, acc) in c.tip_ca.into_iter().enumerate() {
            table.tip_stats[i].ca_heights.merge(acc);
        }
        for (i, acc) in c.clade_ca.into_iter().enumerate() {
            table.clades[i].ca_heights.merge(acc);
        }
    }
}

pub(super) fn compute_ca_slice(
    trees: &[Tree],
    guide: &SummaryGuide,
    taxon_index: &AHashMap<&str, usize>,
    store_samples: bool,
) -> Result<CaChunkAccum> {
    let mut accum = CaChunkAccum::new(guide.n_clades, guide.n_taxa, store_samples);
    let mut cached_ptr: Option<*const TaxonTable> = None;
    let mut cached_remap: Vec<Option<usize>> = Vec::new();

    let mut euler_nodes = Vec::new();
    let mut euler_depth = Vec::new();
    let mut tin = vec![u32::MAX; guide.n_taxa];
    let mut heights = Vec::new();
    let mut sparse = Vec::new();
    let mut log2_tab = Vec::new();
    let mut lo = vec![u32::MAX; guide.n_nodes];
    let mut hi = vec![0u32; guide.n_nodes];

    for tree in trees {
        let remap = if let Some(arc_taxa) = tree.taxa() {
            let ptr = Arc::as_ptr(arc_taxa);
            if cached_ptr != Some(ptr) {
                cached_remap.clear();
                cached_remap.reserve(arc_taxa.len());
                for name in arc_taxa.iter() {
                    cached_remap.push(taxon_index.get(name).copied());
                }
                cached_ptr = Some(ptr);
            }
            Some(cached_remap.as_slice())
        } else {
            None
        };

        compute_node_heights(tree, &mut heights);
        build_euler_rmq(
            tree,
            remap,
            taxon_index,
            &mut euler_nodes,
            &mut euler_depth,
            &mut tin,
            &mut sparse,
            &mut log2_tab,
        )?;

        let m = euler_nodes.len();
        if m == 0 {
            continue;
        }

        // Single O(|S|) bottom-up pass computing (min_tin, max_tin) and O(1) RMQ MRCA.
        for &sid in &guide.postorder {
            let s_idx = sid.index();
            if let Some(tid) = guide.leaf_taxon[s_idx] {
                let pos = tin[tid];
                lo[s_idx] = pos;
                hi[s_idx] = pos;
                if pos != u32::MAX {
                    let leaf_node = euler_nodes[pos as usize];
                    accum.tip_ca[tid].push(heights[leaf_node.index()]);
                }
                continue;
            }

            let mut min_t = u32::MAX;
            let mut max_t = 0u32;
            let mut any = false;
            for child in guide.tree.children(sid) {
                let c_lo = lo[child.index()];
                if c_lo == u32::MAX {
                    continue;
                }
                let c_hi = hi[child.index()];
                if !any || c_lo < min_t {
                    min_t = c_lo;
                }
                if !any || c_hi > max_t {
                    max_t = c_hi;
                }
                any = true;
            }
            lo[s_idx] = min_t;
            hi[s_idx] = if any { max_t } else { 0 };
            if !any {
                continue;
            }
            let lca_node = query_rmq_lca(
                min_t as usize,
                max_t as usize,
                m,
                &euler_nodes,
                &euler_depth,
                &sparse,
                &log2_tab,
            );
            let h = heights[lca_node.index()];
            if sid == guide.root {
                accum.root_ca.push(h);
            } else if let Some(cid) = guide.node_clade_ids[s_idx] {
                accum.clade_ca[cid.index()].push(h);
            }
        }
    }

    Ok(accum)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build_euler_rmq(
    tree: &Tree,
    remap: Option<&[Option<usize>]>,
    taxon_index: &AHashMap<&str, usize>,
    euler_nodes: &mut Vec<NodeId>,
    euler_depth: &mut Vec<u32>,
    tin: &mut [u32],
    sparse: &mut Vec<u32>,
    log2_tab: &mut Vec<usize>,
) -> Result<()> {
    struct Frame {
        node: NodeId,
        next_child: Option<NodeId>,
        depth: u32,
        visited: bool,
    }

    euler_nodes.clear();
    euler_depth.clear();
    tin.fill(u32::MAX);

    if tree.is_empty() {
        return Ok(());
    }

    let mut stack = Vec::with_capacity(64);
    let root = tree.root();
    stack.push(Frame {
        node: root,
        next_child: tree.first_child(root),
        depth: 0,
        visited: false,
    });

    while let Some(top) = stack.last_mut() {
        let cur_idx = euler_nodes.len();
        euler_nodes.push(top.node);
        euler_depth.push(top.depth);

        if !top.visited {
            top.visited = true;
            if tree.is_leaf(top.node) {
                if let Some(canon_tid) =
                    resolve_optional_leaf_taxon_id(tree, top.node, remap, taxon_index)
                {
                    tin[canon_tid] = cur_idx as u32;
                }
                stack.pop();
                continue;
            }
        }

        if let Some(child) = top.next_child {
            let child_depth = top.depth + 1;
            top.next_child = tree.next_sibling(child);
            stack.push(Frame {
                node: child,
                next_child: tree.first_child(child),
                depth: child_depth,
                visited: false,
            });
        } else {
            stack.pop();
        }
    }

    let m = euler_nodes.len();
    if log2_tab.len() <= m {
        log2_tab.resize(m + 1, 0);
        for i in 2..=m {
            log2_tab[i] = log2_tab[i / 2] + 1;
        }
    }
    let levels = log2_tab[m] + 1;
    sparse.clear();
    sparse.resize(levels * m, 0);
    for (i, slot) in sparse[..m].iter_mut().enumerate() {
        *slot = i as u32;
    }

    for k in 1..levels {
        let span = 1usize << (k - 1);
        let prev_row = (k - 1) * m;
        let cur_row = k * m;
        let limit = m + 1 - (1usize << k);
        for i in 0..limit {
            let a = sparse[prev_row + i];
            let b = sparse[prev_row + i + span];
            sparse[cur_row + i] = if euler_depth[a as usize] <= euler_depth[b as usize] {
                a
            } else {
                b
            };
        }
    }

    Ok(())
}

#[inline]
pub(super) fn query_rmq_lca(
    l: usize,
    r: usize,
    m: usize,
    euler_nodes: &[NodeId],
    euler_depth: &[u32],
    sparse: &[u32],
    log2_tab: &[usize],
) -> NodeId {
    let (left, right) = if l <= r { (l, r) } else { (r, l) };
    let len = right - left + 1;
    let k = log2_tab[len];
    let row = k * m;
    let a = sparse[row + left];
    let b = sparse[row + right + 1 - (1usize << k)];
    let best = if euler_depth[a as usize] <= euler_depth[b as usize] {
        a
    } else {
        b
    };
    euler_nodes[best as usize]
}

#[inline]
pub(super) fn resolve_optional_leaf_taxon_id(
    tree: &Tree,
    id: NodeId,
    remap: Option<&[Option<usize>]>,
    taxon_index: &AHashMap<&str, usize>,
) -> Option<usize> {
    if let (Some(map), Some(raw_tid)) = (remap, tree.taxon_id(id))
        && let Some(opt) = map.get(raw_tid.index())
    {
        return *opt;
    }
    let lbl = tree.label(id)?;
    taxon_index.get(lbl).copied()
}
