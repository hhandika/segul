//! Fast split extraction, CSR packing, GPU/CPU merge-join, and partial-taxa projection.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ahash::{AHashMap, AHashSet};
use anyhow::{Context, Result, bail};
use rayon::prelude::*;

use crate::compute::{ComputeBackend, TreePairSplitResult};
use crate::core::tree::summary::bitset::{
    CladeBitsArena, ZobristTable, canonicalize_for_mask, canonicalize_unrooted, first_set_bit,
    popcount, set_bit,
};
use crate::core::tree::summary::engine::{compute_burnin_skip, resolve_rootedness};
use crate::core::tree::summary::{BurninSpec, TreeSubsample};
use crate::helper::progress::{self, ProgressReporter};
use crate::parser::tree::{
    NodeId, ParseOptions, TaxonTable, Tree, TreeFmt, count_trees_file, parse_tree_file,
    read_trees_chunked_par,
};

use super::{
    StatsContext, TreeDistanceMetric, TreeDistanceMode, TreeDistanceOptions, TreeDistanceResult,
    TreeEntryMeta, TreePairDistance, build_stats,
};

const CHUNK_SIZE: usize = 512;

/// Upper bound on pairs held in memory with their split counts and every metric
/// (~10,000 trees all-vs-all).
const MAX_TREE_PAIRS: u128 = 50_000_000;

/// Upper bound on pairs held as one value each, see [`CsrTrees::all_vs_all`]
/// (~31,600 trees, 4 GB).
const MAX_COMPACT_PAIRS: u128 = 500_000_000;

/// Loaded tree item with its metadata before split extraction.
struct LoadedTree {
    tree: Tree,
    meta: TreeEntryMeta,
}

/// Extracted edge representation for one tree in the partial-taxa projection path.
struct PartialTreeEdges {
    mask: Vec<u64>,
    edges: Vec<(Vec<u64>, f64)>,
    has_missing_bl: bool,
}

/// CSR-packed identical-taxa split representation ready for CPU or GPU merge-join.
pub(crate) struct CsrTrees {
    n_taxa: usize,
    tree_offsets: Vec<u32>,
    split_ids: Vec<u32>,
    split_weights: Vec<f64>,
    tip_weights: Vec<f64>,
    split_counts: Vec<usize>,
    has_missing_bl: bool,
}

impl CsrTrees {
    /// All-vs-all distances of one metric, as the upper triangle in row order.
    /// See [`condensed_index`].
    pub(crate) fn all_vs_all(&self, metric: TreeDistanceMetric) -> Vec<f64> {
        let n = self.split_counts.len();
        let weighted = metric.requires_branch_lengths();
        let mut values = vec![0.0f64; n * n.saturating_sub(1) / 2];
        let mut rows = Vec::with_capacity(n);
        let mut rest = values.as_mut_slice();
        for i in 0..n {
            let (row, tail) = rest.split_at_mut(n - i - 1);
            rows.push(row);
            rest = tail;
        }
        rows.into_par_iter().enumerate().for_each(|(i, row)| {
            for (j, value) in (i + 1..n).zip(row) {
                let pair = cpu_merge_pair(self, i, j, weighted);
                *value = self.metric_value(metric, i, j, &pair);
            }
        });
        values
    }

    fn metric_value(
        &self,
        metric: TreeDistanceMetric,
        a: usize,
        b: usize,
        pair: &TreePairSplitResult,
    ) -> f64 {
        let splits = self.split_counts[a] + self.split_counts[b];
        let rf = (splits - 2 * pair.shared_splits as usize) as f64;
        match metric {
            TreeDistanceMetric::Rf => rf,
            TreeDistanceMetric::NormalizedRf if splits == 0 => 0.0,
            TreeDistanceMetric::NormalizedRf => rf / splits as f64,
            TreeDistanceMetric::WeightedRf => pair.wrf,
            TreeDistanceMetric::BranchScore => pair.kf_sq.max(0.0).sqrt(),
        }
    }
}

/// Position of the pair `i < j` of `n` trees in an upper triangle in row order.
pub(crate) fn condensed_index(n: usize, i: usize, j: usize) -> usize {
    i * (2 * n - i - 1) / 2 + j - i - 1
}

/// Compute pairwise distances from tree files on disk.
///
/// All-vs-all distances of trees with the same taxa are left to the caller when
/// they run on the CPU and no long table is requested. The result then has no
/// pairs or metric summaries, and comes with the packed trees to compute one
/// metric at a time, which takes far less memory.
pub(crate) fn compute_from_files(
    files_a: &[PathBuf],
    files_b: &[PathBuf],
    input_fmt: TreeFmt,
    options: &TreeDistanceOptions,
    compute: Arc<dyn ComputeBackend>,
    progress: Option<&dyn ProgressReporter>,
) -> Result<(TreeDistanceResult, Option<CsrTrees>)> {
    let parse_opts = ParseOptions {
        parse_annotations: false,
        ..Default::default()
    };

    let (loaded_a, burned_a, thinned_a) = load_trees_from_files(
        files_a,
        input_fmt,
        options.burnin,
        options.subsample,
        &parse_opts,
        progress,
    )?;
    if loaded_a.is_empty() {
        bail!("No trees retained after burn-in for tree distance computation");
    }

    if let Some(ref target_path) = options.target_tree {
        progress::check_cancelled(progress)?;
        let target = parse_tree_file(target_path, TreeFmt::Auto)?;
        let mut target_vec = vec![LoadedTree {
            tree: target,
            meta: TreeEntryMeta {
                label: file_stem_label(target_path),
                source_file: Some(target_path.to_string_lossy().into_owned()),
                tree_index: 1,
            },
        }];
        let (all_a, all_b) = (loaded_a, std::mem::take(&mut target_vec));
        return compute_loaded(
            TreeDistanceMode::Target,
            files_a.len(),
            1,
            burned_a,
            thinned_a,
            all_a,
            all_b,
            options,
            compute,
            options.long_format,
        );
    }

    if !files_b.is_empty() {
        let (loaded_b, burned_b, thinned_b) = load_trees_from_files(
            files_b,
            input_fmt,
            options.burnin,
            options.subsample,
            &parse_opts,
            progress,
        )?;
        if loaded_b.is_empty() {
            bail!("No comparison trees retained after burn-in");
        }
        return compute_loaded(
            TreeDistanceMode::TwoSet,
            files_a.len(),
            files_b.len(),
            burned_a + burned_b,
            thinned_a + thinned_b,
            loaded_a,
            loaded_b,
            options,
            compute,
            options.long_format,
        );
    }

    compute_loaded(
        TreeDistanceMode::AllVsAll,
        files_a.len(),
        0,
        burned_a,
        thinned_a,
        loaded_a,
        Vec::new(),
        options,
        compute,
        options.long_format,
    )
}

