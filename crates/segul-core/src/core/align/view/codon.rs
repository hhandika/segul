//! Codon translation for alignment viewers.
//!
//! Codons are counted on alignment columns from a reading frame, and from
//! each segment start when segments, such as the partitions of a
//! concatenated alignment, are given. Translated tiles hold one amino acid
//! code per site, repeated over the three sites of its codon, so viewers
//! keep nucleotide coordinates.
//!
//! # Example
//!
//! ```
//! use std::path::Path;
//! use segul_core::core::align::view::{AlignmentView, CodonFrame};
//! use segul_core::helper::types::{DataType, GeneticCodes, InputFmt};
//!
//! let path = Path::new("../../tests/files/simple.fas");
//! let view = AlignmentView::open(path, &InputFmt::Auto, &DataType::Ignore).unwrap();
//! let frame = CodonFrame::new(GeneticCodes::StandardCode, 0, &[]);
//! let tile = view.codon_tile(0, 1, 0, 6, &frame);
//! // AGT ATG: serine, then methionine.
//! assert_eq!(tile.codes, b"SSSMMM".to_vec());
//! assert_eq!(tile.phases, vec![0, 1, 2, 0, 1, 2]);
//! ```

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use rayon::prelude::*;

use super::AlignmentView;
use crate::helper::translation::{CodonTable, STOP, codon_table, translate_codon};
use crate::helper::types::GeneticCodes;

/// Code for sites outside any whole codon, such as bases before the reading
/// frame starts or left over at a segment's end.
pub const NO_CODON: u8 = b'~';

/// Phase of sites outside any whole codon.
pub const NO_PHASE: u8 = 3;

// Sites per bin of the stop counts kept for overviews and stop search.
const STOP_CHUNK: usize = 64;
// Sites read at a time when scanning a row for stops.
const SCAN_SITES: usize = 1 << 16;

/// How codons are laid over alignment columns.
#[derive(Debug, Clone, PartialEq)]
pub struct CodonFrame {
    table: CodonTable,
    frame: usize,
    // First site of each segment, sorted, starting at zero.
    anchors: Vec<usize>,
}

/// Translated residues of a tile.
#[derive(Debug, Clone, PartialEq)]
pub struct CodonTile {
    /// Amino acid of the codon covering each site, row after row. Sites
    /// outside a whole codon are [`NO_CODON`]; cells past a row's end are 0.
    pub codes: Vec<u8>,
    /// Position of each site in its codon (0, 1, or 2), or [`NO_PHASE`].
    /// The same for every row.
    pub phases: Vec<u8>,
}

/// Stop codons in one reading frame.
#[derive(Debug, Clone, PartialEq)]
pub struct StopSummary {
    /// Stops in each row.
    pub per_row: Vec<usize>,
    /// Stops in all rows.
    pub total: usize,
    /// Stops in all rows in each of the three frames, for picking a frame.
    pub per_frame: [usize; 3],
}

/// Stop counts of every frame, filled by one pass over the alignment.
#[derive(Debug)]
pub(super) struct StopScan {
    table: CodonTable,
    anchors: Vec<usize>,
    // Per frame: stops in each row.
    rows: [Vec<u32>; 3],
    // Per frame: stops starting in each STOP_CHUNK sites, over all rows.
    chunks: [Vec<u32>; 3],
}

impl CodonFrame {
    /// Codons of `code` starting `frame` sites (0, 1, or 2) after the start
    /// of the alignment and of each segment in `anchors`.
    pub fn new(code: GeneticCodes, frame: usize, anchors: &[usize]) -> Self {
        let mut starts: Vec<usize> = anchors.to_vec();
        starts.push(0);
        starts.sort_unstable();
        starts.dedup();
        Self {
            table: codon_table(code),
            frame: frame % 3,
            anchors: starts,
        }
    }

    /// Reading frame, 0, 1, or 2.
    pub fn frame(&self) -> usize {
        self.frame
    }

    /// The same layout in another `frame`.
    pub fn with_frame(&self, frame: usize) -> Self {
        Self {
            frame: frame % 3,
            ..self.clone()
        }
    }

