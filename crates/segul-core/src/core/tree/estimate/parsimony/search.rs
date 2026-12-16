//! Heuristic parsimony search: stepwise addition and branch swapping.

use anyhow::Result;
use rayon::prelude::*;

use super::super::rng::SeededRng;
use super::compress::CompressedAlignment;
use super::topology::{
    FitchCache, UnrootedTree, combine_dir_pair, fitch_diff_cost, fitch_pair_cost,
};
use super::{BranchSwap, ParsimonyOptions};
use crate::compute::ComputeBackend;

pub(super) fn heuristic_search(
    aln: &CompressedAlignment,
    opts: &ParsimonyOptions,
    compute: &dyn ComputeBackend,
) -> Result<(UnrootedTree, usize)> {
    let reps = opts.replicates.max(1);
    let results: Vec<(usize, usize, UnrootedTree)> = if reps == 1 {
        vec![run_single_replicate(aln, opts, 0, compute)?]
    } else {
        (0..reps)
            .into_par_iter()
            .map(|rep| run_single_replicate(aln, opts, rep, compute))
            .collect::<Result<Vec<_>>>()?
    };

    let mut best = results.into_iter().min_by_key(|(s, rep, _)| (*s, *rep));
    let (score, _, tree) = best.take().expect("At least 1 replicate runs");
    Ok((tree, score))
}

pub(super) fn run_single_replicate(
    aln: &CompressedAlignment,
    opts: &ParsimonyOptions,
    rep: usize,
    compute: &dyn ComputeBackend,
) -> Result<(usize, usize, UnrootedTree)> {
    let mut rng = SeededRng::derive(opts.seed, rep as u64);
    let mut order: Vec<usize> = (0..aln.ntax).collect();
    rng.shuffle(&mut order);

    let (mut tree, mut score) = stepwise_addition(aln, &order, compute)?;
    match opts.swap {
        BranchSwap::None => {}
        BranchSwap::Nni => score = nni_search(&mut tree, aln),
        BranchSwap::Spr => score = spr_search(&mut tree, aln, compute)?,
        BranchSwap::Tbr => {
            let _ = spr_search(&mut tree, aln, compute)?;
            score = tbr_search(&mut tree, aln, compute)?;
        }
    }
    Ok((score, rep, tree))
}

pub(super) fn stepwise_addition(
    aln: &CompressedAlignment,
    order: &[usize],
    compute: &dyn ComputeBackend,
) -> Result<(UnrootedTree, usize)> {
    let mut tree = UnrootedTree::star(aln.ntax, order[0], order[1], order[2]);
    let mut cache = FitchCache::new(aln.ntax, aln.n_inf);
    let mut edges = Vec::with_capacity(2 * aln.ntax);
    let mut score = cache.compute(&tree, &aln.inf_states, &aln.inf_weights);
    let use_gpu = aln.n_inf > 0 && compute.offloads_parsimony();

    for &taxon in &order[3..] {
        let leaf_states = &aln.inf_states[taxon * aln.n_inf..(taxon + 1) * aln.n_inf];
        tree.collect_edges(&mut edges);
        let best_edge = if use_gpu && edges.len() > 1 {
            let edge_dirs: Vec<(usize, usize)> = edges
                .iter()
                .map(|&(u, v)| {
                    let du = cache.dir_index(u, tree.neighbor_slot(u, v));
                    let dv = cache.dir_index(v, tree.neighbor_slot(v, u));
                    (du, dv)
                })
                .collect();
            match compute.fitch_batch_insert_extra(
                &cache.states,
                aln.n_inf,
                &edge_dirs,
                leaf_states,
                &aln.inf_weights,
            )? {
                Some(extras) => {
                    let mut chosen = edges[0];
                    let mut best_extra = usize::MAX;
                    for (&edge, extra) in edges.iter().zip(extras) {
                        if extra < best_extra {
                            best_extra = extra;
                            chosen = edge;
                        }
                    }
                    chosen
                }
                None => best_insert_edge_cpu(&tree, &cache, &edges, leaf_states, &aln.inf_weights),
            }
        } else {
            best_insert_edge_cpu(&tree, &cache, &edges, leaf_states, &aln.inf_weights)
        };
        tree.insert_on_edge(best_edge.0, best_edge.1, taxon);
        score = cache.compute(&tree, &aln.inf_states, &aln.inf_weights);
    }

    Ok((tree, score))
}