/// Compute all-vs-all distances on an in-memory slice of trees.
pub(crate) fn compute_in_memory_all_vs_all(
    trees: &[Tree],
    options: &TreeDistanceOptions,
    compute: Arc<dyn ComputeBackend>,
) -> Result<TreeDistanceResult> {
    if trees.is_empty() {
        bail!("Cannot compute tree distances for an empty tree slice");
    }
    let loaded_a = wrap_in_memory_trees(trees, "tree");
    compute_loaded(
        TreeDistanceMode::AllVsAll,
        0,
        0,
        0,
        0,
        loaded_a,
        Vec::new(),
        options,
        compute,
        true,
    )
    .map(|(result, _)| result)
}

/// Compute distances from in-memory trees against an in-memory target tree.
pub(crate) fn compute_in_memory_target(
    trees: &[Tree],
    target: &Tree,
    options: &TreeDistanceOptions,
    compute: Arc<dyn ComputeBackend>,
) -> Result<TreeDistanceResult> {
    if trees.is_empty() {
        bail!("Cannot compute tree distances for an empty tree slice");
    }
    let loaded_a = wrap_in_memory_trees(trees, "tree");
    let loaded_b = vec![LoadedTree {
        tree: target.clone(),
        meta: TreeEntryMeta {
            label: target
                .metadata
                .name
                .clone()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "target".to_string()),
            source_file: None,
            tree_index: 1,
        },
    }];
    compute_loaded(
        TreeDistanceMode::Target,
        0,
        0,
        0,
        0,
        loaded_a,
        loaded_b,
        options,
        compute,
        true,
    )
    .map(|(result, _)| result)
}

/// Compute pairwise distances between two in-memory tree slices.
pub(crate) fn compute_in_memory_two_set(
    trees_a: &[Tree],
    trees_b: &[Tree],
    options: &TreeDistanceOptions,
    compute: Arc<dyn ComputeBackend>,
) -> Result<TreeDistanceResult> {
    if trees_a.is_empty() || trees_b.is_empty() {
        bail!("Both tree sets must be non-empty for two-set distance computation");
    }
    let loaded_a = wrap_in_memory_trees(trees_a, "setA");
    let loaded_b = wrap_in_memory_trees(trees_b, "setB");
    compute_loaded(
        TreeDistanceMode::TwoSet,
        0,
        0,
        0,
        0,
        loaded_a,
        loaded_b,
        options,
        compute,
        true,
    )
    .map(|(result, _)| result)
}

fn wrap_in_memory_trees(trees: &[Tree], fallback_prefix: &str) -> Vec<LoadedTree> {
    let mut used = HashSet::with_capacity(trees.len());
    trees
        .iter()
        .enumerate()
        .map(|(idx, tree)| {
            let base = tree
                .metadata
                .name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| format!("{}_{}", fallback_prefix, idx + 1));
            let label = disambiguate_label(&base, &mut used);
            LoadedTree {
                tree: tree.clone(),
                meta: TreeEntryMeta {
                    label,
                    source_file: None,
                    tree_index: idx + 1,
                },
            }
        })
        .collect()
}

fn load_trees_from_files(
    files: &[PathBuf],
    input_fmt: TreeFmt,
    burnin: BurninSpec,
    subsample: TreeSubsample,
    parse_opts: &ParseOptions,
    progress: Option<&dyn ProgressReporter>,
) -> Result<(Vec<LoadedTree>, usize, usize)> {
    let single_file = files.len() == 1;
    let mut loaded = Vec::new();
    let mut total_burned = 0usize;
    let mut total_thinned = 0usize;
    let mut used_labels = HashSet::new();

    for path in files {
        progress::check_cancelled(progress)?;
        if let Some(rep) = progress {
            rep.on_file_started(path);
        }

        let total = count_trees_file(path, input_fmt)?;
        if total == 0 {
            bail!("Tree file contains no trees: {}", path.display());
        }
        let skip = compute_burnin_skip(total, burnin)?;
        total_burned += skip;
        let retained_count = total - skip;
        let kept_count = subsample.kept_count(retained_count);
        total_thinned += retained_count - kept_count;
        let stem = file_stem_label(path);
        let source_str = path.to_string_lossy().into_owned();

        read_trees_chunked_par(
            path,
            input_fmt,
            parse_opts,
            skip,
            CHUNK_SIZE,
            progress,
            |offset, trees| {
                for (i, tree) in trees.into_iter().enumerate() {
                    if !subsample.keeps(offset + i, retained_count) {
                        continue;
                    }
                    let orig_idx = skip + offset + i + 1;
                    let base = format_tree_label(
                        &stem,
                        tree.metadata.name.as_deref(),
                        orig_idx,
                        single_file,
                        kept_count,
                    );
                    let label = disambiguate_label(&base, &mut used_labels);
                    loaded.push(LoadedTree {
                        tree,
                        meta: TreeEntryMeta {
                            label,
                            source_file: Some(source_str.clone()),
                            tree_index: orig_idx,
                        },
                    });
                }
                Ok(())
            },
        )?;

        if let Some(rep) = progress {
            rep.on_file_finished(path);
        }
    }

    Ok((loaded, total_burned, total_thinned))
}

fn file_stem_label(path: &Path) -> String {
    let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("tree");
    let stripped = name
        .strip_suffix(".gz")
        .or_else(|| name.strip_suffix(".gzip"))
        .unwrap_or(name);
    match stripped.rsplit_once('.') {
        Some((stem, _)) if !stem.is_empty() => stem.to_string(),
        _ => stripped.to_string(),
    }
}

fn format_tree_label(
    stem: &str,
    tree_name: Option<&str>,
    orig_idx: usize,
    single_file: bool,
    retained_count: usize,
) -> String {
    let clean_name = tree_name.map(str::trim).filter(|s| !s.is_empty());
    if retained_count == 1 && !single_file {
        return stem.to_string();
    }
    if single_file {
        match clean_name {
            Some(name) => name.to_string(),
            None if retained_count == 1 => stem.to_string(),
            None => format!("{}_{}", stem, orig_idx),
        }
    } else {
        match clean_name {
            Some(name) => format!("{}:{}", stem, name),
            None => format!("{}:{}", stem, orig_idx),
        }
    }
}

fn disambiguate_label(base: &str, used: &mut HashSet<String>) -> String {
    if used.insert(base.to_string()) {
        return base.to_string();
    }
    let mut suffix = 2usize;
    loop {
        let candidate = format!("{}#{}", base, suffix);
        if used.insert(candidate.clone()) {
            return candidate;
        }
        suffix += 1;
    }
}

