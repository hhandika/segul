//! Unrooted trees and the Fitch scores of their branches.

/// Compact unrooted binary tree over `0..n_taxa` leaves and `n_taxa..2*n_taxa-2` internals.
#[derive(Debug, Clone)]
pub(super) struct UnrootedTree {
    pub(super) n_taxa: usize,
    pub(super) active_internals: usize,
    pub(super) leaf_nbr: Vec<usize>,
    pub(super) internal_nbrs: Vec<[usize; 3]>,
}

impl UnrootedTree {
    pub(super) fn star(n_taxa: usize, t0: usize, t1: usize, t2: usize) -> Self {
        let mut leaf_nbr = vec![usize::MAX; n_taxa];
        let mut internal_nbrs = vec![[usize::MAX; 3]; n_taxa.saturating_sub(2)];
        let root_int = n_taxa;
        leaf_nbr[t0] = root_int;
        leaf_nbr[t1] = root_int;
        leaf_nbr[t2] = root_int;
        internal_nbrs[0] = [t0, t1, t2];
        Self {
            n_taxa,
            active_internals: 1,
            leaf_nbr,
            internal_nbrs,
        }
    }

    #[inline]
    pub(super) fn is_leaf(&self, node: usize) -> bool {
        node < self.n_taxa
    }

    #[inline]
    pub(super) fn neighbors(&self, node: usize) -> &[usize] {
        if node < self.n_taxa {
            std::slice::from_ref(&self.leaf_nbr[node])
        } else {
            &self.internal_nbrs[node - self.n_taxa]
        }
    }

    #[inline]
    pub(super) fn set_neighbor(&mut self, node: usize, old: usize, new: usize) {
        if node < self.n_taxa {
            debug_assert_eq!(self.leaf_nbr[node], old);
            self.leaf_nbr[node] = new;
        } else {
            let slot = &mut self.internal_nbrs[node - self.n_taxa];
            for item in slot.iter_mut() {
                if *item == old {
                    *item = new;
                    return;
                }
            }
            unreachable!("Old neighbor not found in internal node");
        }
    }

    #[inline]
    pub(super) fn neighbor_slot(&self, node: usize, target: usize) -> usize {
        if node < self.n_taxa {
            debug_assert_eq!(self.leaf_nbr[node], target);
            0
        } else {
            let nbrs = &self.internal_nbrs[node - self.n_taxa];
            if nbrs[0] == target {
                0
            } else if nbrs[1] == target {
                1
            } else {
                debug_assert_eq!(nbrs[2], target);
                2
            }
        }
    }

    /// Insert `taxon` onto undirected edge `(u, v)` using next internal slot.
    pub(super) fn insert_on_edge(&mut self, u: usize, v: usize, taxon: usize) -> usize {
        let new_int = self.n_taxa + self.active_internals;
        self.active_internals += 1;
        self.set_neighbor(u, v, new_int);
        self.set_neighbor(v, u, new_int);
        self.internal_nbrs[new_int - self.n_taxa] = [u, v, taxon];
        self.leaf_nbr[taxon] = new_int;
        new_int
    }

    /// Undo the most recent `insert_on_edge` on `(u, v)`.
    pub(super) fn undo_insert(&mut self, u: usize, v: usize, taxon: usize, new_int: usize) {
        self.set_neighbor(u, new_int, v);
        self.set_neighbor(v, new_int, u);
        self.leaf_nbr[taxon] = usize::MAX;
        self.internal_nbrs[new_int - self.n_taxa] = [usize::MAX; 3];
        self.active_internals -= 1;
    }

    /// Collect all current undirected edges `(u, v)` (`u < v`).
    pub(super) fn collect_edges(&self, out: &mut Vec<(usize, usize)>) {
        out.clear();
        for idx in 0..self.active_internals {
            let u = self.n_taxa + idx;
            for &v in &self.internal_nbrs[idx] {
                if u < v || v < self.n_taxa {
                    out.push((u, v));
                }
            }
        }
    }
}

/// Directed edge Fitch state cache for `UnrootedTree`.
///
/// For any node `u` and neighbor slot `s` (0 for leaf, 0..3 for internal),
/// stores the Fitch state vector and accumulated subtree cost looking away
/// from neighbor `s`.
pub(super) struct FitchCache {
    pub(super) n_taxa: usize,
    pub(super) n_pat: usize,
    pub(super) states: Vec<u32>,
    pub(super) costs: Vec<usize>,
    pub(super) order: Vec<(usize, usize)>,
}

impl FitchCache {
    pub(super) fn new(n_taxa: usize, n_pat: usize) -> Self {
        let dir_count = n_taxa + n_taxa.saturating_sub(2) * 3;
        Self {
            n_taxa,
            n_pat,
            states: vec![0u32; dir_count * n_pat],
            costs: vec![0usize; dir_count],
            order: Vec::with_capacity(2 * n_taxa),
        }
    }

    #[inline]
    pub(super) fn dir_index(&self, node: usize, slot: usize) -> usize {
        if node < self.n_taxa {
            node
        } else {
            self.n_taxa + (node - self.n_taxa) * 3 + slot
        }
    }

    #[inline]
    pub(super) fn state_slice(&self, dir_idx: usize) -> &[u32] {
        let start = dir_idx * self.n_pat;
        &self.states[start..start + self.n_pat]
    }