pub(super) fn best_insert_edge_cpu(
    tree: &UnrootedTree,
    cache: &FitchCache,
    edges: &[(usize, usize)],
    leaf_states: &[u32],
    pat_weights: &[u32],
) -> (usize, usize) {
    let mut best_edge = edges[0];
    let mut best_extra = usize::MAX;
    for &(u, v) in edges {
        let extra = cache.eval_insert_extra(tree, u, v, leaf_states, pat_weights);
        if extra < best_extra {
            best_extra = extra;
            best_edge = (u, v);
            if extra == 0 {
                break;
            }
        }
    }
    best_edge
}

pub(super) fn nni_search(tree: &mut UnrootedTree, aln: &CompressedAlignment) -> usize {
    let mut cache = FitchCache::new(aln.ntax, aln.n_inf);
    let mut current_score = cache.compute(tree, &aln.inf_states, &aln.inf_weights);
    let mut edges = Vec::with_capacity(2 * aln.ntax);
    let mut comb1 = vec![0u32; aln.n_inf];
    let mut comb2 = vec![0u32; aln.n_inf];

    loop {
        tree.collect_edges(&mut edges);
        let mut best_move: Option<(usize, usize, usize, usize)> = None;
        let mut best_score = current_score;

        for &(u, v) in &edges {
            if tree.is_leaf(u) || tree.is_leaf(v) {
                continue;
            }
            let u_nbrs = tree.internal_nbrs[u - tree.n_taxa];
            let v_nbrs = tree.internal_nbrs[v - tree.n_taxa];
            let u_others: [usize; 2] = other_two(u_nbrs, v);
            let v_others: [usize; 2] = other_two(v_nbrs, u);

            let a = u_others[0];
            let b = u_others[1];
            let c = v_others[0];
            let d = v_others[1];

            let da = cache.dir_index(a, tree.neighbor_slot(a, u));
            let db = cache.dir_index(b, tree.neighbor_slot(b, u));
            let dc = cache.dir_index(c, tree.neighbor_slot(c, v));
            let dd = cache.dir_index(d, tree.neighbor_slot(d, v));

            let base_cost = cache.costs[da] + cache.costs[db] + cache.costs[dc] + cache.costs[dd];

            // Swap 1: (a, c) at u, (b, d) at v
            let c1 = fitch_pair_cost(
                cache.state_slice(da),
                cache.state_slice(dc),
                &aln.inf_weights,
                &mut comb1,
            );
            let c2 = fitch_pair_cost(
                cache.state_slice(db),
                cache.state_slice(dd),
                &aln.inf_weights,
                &mut comb2,
            );
            let s1 = base_cost + c1 + c2 + fitch_diff_cost(&comb1, &comb2, &aln.inf_weights);
            if s1 < best_score {
                best_score = s1;
                best_move = Some((u, v, b, c));
            }

            // Swap 2: (a, d) at u, (c, b) at v
            let c1 = fitch_pair_cost(
                cache.state_slice(da),
                cache.state_slice(dd),
                &aln.inf_weights,
                &mut comb1,
            );
            let c2 = fitch_pair_cost(
                cache.state_slice(dc),
                cache.state_slice(db),
                &aln.inf_weights,
                &mut comb2,
            );
            let s2 = base_cost + c1 + c2 + fitch_diff_cost(&comb1, &comb2, &aln.inf_weights);
            if s2 < best_score {
                best_score = s2;
                best_move = Some((u, v, b, d));
            }
        }

        if let Some((u, v, u_child, v_child)) = best_move {
            tree.set_neighbor(u, u_child, v_child);
            tree.set_neighbor(v, v_child, u_child);
            tree.set_neighbor(u_child, u, v);
            tree.set_neighbor(v_child, v, u);
            current_score = cache.compute(tree, &aln.inf_states, &aln.inf_weights);
        } else {
            break;
        }
    }

    current_score
}