#[allow(clippy::too_many_arguments)]
fn compute_loaded(
    mode: TreeDistanceMode,
    files_a: usize,
    files_b: usize,
    trees_burned_in: usize,
    trees_thinned: usize,
    loaded_a: Vec<LoadedTree>,
    loaded_b: Vec<LoadedTree>,
    options: &TreeDistanceOptions,
    compute: Arc<dyn ComputeBackend>,
    keep_pairs: bool,
) -> Result<(TreeDistanceResult, Option<CsrTrees>)> {
    let n_a = loaded_a.len();
    let n_b = loaded_b.len();
    if mode == TreeDistanceMode::AllVsAll && n_a < 2 {
        bail!(
            "At least 2 trees are required for all-vs-all tree distance (found {}); \
             use --target or --against to compare a single tree",
            n_a
        );
    }
    let labels_a: Vec<String> = loaded_a.iter().map(|t| t.meta.label.clone()).collect();
    let entries_a: Vec<TreeEntryMeta> = loaded_a.iter().map(|t| t.meta.clone()).collect();
    let labels_b: Vec<String> = match mode {
        TreeDistanceMode::AllVsAll => labels_a.clone(),
        TreeDistanceMode::Target | TreeDistanceMode::TwoSet => {
            loaded_b.iter().map(|t| t.meta.label.clone()).collect()
        }
    };

    let all_trees: Vec<Tree> = loaded_a
        .into_iter()
        .chain(loaded_b)
        .map(|t| t.tree)
        .collect();

    let ref_tree = match mode {
        TreeDistanceMode::Target => &all_trees[n_a],
        _ => &all_trees[0],
    };
    let rooted = resolve_rootedness(ref_tree, options.rooted_mode)?;

    let (union_taxa, per_tree_taxa, identical_taxa) = inspect_taxon_sets(&all_trees)?;
    let union_ntax = union_taxa.len();
    let ntax_first = per_tree_taxa[0].len();

    if union_ntax < 3 {
        bail!(
            "At least 3 taxa are required for tree distance (found {})",
            union_ntax
        );
    }
    if !identical_taxa && !options.allow_partial_taxa {
        bail!(
            "Trees have differing taxon sets (union has {} taxa, first tree has {}). \
             Use --allow-partial-taxa to prune each pair to shared taxa",
            union_ntax,
            ntax_first
        );
    }

    let weighted = options.metrics.iter().any(|m| m.requires_branch_lengths());
    let context = StatsContext {
        mode,
        files_a,
        files_b,
        trees_a: n_a,
        trees_b: n_b,
        trees_burned_in,
        trees_thinned,
        ntax: if identical_taxa {
            ntax_first
        } else {
            union_ntax
        },
        union_ntax,
        rooted,
        allow_partial_taxa: options.allow_partial_taxa,
    };

    let compact = !keep_pairs
        && identical_taxa
        && mode == TreeDistanceMode::AllVsAll
        && !compute.device_info().is_gpu;
    check_pair_limit(mode, n_a, n_b, compact)?;
    if compact {
        let csr = build_csr_trees(&all_trees, &union_taxa, rooted)?;
        if weighted && csr.has_missing_bl {
            warn_missing_branch_lengths();
        }
        let mut stats = build_stats(context, &[], &[]);
        stats.mean_shared_taxa = Some(ntax_first as f64);
        let result = TreeDistanceResult {
            mode,
            rooted,
            labels_a,
            labels_b,
            entries_a,
            pairs: Vec::new(),
            stats,
        };
        return Ok((result, Some(csr)));
    }

    let pair_indices = build_pair_indices(mode, n_a, n_b);
    let has_rf = options.metrics.contains(&TreeDistanceMetric::Rf);
    let has_nrf = options.metrics.contains(&TreeDistanceMetric::NormalizedRf);
    let has_wrf = options.metrics.contains(&TreeDistanceMetric::WeightedRf);
    let has_kf = options.metrics.contains(&TreeDistanceMetric::BranchScore);

    let (pairs, missing_bl): (Vec<TreePairDistance>, bool) = if identical_taxa {
        let csr = build_csr_trees(&all_trees, &union_taxa, rooted)?;
        let raw_pairs = evaluate_csr_pairs(&csr, &pair_indices, weighted, compute)?;
        let pairs: Vec<TreePairDistance> = raw_pairs
            .into_iter()
            .zip(pair_indices.iter())
            .map(|(res, &(ia, ib))| {
                let sa = csr.split_counts[ia];
                let sb = csr.split_counts[ib];
                let shared = res.shared_splits as usize;
                let value = |metric| csr.metric_value(metric, ia, ib, &res);
                let b_out = if mode == TreeDistanceMode::AllVsAll {
                    ib
                } else {
                    ib - n_a
                };
                TreePairDistance {
                    index_a: ia,
                    index_b: b_out,
                    shared_taxa: csr.n_taxa,
                    splits_a: sa,
                    splits_b: sb,
                    shared_splits: shared,
                    rf: has_rf.then(|| value(TreeDistanceMetric::Rf)),
                    nrf: has_nrf.then(|| value(TreeDistanceMetric::NormalizedRf)),
                    wrf: has_wrf.then(|| value(TreeDistanceMetric::WeightedRf)),
                    kf: has_kf.then(|| value(TreeDistanceMetric::BranchScore)),
                }
            })
            .collect();
        (pairs, csr.has_missing_bl)
    } else {
        let extracted = extract_partial_trees(&all_trees, &union_taxa, rooted)?;
        let missing_bl = extracted.iter().any(|t| t.has_missing_bl);
        let min_shared = if rooted { 3 } else { 4 };
        let words = union_taxa.len().div_ceil(64).max(1);

        let pairs: Vec<TreePairDistance> = pair_indices
            .par_iter()
            .map(|&(ia, ib)| {
                let b_out = if mode == TreeDistanceMode::AllVsAll {
                    ib
                } else {
                    ib - n_a
                };
                compute_partial_pair(
                    &extracted[ia],
                    &extracted[ib],
                    ia,
                    b_out,
                    words,
                    rooted,
                    min_shared,
                    has_rf,
                    has_nrf,
                    has_wrf,
                    has_kf,
                )
            })
            .collect();
        (pairs, missing_bl)
    };

    if weighted && missing_bl {
        warn_missing_branch_lengths();
    }

    let stats = build_stats(context, &options.metrics, &pairs);

    let result = TreeDistanceResult {
        mode,
        rooted,
        labels_a,
        labels_b,
        entries_a,
        pairs,
        stats,
    };
    Ok((result, None))
}

fn warn_missing_branch_lengths() {
    log::warn!(
        "Some branches have missing lengths; treating missing branch lengths as 0.0 for wRF/KF"
    );
}

/// Number of tree pairs compared in `mode`.
fn count_pairs(mode: TreeDistanceMode, n_a: usize, n_b: usize) -> u128 {
    let (n_a, n_b) = (n_a as u128, n_b as u128);
    match mode {
        TreeDistanceMode::AllVsAll => n_a * n_a.saturating_sub(1) / 2,
        TreeDistanceMode::Target => n_a,
        TreeDistanceMode::TwoSet => n_a * n_b,
    }
}