    /// First site of the codon covering `site` in an alignment of `length`
    /// sites, or none outside a whole codon.
    pub fn codon_start(&self, site: usize, length: usize) -> Option<usize> {
        let (start, end) = self.segment_of(site, length);
        let first = start + self.frame;
        if site < first {
            return None;
        }
        let codon = site - (site - first) % 3;
        (codon + 3 <= end).then_some(codon)
    }

    // Segment holding `site`: its first site and exclusive end.
    fn segment_of(&self, site: usize, length: usize) -> (usize, usize) {
        let index = self.anchors.partition_point(|&a| a <= site) - 1;
        let end = self.anchors.get(index + 1).copied().unwrap_or(length);
        (self.anchors[index], end)
    }

    // Codon starts in sites `start..end`, in order.
    fn codon_starts(&self, start: usize, end: usize, length: usize) -> Vec<usize> {
        let mut starts = Vec::new();
        let mut site = start;
        while site < end {
            match self.codon_start(site, length) {
                Some(codon) => {
                    if codon >= start {
                        starts.push(codon);
                    }
                    site = codon + 3;
                }
                None => site += 1,
            }
        }
        starts
    }
}

impl AlignmentView {
    /// Translated residues of `row_count` rows from `row_start`, `site_count`
    /// sites each from `site_start`, laid out like [`AlignmentView::tile`].
    pub fn codon_tile(
        &self,
        row_start: usize,
        row_count: usize,
        site_start: usize,
        site_count: usize,
        frame: &CodonFrame,
    ) -> CodonTile {
        let site_end = site_start + site_count;
        let mut phases = vec![NO_PHASE; site_count];
        let mut codons = Vec::new();
        let mut site = site_start;
        while site < site_end {
            match frame.codon_start(site, self.length) {
                Some(codon) => {
                    for (s, phase) in (codon..codon + 3).zip(0u8..) {
                        if (site_start..site_end).contains(&s) {
                            phases[s - site_start] = phase;
                        }
                    }
                    codons.push(codon);
                    site = codon + 3;
                }
                None => site += 1,
            }
        }
        // Codons at the edges reach up to two sites past the tile.
        let read_start = codons.first().map_or(site_start, |&c| c.min(site_start));
        let read_end = codons.last().map_or(site_end, |&c| (c + 3).max(site_end));
        let width = read_end - read_start;
        let rows = row_start.min(self.rows())..(row_start + row_count).min(self.rows());
        let mut codes = vec![0u8; rows.len() * site_count];
        let mut buffer = vec![0u8; width];
        for (row, cells) in rows.zip(codes.chunks_exact_mut(site_count.max(1))) {
            let row_len = self.lengths[row];
            buffer.fill(0);
            self.store.read(row, read_start, &mut buffer);
            for (i, cell) in cells.iter_mut().enumerate() {
                if site_start + i < row_len {
                    *cell = NO_CODON;
                }
            }
            for &codon in &codons {
                let code = if codon + 3 > row_len {
                    NO_CODON
                } else {
                    let at = codon - read_start;
                    let bases = [buffer[at], buffer[at + 1], buffer[at + 2]];
                    translate_codon(&bases, &frame.table)
                };
                for s in codon..codon + 3 {
                    if (site_start..site_end).contains(&s) && s < row_len {
                        cells[s - site_start] = code;
                    }
                }
            }
        }
        CodonTile { codes, phases }
    }

    /// Stop codons per row and in total for `frame`, with totals for all
    /// three frames. The first call for a genetic code and segment layout
    /// scans the alignment once; later calls, in any frame, reuse it.
    pub fn stop_summary(&self, frame: &CodonFrame) -> StopSummary {
        let scan = self.stop_scan(frame);
        let f = frame.frame;
        let per_frame = [0, 1, 2].map(|i| scan.chunks[i].iter().map(|&c| c as usize).sum());
        StopSummary {
            per_row: scan.rows[f].iter().map(|&c| c as usize).collect(),
            total: per_frame[f],
            per_frame,
        }
    }

