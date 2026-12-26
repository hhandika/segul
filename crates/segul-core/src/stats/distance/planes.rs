//! Bit-packed DNA for counting pairwise site differences 64 sites at a time.

use rayon::prelude::*;

use super::{BaseFreqs, DNA_TABLE, INVALID, PairCounts};

/// Most words of each bit plane compared before moving to the next pair,
/// so the sequences being compared stay in the CPU cache.
const BLOCK_WORDS: usize = 256;
/// Most taxa compared with all later taxa in one parallel task.
const MAX_TILE: usize = 16;
/// Comparisons below this number of sites run on the calling thread.
const MIN_PARALLEL_SITES: usize = 1 << 20;
const SITES_PER_WORD: usize = u64::BITS as usize;

/// Aligned DNA stored as three bits per site: whether the base is valid, and
/// the low and high bits of its code.
///
/// Sites are split into blocks. Each block holds, for every taxon in order,
/// the three planes one after another.
pub(crate) struct DnaPlanes {
    bits: Vec<u64>,
    ntax: usize,
    block_words: usize,
}

impl DnaPlanes {
    /// Pack aligned sequences of equal, non-zero length.
    pub(crate) fn new(seqs: &[&[u8]]) -> Self {
        let ntax = seqs.len();
        let nchar = seqs.first().map_or(0, |seq| seq.len());
        let block_words = nchar.div_ceil(SITES_PER_WORD).clamp(1, BLOCK_WORDS);
        let block_sites = block_words * SITES_PER_WORD;
        let taxon_words = 3 * block_words;
        let mut bits = vec![0u64; nchar.div_ceil(block_sites) * ntax * taxon_words];
        bits.par_chunks_mut((ntax * taxon_words).max(1))
            .enumerate()
            .for_each(|(block, words)| {
                let start = block * block_sites;
                let end = (start + block_sites).min(nchar);
                for (seq, planes) in seqs.iter().zip(words.chunks_exact_mut(taxon_words)) {
                    pack_block(&seq[start..end], planes, block_words);
                }
            });
        Self {
            bits,
            ntax,
            block_words,
        }
    }

    /// Count sites for every pair of taxa and convert the counts with `convert`.
    /// Row `i` holds the pairs of taxon `i` with each later taxon.
    pub(crate) fn map_pairs<T, F>(&self, convert: F) -> Vec<Vec<T>>
    where
        T: Send,
        F: Fn(&PairCounts) -> T + Sync,
    {
        let tile = self
            .ntax
            .div_ceil(4 * rayon::current_num_threads())
            .clamp(1, MAX_TILE);
        let count = |start: usize| self.map_tile(start, (start + tile).min(self.ntax), &convert);
        let starts = (0..self.ntax).step_by(tile);
        let sites = self.bits.len() / 3 * SITES_PER_WORD * self.ntax / 2;
        if sites < MIN_PARALLEL_SITES {
            starts.flat_map(count).collect()
        } else {
            let starts: Vec<usize> = starts.collect();
            starts.into_par_iter().flat_map_iter(count).collect()
        }
    }

    /// Estimate base frequencies, matching [`BaseFreqs::from_encoded`].
    pub(crate) fn base_freqs(&self) -> BaseFreqs {
        let mut counts = [0usize; 4];
        for planes in self.bits.chunks_exact(3 * self.block_words) {
            let (valid, low, high) = split_planes(planes, self.block_words);
            for ((v, l), h) in valid.iter().zip(low).zip(high) {
                counts[0] += (v & !l & !h).count_ones() as usize;
                counts[1] += (l & !h).count_ones() as usize;
                counts[2] += (!l & h).count_ones() as usize;
                counts[3] += (l & h).count_ones() as usize;
            }
        }
        BaseFreqs::from_counts(counts)
    }

    /// Compare taxa `start..end` with all later taxa, one block at a time.
    fn map_tile<T>(
        &self,
        start: usize,
        end: usize,
        convert: &impl Fn(&PairCounts) -> T,
    ) -> Vec<Vec<T>> {
        let taxon_words = 3 * self.block_words;
        let mut rows: Vec<Vec<PairCounts>> = (start..end)
            .map(|i| vec![PairCounts::default(); self.ntax - i - 1])
            .collect();
        for block in self.bits.chunks_exact(self.ntax * taxon_words) {
            let taxon = |i: usize| &block[i * taxon_words..(i + 1) * taxon_words];
            for (i, row) in (start..end).zip(&mut rows) {
                for (j, counts) in (i + 1..self.ntax).zip(row) {
                    add_counts(counts, taxon(i), taxon(j), self.block_words);
                }
            }
        }
        rows.into_iter()
            .map(|row| row.iter().map(convert).collect())
            .collect()
    }
}