/// Fail early when the pair count would exhaust memory. Allocation failure
/// aborts the process, which also takes down GUI frontends.
/// `compact` tells whether each pair is held as a single value.
fn check_pair_limit(mode: TreeDistanceMode, n_a: usize, n_b: usize, compact: bool) -> Result<()> {
    let pairs = count_pairs(mode, n_a, n_b);
    let limit = if compact {
        MAX_COMPACT_PAIRS
    } else {
        MAX_TREE_PAIRS
    };
    if pairs <= limit {
        return Ok(());
    }
    let bytes_per_pair = if compact {
        std::mem::size_of::<f64>()
    } else {
        std::mem::size_of::<(usize, usize)>()
            + std::mem::size_of::<TreePairSplitResult>()
            + std::mem::size_of::<TreePairDistance>()
    };
    let gb = (pairs * bytes_per_pair as u128) as f64 / 1e9;
    let hint = match mode {
        TreeDistanceMode::AllVsAll => format!(
            "Keep at most {} trees with --sample, --thin, or --burnin, \
             or compare against a target tree (--target)",
            max_all_vs_all_trees(limit)
        ),
        _ => "Reduce the number of trees with --sample, --thin, or --burnin".to_string(),
    };
    bail!(
        "Too many tree pairs to compare: {} pairs would need about {:.0} GB of memory \
         (limit {} pairs). {}",
        pairs,
        gb,
        limit,
        hint
    );
}

/// Largest tree count whose all-vs-all pairs fit within `limit`.
fn max_all_vs_all_trees(limit: u128) -> u128 {
    let mut n = ((1.0 + (1.0 + 8.0 * limit as f64).sqrt()) / 2.0) as u128;
    while n * n.saturating_sub(1) / 2 > limit {
        n -= 1;
    }
    n
}

fn build_pair_indices(mode: TreeDistanceMode, n_a: usize, n_b: usize) -> Vec<(usize, usize)> {
    match mode {
        TreeDistanceMode::AllVsAll => {
            let mut pairs = Vec::with_capacity(n_a.saturating_mul(n_a.saturating_sub(1)) / 2);
            for i in 0..n_a {
                for j in (i + 1)..n_a {
                    pairs.push((i, j));
                }
            }
            pairs
        }
        TreeDistanceMode::Target => (0..n_a).map(|i| (i, n_a)).collect(),
        TreeDistanceMode::TwoSet => {
            let mut pairs = Vec::with_capacity(n_a.saturating_mul(n_b));
            for i in 0..n_a {
                for j in 0..n_b {
                    pairs.push((i, n_a + j));
                }
            }
            pairs
        }
    }
}

fn inspect_taxon_sets(trees: &[Tree]) -> Result<(Arc<TaxonTable>, Vec<AHashSet<usize>>, bool)> {
    let mut union = TaxonTable::new();
    let mut sets = Vec::with_capacity(trees.len());

    for tree in trees {
        let mut tree_set = AHashSet::with_capacity(tree.tip_count());
        for leaf in tree.leaves() {
            let lbl = tree
                .label(leaf)
                .ok_or_else(|| anyhow::anyhow!("Tree contains an unlabeled tip"))?;
            let tid = union.intern(lbl);
            if !tree_set.insert(tid.index()) {
                bail!("Duplicate taxon '{}' in input tree", lbl);
            }
        }
        if tree_set.len() < 3 {
            bail!(
                "At least 3 taxa are required per tree (found {})",
                tree_set.len()
            );
        }
        sets.push(tree_set);
    }

    let first = &sets[0];
    let identical = sets
        .iter()
        .all(|s| s.len() == first.len() && s.len() == union.len());
    Ok((Arc::new(union), sets, identical))
}

#[inline]
fn resolve_leaf_index(
    tree: &Tree,
    leaf: NodeId,
    remap: Option<&[usize]>,
    taxon_index: &AHashMap<&str, usize>,
) -> Result<usize> {
    if let Some(map) = remap
        && let Some(tid) = tree.taxon_id(leaf)
    {
        return Ok(map[tid.index()]);
    }
    let lbl = tree
        .label(leaf)
        .ok_or_else(|| anyhow::anyhow!("Tree contains an unlabeled tip"))?;
    taxon_index
        .get(lbl)
        .copied()
        .ok_or_else(|| anyhow::anyhow!("Unknown taxon '{}' during split extraction", lbl))
}

#[inline]
fn combine_edge_len(a: Option<f64>, b: Option<f64>, missing_bl: &mut bool) -> f64 {
    match (a, b) {
        (Some(x), Some(y)) => x + y,
        (Some(x), None) | (None, Some(x)) => {
            *missing_bl = true;
            x
        }
        (None, None) => {
            *missing_bl = true;
            0.0
        }
    }
}

struct ExtractedSplits {
    splits: Vec<(Vec<u64>, (u64, u64), f64)>,
    tip_weights: Vec<f64>,
    has_missing_bl: bool,
}

fn build_csr_trees(trees: &[Tree], taxa: &TaxonTable, rooted: bool) -> Result<CsrTrees> {
    let n_taxa = taxa.len();
    let zobrist = ZobristTable::new(n_taxa);
    let words = zobrist.words();
    let mut taxon_index = AHashMap::with_capacity(n_taxa);
    for (idx, name) in taxa.iter().enumerate() {
        taxon_index.insert(name, idx);
    }

    // Extract per-tree split bitsets and weights in parallel.
    let extracted: Vec<ExtractedSplits> = trees
        .par_iter()
        .map(|tree| {
            extract_tree_splits_identical(tree, &taxon_index, &zobrist, words, n_taxa, rooted)
        })
        .collect::<Result<Vec<_>>>()?;

    // Globally intern unique splits into dense u32 IDs.
    let mut arena = CladeBitsArena::new(words);
    let mut by_hash: AHashMap<(u64, u64), Vec<u32>> = AHashMap::new();
    let n_trees = trees.len();
    let mut tree_offsets = Vec::with_capacity(n_trees + 1);
    let mut split_ids = Vec::new();
    let mut split_weights = Vec::new();
    let mut tip_weights = Vec::with_capacity(n_trees * n_taxa);
    let mut split_counts = Vec::with_capacity(n_trees);
    let mut has_missing_bl = false;

    for item in extracted {
        has_missing_bl |= item.has_missing_bl;
        tree_offsets.push(u32::try_from(split_ids.len()).context("CSR split offset overflow")?);
        let mut entries: Vec<(u32, f64)> = Vec::with_capacity(item.splits.len());
        for (bits, hash, weight) in item.splits {
            let sid = lookup_or_insert_split(&mut arena, &mut by_hash, &bits, hash)?;
            entries.push((sid, weight));
        }
        entries.sort_unstable_by_key(|&(sid, _)| sid);
        split_counts.push(entries.len());
        for (sid, w) in entries {
            split_ids.push(sid);
            split_weights.push(w);
        }
        tip_weights.extend_from_slice(&item.tip_weights);
    }
    tree_offsets.push(u32::try_from(split_ids.len()).context("CSR split offset overflow")?);

    Ok(CsrTrees {
        n_taxa,
        tree_offsets,
        split_ids,
        split_weights,
        tip_weights,
        split_counts,
        has_missing_bl,
    })
}

