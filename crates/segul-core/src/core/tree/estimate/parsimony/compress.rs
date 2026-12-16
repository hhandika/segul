//! Alignment sites as weighted state masks, with repeated patterns merged.

use ahash::AHashMap;
use anyhow::{Result, bail};

use super::GapMode;
use crate::helper::types::{DataType, SeqMatrix};
#[cfg(test)]
use crate::parser::tree::{NodeId, Tree};

pub(super) const DNA_MASK_TABLE: [u32; 256] = build_dna_masks(false);

pub(super) const DNA_MASK_TABLE_FIFTH: [u32; 256] = build_dna_masks(true);

pub(super) const AA_MASK_TABLE: [u32; 256] = build_aa_masks(false);

pub(super) const AA_MASK_TABLE_FIFTH: [u32; 256] = build_aa_masks(true);

pub(super) const fn build_dna_masks(fifth_gap: bool) -> [u32; 256] {
    const A: u32 = 1 << 0;
    const C: u32 = 1 << 1;
    const G: u32 = 1 << 2;
    const T: u32 = 1 << 3;
    const GAP: u32 = 1 << 4;
    const ALL_4: u32 = A | C | G | T;
    let gap_mask = if fifth_gap { GAP } else { ALL_4 };
    let missing_mask = if fifth_gap { ALL_4 | GAP } else { ALL_4 };

    let mut table = [missing_mask; 256];
    let pairs = [
        (b'A', A),
        (b'C', C),
        (b'G', G),
        (b'T', T),
        (b'U', T),
        (b'R', A | G),
        (b'Y', C | T),
        (b'S', G | C),
        (b'W', A | T),
        (b'K', G | T),
        (b'M', A | C),
        (b'B', C | G | T),
        (b'D', A | G | T),
        (b'H', A | C | T),
        (b'V', A | C | G),
        (b'N', ALL_4),
        (b'-', gap_mask),
        (b'?', missing_mask),
        (b'.', missing_mask),
    ];
    let mut i = 0;
    while i < pairs.len() {
        let (ch, mask) = pairs[i];
        table[ch as usize] = mask;
        if ch.is_ascii_alphabetic() {
            table[ch.to_ascii_lowercase() as usize] = mask;
        }
        i += 1;
    }
    table
}

pub(super) const fn build_aa_masks(fifth_gap: bool) -> [u32; 256] {
    const RESIDUES: &[u8; 20] = b"ARNDCQEGHILKMFPSTWYV";
    const ALL_20: u32 = (1u32 << 20) - 1;
    const GAP: u32 = 1 << 20;
    let gap_mask = if fifth_gap { GAP } else { ALL_20 };
    let missing_mask = if fifth_gap { ALL_20 | GAP } else { ALL_20 };

    let mut table = [missing_mask; 256];
    let mut i = 0;
    while i < RESIDUES.len() {
        let ch = RESIDUES[i];
        let mask = 1u32 << i;
        table[ch as usize] = mask;
        table[ch.to_ascii_lowercase() as usize] = mask;
        i += 1;
    }
    // B = D(3) | N(2), Z = E(6) | Q(5), J = I(8) | L(9)
    let ambig = [
        (b'B', (1u32 << 3) | (1u32 << 2)),
        (b'Z', (1u32 << 6) | (1u32 << 5)),
        (b'J', (1u32 << 8) | (1u32 << 9)),
        (b'X', ALL_20),
        (b'-', gap_mask),
        (b'?', missing_mask),
        (b'.', missing_mask),
        (b'*', missing_mask),
        (b'~', missing_mask),
    ];
    let mut j = 0;
    while j < ambig.len() {
        let (ch, mask) = ambig[j];
        table[ch as usize] = mask;
        if ch.is_ascii_alphabetic() {
            table[ch.to_ascii_lowercase() as usize] = mask;
        }
        j += 1;
    }
    table
}

/// Site-pattern compressed alignment with bitmask states for Fitch parsimony.
#[derive(Debug, Clone)]
pub(crate) struct CompressedAlignment {
    pub(crate) taxa: Vec<String>,
    pub(crate) ntax: usize,
    pub(crate) nchar: usize,
    /// Deduplicated patterns across the full alignment (`taxon * n_all + p`).
    pub(crate) n_all: usize,
    pub(crate) all_weights: Vec<u32>,
    pub(crate) all_states: Vec<u32>,
    /// Mapping from original site column `0..nchar` to pattern index `0..n_all`.
    pub(crate) col_to_pattern: Vec<usize>,
    /// Subset of patterns needed for topology scoring (parsimony-informative or ambiguous variable).
    pub(crate) n_inf: usize,
    pub(crate) inf_weights: Vec<u32>,
    pub(crate) inf_states: Vec<u32>,
    /// Exact constant + unambiguous-singleton step offset independent of topology.
    pub(crate) const_score: usize,
    /// Minimum possible steps (`m`) summed over all sites for CI/RI.
    pub(crate) min_steps: usize,
    /// Maximum possible steps (`g`) summed over all sites for RI.
    pub(crate) max_steps: usize,
}