    /// Populate all directed edge states for `tree` using pattern states & weights,
    /// returning the tree's informative-pattern score (excluding `const_score`).
    pub(super) fn compute(
        &mut self,
        tree: &UnrootedTree,
        pat_states: &[u32],
        pat_weights: &[u32],
    ) -> usize {
        let n_pat = self.n_pat;
        let root = tree.n_taxa;
        self.order.clear();
        let mut stack = vec![(root, usize::MAX)];
        while let Some((u, parent)) = stack.pop() {
            self.order.push((u, parent));
            for &v in tree.neighbors(u) {
                if v != parent {
                    stack.push((v, u));
                }
            }
        }

        // Postorder pass: compute `node -> parent` for every non-root node.
        for idx in (1..self.order.len()).rev() {
            let (u, parent) = self.order[idx];
            let p_slot = tree.neighbor_slot(u, parent);
            let out_dir = self.dir_index(u, p_slot);

            if tree.is_leaf(u) {
                let src_start = u * n_pat;
                let dst_start = out_dir * n_pat;
                self.states[dst_start..dst_start + n_pat]
                    .copy_from_slice(&pat_states[src_start..src_start + n_pat]);
                self.costs[out_dir] = 0;
            } else {
                let nbrs = tree.internal_nbrs[u - tree.n_taxa];
                let c1 = nbrs[(p_slot + 1) % 3];
                let c2 = nbrs[(p_slot + 2) % 3];
                let d1 = self.dir_index(c1, tree.neighbor_slot(c1, u));
                let d2 = self.dir_index(c2, tree.neighbor_slot(c2, u));
                self.costs[out_dir] = combine_dir_pair(
                    &mut self.states,
                    out_dir,
                    d1,
                    d2,
                    self.costs[d1],
                    self.costs[d2],
                    n_pat,
                    pat_weights,
                );
            }
        }

        // Preorder pass: compute `u -> child` for every node including root.
        for idx in 0..self.order.len() {
            let (u, _) = self.order[idx];
            if tree.is_leaf(u) {
                continue;
            }
            let nbrs = tree.internal_nbrs[u - tree.n_taxa];
            for slot in 0..3 {
                let child = nbrs[slot];
                if idx > 0 && child == self.order[idx].1 {
                    continue;
                }
                let o1 = nbrs[(slot + 1) % 3];
                let o2 = nbrs[(slot + 2) % 3];
                let d1 = self.dir_index(o1, tree.neighbor_slot(o1, u));
                let d2 = self.dir_index(o2, tree.neighbor_slot(o2, u));
                let out_dir = self.dir_index(u, slot);
                self.costs[out_dir] = combine_dir_pair(
                    &mut self.states,
                    out_dir,
                    d1,
                    d2,
                    self.costs[d1],
                    self.costs[d2],
                    n_pat,
                    pat_weights,
                );
            }
        }

        let first_child = tree.internal_nbrs[0][0];
        let d_root = self.dir_index(root, 0);
        let d_child = self.dir_index(first_child, tree.neighbor_slot(first_child, root));
        self.edge_total_score(d_root, d_child, pat_weights)
    }

    #[inline]
    pub(super) fn edge_total_score(&self, d_u: usize, d_v: usize, pat_weights: &[u32]) -> usize {
        let su = self.state_slice(d_u);
        let sv = self.state_slice(d_v);
        let mut diff = 0usize;
        for p in 0..self.n_pat {
            if (su[p] & sv[p]) == 0 {
                diff += pat_weights[p] as usize;
            }
        }
        self.costs[d_u] + self.costs[d_v] + diff
    }

    /// Evaluate the extra steps incurred when inserting `leaf` on edge `(u, v)`.
    #[inline]
    pub(super) fn eval_insert_extra(
        &self,
        tree: &UnrootedTree,
        u: usize,
        v: usize,
        leaf_states: &[u32],
        pat_weights: &[u32],
    ) -> usize {
        let du = self.dir_index(u, tree.neighbor_slot(u, v));
        let dv = self.dir_index(v, tree.neighbor_slot(v, u));
        let su = self.state_slice(du);
        let sv = self.state_slice(dv);
        let mut extra = 0usize;
        for p in 0..self.n_pat {
            let inter = su[p] & sv[p];
            let comb = if inter != 0 { inter } else { su[p] | sv[p] };
            if (comb & leaf_states[p]) == 0 {
                extra += pat_weights[p] as usize;
            }
        }
        extra
    }
}

#[allow(clippy::too_many_arguments)]
#[inline]
pub(super) fn combine_dir_pair(
    states: &mut [u32],
    out_dir: usize,
    d1: usize,
    d2: usize,
    cost1: usize,
    cost2: usize,
    n_pat: usize,
    pat_weights: &[u32],
) -> usize {
    let mut cost = cost1 + cost2;
    let o_base = out_dir * n_pat;
    let s1_base = d1 * n_pat;
    let s2_base = d2 * n_pat;
    for p in 0..n_pat {
        let a = states[s1_base + p];
        let b = states[s2_base + p];
        let inter = a & b;
        if inter != 0 {
            states[o_base + p] = inter;
        } else {
            states[o_base + p] = a | b;
            cost += pat_weights[p] as usize;
        }
    }
    cost
}

#[inline]
pub(super) fn fitch_pair_cost(
    s1: &[u32],
    s2: &[u32],
    pat_weights: &[u32],
    out_comb: &mut [u32],
) -> usize {
    let mut cost = 0usize;
    for p in 0..pat_weights.len() {
        let a = s1[p];
        let b = s2[p];
        let inter = a & b;
        if inter != 0 {
            out_comb[p] = inter;
        } else {
            out_comb[p] = a | b;
            cost += pat_weights[p] as usize;
        }
    }
    cost
}

#[inline]
pub(super) fn fitch_diff_cost(s1: &[u32], s2: &[u32], pat_weights: &[u32]) -> usize {
    let mut cost = 0usize;
    for p in 0..pat_weights.len() {
        if (s1[p] & s2[p]) == 0 {
            cost += pat_weights[p] as usize;
        }
    }
    cost
}