fn lookup_or_insert_split(
    arena: &mut CladeBitsArena,
    by_hash: &mut AHashMap<(u64, u64), Vec<u32>>,
    bits: &[u64],
    hash: (u64, u64),
) -> Result<u32> {
    if let Some(bucket) = by_hash.get(&hash) {
        for &sid in bucket {
            let cid = crate::core::tree::summary::bitset::CladeId(sid);
            if arena.get(cid) == bits {
                return Ok(sid);
            }
        }
    }
    let cid = arena.push(bits);
    by_hash.entry(hash).or_default().push(cid.0);
    Ok(cid.0)
}

fn extract_tree_splits_identical(
    tree: &Tree,
    taxon_index: &AHashMap<&str, usize>,
    zobrist: &ZobristTable,
    words: usize,
    n_taxa: usize,
    rooted: bool,
) -> Result<ExtractedSplits> {
    let remap: Option<Vec<usize>> = tree.taxa().map(|arc_taxa| {
        arc_taxa
            .iter()
            .map(|name| taxon_index.get(name).copied().unwrap_or(usize::MAX))
            .collect()
    });

    let n_nodes = tree.len();
    let mut node_bits = vec![0u64; n_nodes * words];
    let mut node_hashes = vec![(0u64, 0u64); n_nodes];
    let mut tip_weights = vec![0.0f64; n_taxa];
    let mut splits = Vec::with_capacity(n_taxa);
    let mut missing_bl = false;

    let root = tree.root();
    let root_is_binary = !rooted && tree.child_count(root) == 2;
    let first_rc = if root_is_binary {
        tree.first_child(root)
    } else {
        None
    };
    let second_rc = first_rc.and_then(|c| tree.next_sibling(c));
    let one_rc_leaf = root_is_binary
        && first_rc.is_some_and(|c| tree.is_leaf(c)) != second_rc.is_some_and(|c| tree.is_leaf(c));

    for id in tree.postorder() {
        let idx = id.index();
        if tree.is_leaf(id) {
            let tid = resolve_leaf_index(tree, id, remap.as_deref(), taxon_index)?;
            let base = idx * words;
            set_bit(&mut node_bits[base..base + words], tid);
            node_hashes[idx] = zobrist.taxon_hash(tid);
            let bl = if one_rc_leaf
                && (Some(id) == first_rc || Some(id) == second_rc)
                && let (Some(c1), Some(c2)) = (first_rc, second_rc)
            {
                combine_edge_len(
                    tree.branch_length(c1),
                    tree.branch_length(c2),
                    &mut missing_bl,
                )
            } else {
                match tree.branch_length(id) {
                    Some(v) => v,
                    None => {
                        missing_bl = true;
                        0.0
                    }
                }
            };
            tip_weights[tid] = bl;
            continue;
        }

        let base = idx * words;
        let mut h = (0u64, 0u64);
        for child in tree.children(id) {
            let c_idx = child.index();
            let c_base = c_idx * words;
            for w in 0..words {
                node_bits[base + w] |= node_bits[c_base + w];
            }
            h.0 ^= node_hashes[c_idx].0;
            h.1 ^= node_hashes[c_idx].1;
        }
        node_hashes[idx] = h;

        if tree.is_root(id) {
            continue;
        }
        if root_is_binary && Some(id) == second_rc {
            continue;
        }

        let pop = popcount(&node_bits[base..base + words]);
        let nontrivial = if rooted {
            pop >= 2 && pop < n_taxa
        } else {
            pop >= 2 && pop <= n_taxa.saturating_sub(2)
        };
        if !nontrivial {
            continue;
        }

        let mut key_bits = node_bits[base..base + words].to_vec();
        let mut key_hash = h;
        if !rooted {
            canonicalize_unrooted(&mut key_bits, &mut key_hash, n_taxa, zobrist);
        }

        let bl = if root_is_binary
            && Some(id) == first_rc
            && let (Some(c1), Some(c2)) = (first_rc, second_rc)
        {
            combine_edge_len(
                tree.branch_length(c1),
                tree.branch_length(c2),
                &mut missing_bl,
            )
        } else {
            match tree.branch_length(id) {
                Some(v) => v,
                None => {
                    missing_bl = true;
                    0.0
                }
            }
        };
        splits.push((key_bits, key_hash, bl));
    }

    Ok(ExtractedSplits {
        splits,
        tip_weights,
        has_missing_bl: missing_bl,
    })
}

fn evaluate_csr_pairs(
    csr: &CsrTrees,
    pair_indices: &[(usize, usize)],
    weighted: bool,
    compute: Arc<dyn ComputeBackend>,
) -> Result<Vec<TreePairSplitResult>> {
    if pair_indices.is_empty() {
        return Ok(Vec::new());
    }

    if compute.device_info().is_gpu {
        let pair_a: Vec<u32> = pair_indices.iter().map(|&(a, _)| a as u32).collect();
        let pair_b: Vec<u32> = pair_indices.iter().map(|&(_, b)| b as u32).collect();
        let split_weights_f32: Vec<f32> = if weighted {
            csr.split_weights.iter().map(|&w| w as f32).collect()
        } else {
            Vec::new()
        };
        let tip_weights_f32: Vec<f32> = if weighted {
            csr.tip_weights.iter().map(|&w| w as f32).collect()
        } else {
            Vec::new()
        };

        match compute.tree_split_distances(
            &csr.tree_offsets,
            &csr.split_ids,
            &split_weights_f32,
            &tip_weights_f32,
            csr.n_taxa,
            &pair_a,
            &pair_b,
            weighted,
        ) {
            Ok(Some(res)) => return Ok(res),
            Ok(None) => {}
            Err(err) => {
                log::warn!(
                    "GPU tree distance computation failed ({}); falling back to CPU",
                    err
                );
            }
        }
    }

    Ok(pair_indices
        .par_iter()
        .map(|&(a, b)| cpu_merge_pair(csr, a, b, weighted))
        .collect())
}

