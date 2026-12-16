//! Rooted trees with parsimony branch lengths from search results.

use ahash::AHashMap;

use super::ParsimonyBranchLengths;
use super::compress::CompressedAlignment;
use super::topology::UnrootedTree;
use crate::parser::tree::{NodeId, Rootedness, Tree};

/// Convert `UnrootedTree` into `Tree`, optionally computing ACCTRAN/DELTRAN edge lengths.
pub(super) fn unrooted_to_tree(
    unrooted: &UnrootedTree,
    aln: &CompressedAlignment,
    bl_mode: ParsimonyBranchLengths,
) -> Tree {
    let n = unrooted.n_taxa;
    let total_nodes = 2 * n - 2;
    let label_cap = aln.taxa.iter().map(String::len).sum::<usize>();
    let mut tree = Tree::with_capacity(total_nodes, label_cap);

    let mut mapped_nodes: Vec<Option<NodeId>> = vec![None; total_nodes];

    let root_u = n;
    let root_id = tree.add_node();
    tree.set_root(root_id);
    mapped_nodes[root_u] = Some(root_id);

    let edge_lengths = match bl_mode {
        ParsimonyBranchLengths::None => None,
        ParsimonyBranchLengths::Acctran | ParsimonyBranchLengths::Deltran => {
            Some(compute_mpr_edge_lengths(unrooted, aln, bl_mode))
        }
    };

    // Build rooted LCRS tree from `root_u`.
    let mut stack = vec![(root_u, usize::MAX)];
    while let Some((u, parent)) = stack.pop() {
        let parent_id = mapped_nodes[u].expect("Mapped parent node");
        let mut prev_child: Option<NodeId> = None;
        for &v in unrooted.neighbors(u) {
            if v == parent {
                continue;
            }
            let child_id = tree.add_node();
            mapped_nodes[v] = Some(child_id);
            if unrooted.is_leaf(v) {
                tree.set_label(child_id, &aln.taxa[v], false);
            }
            if let Some(ref lens) = edge_lengths {
                let len = lens.get(&(u.min(v), u.max(v))).copied().unwrap_or(0.0);
                tree.set_branch_length(child_id, len);
            }
            tree.attach_child(parent_id, child_id, prev_child);
            prev_child = Some(child_id);
            if !unrooted.is_leaf(v) {
                stack.push((v, u));
            }
        }
    }

    tree.metadata.rootedness = Rootedness::Unrooted;
    tree
}