fn split_planes(planes: &[u64], block_words: usize) -> (&[u64], &[u64], &[u64]) {
    let (valid, codes) = planes.split_at(block_words);
    let (low, high) = codes.split_at(block_words);
    (valid, low, high)
}

/// Invalid sites are left as zero in every plane.
fn pack_block(seq: &[u8], planes: &mut [u64], block_words: usize) {
    for (word, sites) in seq.chunks(SITES_PER_WORD).enumerate() {
        let (mut valid, mut low, mut high) = (0u64, 0u64, 0u64);
        for (bit, &base) in sites.iter().enumerate() {
            let code = DNA_TABLE[base as usize];
            let is_valid = u64::from(code != INVALID);
            let code = u64::from(code) * is_valid;
            valid |= is_valid << bit;
            low |= (code & 1) << bit;
            high |= (code >> 1) << bit;
        }
        planes[word] = valid;
        planes[block_words + word] = low;
        planes[2 * block_words + word] = high;
    }
}

/// Codes are A=0, C=1, G=2, and T=3, so transitions differ in the high bit only,
/// and their low bit tells purines from pyrimidines.
fn add_counts(counts: &mut PairCounts, a: &[u64], b: &[u64], block_words: usize) {
    let (valid_a, low_a, high_a) = split_planes(a, block_words);
    let (valid_b, low_b, high_b) = split_planes(b, block_words);
    let (mut sites, mut purine, mut pyrimidine, mut transversions) = (0u64, 0u64, 0u64, 0u64);
    for word in 0..block_words {
        let valid = valid_a[word] & valid_b[word];
        let low_differs = low_a[word] ^ low_b[word];
        let transition = valid & (high_a[word] ^ high_b[word]) & !low_differs;
        sites += u64::from(valid.count_ones());
        purine += u64::from((transition & !low_a[word]).count_ones());
        pyrimidine += u64::from((transition & low_a[word]).count_ones());
        transversions += u64::from((valid & low_differs).count_ones());
    }
    counts.sites += sites as usize;
    counts.ts_purine += purine as usize;
    counts.ts_pyrimidine += pyrimidine as usize;
    counts.transversions += transversions as usize;
    counts.diffs += (purine + pyrimidine + transversions) as usize;
}

#[cfg(test)]
mod tests {
    use super::super::encode_bytes;
    use super::*;
    use crate::helper::types::DataType;

    /// Pseudorandom DNA with lowercase, gaps, and ambiguous characters.
    fn random_seqs(ntax: usize, nchar: usize) -> Vec<Vec<u8>> {
        let mut state = 0x2545_f491_4f6c_dd1du64;
        (0..ntax)
            .map(|_| {
                (0..nchar)
                    .map(|_| {
                        state ^= state << 13;
                        state ^= state >> 7;
                        state ^= state << 17;
                        b"ACGTACGTacgtuU-?NR"[(state >> 33) as usize % 18]
                    })
                    .collect()
            })
            .collect()
    }

    fn check_against_bytes(ntax: usize, nchar: usize) {
        let seqs = random_seqs(ntax, nchar);
        let slices: Vec<&[u8]> = seqs.iter().map(Vec::as_slice).collect();
        let encoded: Vec<Vec<u8>> = seqs
            .iter()
            .map(|seq| encode_bytes(seq, &DataType::Dna))
            .collect();
        let planes = DnaPlanes::new(&slices);
        let rows = planes.map_pairs(Clone::clone);
        assert_eq!(rows.len(), ntax);
        for (i, row) in rows.iter().enumerate() {
            assert_eq!(row.len(), ntax - i - 1);
            for (offset, counts) in row.iter().enumerate() {
                let expected =
                    PairCounts::new(&encoded[i], &encoded[i + 1 + offset], &DataType::Dna);
                assert_eq!(counts, &expected, "{ntax} taxa, {nchar} sites, row {i}");
            }
        }
        assert_eq!(planes.base_freqs(), BaseFreqs::from_encoded(&encoded));
    }

    #[test]
    fn test_counts_match_bytes_around_word_and_block_edges() {
        let block = BLOCK_WORDS * SITES_PER_WORD;
        for nchar in [
            1,
            63,
            64,
            65,
            500,
            block - 1,
            block,
            block + 1,
            2 * block + 70,
        ] {
            check_against_bytes(4, nchar);
        }
    }

    #[test]
    fn test_counts_match_bytes_across_tiles() {
        for ntax in [3, 17, 90] {
            check_against_bytes(ntax, 1_000);
        }
    }

    #[test]
    fn test_all_missing() {
        let planes = DnaPlanes::new(&[b"---", b"NNN"]);
        assert_eq!(
            planes.map_pairs(Clone::clone),
            vec![vec![PairCounts::default()], vec![]]
        );
        assert_eq!(planes.base_freqs(), BaseFreqs::default());
    }
}
