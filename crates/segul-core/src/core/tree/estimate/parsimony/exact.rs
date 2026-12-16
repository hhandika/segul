//! Exact parsimony search by branch and bound.

use anyhow::Result;

use super::compress::CompressedAlignment;
use super::search::heuristic_search;
use super::topology::{FitchCache, UnrootedTree, fitch_diff_cost};
use super::{BranchSwap, ParsimonyBranchLengths, ParsimonyOptions, ParsimonySearch};
use crate::compute::ComputeBackend;

/// Exact Branch-and-Bound search initialized with a heuristic upper bound.
pub(super) fn exact_branch_and_bound(
    aln: &CompressedAlignment,
    opts: &ParsimonyOptions,
    compute: &dyn ComputeBackend,
) -> Result<(UnrootedTree, usize)> {
    let heuristic_opts = ParsimonyOptions {
        search: ParsimonySearch::Heuristic,
        swap: BranchSwap::Tbr,
        replicates: opts.replicates.max(4),
        gap_mode: opts.gap_mode,
        branch_lengths: ParsimonyBranchLengths::None,
        seed: opts.seed,
    };
    let (mut best_tree, mut best_score) = heuristic_search(aln, &heuristic_opts, compute)?;

    if aln.n_inf == 0 {
        return Ok((best_tree, 0));
    }

    // Order taxa by descending pairwise incompatibility / informativeness so
    // the partial score grows rapidly near the root of the search tree.
    let order = branch_and_bound_taxon_order(aln);

    // Precompute admissible suffix lower bounds for each depth k in 0..=n_taxa.
    let suffix_lb = compute_suffix_lower_bounds(aln, &order);

    let mut work_tree = UnrootedTree::star(aln.ntax, order[0], order[1], order[2]);
    let mut cache = FitchCache::new(aln.ntax, aln.n_inf);
    let initial_score = cache.compute(&work_tree, &aln.inf_states, &aln.inf_weights);

    bnb_recurse(
        aln,
        &order,
        &suffix_lb,
        3,
        initial_score,
        &mut work_tree,
        &mut best_score,
        &mut best_tree,
    );

    Ok((best_tree, best_score))
}

pub(super) fn branch_and_bound_taxon_order(aln: &CompressedAlignment) -> Vec<usize> {
    let n = aln.ntax;
    // Pick initial pair with maximum weighted mismatch, then greedily add max-distance taxon.
    let mut best_pair = (0, 1);
    let mut max_diff = 0usize;
    for i in 0..n {
        let si = &aln.inf_states[i * aln.n_inf..(i + 1) * aln.n_inf];
        for j in (i + 1)..n {
            let sj = &aln.inf_states[j * aln.n_inf..(j + 1) * aln.n_inf];
            let d = fitch_diff_cost(si, sj, &aln.inf_weights);
            if d > max_diff {
                max_diff = d;
                best_pair = (i, j);
            }
        }
    }

    let mut chosen = vec![false; n];
    let mut order = Vec::with_capacity(n);
    order.push(best_pair.0);
    order.push(best_pair.1);
    chosen[best_pair.0] = true;
    chosen[best_pair.1] = true;

    while order.len() < n {
        let mut next_t = 0usize;
        let mut best_min_d = 0usize;
        let mut found = false;
        for (t, &is_chosen) in chosen.iter().enumerate() {
            if is_chosen {
                continue;
            }
            let st = &aln.inf_states[t * aln.n_inf..(t + 1) * aln.n_inf];
            let min_d = order
                .iter()
                .map(|&prev| {
                    let sp = &aln.inf_states[prev * aln.n_inf..(prev + 1) * aln.n_inf];
                    fitch_diff_cost(st, sp, &aln.inf_weights)
                })
                .min()
                .unwrap_or(0);
            if !found || min_d > best_min_d {
                best_min_d = min_d;
                next_t = t;
                found = true;
            }
        }
        chosen[next_t] = true;
        order.push(next_t);
    }
    order
}

pub(super) fn compute_suffix_lower_bounds(
    aln: &CompressedAlignment,
    order: &[usize],
) -> Vec<usize> {
    let n = order.len();
    let mut lb = vec![0usize; n + 1];
    for depth in 3..n {
        let mut bound = 0usize;
        for p in 0..aln.n_inf {
            let mut placed_union = 0u32;
            for &t in &order[..depth] {
                placed_union |= aln.inf_states[t * aln.n_inf + p];
            }
            let mut extra_single_bits = 0u32;
            for &t in &order[depth..] {
                let s = aln.inf_states[t * aln.n_inf + p];
                if s.count_ones() == 1 && (s & placed_union) == 0 {
                    extra_single_bits |= s;
                }
            }
            bound += (extra_single_bits.count_ones() as usize) * aln.inf_weights[p] as usize;
        }
        lb[depth] = bound;
    }
    lb
}

#[allow(clippy::too_many_arguments)]
pub(super) fn bnb_recurse(
    aln: &CompressedAlignment,
    order: &[usize],
    suffix_lb: &[usize],
    depth: usize,
    current_score: usize,
    tree: &mut UnrootedTree,
    best_score: &mut usize,
    best_tree: &mut UnrootedTree,
) {
    if current_score + suffix_lb[depth] >= *best_score {
        return;
    }
    if depth == order.len() {
        *best_score = current_score;
        *best_tree = tree.clone();
        return;
    }

    let taxon = order[depth];
    let leaf_states = &aln.inf_states[taxon * aln.n_inf..(taxon + 1) * aln.n_inf];

    let mut cache = FitchCache::new(aln.ntax, aln.n_inf);
    let _ = cache.compute(tree, &aln.inf_states, &aln.inf_weights);

    let mut edges = Vec::with_capacity(2 * depth);
    tree.collect_edges(&mut edges);

    let mut candidates: Vec<(usize, (usize, usize))> = edges
        .into_iter()
        .map(|(u, v)| {
            let extra = cache.eval_insert_extra(tree, u, v, leaf_states, &aln.inf_weights);
            (extra, (u, v))
        })
        .collect();
    candidates.sort_by_key(|(extra, _)| *extra);

    for (extra, (u, v)) in candidates {
        let next_score = current_score + extra;
        if next_score + suffix_lb[depth + 1] >= *best_score {
            break;
        }
        let new_int = tree.insert_on_edge(u, v, taxon);
        bnb_recurse(
            aln,
            order,
            suffix_lb,
            depth + 1,
            next_score,
            tree,
            best_score,
            best_tree,
        );
        tree.undo_insert(u, v, taxon, new_int);
    }
}