/// Swofford & Maddison (1987) MPR two-pass ACCTRAN / DELTRAN branch length calculation.
pub(super) fn compute_mpr_edge_lengths(
    unrooted: &UnrootedTree,
    aln: &CompressedAlignment,
    mode: ParsimonyBranchLengths,
) -> AHashMap<(usize, usize), f64> {
    let n_nodes = 2 * unrooted.n_taxa - 2;
    let n_pat = aln.n_all;

    // Pick an arbitrary edge `(r_a, r_b)` and temporarily root at virtual node `r_a` -> `r_b`
    // using FitchCache's already-defined directed semantics on a virtual binary root!
    let r_a = unrooted.n_taxa;
    let r_b = unrooted.internal_nbrs[0][0];

    // Collect children in rooted view where virtual root has children `(r_a, r_b)`.
    let mut parent_of = vec![usize::MAX; n_nodes];
    let mut children_of = vec![Vec::<usize>::new(); n_nodes];
    let mut postorder = Vec::with_capacity(n_nodes);

    let mut stack = vec![(r_a, r_b, false), (r_b, r_a, false)];
    parent_of[r_a] = usize::MAX;
    parent_of[r_b] = usize::MAX;

    while let Some((u, avoid, visited)) = stack.pop() {
        if visited {
            postorder.push(u);
            continue;
        }
        stack.push((u, avoid, true));
        for &v in unrooted.neighbors(u) {
            if v != avoid {
                parent_of[v] = u;
                children_of[u].push(v);
                stack.push((v, u, false));
            }
        }
    }

    // 1. Downpass sets D[u][p]
    let mut down = vec![0u32; n_nodes * n_pat];
    for &u in &postorder {
        if unrooted.is_leaf(u) {
            let src = &aln.all_states[u * n_pat..(u + 1) * n_pat];
            down[u * n_pat..(u + 1) * n_pat].copy_from_slice(src);
        } else {
            let c1 = children_of[u][0];
            let c2 = children_of[u][1];
            for p in 0..n_pat {
                let s1 = down[c1 * n_pat + p];
                let s2 = down[c2 * n_pat + p];
                let inter = s1 & s2;
                down[u * n_pat + p] = if inter != 0 { inter } else { s1 | s2 };
            }
        }
    }

    // Virtual root downpass set
    let mut vroot_down = vec![0u32; n_pat];
    for p in 0..n_pat {
        let sa = down[r_a * n_pat + p];
        let sb = down[r_b * n_pat + p];
        let inter = sa & sb;
        vroot_down[p] = if inter != 0 { inter } else { sa | sb };
    }

    // 2. Uppass & final MPR sets F[u][p] (only needed for DELTRAN, cheap to always compute)
    let mut up = vec![0u32; n_nodes * n_pat];
    let mut final_mpr = vec![0u32; n_nodes * n_pat];

    // Seed r_a (outgroup side is r_b) and r_b (outgroup side is r_a)
    up[r_a * n_pat..(r_a + 1) * n_pat].copy_from_slice(&down[r_b * n_pat..(r_b + 1) * n_pat]);
    up[r_b * n_pat..(r_b + 1) * n_pat].copy_from_slice(&down[r_a * n_pat..(r_a + 1) * n_pat]);

    for &u in postorder.iter().rev() {
        if unrooted.is_leaf(u) {
            for p in 0..n_pat {
                let d_u = down[u * n_pat + p];
                let u_up = up[u * n_pat + p];
                let inter = d_u & u_up;
                final_mpr[u * n_pat + p] = if inter != 0 { inter } else { d_u };
            }
        } else {
            let c1 = children_of[u][0];
            let c2 = children_of[u][1];
            for p in 0..n_pat {
                let u_up = up[u * n_pat + p];
                let d1 = down[c1 * n_pat + p];
                let d2 = down[c2 * n_pat + p];

                // Swofford & Maddison (1987) MPR final set from 3 neighbors (d1, d2, u_up)
                let maj = (d1 & d2) | (d1 & u_up) | (d2 & u_up);
                final_mpr[u * n_pat + p] = if maj != 0 { maj } else { d1 | d2 | u_up };

                let inter1 = u_up & d2;
                up[c1 * n_pat + p] = if inter1 != 0 { inter1 } else { u_up | d2 };
                let inter2 = u_up & d1;
                up[c2 * n_pat + p] = if inter2 != 0 { inter2 } else { u_up | d1 };
            }
        }
    }

    // 3. Top-down single-state assignment
    let candidate_sets = match mode {
        ParsimonyBranchLengths::Acctran => &down,
        ParsimonyBranchLengths::Deltran => &final_mpr,
        ParsimonyBranchLengths::None => unreachable!(),
    };

    let mut assigned = vec![0u32; n_nodes * n_pat];
    let mut root_state = vec![0u32; n_pat];
    for p in 0..n_pat {
        let mask = vroot_down[p];
        root_state[p] = 1u32 << mask.trailing_zeros();
    }

    let mut bridge_changes = 0usize;
    for p in 0..n_pat {
        let w = aln.all_weights[p] as usize;
        let r_s = root_state[p];
        let cand_a = candidate_sets[r_a * n_pat + p];
        let s_a = if (cand_a & r_s) != 0 {
            r_s
        } else {
            1u32 << cand_a.trailing_zeros()
        };
        assigned[r_a * n_pat + p] = s_a;

        let cand_b = candidate_sets[r_b * n_pat + p];
        let s_b = if (cand_b & r_s) != 0 {
            r_s
        } else {
            1u32 << cand_b.trailing_zeros()
        };
        assigned[r_b * n_pat + p] = s_b;

        if s_a != s_b {
            bridge_changes += w;
        }
    }

    let mut edge_changes: AHashMap<(usize, usize), usize> = AHashMap::new();
    edge_changes.insert((r_a.min(r_b), r_a.max(r_b)), bridge_changes);

    for &u in postorder.iter().rev() {
        if u == r_a || u == r_b {
            continue;
        }
        let parent = parent_of[u];
        let mut changes = 0usize;
        for p in 0..n_pat {
            let ps = assigned[parent * n_pat + p];
            let cand = candidate_sets[u * n_pat + p];
            let s = if (cand & ps) != 0 {
                ps
            } else {
                1u32 << cand.trailing_zeros()
            };
            assigned[u * n_pat + p] = s;
            if s != ps {
                changes += aln.all_weights[p] as usize;
            }
        }
        edge_changes.insert((u.min(parent), u.max(parent)), changes);
    }

    let denom = aln.nchar.max(1) as f64;
    edge_changes
        .into_iter()
        .map(|(k, count)| (k, count as f64 / denom))
        .collect()
}