pub(super) fn spr_search(
    tree: &mut UnrootedTree,
    aln: &CompressedAlignment,
    compute: &dyn ComputeBackend,
) -> Result<usize> {
    let mut cache = FitchCache::new(aln.ntax, aln.n_inf);
    let mut current_score = cache.compute(tree, &aln.inf_states, &aln.inf_weights);
    let mut edges = Vec::with_capacity(2 * aln.ntax);
    let use_gpu = aln.n_inf > 0 && compute.offloads_parsimony();

    loop {
        let mut best_move: Option<(usize, usize, usize, usize)> = None;
        let mut best_score = current_score;

        let n_int = tree.active_internals;
        for idx in 0..n_int {
            let p = tree.n_taxa + idx;
            let p_nbrs = tree.internal_nbrs[idx];
            for slot in 0..3 {
                let sub = p_nbrs[slot];
                let a = p_nbrs[(slot + 1) % 3];
                let b = p_nbrs[(slot + 2) % 3];
                if tree.is_leaf(a) && tree.is_leaf(b) {
                    continue;
                }

                let sub_dir = cache.dir_index(sub, tree.neighbor_slot(sub, p));
                let sub_cost = cache.costs[sub_dir];
                let sub_states = cache.state_slice(sub_dir).to_vec();

                // Prune `sub` and suppress degree-2 node `p` by linking `(a, b)`.
                let mut pruned = tree.clone();
                pruned.set_neighbor(a, p, b);
                pruned.set_neighbor(b, p, a);
                // Root the remaining component at an internal node on the `(a, b)` side.
                let pruned_root = if !pruned.is_leaf(a) { a } else { b };
                let (pruned_score, pruned_cache) = compute_subcomponent_cache(
                    &pruned,
                    pruned_root,
                    &aln.inf_states,
                    &aln.inf_weights,
                );

                collect_reachable_edges(&pruned, pruned_root, &mut edges);
                let candidates: Vec<(usize, usize)> = edges
                    .iter()
                    .copied()
                    .filter(|&(x, y)| !((x == a && y == b) || (x == b && y == a)))
                    .collect();
                if candidates.is_empty() {
                    continue;
                }

                let mut handled = false;
                if use_gpu {
                    let edge_dirs: Vec<(usize, usize)> = candidates
                        .iter()
                        .map(|&(x, y)| {
                            let dx = pruned_cache.dir_index(x, pruned.neighbor_slot(x, y));
                            let dy = pruned_cache.dir_index(y, pruned.neighbor_slot(y, x));
                            (dx, dy)
                        })
                        .collect();
                    if let Some(extras) = compute.fitch_batch_insert_extra(
                        &pruned_cache.states,
                        aln.n_inf,
                        &edge_dirs,
                        &sub_states,
                        &aln.inf_weights,
                    )? {
                        for (&(x, y), extra) in candidates.iter().zip(extras) {
                            let total = pruned_score + sub_cost + extra;
                            if total < best_score {
                                best_score = total;
                                best_move = Some((p, sub, x, y));
                            }
                        }
                        handled = true;
                    }
                }
                if !handled {
                    for &(x, y) in &candidates {
                        let extra = pruned_cache.eval_insert_extra(
                            &pruned,
                            x,
                            y,
                            &sub_states,
                            &aln.inf_weights,
                        );
                        let total = pruned_score + sub_cost + extra;
                        if total < best_score {
                            best_score = total;
                            best_move = Some((p, sub, x, y));
                        }
                    }
                }
            }
        }

        if let Some((p, sub, x, y)) = best_move {
            let p_nbrs = tree.internal_nbrs[p - tree.n_taxa];
            let [a, b] = other_two(p_nbrs, sub);
            // Detach p from a, b
            tree.set_neighbor(a, p, b);
            tree.set_neighbor(b, p, a);
            // Re-insert p on (x, y)
            tree.set_neighbor(x, y, p);
            tree.set_neighbor(y, x, p);
            tree.internal_nbrs[p - tree.n_taxa] = [x, y, sub];
            current_score = cache.compute(tree, &aln.inf_states, &aln.inf_weights);
        } else {
            break;
        }
    }

    Ok(current_score)
}

