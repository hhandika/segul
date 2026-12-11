//! Bipartitions of trees as bitsets over a taxon index.
//!
//! A split is stored as `ceil(n_taxa / 64)` words, normalized so taxon 0 is
//! never set. Two trees share a split when their normalized bits are equal.

use ahash::AHashMap;

use crate::parser::tree::{NodeId, Tree};

/// Extract canonical non-trivial bipartitions for every non-root internal node of `tree`.
pub(crate) fn extract_bipartitions(
    tree: &Tree,
    taxon_index: &AHashMap<&str, usize>,
) -> Vec<(NodeId, Vec<u64>)> {
    let n_taxa = taxon_index.len();
    let words = n_taxa.div_ceil(64);
    let mut node_bits = vec![0u64; tree.len() * words];
    let mut splits = Vec::new();

    for id in tree.postorder() {
        let base = id.index() * words;
        if tree.is_leaf(id) {
            if let Some(lbl) = tree.label(id)
                && let Some(&tid) = taxon_index.get(lbl)
            {
                node_bits[base + (tid / 64)] |= 1u64 << (tid % 64);
            }
        } else {
            for child in tree.children(id) {
                let c_base = child.index() * words;
                for w in 0..words {
                    node_bits[base + w] |= node_bits[c_base + w];
                }
            }
            if !tree.is_root(id) {
                let mut split = node_bits[base..base + words].to_vec();
                normalize_split(&mut split, n_taxa);
                if is_nontrivial(&split, n_taxa) {
                    splits.push((id, split));
                }
            }
        }
    }

    splits
}

/// Flips `bits` to the side without taxon 0.
pub(crate) fn normalize_split(bits: &mut [u64], n_taxa: usize) {
    if bits.first().is_some_and(|w| w & 1 != 0) {
        for (i, word) in bits.iter_mut().enumerate() {
            *word = !*word & word_mask(i, n_taxa);
        }
    }
}

/// Whether both sides of the split hold at least two taxa.
pub(crate) fn is_nontrivial(bits: &[u64], n_taxa: usize) -> bool {
    let count = popcount(bits);
    count >= 2 && count <= n_taxa.saturating_sub(2)
}

/// Whether two normalized splits can sit on the same tree: one side of `a`
/// and one side of `b` share no taxa.
pub(crate) fn are_compatible(a: &[u64], b: &[u64], n_taxa: usize) -> bool {
    let (mut disjoint, mut a_in_b, mut b_in_a, mut covers) = (true, true, true, true);
    for (i, (&aw, &bw)) in a.iter().zip(b).enumerate() {
        disjoint &= aw & bw == 0;
        a_in_b &= aw & !bw == 0;
        b_in_a &= bw & !aw == 0;
        covers &= aw | bw == word_mask(i, n_taxa);
    }
    disjoint || a_in_b || b_in_a || covers
}

/// Taxa set in `bits`.
pub(crate) fn popcount(bits: &[u64]) -> usize {
    bits.iter().map(|w| w.count_ones() as usize).sum()
}

// Bits of word `i` that stand for taxa.
fn word_mask(i: usize, n_taxa: usize) -> u64 {
    let start = i * 64;
    match n_taxa.saturating_sub(start) {
        0 => 0,
        n if n >= 64 => u64::MAX,
        n => (1u64 << n) - 1,
    }
}

#[cfg(test)]
mod test {
    use super::*;

    #[test]
    fn test_normalize_and_trivial() {
        let mut bits = vec![0b00111u64];
        normalize_split(&mut bits, 5);
        assert_eq!(bits, vec![0b11000]);
        assert!(is_nontrivial(&bits, 5));
        assert!(!is_nontrivial(&[0b10000], 5));
    }

    #[test]
    fn test_compatible() {
        // {1,2} and {1,2,3} nest; {1,2} and {2,3} overlap.
        assert!(are_compatible(&[0b0110], &[0b1110], 5));
        assert!(!are_compatible(&[0b00110], &[0b01100], 5));
        assert!(are_compatible(&[0b00110], &[0b11000], 5));
    }

    #[test]
    fn test_word_mask_many_taxa() {
        assert_eq!(word_mask(0, 70), u64::MAX);
        assert_eq!(word_mask(1, 70), 0b111111);
        assert_eq!(word_mask(2, 70), 0);
    }
}
