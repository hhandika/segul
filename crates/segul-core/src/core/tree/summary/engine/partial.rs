//! Summaries of trees that share only some taxa.

use std::sync::Arc;

use ahash::{AHashMap, AHashSet};
use anyhow::{Context, Result, bail};
use rayon::prelude::*;

use super::super::TreeSummaryOptions;
use super::super::bitset::{
    CladeId, bit_is_set, canonicalize_for_mask, first_set_bit, popcount, set_bit,
};
use super::super::consensus::map_tree_nodes_to_clades;
use super::super::stats_acc::AnnotationKeyTable;
use super::{
    CHUNK_SIZE, CladeStats, FilePlan, GlobalCladeTable, SummaryRunData, build_taxon_index,
    build_taxon_table_from_tree, compute_node_heights, needs_sample_storage, record_node_annots,
};
use crate::helper::progress::{self, ProgressReporter};
use crate::parser::tree::{
    AnnotationTarget, NodeId, ParseOptions, TaxonTable, Tree, TreeFmt, read_trees_chunked_par,
};
use crate::report::stats::TreeSummaryFileStats;

// ---------- Partial-taxa support: shared-taxon intersection & decisive-tree gCF ----------

pub(super) fn discover_shared_taxa_in_memory(
    trees: &[Tree],
    target: Option<&Tree>,
) -> Result<(Arc<TaxonTable>, usize)> {
    let mut union = AHashSet::new();
    let mut shared: Option<AHashSet<String>> = None;

    let mut update = |t: &Tree| -> Result<()> {
        let mut cur = AHashSet::new();
        for leaf in t.leaves() {
            let lbl = t
                .label(leaf)
                .ok_or_else(|| anyhow::anyhow!("Tree contains an unlabeled tip"))?;
            union.insert(lbl.to_string());
            cur.insert(lbl.to_string());
        }
        match &mut shared {
            None => shared = Some(cur),
            Some(prev) => prev.retain(|name| cur.contains(name)),
        }
        Ok(())
    };

    if let Some(tgt) = target {
        update(tgt)?;
    }
    for t in trees {
        update(t)?;
    }

    finalize_shared_taxa(shared.unwrap_or_default(), union.len())
}

pub(super) fn discover_shared_taxa_files(
    plans: &[FilePlan],
    input_fmt: TreeFmt,
    parse_opts: &ParseOptions,
    target: Option<&Tree>,
    progress: Option<&dyn ProgressReporter>,
) -> Result<(Arc<TaxonTable>, usize)> {
    let mut union = AHashSet::new();
    let mut shared: Option<AHashSet<String>> = None;

    let mut observe = |t: &Tree| -> Result<()> {
        let mut cur = AHashSet::new();
        for leaf in t.leaves() {
            let lbl = t
                .label(leaf)
                .ok_or_else(|| anyhow::anyhow!("Tree contains an unlabeled tip"))?;
            union.insert(lbl.to_string());
            cur.insert(lbl.to_string());
        }
        match &mut shared {
            None => shared = Some(cur),
            Some(prev) => prev.retain(|name| cur.contains(name)),
        }
        Ok(())
    };

    if let Some(tgt) = target {
        observe(tgt)?;
    }

    for plan in plans {
        read_trees_chunked_par(
            &plan.path,
            input_fmt,
            parse_opts,
            plan.burnin_skip,
            CHUNK_SIZE,
            progress,
            |_, trees| {
                for t in &trees {
                    observe(t)?;
                }
                Ok(())
            },
        )?;
    }

    finalize_shared_taxa(shared.unwrap_or_default(), union.len())
}

pub(super) fn finalize_shared_taxa(
    shared: AHashSet<String>,
    union_ntax: usize,
) -> Result<(Arc<TaxonTable>, usize)> {
    if shared.len() < 3 {
        bail!(
            "Shared taxon intersection has only {} taxon/taxa (union has {}); at least 3 shared taxa are required for consensus/MCC/MAP. Use `--method target --target <FILE>` for decisive-tree partial-taxa support.",
            shared.len(),
            union_ntax
        );
    }
    let mut names: Vec<String> = shared.into_iter().collect();
    alphanumeric_sort::sort_str_slice(&mut names);
    let mut table = TaxonTable::with_capacity(names.len());
    for n in names {
        table.intern(&n);
    }
    Ok((Arc::new(table), union_ntax))
}