fn cpu_merge_pair(csr: &CsrTrees, a: usize, b: usize, weighted: bool) -> TreePairSplitResult {
    let mut ia = csr.tree_offsets[a] as usize;
    let end_a = csr.tree_offsets[a + 1] as usize;
    let mut ib = csr.tree_offsets[b] as usize;
    let end_b = csr.tree_offsets[b + 1] as usize;

    let mut shared = 0u32;
    let mut wrf = 0.0f64;
    let mut kf_sq = 0.0f64;

    while ia < end_a && ib < end_b {
        let sa = csr.split_ids[ia];
        let sb = csr.split_ids[ib];
        if sa == sb {
            shared += 1;
            if weighted {
                let d = csr.split_weights[ia] - csr.split_weights[ib];
                wrf += d.abs();
                kf_sq += d * d;
            }
            ia += 1;
            ib += 1;
        } else if sa < sb {
            if weighted {
                let w = csr.split_weights[ia];
                wrf += w.abs();
                kf_sq += w * w;
            }
            ia += 1;
        } else {
            if weighted {
                let w = csr.split_weights[ib];
                wrf += w.abs();
                kf_sq += w * w;
            }
            ib += 1;
        }
    }

    if weighted {
        while ia < end_a {
            let w = csr.split_weights[ia];
            wrf += w.abs();
            kf_sq += w * w;
            ia += 1;
        }
        while ib < end_b {
            let w = csr.split_weights[ib];
            wrf += w.abs();
            kf_sq += w * w;
            ib += 1;
        }
        let base_a = a * csr.n_taxa;
        let base_b = b * csr.n_taxa;
        for k in 0..csr.n_taxa {
            let d = csr.tip_weights[base_a + k] - csr.tip_weights[base_b + k];
            wrf += d.abs();
            kf_sq += d * d;
        }
    }

    TreePairSplitResult {
        shared_splits: shared,
        wrf,
        kf_sq,
    }
}

fn extract_partial_trees(
    trees: &[Tree],
    union_taxa: &TaxonTable,
    rooted: bool,
) -> Result<Vec<PartialTreeEdges>> {
    let words = union_taxa.len().div_ceil(64).max(1);
    let mut taxon_index = AHashMap::with_capacity(union_taxa.len());
    for (idx, name) in union_taxa.iter().enumerate() {
        taxon_index.insert(name, idx);
    }

    trees
        .par_iter()
        .map(|tree| extract_single_partial_tree(tree, &taxon_index, words, rooted))
        .collect()
}

fn extract_single_partial_tree(
    tree: &Tree,
    taxon_index: &AHashMap<&str, usize>,
    words: usize,
    rooted: bool,
) -> Result<PartialTreeEdges> {
    let remap: Option<Vec<usize>> = tree.taxa().map(|arc_taxa| {
        arc_taxa
            .iter()
            .map(|name| taxon_index.get(name).copied().unwrap_or(usize::MAX))
            .collect()
    });

    let n_nodes = tree.len();
    let mut node_bits = vec![0u64; n_nodes * words];
    let mut mask = vec![0u64; words];
    let mut edges = Vec::with_capacity(n_nodes);
    let mut missing_bl = false;

    let root = tree.root();
    let root_is_binary = !rooted && tree.child_count(root) == 2;
    let first_rc = if root_is_binary {
        tree.first_child(root)
    } else {
        None
    };
    let second_rc = first_rc.and_then(|c| tree.next_sibling(c));
    let one_rc_leaf = root_is_binary
        && first_rc.is_some_and(|c| tree.is_leaf(c)) != second_rc.is_some_and(|c| tree.is_leaf(c));

    for id in tree.postorder() {
        let idx = id.index();
        if tree.is_leaf(id) {
            let tid = resolve_leaf_index(tree, id, remap.as_deref(), taxon_index)?;
            let base = idx * words;
            set_bit(&mut node_bits[base..base + words], tid);
            set_bit(&mut mask, tid);

            if one_rc_leaf
                && (Some(id) == first_rc || Some(id) == second_rc)
                && let (Some(c1), Some(c2)) = (first_rc, second_rc)
            {
                let bl = combine_edge_len(
                    tree.branch_length(c1),
                    tree.branch_length(c2),
                    &mut missing_bl,
                );
                edges.push((node_bits[base..base + words].to_vec(), bl));
            } else if !one_rc_leaf || (Some(id) != first_rc && Some(id) != second_rc) {
                let bl = match tree.branch_length(id) {
                    Some(v) => v,
                    None => {
                        missing_bl = true;
                        0.0
                    }
                };
                edges.push((node_bits[base..base + words].to_vec(), bl));
            }
            continue;
        }

        let base = idx * words;
        for child in tree.children(id) {
            let c_base = child.index() * words;
            for w in 0..words {
                node_bits[base + w] |= node_bits[c_base + w];
            }
        }

        if tree.is_root(id) {
            continue;
        }
        if root_is_binary && Some(id) == second_rc {
            continue;
        }
        if one_rc_leaf && (Some(id) == first_rc || Some(id) == second_rc) {
            continue;
        }

        let bl = if root_is_binary
            && Some(id) == first_rc
            && let (Some(c1), Some(c2)) = (first_rc, second_rc)
        {
            combine_edge_len(
                tree.branch_length(c1),
                tree.branch_length(c2),
                &mut missing_bl,
            )
        } else {
            match tree.branch_length(id) {
                Some(v) => v,
                None => {
                    missing_bl = true;
                    0.0
                }
            }
        };
        edges.push((node_bits[base..base + words].to_vec(), bl));
    }

    Ok(PartialTreeEdges {
        mask,
        edges,
        has_missing_bl: missing_bl,
    })
}

#[allow(clippy::too_many_arguments)]
fn compute_partial_pair(
    tree_a: &PartialTreeEdges,
    tree_b: &PartialTreeEdges,
    index_a: usize,
    index_b: usize,
    words: usize,
    rooted: bool,
    min_shared: usize,
    has_rf: bool,
    has_nrf: bool,
    has_wrf: bool,
    has_kf: bool,
) -> TreePairDistance {
    let shared_mask: Vec<u64> = tree_a
        .mask
        .iter()
        .zip(&tree_b.mask)
        .take(words)
        .map(|(&a, &b)| a & b)
        .collect();
    let shared_taxa = popcount(&shared_mask);
    if shared_taxa < min_shared {
        return TreePairDistance {
            index_a,
            index_b,
            shared_taxa,
            splits_a: 0,
            splits_b: 0,
            shared_splits: 0,
            rf: None,
            nrf: None,
            wrf: None,
            kf: None,
        };
    }

    let (splits_a_map, tips_a_map) = project_edges(tree_a, &shared_mask, shared_taxa, rooted);
    let (splits_b_map, tips_b_map) = project_edges(tree_b, &shared_mask, shared_taxa, rooted);

    let splits_a = splits_a_map.len();
    let splits_b = splits_b_map.len();
    let mut shared_splits = 0usize;
    let mut wrf = 0.0f64;
    let mut kf_sq = 0.0f64;

    for (bits, &wa) in &splits_a_map {
        if let Some(&wb) = splits_b_map.get(bits) {
            shared_splits += 1;
            let d = wa - wb;
            wrf += d.abs();
            kf_sq += d * d;
        } else {
            wrf += wa.abs();
            kf_sq += wa * wa;
        }
    }
    for (bits, &wb) in &splits_b_map {
        if !splits_a_map.contains_key(bits) {
            wrf += wb.abs();
            kf_sq += wb * wb;
        }
    }

    for (tid, &wa) in &tips_a_map {
        let wb = tips_b_map.get(tid).copied().unwrap_or(0.0);
        let d = wa - wb;
        wrf += d.abs();
        kf_sq += d * d;
    }
    for (tid, &wb) in &tips_b_map {
        if !tips_a_map.contains_key(tid) {
            wrf += wb.abs();
            kf_sq += wb * wb;
        }
    }

    let rf_val = (splits_a + splits_b - 2 * shared_splits) as f64;
    let nrf_val = if splits_a + splits_b == 0 {
        0.0
    } else {
        rf_val / (splits_a + splits_b) as f64
    };

    TreePairDistance {
        index_a,
        index_b,
        shared_taxa,
        splits_a,
        splits_b,
        shared_splits,
        rf: has_rf.then_some(rf_val),
        nrf: has_nrf.then_some(nrf_val),
        wrf: has_wrf.then_some(wrf),
        kf: has_kf.then_some(kf_sq.max(0.0).sqrt()),
    }
}