    /// Stop codons in `bins` runs of sites as even as possible, for an
    /// overview. Stops count in the run holding their codon's first site,
    /// placed to the nearest bin of 64 sites.
    pub fn stop_profile(&self, frame: &CodonFrame, bins: usize) -> Vec<usize> {
        let bins = bins.min(self.length);
        if bins == 0 {
            return Vec::new();
        }
        let scan = self.stop_scan(frame);
        let bin_of = |site: usize| site * bins / self.length;
        let mut profile = vec![0usize; bins];
        for (chunk, &count) in scan.chunks[frame.frame].iter().enumerate() {
            if count == 0 {
                continue;
            }
            let start = chunk * STOP_CHUNK;
            let end = (start + STOP_CHUNK).min(self.length);
            if bin_of(start) == bin_of(end - 1) {
                profile[bin_of(start)] += count as usize;
            } else {
                // The chunk spans bins, so place each stop at its own site.
                for site in self.chunk_stops(frame, chunk) {
                    profile[bin_of(site)] += 1;
                }
            }
        }
        profile
    }

    /// Nearest stop codon after (or with `forward` false, before) `row` at
    /// `site`, going site by site and, within a codon, row by row. Returns
    /// the row and the codon's first site.
    pub fn next_stop(
        &self,
        frame: &CodonFrame,
        row: usize,
        site: usize,
        forward: bool,
    ) -> Option<(usize, usize)> {
        if self.length == 0 || self.rows() == 0 {
            return None;
        }
        let scan = self.stop_scan(frame);
        let chunks = &scan.chunks[frame.frame];
        let here = frame.codon_start(site, self.length).unwrap_or(site);
        let first = here / STOP_CHUNK;
        let order: Box<dyn Iterator<Item = usize>> = if forward {
            Box::new(first..chunks.len())
        } else {
            Box::new((0..=first.min(chunks.len().saturating_sub(1))).rev())
        };
        for chunk in order {
            if chunks[chunk] == 0 {
                continue;
            }
            let start = chunk * STOP_CHUNK;
            let end = (start + STOP_CHUNK).min(self.length);
            let mut starts = frame.codon_starts(start, end, self.length);
            if !forward {
                starts.reverse();
            }
            let tile = self.tile(0, self.rows(), start, end - start + 2);
            let width = end - start + 2;
            let mut rows: Vec<usize> = (0..self.rows()).collect();
            if !forward {
                rows.reverse();
            }
            for codon in starts {
                let is_after = |r: usize| match forward {
                    true => codon > here || (codon == here && r > row),
                    false => codon < here || (codon == here && r < row),
                };
                for &r in &rows {
                    if !is_after(r) || codon + 3 > self.lengths[r] {
                        continue;
                    }
                    let at = r * width + codon - start;
                    let bases = [tile[at], tile[at + 1], tile[at + 2]];
                    if translate_codon(&bases, &frame.table) == STOP {
                        return Some((r, codon));
                    }
                }
            }
        }
        None
    }

    // First site of every stop codon starting in `chunk`, once per row.
    fn chunk_stops(&self, frame: &CodonFrame, chunk: usize) -> Vec<usize> {
        let start = chunk * STOP_CHUNK;
        let end = (start + STOP_CHUNK).min(self.length);
        let width = end - start + 2;
        let tile = self.tile(0, self.rows(), start, width);
        let mut sites = Vec::new();
        for codon in frame.codon_starts(start, end, self.length) {
            for row in 0..self.rows() {
                if codon + 3 > self.lengths[row] {
                    continue;
                }
                let at = row * width + codon - start;
                let bases = [tile[at], tile[at + 1], tile[at + 2]];
                if translate_codon(&bases, &frame.table) == STOP {
                    sites.push(codon);
                }
            }
        }
        sites
    }

    fn stop_scan(&self, frame: &CodonFrame) -> Arc<StopScan> {
        if let Ok(cache) = self.stops.lock()
            && let Some(scan) = cache.as_ref()
            && scan.table == frame.table
            && scan.anchors == frame.anchors
        {
            return Arc::clone(scan);
        }
        let scan = Arc::new(self.scan_stops(frame));
        if let Ok(mut cache) = self.stops.lock() {
            *cache = Some(Arc::clone(&scan));
        }
        scan
    }