impl CompressedAlignment {
    /// Compress an aligned [`SeqMatrix`] into weighted bitmask site patterns.
    pub(crate) fn from_seq_matrix(
        matrix: &SeqMatrix,
        datatype: &DataType,
        gap_mode: GapMode,
    ) -> Result<Self> {
        let ntax = matrix.len();
        if ntax < 3 {
            bail!(
                "At least 3 taxa are required for tree estimation (found {})",
                ntax
            );
        }
        if matches!(datatype, DataType::Ignore) {
            bail!("Tree estimation requires DNA or amino acid datatype, not 'ignore'");
        }
        let table = match (datatype, gap_mode) {
            (DataType::Dna, GapMode::Missing) => &DNA_MASK_TABLE,
            (DataType::Dna, GapMode::FifthState) => &DNA_MASK_TABLE_FIFTH,
            (DataType::Aa, GapMode::Missing) => &AA_MASK_TABLE,
            (DataType::Aa, GapMode::FifthState) => &AA_MASK_TABLE_FIFTH,
            (DataType::Ignore, _) => unreachable!(),
        };

        let mut nchar = None;
        for (id, seq) in matrix.iter() {
            if seq.is_empty() {
                bail!("Sequence '{}' is empty", id);
            }
            match nchar {
                None => nchar = Some(seq.len()),
                Some(len) if seq.len() != len => {
                    bail!(
                        "Sequences must be aligned with equal length (expected {}, '{}' has {})",
                        len,
                        id,
                        seq.len()
                    );
                }
                _ => {}
            }
        }
        let nchar = nchar.unwrap_or(0);
        let taxa: Vec<String> = matrix.keys().cloned().collect();
        let rows: Vec<&[u8]> = matrix.values().collect();

        let mut pattern_map: AHashMap<Vec<u32>, usize> = AHashMap::new();
        let mut unique_cols: Vec<Vec<u32>> = Vec::new();
        let mut all_weights: Vec<u32> = Vec::new();
        let mut col_to_pattern = Vec::with_capacity(nchar);
        let mut col_buf = vec![0u32; ntax];

        for site in 0..nchar {
            for (t, row) in rows.iter().enumerate() {
                col_buf[t] = table[row[site] as usize];
            }
            if let Some(&pid) = pattern_map.get(&col_buf) {
                all_weights[pid] += 1;
                col_to_pattern.push(pid);
            } else {
                let pid = unique_cols.len();
                let owned = col_buf.clone();
                pattern_map.insert(owned.clone(), pid);
                unique_cols.push(owned);
                all_weights.push(1);
                col_to_pattern.push(pid);
            }
        }

        let n_all = unique_cols.len();
        let mut all_states = vec![0u32; ntax * n_all];
        for (p, col) in unique_cols.iter().enumerate() {
            for (t, &state) in col.iter().enumerate() {
                all_states[t * n_all + p] = state;
            }
        }

        Ok(Self::build_summary(
            taxa,
            ntax,
            nchar,
            n_all,
            all_weights,
            all_states,
            col_to_pattern,
        ))
    }

    /// Build a resampled alignment using bootstrap weights over `0..n_all`.
    pub(crate) fn with_resampled_weights(&self, all_weights: Vec<u32>) -> Self {
        Self::build_summary(
            self.taxa.clone(),
            self.ntax,
            self.nchar,
            self.n_all,
            all_weights,
            self.all_states.clone(),
            self.col_to_pattern.clone(),
        )
    }