fn project_edges(
    tree: &PartialTreeEdges,
    shared_mask: &[u64],
    shared_taxa: usize,
    rooted: bool,
) -> (AHashMap<Vec<u64>, f64>, AHashMap<usize, f64>) {
    let anchor = if !rooted {
        first_set_bit(shared_mask)
    } else {
        None
    };
    let mut splits: AHashMap<Vec<u64>, f64> = AHashMap::with_capacity(shared_taxa);
    let mut tips: AHashMap<usize, f64> = AHashMap::with_capacity(shared_taxa);

    for (edge_bits, weight) in &tree.edges {
        let mut proj = edge_bits.clone();
        canonicalize_for_mask(&mut proj, shared_mask, rooted);
        let p = popcount(&proj);
        if p == 0 || p == shared_taxa {
            continue;
        }
        if p == 1 {
            if let Some(tid) = first_set_bit(&proj) {
                *tips.entry(tid).or_insert(0.0) += *weight;
            }
            continue;
        }
        // In unrooted mode, canonicalize_for_mask keeps `anchor` unset (`0`),
        // so the anchor's terminal edge has `p == shared_taxa - 1`.
        if !rooted && p == shared_taxa - 1 {
            if let Some(tid) = anchor {
                *tips.entry(tid).or_insert(0.0) += *weight;
            }
            continue;
        }
        *splits.entry(proj).or_insert(0.0) += *weight;
    }

    (splits, tips)
}

#[cfg(test)]
mod tests {
    use assert_approx_eq::assert_approx_eq;

    use super::*;
    use crate::compute::CpuBackend;
    use crate::core::tree::distance::{
        compute_target_distances, compute_tree_distances, compute_two_set_distances,
    };
    use crate::core::tree::summary::RootedMode;
    use crate::core::tree::summary::engine::prune_tree_to_taxa;
    use crate::parser::tree::{NewickParser, ParseOptions};

    fn parse_nwk(s: &str) -> Tree {
        NewickParser::parse_bytes(s.as_bytes(), &ParseOptions::default()).unwrap()
    }

    #[test]
    fn test_rf_nrf_wrf_kf_unrooted_exact() {
        let t1 = parse_nwk("((A:0.1,B:0.2):0.3,(C:0.4,D:0.5):0.6);");
        let t2 = parse_nwk("((A:0.1,B:0.2):0.5,(C:0.4,D:0.5):0.2);");
        let t3 = parse_nwk("((A:0.1,C:0.4):0.3,(B:0.2,D:0.5):0.6);");

        let opts = TreeDistanceOptions {
            metrics: TreeDistanceMetric::ALL.to_vec(),
            rooted_mode: RootedMode::Unrooted,
            ..Default::default()
        };
        let res = compute_tree_distances(&[t1, t2, t3], &opts).unwrap();
        assert_eq!(res.pairs.len(), 3);

        // (t1, t2): identical split {A,B}|{C,D} with combined lengths 0.9 vs 0.7; identical tips
        let p01 = &res.pairs[0];
        assert_approx_eq!(p01.rf.unwrap(), 0.0);
        assert_approx_eq!(p01.nrf.unwrap(), 0.0);
        assert_approx_eq!(p01.wrf.unwrap(), 0.2);
        assert_approx_eq!(p01.kf.unwrap(), 0.2);

        // (t1, t3): splits {A,B} vs {A,C} -> RF=2, nRF=1.0, wRF=|0.9|+|0.9|=1.8, KF=sqrt(0.81+0.81)
        let p02 = &res.pairs[1];
        assert_approx_eq!(p02.rf.unwrap(), 2.0);
        assert_approx_eq!(p02.nrf.unwrap(), 1.0);
        assert_approx_eq!(p02.wrf.unwrap(), 1.8);
        assert_approx_eq!(p02.kf.unwrap(), (0.9f64 * 0.9 * 2.0).sqrt());
    }

    #[test]
    fn test_rooted_vs_unrooted_distinction() {
        // Same unrooted topology & branch lengths, different rootings: rooted RF = 2, unrooted RF = 0, wRF = 0
        let t1 = parse_nwk("((A:0.1,B:0.1):0.2,(C:0.1,D:0.1):0.2);");
        let t2 = parse_nwk("(A:0.05,(B:0.1,(C:0.1,D:0.1):0.4):0.05);");

        let rooted_opts = TreeDistanceOptions {
            metrics: vec![TreeDistanceMetric::Rf, TreeDistanceMetric::NormalizedRf],
            rooted_mode: RootedMode::Rooted,
            ..Default::default()
        };
        let rooted_res = compute_tree_distances(&[t1.clone(), t2.clone()], &rooted_opts).unwrap();
        assert_approx_eq!(rooted_res.pairs[0].rf.unwrap(), 2.0);
        assert_approx_eq!(rooted_res.pairs[0].nrf.unwrap(), 0.5);

        let unrooted_opts = TreeDistanceOptions {
            metrics: vec![TreeDistanceMetric::Rf, TreeDistanceMetric::WeightedRf],
            rooted_mode: RootedMode::Unrooted,
            ..Default::default()
        };
        let unrooted_res = compute_tree_distances(&[t1, t2], &unrooted_opts).unwrap();
        assert_approx_eq!(unrooted_res.pairs[0].rf.unwrap(), 0.0);
        assert_approx_eq!(unrooted_res.pairs[0].wrf.unwrap(), 0.0);
    }