pub(super) fn tbr_search(
    tree: &mut UnrootedTree,
    aln: &CompressedAlignment,
    compute: &dyn ComputeBackend,
) -> Result<usize> {
    let mut cache = FitchCache::new(aln.ntax, aln.n_inf);
    let mut current_score = cache.compute(tree, &aln.inf_states, &aln.inf_weights);
    if aln.ntax <= 4 {
        return Ok(current_score);
    }

    let mut edges = Vec::with_capacity(2 * aln.ntax);
    let mut comp1_edges = Vec::with_capacity(2 * aln.ntax);
    let mut comp2_edges = Vec::with_capacity(2 * aln.ntax);
    let use_gpu = aln.n_inf > 0 && compute.offloads_parsimony();

    loop {
        tree.collect_edges(&mut edges);
        let mut best_move: Option<(usize, usize, usize, usize, usize, usize)> = None;
        let mut best_score = current_score;

        for &(u, v) in &edges {
            if tree.is_leaf(u) || tree.is_leaf(v) {
                continue;
            }
            let [a, b] = other_two(tree.internal_nbrs[u - tree.n_taxa], v);
            let [c, d] = other_two(tree.internal_nbrs[v - tree.n_taxa], u);

            let mut split_tree = tree.clone();
            split_tree.set_neighbor(a, u, b);
            split_tree.set_neighbor(b, u, a);
            split_tree.set_neighbor(c, v, d);
            split_tree.set_neighbor(d, v, c);

            let (s1, e1_roots) = component_edge_roots(
                &split_tree,
                a,
                b,
                &aln.inf_states,
                &aln.inf_weights,
                &mut comp1_edges,
            );
            let (s2, e2_roots) = component_edge_roots(
                &split_tree,
                c,
                d,
                &aln.inf_states,
                &aln.inf_weights,
                &mut comp2_edges,
            );

            let skip_pair = comp1_edges
                .iter()
                .position(|&(x1, y1)| (x1 == a && y1 == b) || (x1 == b && y1 == a))
                .and_then(|i1| {
                    comp2_edges
                        .iter()
                        .position(|&(x2, y2)| (x2 == c && y2 == d) || (x2 == d && y2 == c))
                        .map(|i2| (i1, i2))
                });

            if use_gpu
                && let Some((i1, i2, bridge_cost)) = compute.fitch_tbr_best_bridge(
                    &e1_roots,
                    comp1_edges.len(),
                    &e2_roots,
                    comp2_edges.len(),
                    &aln.inf_weights,
                    skip_pair,
                )?
            {
                let total = s1 + s2 + bridge_cost;
                if total < best_score {
                    let (x1, y1) = comp1_edges[i1];
                    let (x2, y2) = comp2_edges[i2];
                    best_score = total;
                    best_move = Some((u, v, x1, y1, x2, y2));
                }
                continue;
            }

            for (i1, &(x1, y1)) in comp1_edges.iter().enumerate() {
                let r1 = &e1_roots[i1 * aln.n_inf..(i1 + 1) * aln.n_inf];
                for (i2, &(x2, y2)) in comp2_edges.iter().enumerate() {
                    if skip_pair == Some((i1, i2)) {
                        continue;
                    }
                    let r2 = &e2_roots[i2 * aln.n_inf..(i2 + 1) * aln.n_inf];
                    let bridge_cost = fitch_diff_cost(r1, r2, &aln.inf_weights);
                    let total = s1 + s2 + bridge_cost;
                    if total < best_score {
                        best_score = total;
                        best_move = Some((u, v, x1, y1, x2, y2));
                    }
                }
            }
        }

        if let Some((u, v, x1, y1, x2, y2)) = best_move {
            let [a, b] = other_two(tree.internal_nbrs[u - tree.n_taxa], v);
            let [c, d] = other_two(tree.internal_nbrs[v - tree.n_taxa], u);

            // Suppress old u and v
            tree.set_neighbor(a, u, b);
            tree.set_neighbor(b, u, a);
            tree.set_neighbor(c, v, d);
            tree.set_neighbor(d, v, c);

            // Reattach u on (x1, y1) and v on (x2, y2) with edge (u, v)
            tree.set_neighbor(x1, y1, u);
            tree.set_neighbor(y1, x1, u);
            tree.internal_nbrs[u - tree.n_taxa] = [x1, y1, v];

            tree.set_neighbor(x2, y2, v);
            tree.set_neighbor(y2, x2, v);
            tree.internal_nbrs[v - tree.n_taxa] = [x2, y2, u];

            current_score = cache.compute(tree, &aln.inf_states, &aln.inf_weights);
        } else {
            break;
        }
    }

    Ok(current_score)
}

/// Compute component score and combined Fitch root states for every edge in a bisected component.
pub(super) fn component_edge_roots(
    tree: &UnrootedTree,
    seed_a: usize,
    seed_b: usize,
    pat_states: &[u32],
    pat_weights: &[u32],
    comp_edges: &mut Vec<(usize, usize)>,
) -> (usize, Vec<u32>) {
    let n_pat = pat_weights.len();
    if tree.is_leaf(seed_a) && tree.is_leaf(seed_b) {
        comp_edges.clear();
        comp_edges.push((seed_a, seed_b));
        let mut root_state = vec![0u32; n_pat];
        let sa = &pat_states[seed_a * n_pat..(seed_a + 1) * n_pat];
        let sb = &pat_states[seed_b * n_pat..(seed_b + 1) * n_pat];
        let score = fitch_pair_cost(sa, sb, pat_weights, &mut root_state);
        return (score, root_state);
    }

    let root = if !tree.is_leaf(seed_a) {
        seed_a
    } else {
        seed_b
    };
    let (score, cache) = compute_subcomponent_cache(tree, root, pat_states, pat_weights);
    collect_reachable_edges(tree, root, comp_edges);
    let mut roots = vec![0u32; comp_edges.len() * n_pat];
    for (ei, &(x, y)) in comp_edges.iter().enumerate() {
        let dx = cache.dir_index(x, tree.neighbor_slot(x, y));
        let dy = cache.dir_index(y, tree.neighbor_slot(y, x));
        let sx = cache.state_slice(dx);
        let sy = cache.state_slice(dy);
        let dst = &mut roots[ei * n_pat..(ei + 1) * n_pat];
        for p in 0..n_pat {
            let inter = sx[p] & sy[p];
            dst[p] = if inter != 0 { inter } else { sx[p] | sy[p] };
        }
    }
    (score, roots)
}