    // Counts stops of every frame in every row, in parallel over rows.
    fn scan_stops(&self, frame: &CodonFrame) -> StopScan {
        let chunk_count = self.length.div_ceil(STOP_CHUNK);
        let chunks: [Vec<AtomicU32>; 3] =
            [0, 1, 2].map(|_| (0..chunk_count).map(|_| AtomicU32::new(0)).collect());
        let layouts = [0, 1, 2].map(|f| frame.with_frame(f));
        let per_row: Vec<[u32; 3]> = (0..self.rows())
            .into_par_iter()
            .map(|row| {
                let mut counts = [0u32; 3];
                let row_len = self.lengths[row];
                let mut buffer = vec![0u8; SCAN_SITES + 2];
                let mut start = 0;
                while start < row_len {
                    let end = (start + SCAN_SITES).min(row_len);
                    let width = (end + 2).min(row_len) - start;
                    self.store.read(row, start, &mut buffer[..width]);
                    for (f, layout) in layouts.iter().enumerate() {
                        for codon in layout.codon_starts(start, end, self.length) {
                            if codon + 3 > row_len {
                                continue;
                            }
                            let at = codon - start;
                            let bases = [buffer[at], buffer[at + 1], buffer[at + 2]];
                            if translate_codon(&bases, &frame.table) == STOP {
                                counts[f] += 1;
                                chunks[f][codon / STOP_CHUNK].fetch_add(1, Ordering::Relaxed);
                            }
                        }
                    }
                    start = end;
                }
                counts
            })
            .collect();
        StopScan {
            table: frame.table,
            anchors: frame.anchors.clone(),
            rows: [0, 1, 2].map(|f| per_row.iter().map(|c| c[f]).collect()),
            chunks: chunks.map(|c| c.into_iter().map(AtomicU32::into_inner).collect()),
        }
    }
}

#[cfg(test)]
mod test {
    use super::*;

    use std::fs;
    use std::path::Path;

    use tempfile::TempDir;

    use crate::helper::types::{DataType, InputFmt};

    fn open(content: &str) -> (AlignmentView, TempDir) {
        let dir = TempDir::with_prefix("codon").expect("Failed creating a temp dir");
        let path = dir.path().join("codons.fas");
        fs::write(&path, content).expect("Failed writing a temp file");
        let view = AlignmentView::open(&path, &InputFmt::Auto, &DataType::Dna)
            .expect("Failed opening a temp file");
        (view, dir)
    }

    fn fixture() -> AlignmentView {
        let path = Path::new("../../tests/files/codons.fas");
        AlignmentView::open(path, &InputFmt::Auto, &DataType::Ignore)
            .expect("Failed loading fixture")
    }

    #[test]
    fn test_codon_start() {
        let frame = CodonFrame::new(GeneticCodes::StandardCode, 1, &[7]);
        let starts: Vec<Option<usize>> = (0..12).map(|s| frame.codon_start(s, 12)).collect();
        // Segment 0..7: codons at 1 and 4; segment 7..12: codons at 8.
        assert_eq!(
            starts,
            vec![
                None,
                Some(1),
                Some(1),
                Some(1),
                Some(4),
                Some(4),
                Some(4),
                None,
                Some(8),
                Some(8),
                Some(8),
                None,
            ]
        );
    }

    #[test]
    fn test_codon_tile() {
        let view = fixture();
        let frame = CodonFrame::new(GeneticCodes::StandardCode, 0, &[]);
        let tile = view.codon_tile(0, 4, 0, 12, &frame);
        let rows: Vec<&[u8]> = tile.codes.chunks(12).collect();
        assert_eq!(rows[0], b"MMMKKKLLLWWW");
        assert_eq!(rows[1], b"MMM***LLLWWW");
        assert_eq!(rows[2], b"MMM!!!LLLWWW");
        assert_eq!(rows[3], b"MMMKKKLLLXXX");
        assert_eq!(tile.phases, vec![0, 1, 2, 0, 1, 2, 0, 1, 2, 0, 1, 2]);
    }