/// Iteratively prune `tree` down to `keep_taxa`, summing branch lengths across suppressed nodes.
pub(crate) fn prune_tree_to_taxa(tree: &Tree, keep_taxa: &TaxonTable) -> Result<Tree> {
    let n = tree.len();
    let mut keep_node = vec![false; n];
    let mut sub_count = vec![0usize; n];

    for id in tree.postorder() {
        let idx = id.index();
        if tree.is_leaf(id) {
            let lbl = tree
                .label(id)
                .ok_or_else(|| anyhow::anyhow!("Tree contains an unlabeled tip"))?;
            if keep_taxa.get_index_of(lbl).is_some() {
                keep_node[idx] = true;
                sub_count[idx] = 1;
            }
        } else {
            let mut active_children = 0usize;
            for c in tree.children(id) {
                if sub_count[c.index()] > 0 {
                    active_children += 1;
                    sub_count[idx] += sub_count[c.index()];
                }
            }
            if active_children >= 2 {
                keep_node[idx] = true;
            }
        }
    }

    // Locate effective root (highest kept node with sub_count > 0).
    let mut eff_root = None;
    for id in tree.preorder() {
        if keep_node[id.index()] {
            eff_root = Some(id);
            break;
        }
    }
    let eff_root = eff_root.context("No shared taxa found in tree during pruning")?;

    let mut out = Tree::with_capacity(n, 0);
    out.metadata = tree.metadata.clone();
    let out_root = out.add_node();
    out.set_root(out_root);

    // Map kept source nodes -> new output nodes, accumulating branch lengths across unary runs.
    let mut stack: Vec<(NodeId, NodeId, f64, bool)> = Vec::new();
    for c in tree.children(eff_root) {
        if sub_count[c.index()] > 0 {
            let bl = tree.branch_length(c);
            stack.push((c, out_root, bl.unwrap_or(0.0), bl.is_some()));
        }
    }

    let mut parent_last_child: AHashMap<NodeId, NodeId> = AHashMap::new();
    while let Some((src, out_parent, acc_bl, has_bl)) = stack.pop() {
        if !keep_node[src.index()] {
            for c in tree.children(src) {
                if sub_count[c.index()] > 0 {
                    let c_bl = tree.branch_length(c);
                    stack.push((
                        c,
                        out_parent,
                        acc_bl + c_bl.unwrap_or(0.0),
                        has_bl || c_bl.is_some(),
                    ));
                }
            }
            continue;
        }

        let new_id = out.add_node();
        if let Some(lbl) = tree.label(src) {
            out.set_label(new_id, lbl, tree.is_quoted_label(src));
        }
        if has_bl {
            out.set_branch_length(new_id, acc_bl);
        }
        for annot in tree.node_annotations(src) {
            out.add_annotation(new_id, AnnotationTarget::Node, annot.clone());
        }
        for annot in tree.branch_annotations(src) {
            out.add_annotation(new_id, AnnotationTarget::Branch, annot.clone());
        }
        let prev = parent_last_child.get(&out_parent).copied();
        out.attach_child(out_parent, new_id, prev);
        parent_last_child.insert(out_parent, new_id);

        let mut children: Vec<NodeId> = tree
            .children(src)
            .filter(|&c| sub_count[c.index()] > 0)
            .collect();
        children.reverse();
        for c in children {
            let c_bl = tree.branch_length(c);
            stack.push((c, new_id, c_bl.unwrap_or(0.0), c_bl.is_some()));
        }
    }

    Ok(out)
}

pub(super) fn run_partial_target_in_memory(
    retained: &[Tree],
    target: &Tree,
    rooted: bool,
    options: &TreeSummaryOptions,
    total_read: usize,
    total_burned_in: usize,
) -> Result<SummaryRunData> {
    let store_samples = needs_sample_storage(options);
    let taxa = build_taxon_table_from_tree(target)?;
    let mut table = GlobalCladeTable::new(Arc::clone(&taxa), store_samples);
    let (_, _) = map_tree_nodes_to_clades(target, &mut table, rooted, true)?;
    let target_index = build_taxon_index(&taxa);

    let per_chunk: Vec<PartialTargetChunk> = retained
        .par_chunks(CHUNK_SIZE)
        .map(|chunk| {
            process_partial_target_slice(
                chunk,
                &table,
                &target_index,
                rooted,
                store_samples,
                options.summarize_annotations,
            )
        })
        .collect::<Result<Vec<_>>>()?;

    let mut union_names: AHashSet<String> = taxa.iter().map(str::to_string).collect();
    for c in per_chunk {
        union_names.extend(c.extra_taxa);
        for (tid, tip) in c.tip_stats.into_iter().enumerate() {
            table.tip_stats[tid].merge(tip, &c.keys, &mut table.keys);
        }
        table
            .root_stats
            .merge(c.root_stats, &c.keys, &mut table.keys);
        for (cid, stats) in c.clade_stats.into_iter().enumerate() {
            table.clades[cid].merge(stats, &c.keys, &mut table.keys);
        }
    }

    Ok(SummaryRunData {
        table,
        topologies: Vec::new(),
        tree_records: Vec::new(),
        total_read,
        total_burned_in,
        total_summarized: retained.len(),
        rooted,
        union_ntax: union_names.len(),
        is_partial_target: true,
    })
}