pub(super) fn collect_reachable_edges(
    tree: &UnrootedTree,
    start: usize,
    out: &mut Vec<(usize, usize)>,
) {
    out.clear();
    let mut stack = vec![(start, usize::MAX)];
    while let Some((u, parent)) = stack.pop() {
        for &v in tree.neighbors(u) {
            if v != parent {
                out.push((u, v));
                stack.push((v, u));
            }
        }
    }
}

pub(super) fn compute_subcomponent_cache(
    tree: &UnrootedTree,
    root: usize,
    pat_states: &[u32],
    pat_weights: &[u32],
) -> (usize, FitchCache) {
    let n_pat = pat_weights.len();
    let mut cache = FitchCache::new(tree.n_taxa, n_pat);
    cache.order.clear();
    let mut stack = vec![(root, usize::MAX)];
    while let Some((u, parent)) = stack.pop() {
        cache.order.push((u, parent));
        for &v in tree.neighbors(u) {
            if v != parent {
                stack.push((v, u));
            }
        }
    }

    for idx in (1..cache.order.len()).rev() {
        let (u, parent) = cache.order[idx];
        let p_slot = tree.neighbor_slot(u, parent);
        let out_dir = cache.dir_index(u, p_slot);
        if tree.is_leaf(u) {
            let src_start = u * n_pat;
            let dst_start = out_dir * n_pat;
            cache.states[dst_start..dst_start + n_pat]
                .copy_from_slice(&pat_states[src_start..src_start + n_pat]);
            cache.costs[out_dir] = 0;
        } else {
            let nbrs = tree.internal_nbrs[u - tree.n_taxa];
            let c1 = nbrs[(p_slot + 1) % 3];
            let c2 = nbrs[(p_slot + 2) % 3];
            let d1 = cache.dir_index(c1, tree.neighbor_slot(c1, u));
            let d2 = cache.dir_index(c2, tree.neighbor_slot(c2, u));
            cache.costs[out_dir] = combine_dir_pair(
                &mut cache.states,
                out_dir,
                d1,
                d2,
                cache.costs[d1],
                cache.costs[d2],
                n_pat,
                pat_weights,
            );
        }
    }

    for idx in 0..cache.order.len() {
        let (u, _) = cache.order[idx];
        if tree.is_leaf(u) {
            continue;
        }
        let nbrs = tree.internal_nbrs[u - tree.n_taxa];
        for slot in 0..3 {
            let child = nbrs[slot];
            if idx > 0 && child == cache.order[idx].1 {
                continue;
            }
            let o1 = nbrs[(slot + 1) % 3];
            let o2 = nbrs[(slot + 2) % 3];
            let d1 = cache.dir_index(o1, tree.neighbor_slot(o1, u));
            let d2 = cache.dir_index(o2, tree.neighbor_slot(o2, u));
            let out_dir = cache.dir_index(u, slot);
            cache.costs[out_dir] = combine_dir_pair(
                &mut cache.states,
                out_dir,
                d1,
                d2,
                cache.costs[d1],
                cache.costs[d2],
                n_pat,
                pat_weights,
            );
        }
    }

    let first_child = tree.internal_nbrs[root - tree.n_taxa][0];
    let d_root = cache.dir_index(root, 0);
    let d_child = cache.dir_index(first_child, tree.neighbor_slot(first_child, root));
    let score = cache.edge_total_score(d_root, d_child, pat_weights);
    (score, cache)
}

#[inline]
pub(super) fn other_two(nbrs: [usize; 3], excluded: usize) -> [usize; 2] {
    if nbrs[0] == excluded {
        [nbrs[1], nbrs[2]]
    } else if nbrs[1] == excluded {
        [nbrs[0], nbrs[2]]
    } else {
        debug_assert_eq!(nbrs[2], excluded);
        [nbrs[0], nbrs[1]]
    }
}