    pub(super) fn build_summary(
        taxa: Vec<String>,
        ntax: usize,
        nchar: usize,
        n_all: usize,
        all_weights: Vec<u32>,
        all_states: Vec<u32>,
        col_to_pattern: Vec<usize>,
    ) -> Self {
        let mut const_score = 0usize;
        let mut min_steps = 0usize;
        let mut max_steps = 0usize;
        let mut inf_indices = Vec::new();

        for (p, &w) in all_weights.iter().enumerate() {
            if w == 0 {
                continue;
            }
            let w_usize = w as usize;
            let mut all_unambiguous = true;
            let mut singleton_counts = [0u32; 32];
            let mut any_union = 0u32;
            let mut exact_union = 0u32;
            let mut exact_intersection = u32::MAX;

            for t in 0..ntax {
                let s = all_states[t * n_all + p];
                any_union |= s;
                if s.count_ones() == 1 {
                    let bit = s.trailing_zeros() as usize;
                    singleton_counts[bit] += 1;
                    exact_union |= s;
                    exact_intersection &= s;
                } else {
                    all_unambiguous = false;
                }
            }

            if all_unambiguous {
                let distinct = exact_union.count_ones() as usize;
                let site_min = distinct.saturating_sub(1);
                let max_freq = singleton_counts.iter().copied().max().unwrap_or(0) as usize;
                let site_max = ntax.saturating_sub(max_freq);
                min_steps += site_min * w_usize;
                max_steps += site_max * w_usize;

                let mut multi_states = 0usize;
                for &c in &singleton_counts {
                    if c >= 2 {
                        multi_states += 1;
                    }
                }
                if multi_states <= 1 {
                    const_score += site_min * w_usize;
                } else {
                    inf_indices.push(p);
                }
            } else {
                // Estimate site min/max steps with ambiguity present:
                // minimum steps from unambiguous subset if non-empty (exact lower bound).
                let site_min = if exact_intersection != 0 && exact_union != 0 {
                    // Check if all masks can share a single state
                    let mut common = u32::MAX;
                    for t in 0..ntax {
                        common &= all_states[t * n_all + p];
                    }
                    if common != 0 {
                        0
                    } else {
                        (exact_union.count_ones() as usize).saturating_sub(1).max(1)
                    }
                } else if exact_union != 0 {
                    let mut common = u32::MAX;
                    for t in 0..ntax {
                        common &= all_states[t * n_all + p];
                    }
                    if common != 0 {
                        0
                    } else {
                        (exact_union.count_ones() as usize).saturating_sub(1).max(1)
                    }
                } else {
                    let mut common = u32::MAX;
                    for t in 0..ntax {
                        common &= all_states[t * n_all + p];
                    }
                    usize::from(common == 0)
                };
                // Upper bound for RI: total unambiguous taxa minus max single-state count,
                // or conservative star-tree cost.
                let mut unambig_total = 0usize;
                let mut best_count = 0usize;
                for &c in &singleton_counts {
                    unambig_total += c as usize;
                    best_count = best_count.max(c as usize);
                }
                let _ = any_union;
                let site_max = unambig_total.saturating_sub(best_count);
                min_steps += site_min * w_usize;
                max_steps += site_max.max(site_min) * w_usize;

                // Keep variable ambiguous patterns unless all taxa share at least one state.
                let mut common = u32::MAX;
                for t in 0..ntax {
                    common &= all_states[t * n_all + p];
                }
                if common == 0 {
                    inf_indices.push(p);
                }
            }
        }

        let n_inf = inf_indices.len();
        let mut inf_weights = Vec::with_capacity(n_inf);
        let mut inf_states = vec![0u32; ntax * n_inf];
        for (new_p, &old_p) in inf_indices.iter().enumerate() {
            inf_weights.push(all_weights[old_p]);
            for t in 0..ntax {
                inf_states[t * n_inf + new_p] = all_states[t * n_all + old_p];
            }
        }

        Self {
            taxa,
            ntax,
            nchar,
            n_all,
            all_weights,
            all_states,
            col_to_pattern,
            n_inf,
            inf_weights,
            inf_states,
            const_score,
            min_steps,
            max_steps,
        }
    }

    /// Evaluate exact uncompressed-equivalent Fitch score on a [`Tree`] directly.
    #[cfg(test)]
    pub(crate) fn score_tree_direct(&self, tree: &Tree) -> usize {
        let mut taxon_map = AHashMap::with_capacity(self.ntax);
        for (i, name) in self.taxa.iter().enumerate() {
            taxon_map.insert(name.as_str(), i);
        }
        let n_nodes = tree.len();
        let mut states = vec![0u32; n_nodes * self.n_all];
        let mut total = 0usize;

        for id in tree.postorder() {
            if tree.is_leaf(id) {
                let tid = taxon_map[tree.label(id).expect("Leaf missing label")];
                let dst = &mut states[id.index() * self.n_all..(id.index() + 1) * self.n_all];
                dst.copy_from_slice(&self.all_states[tid * self.n_all..(tid + 1) * self.n_all]);
            } else {
                let children: Vec<NodeId> = tree.children(id).collect();
                for p in 0..self.n_all {
                    let w = self.all_weights[p] as usize;
                    if w == 0 {
                        continue;
                    }
                    let mut cur = states[children[0].index() * self.n_all + p];
                    for &ch in &children[1..] {
                        let cs = states[ch.index() * self.n_all + p];
                        let inter = cur & cs;
                        if inter != 0 {
                            cur = inter;
                        } else {
                            cur |= cs;
                            total += w;
                        }
                    }
                    states[id.index() * self.n_all + p] = cur;
                }
            }
        }
        total
    }
}