pub(super) fn run_partial_target_files(
    plans: &[FilePlan],
    input_fmt: TreeFmt,
    parse_opts: &ParseOptions,
    target: &Tree,
    rooted: bool,
    options: &TreeSummaryOptions,
    progress: Option<&dyn ProgressReporter>,
) -> Result<(SummaryRunData, Vec<TreeSummaryFileStats>)> {
    let store_samples = needs_sample_storage(options);
    let taxa = build_taxon_table_from_tree(target)?;
    let mut table = GlobalCladeTable::new(Arc::clone(&taxa), store_samples);
    let (_, _) = map_tree_nodes_to_clades(target, &mut table, rooted, true)?;
    let target_index = build_taxon_index(&taxa);
    let mut union_names: AHashSet<String> = taxa.iter().map(str::to_string).collect();

    let mut total_read = 0usize;
    let mut total_burned_in = 0usize;
    let mut total_summarized = 0usize;
    let mut per_file = Vec::with_capacity(plans.len());

    for plan in plans {
        total_read += plan.total_trees;
        total_burned_in += plan.burnin_skip;

        let count = progress::track(progress, &plan.path, || {
            read_trees_chunked_par(
                &plan.path,
                input_fmt,
                parse_opts,
                plan.burnin_skip,
                CHUNK_SIZE,
                progress,
                |_, trees| {
                    let sub_chunks: Vec<PartialTargetChunk> = trees
                        .par_chunks(64)
                        .map(|slice| {
                            process_partial_target_slice(
                                slice,
                                &table,
                                &target_index,
                                rooted,
                                store_samples,
                                options.summarize_annotations,
                            )
                        })
                        .collect::<Result<Vec<_>>>()?;

                    for c in sub_chunks {
                        union_names.extend(c.extra_taxa);
                        for (tid, tip) in c.tip_stats.into_iter().enumerate() {
                            table.tip_stats[tid].merge(tip, &c.keys, &mut table.keys);
                        }
                        table
                            .root_stats
                            .merge(c.root_stats, &c.keys, &mut table.keys);
                        for (cid, stats) in c.clade_stats.into_iter().enumerate() {
                            table.clades[cid].merge(stats, &c.keys, &mut table.keys);
                        }
                    }
                    Ok(())
                },
            )
        })?;

        total_summarized += count;
        per_file.push(TreeSummaryFileStats {
            path: plan.path.display().to_string(),
            trees_read: plan.total_trees,
            trees_burned_in: plan.burnin_skip,
            trees_retained: count,
        });
    }

    Ok((
        SummaryRunData {
            table,
            topologies: Vec::new(),
            tree_records: Vec::new(),
            total_read,
            total_burned_in,
            total_summarized,
            rooted,
            union_ntax: union_names.len(),
            is_partial_target: true,
        },
        per_file,
    ))
}

pub(super) type SplitMap = AHashMap<(u64, u64), Vec<(Vec<u64>, NodeId)>>;

pub(super) struct PartialTargetChunk {
    pub(super) clade_stats: Vec<CladeStats>,
    pub(super) tip_stats: Vec<CladeStats>,
    pub(super) root_stats: CladeStats,
    pub(super) keys: AnnotationKeyTable,
    pub(super) extra_taxa: AHashSet<String>,
}