    #[test]
    fn test_polytomy_star_and_missing_branch_lengths() {
        let star = parse_nwk("(A,B,C,D);");
        let resolved = parse_nwk("((A,B),(C,D));");
        let opts = TreeDistanceOptions {
            metrics: TreeDistanceMetric::ALL.to_vec(),
            rooted_mode: RootedMode::Unrooted,
            ..Default::default()
        };
        let res = compute_tree_distances(&[star.clone(), star, resolved], &opts).unwrap();
        // star vs star
        assert_approx_eq!(res.pairs[0].rf.unwrap(), 0.0);
        assert_approx_eq!(res.pairs[0].nrf.unwrap(), 0.0);
        assert_approx_eq!(res.pairs[0].wrf.unwrap(), 0.0);
        assert_approx_eq!(res.pairs[0].kf.unwrap(), 0.0);
        // star (0 splits) vs resolved (1 split)
        assert_approx_eq!(res.pairs[1].rf.unwrap(), 1.0);
        assert_approx_eq!(res.pairs[1].nrf.unwrap(), 1.0);
    }

    #[test]
    fn test_partial_taxa_projection_matches_explicit_pruning() {
        let trees = vec![
            // Binary root with two internal clades + extra taxa X, Y
            parse_nwk("(((A:0.1,X:0.05):0.15,B:0.2):0.25,((C:0.3,Y:0.08):0.12,D:0.4):0.35);"),
            // Binary root with one leaf child (A) and nested outgroup Z
            parse_nwk("(A:0.12,(Z:0.07,(B:0.22,(C:0.31,(D:0.41,E:0.09):0.11):0.13):0.17):0.19);"),
            // Multifurcating tree with subset {A, B, C, D, E}
            parse_nwk("(A:0.2,B:0.3,(C:0.1,D:0.4,E:0.5):0.25);"),
            // Too small overlap with others ({A, B, W}) -> NA in unrooted, defined in rooted
            parse_nwk("(A:0.1,B:0.2,W:0.3);"),
        ];

        for rooted_mode in [RootedMode::Unrooted, RootedMode::Rooted] {
            let opts = TreeDistanceOptions {
                metrics: TreeDistanceMetric::ALL.to_vec(),
                rooted_mode,
                allow_partial_taxa: true,
                ..Default::default()
            };
            let fast = compute_tree_distances(&trees, &opts).unwrap();

            for pair in &fast.pairs {
                let t1 = &trees[pair.index_a];
                let t2 = &trees[pair.index_b];
                let mut shared = TaxonTable::new();
                let t2_names: HashSet<&str> = t2.leaves().filter_map(|l| t2.label(l)).collect();
                for l in t1.leaves() {
                    if let Some(name) = t1.label(l)
                        && t2_names.contains(name)
                    {
                        shared.intern(name);
                    }
                }
                let min_shared = if rooted_mode == RootedMode::Rooted {
                    3
                } else {
                    4
                };
                if shared.len() < min_shared {
                    assert!(pair.rf.is_none());
                    assert!(pair.nrf.is_none());
                    assert!(pair.wrf.is_none());
                    assert!(pair.kf.is_none());
                    continue;
                }

                let p1 = prune_tree_to_taxa(t1, &shared).unwrap();
                let p2 = prune_tree_to_taxa(t2, &shared).unwrap();
                let ref_opts = TreeDistanceOptions {
                    metrics: TreeDistanceMetric::ALL.to_vec(),
                    rooted_mode,
                    allow_partial_taxa: false,
                    ..Default::default()
                };
                let exact = compute_tree_distances(&[p1, p2], &ref_opts).unwrap();
                let ep = &exact.pairs[0];
                assert_approx_eq!(pair.rf.unwrap(), ep.rf.unwrap());
                assert_approx_eq!(pair.nrf.unwrap(), ep.nrf.unwrap());
                assert_approx_eq!(pair.wrf.unwrap(), ep.wrf.unwrap(), 1e-12);
                assert_approx_eq!(pair.kf.unwrap(), ep.kf.unwrap(), 1e-12);
            }
        }
    }

    #[test]
    fn test_target_and_two_set_in_memory() {
        let a1 = parse_nwk("((A:0.1,B:0.2):0.3,(C:0.4,D:0.5):0.6);");
        let a2 = parse_nwk("((A:0.1,C:0.4):0.3,(B:0.2,D:0.5):0.6);");
        let target = parse_nwk("((A:0.1,B:0.2):0.3,(C:0.4,D:0.5):0.6);");

        let opts = TreeDistanceOptions {
            metrics: vec![TreeDistanceMetric::Rf, TreeDistanceMetric::WeightedRf],
            rooted_mode: RootedMode::Unrooted,
            ..Default::default()
        };
        let t_res = compute_target_distances(
            &[a1.clone(), a2.clone()],
            &target,
            &opts,
            Arc::new(CpuBackend),
        )
        .unwrap();
        assert_eq!(t_res.pairs.len(), 2);
        assert_approx_eq!(t_res.pairs[0].rf.unwrap(), 0.0);
        assert_approx_eq!(t_res.pairs[1].rf.unwrap(), 2.0);

        let two_res =
            compute_two_set_distances(&[a1, a2], &[target], &opts, Arc::new(CpuBackend)).unwrap();
        assert_eq!(two_res.pairs.len(), 2);
        assert_approx_eq!(two_res.pairs[0].rf.unwrap(), 0.0);
        assert_approx_eq!(two_res.pairs[1].rf.unwrap(), 2.0);
    }

    #[test]
    fn test_condensed_index_follows_rows() {
        let n = 6;
        let mut expected = 0;
        for i in 0..n {
            for j in i + 1..n {
                assert_eq!(condensed_index(n, i, j), expected);
                expected += 1;
            }
        }
    }

    #[test]
    fn test_pair_limit() {
        assert!(check_pair_limit(TreeDistanceMode::AllVsAll, 10_000, 0, false).is_ok());
        assert!(check_pair_limit(TreeDistanceMode::Target, 100_001, 1, false).is_ok());
        let err = check_pair_limit(TreeDistanceMode::AllVsAll, 100_001, 0, false).unwrap_err();
        assert!(err.to_string().contains("5000050000 pairs"));
        assert!(check_pair_limit(TreeDistanceMode::TwoSet, 100_000, 1_000, false).is_err());
    }

    #[test]
    fn test_compact_pair_limit() {
        let most = max_all_vs_all_trees(MAX_COMPACT_PAIRS) as usize;
        assert_eq!(most, 31_623);
        assert!(check_pair_limit(TreeDistanceMode::AllVsAll, most, 0, true).is_ok());
        assert!(check_pair_limit(TreeDistanceMode::AllVsAll, most, 0, false).is_err());
        let err = check_pair_limit(TreeDistanceMode::AllVsAll, most + 1, 0, true).unwrap_err();
        assert!(err.to_string().contains("about 4 GB"));
        assert!(err.to_string().contains("at most 31623 trees"));
    }

    #[test]
    fn test_partial_taxa_error_without_flag() {
        let t1 = parse_nwk("(A,B,(C,D));");
        let t2 = parse_nwk("(A,B,(C,E));");
        let opts = TreeDistanceOptions::default();
        let err = compute_tree_distances(&[t1, t2], &opts).unwrap_err();
        assert!(err.to_string().contains("--allow-partial-taxa"));
    }
}