    #[test]
    fn test_codon_tile_edges() {
        let view = fixture();
        let frame = CodonFrame::new(GeneticCodes::StandardCode, 0, &[]);
        // Starts and ends inside codons, which still translate whole.
        let tile = view.codon_tile(1, 1, 4, 4, &frame);
        assert_eq!(tile.codes, b"**LL".to_vec());
        assert_eq!(tile.phases, vec![1, 2, 0, 1]);
        let shifted = view.codon_tile(0, 1, 0, 4, &frame.with_frame(1));
        assert_eq!(shifted.codes, b"~***".to_vec());
        assert_eq!(shifted.phases, vec![NO_PHASE, 0, 1, 2]);
    }

    #[test]
    fn test_codon_tile_short_row() {
        let (view, _dir) = open(">a\nATGAAATT\n>b\nATGAAATTTGGG\n");
        let frame = CodonFrame::new(GeneticCodes::StandardCode, 0, &[]);
        let tile = view.codon_tile(0, 1, 0, 12, &frame);
        assert_eq!(&tile.codes, b"MMMKKK~~\0\0\0\0");
    }

    #[test]
    fn test_stop_summary() {
        let view = fixture();
        let frame = CodonFrame::new(GeneticCodes::StandardCode, 0, &[]);
        let summary = view.stop_summary(&frame);
        assert_eq!(summary.per_row, vec![0, 1, 0, 0]);
        assert_eq!(summary.total, 1);
        assert_eq!(summary.per_frame, [1, 3, 0]);
        // The second frame reads TGA at site 1 of three rows.
        let other = view.stop_summary(&frame.with_frame(1));
        assert_eq!(other.per_row, vec![1, 0, 1, 1]);
        assert_eq!(other.total, 3);
    }

    #[test]
    fn test_stop_search() {
        let (view, _dir) = open(">a\nATGTAAATGTAG\n>b\nTAAATGATGATG\n");
        let frame = CodonFrame::new(GeneticCodes::StandardCode, 0, &[]);
        assert_eq!(view.next_stop(&frame, 0, 0, true), Some((1, 0)));
        assert_eq!(view.next_stop(&frame, 1, 0, true), Some((0, 3)));
        assert_eq!(view.next_stop(&frame, 0, 4, true), Some((0, 9)));
        assert_eq!(view.next_stop(&frame, 0, 9, true), None);
        assert_eq!(view.next_stop(&frame, 0, 9, false), Some((0, 3)));
        assert_eq!(view.next_stop(&frame, 0, 3, false), Some((1, 0)));
        assert_eq!(view.next_stop(&frame, 1, 0, false), None);
        let profile = view.stop_profile(&frame, 2);
        assert_eq!(profile.iter().sum::<usize>(), 3);
    }

    #[test]
    fn test_stop_profile_sites() {
        // Stops at sites 3 and 90 in a 120-site row, inside 64-site chunks.
        let mut seq = "GCT".repeat(40);
        seq.replace_range(3..6, "TAA");
        seq.replace_range(90..93, "TGA");
        let (view, _dir) = open(&format!(">a\n{seq}\n>b\n{seq}\n"));
        let frame = CodonFrame::new(GeneticCodes::StandardCode, 0, &[]);
        let profile = view.stop_profile(&frame, 120);
        let stops: Vec<(usize, usize)> = profile
            .iter()
            .enumerate()
            .filter(|(_, count)| **count > 0)
            .map(|(site, count)| (site, *count))
            .collect();
        assert_eq!(stops, vec![(3, 2), (90, 2)]);
        // Coarse bins still hold every stop.
        assert_eq!(view.stop_profile(&frame, 2), vec![2, 2]);
    }

    #[test]
    fn test_stop_anchors() {
        // A two-site segment shifts the frame of the second one.
        let (view, _dir) = open(">a\nATTAAATG\n");
        let plain = CodonFrame::new(GeneticCodes::StandardCode, 0, &[]);
        assert_eq!(view.stop_summary(&plain).total, 0);
        let anchored = CodonFrame::new(GeneticCodes::StandardCode, 0, &[2]);
        assert_eq!(view.stop_summary(&anchored).total, 1);
        assert_eq!(view.next_stop(&anchored, 0, 0, true), Some((0, 2)));
    }
}