pub(super) fn process_partial_target_slice(
    trees: &[Tree],
    table: &GlobalCladeTable,
    target_index: &AHashMap<&str, usize>,
    rooted: bool,
    store_samples: bool,
    summarize_annotations: bool,
) -> Result<PartialTargetChunk> {
    let n_target_taxa = table.taxa.len();
    let words = table.zobrist.words();
    let mut clade_stats = (0..table.clades.len())
        .map(|_| CladeStats::new(store_samples))
        .collect::<Vec<_>>();
    let mut tip_stats = (0..n_target_taxa)
        .map(|_| CladeStats::new(store_samples))
        .collect::<Vec<_>>();
    let mut root_stats = CladeStats::new(store_samples);
    let mut keys = AnnotationKeyTable::default();
    let mut extra_taxa = AHashSet::new();

    let mut node_bits = Vec::new();
    let mut node_heights = Vec::new();
    let mut leaf_mask = vec![0u64; words];
    let mut restricted = vec![0u64; words];

    for tree in trees {
        if tree.is_empty() {
            bail!("Input contains an empty tree");
        }
        let n_nodes = tree.len();
        node_bits.clear();
        node_bits.resize(n_nodes * words, 0u64);
        leaf_mask.fill(0);
        if rooted {
            compute_node_heights(tree, &mut node_heights);
        }

        // Collect every canonical split present in this tree (projected into target taxon space).
        let mut tree_splits: SplitMap = AHashMap::new();
        for id in tree.postorder() {
            let idx = id.index();
            if tree.is_leaf(id) {
                let lbl = tree
                    .label(id)
                    .ok_or_else(|| anyhow::anyhow!("Tree contains an unlabeled tip"))?;
                if let Some(&tid) = target_index.get(lbl) {
                    set_bit(&mut node_bits[idx * words..(idx + 1) * words], tid);
                    set_bit(&mut leaf_mask, tid);
                    let tip = &mut tip_stats[tid];
                    tip.count += 1;
                    tip.decisive_count += 1;
                    if let Some(len) = tree.branch_length(id) {
                        tip.branch_lengths.push(len);
                    }
                    if rooted {
                        tip.heights.push(node_heights[idx]);
                    }
                    if summarize_annotations {
                        record_node_annots(
                            tree,
                            id,
                            &mut tip.annotations,
                            &mut keys,
                            store_samples,
                        );
                    }
                } else {
                    extra_taxa.insert(lbl.to_string());
                }
            } else {
                let base = idx * words;
                for child in tree.children(id) {
                    let c_base = child.index() * words;
                    for w in 0..words {
                        node_bits[base + w] |= node_bits[c_base + w];
                    }
                }
                if tree.is_root(id) {
                    root_stats.count += 1;
                    root_stats.decisive_count += 1;
                    if rooted {
                        root_stats.heights.push(node_heights[idx]);
                    }
                    if summarize_annotations {
                        record_node_annots(
                            tree,
                            id,
                            &mut root_stats.annotations,
                            &mut keys,
                            store_samples,
                        );
                    }
                }
            }
        }

        let total_shared = popcount(&leaf_mask);
        if total_shared < 3 {
            continue;
        }

        let anchor = first_set_bit(&leaf_mask);
        for id in tree.postorder() {
            if tree.is_leaf(id) || tree.is_root(id) {
                continue;
            }
            let base = id.index() * words;
            let mut bits = node_bits[base..base + words].to_vec();
            let pop = popcount(&bits);
            let nontrivial = if rooted {
                pop >= 2 && pop < total_shared
            } else {
                pop >= 2 && pop <= total_shared.saturating_sub(2)
            };
            if !nontrivial {
                continue;
            }
            if !rooted
                && let Some(anc) = anchor
                && bit_is_set(&bits, anc)
            {
                for (b, &m) in bits.iter_mut().zip(leaf_mask.iter()) {
                    *b = (!*b) & m;
                }
            }
            let hash = table.zobrist.hash_bits(&bits);
            let bucket = tree_splits.entry(hash).or_default();
            if !bucket.iter().any(|(existing, _)| existing == &bits) {
                bucket.push((bits, id));
            }
        }

        // Check every target clade against `leaf_mask` for decisiveness and support.
        for (cid, stats) in clade_stats.iter_mut().enumerate() {
            let target_bits = table.arena.get(CladeId(cid as u32));
            restricted.copy_from_slice(target_bits);
            let mut inside = 0usize;
            for (r, &m) in restricted.iter_mut().zip(leaf_mask.iter()) {
                *r &= m;
                inside += r.count_ones() as usize;
            }
            let outside = total_shared - inside;
            let decisive = if rooted {
                inside >= 2 && outside >= 1
            } else {
                inside >= 2 && outside >= 2
            };
            if !decisive {
                continue;
            }
            stats.decisive_count += 1;
            canonicalize_for_mask(&mut restricted, &leaf_mask, rooted);
            let r_hash = table.zobrist.hash_bits(&restricted);
            if let Some(bucket) = tree_splits.get(&r_hash)
                && let Some((_, matched_node)) = bucket
                    .iter()
                    .find(|(b, _)| b.as_slice() == restricted.as_slice())
            {
                stats.count += 1;
                if let Some(len) = tree.branch_length(*matched_node) {
                    stats.branch_lengths.push(len);
                }
                if rooted {
                    stats.heights.push(node_heights[matched_node.index()]);
                }
                if summarize_annotations {
                    record_node_annots(
                        tree,
                        *matched_node,
                        &mut stats.annotations,
                        &mut keys,
                        store_samples,
                    );
                }
            }
        }
    }

    Ok(PartialTargetChunk {
        clade_stats,
        tip_stats,
        root_stats,
        keys,
        extra_taxa,
    })
}
