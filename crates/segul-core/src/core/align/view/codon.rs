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
// Maximum alignment length for storing exact per-site stop counts (~3 MiB).
const SITE_COUNTS_LIMIT: usize = 1 << 18;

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
    // Per frame: exact stops starting at each site for alignments up to SITE_COUNTS_LIMIT.
    site_counts: Option<[Vec<u32>; 3]>,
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
        if site >= length {
            return None;
        }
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
        let start = self.anchors[index].min(length);
        let end = self
            .anchors
            .get(index + 1)
            .copied()
            .unwrap_or(length)
            .min(length);
        (start, end)
    }

    // Clamped `(start, end)` segments covering `0..length`.
    fn segments(&self, length: usize) -> Vec<(usize, usize)> {
        let mut out = Vec::new();
        for (i, &start) in self.anchors.iter().enumerate() {
            if start >= length {
                break;
            }
            let end = self
                .anchors
                .get(i + 1)
                .copied()
                .unwrap_or(length)
                .min(length);
            if start < end {
                out.push((start, end));
            }
        }
        out
    }

    // Codon starts in sites `start..end`, in order.
    fn codon_starts(&self, start: usize, end: usize, length: usize) -> Vec<usize> {
        let end = end.min(length);
        if start >= end {
            return Vec::new();
        }
        let mut starts = Vec::new();
        let mut seg_idx = self
            .anchors
            .partition_point(|&a| a <= start)
            .saturating_sub(1);
        while seg_idx < self.anchors.len() {
            let seg_start = self.anchors[seg_idx];
            if seg_start >= end {
                break;
            }
            let seg_end = self
                .anchors
                .get(seg_idx + 1)
                .copied()
                .unwrap_or(length)
                .min(length);
            let first = seg_start + self.frame;
            if first + 3 <= seg_end {
                let mut codon = if start <= first {
                    first
                } else {
                    first + (start - first).div_ceil(3) * 3
                };
                while codon < end && codon + 3 <= seg_end {
                    starts.push(codon);
                    codon += 3;
                }
            }
            seg_idx += 1;
        }
        starts
    }
}

impl AlignmentView {
    /// Translates the single codon covering `site` in `row`, returning its
    /// three bases and amino acid code, or `None` past the row's end or
    /// outside a whole codon.
    pub fn translate_at(
        &self,
        row: usize,
        site: usize,
        frame: &CodonFrame,
    ) -> Option<([u8; 3], u8)> {
        if row >= self.rows() || site >= self.lengths[row] {
            return None;
        }
        let codon = frame.codon_start(site, self.length)?;
        if codon + 3 > self.lengths[row] {
            return None;
        }
        let mut bases = [0u8; 3];
        self.read(row, codon, &mut bases);
        Some((bases, translate_codon(&bases, &frame.table)))
    }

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
        // Include any codon starting up to 2 sites before `site_start` that
        // overlaps `site_start..site_end`.
        let scan_from = site_start.saturating_sub(2);
        let all_codons = frame.codon_starts(scan_from, site_end, self.length);
        for codon in all_codons {
            if codon + 3 <= site_start {
                continue;
            }
            for (s, phase) in (codon..codon + 3).zip(0u8..) {
                if (site_start..site_end).contains(&s) {
                    phases[s - site_start] = phase;
                }
            }
            codons.push(codon);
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
            let valid_read = row_len.saturating_sub(read_start).min(width);
            if valid_read > 0 {
                self.read(row, read_start, &mut buffer[..valid_read]);
            }
            let valid_cells = row_len.saturating_sub(site_start).min(site_count);
            cells[..valid_cells].fill(NO_CODON);
            for &codon in &codons {
                if codon + 3 > row_len {
                    continue;
                }
                let at = codon - read_start;
                let bases = [buffer[at], buffer[at + 1], buffer[at + 2]];
                let code = translate_codon(&bases, &frame.table);
                for s in codon..codon + 3 {
                    if (site_start..site_end).contains(&s) {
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
    /// overview. Stops count in the run holding their codon's first site.
    pub fn stop_profile(&self, frame: &CodonFrame, bins: usize) -> Vec<usize> {
        let bins = bins.min(self.length);
        if bins == 0 {
            return Vec::new();
        }
        let scan = self.stop_scan(frame);
        let bin_of = |site: usize| site * bins / self.length;
        let mut profile = vec![0usize; bins];
        if let Some(sites) = &scan.site_counts {
            for (site, &count) in sites[frame.frame].iter().enumerate() {
                if count > 0 {
                    profile[bin_of(site)] += count as usize;
                }
            }
            return profile;
        }
        let mut spanning = Vec::new();
        for (chunk, &count) in scan.chunks[frame.frame].iter().enumerate() {
            if count == 0 {
                continue;
            }
            let start = chunk * STOP_CHUNK;
            let end = (start + STOP_CHUNK).min(self.length);
            if bin_of(start) == bin_of(end - 1) {
                profile[bin_of(start)] += count as usize;
            } else {
                spanning.push(chunk);
            }
        }
        if !spanning.is_empty() {
            let active_rows: Vec<usize> = (0..self.rows())
                .filter(|&r| scan.rows[frame.frame][r] > 0)
                .collect();
            let partial: Vec<usize> = spanning
                .par_iter()
                .fold(
                    || vec![0usize; bins],
                    |mut local, &chunk| {
                        for site in self.chunk_stops(frame, chunk, &active_rows) {
                            local[bin_of(site)] += 1;
                        }
                        local
                    },
                )
                .reduce(
                    || vec![0usize; bins],
                    |mut a, b| {
                        for (x, y) in a.iter_mut().zip(b) {
                            *x += y;
                        }
                        a
                    },
                );
            for (p, v) in profile.iter_mut().zip(partial) {
                *p += v;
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
        self.find_stop(frame, row, site, forward, false)
    }

    /// Nearest stop codon from `(row, site)` in `forward` order, optionally
    /// including a codon starting at `(row, site)` when `inclusive` is true.
    pub fn find_stop(
        &self,
        frame: &CodonFrame,
        row: usize,
        site: usize,
        forward: bool,
        inclusive: bool,
    ) -> Option<(usize, usize)> {
        if self.length == 0 || self.rows() == 0 {
            return None;
        }
        let scan = self.stop_scan(frame);
        let active_rows: Vec<usize> = if forward {
            (0..self.rows())
                .filter(|&r| scan.rows[frame.frame][r] > 0)
                .collect()
        } else {
            (0..self.rows())
                .rev()
                .filter(|&r| scan.rows[frame.frame][r] > 0)
                .collect()
        };
        if active_rows.is_empty() {
            return None;
        }
        let chunks = &scan.chunks[frame.frame];
        let here = frame.codon_start(site, self.length).unwrap_or(site);
        let first = here / STOP_CHUNK;
        let order: Box<dyn Iterator<Item = usize>> = if forward {
            Box::new(first..chunks.len())
        } else {
            Box::new((0..=first.min(chunks.len().saturating_sub(1))).rev())
        };
        let mut row_buf = [0u8; STOP_CHUNK + 2];
        let mut tile = Vec::new();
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
            if starts.is_empty() {
                continue;
            }
            let width = end - start + 2;
            tile.resize(active_rows.len() * width, 0);
            for (idx, &r) in active_rows.iter().enumerate() {
                let row_len = self.lengths[r];
                let valid = row_len.saturating_sub(start).min(width);
                if valid > 0 {
                    self.read(r, start, &mut row_buf[..valid]);
                    tile[idx * width..idx * width + valid].copy_from_slice(&row_buf[..valid]);
                }
            }
            for codon in starts {
                let is_match_row = |r: usize| match forward {
                    true => {
                        codon > here
                            || (codon == here && if inclusive { r >= row } else { r > row })
                    }
                    false => {
                        codon < here
                            || (codon == here && if inclusive { r <= row } else { r < row })
                    }
                };
                for (idx, &r) in active_rows.iter().enumerate() {
                    if !is_match_row(r) || codon + 3 > self.lengths[r] {
                        continue;
                    }
                    let at = idx * width + codon - start;
                    let bases = [tile[at], tile[at + 1], tile[at + 2]];
                    if translate_codon(&bases, &frame.table) == STOP {
                        return Some((r, codon));
                    }
                }
            }
        }
        None
    }

    // First site of every stop codon starting in `chunk`, across `active_rows`.
    fn chunk_stops(&self, frame: &CodonFrame, chunk: usize, active_rows: &[usize]) -> Vec<usize> {
        let start = chunk * STOP_CHUNK;
        let end = (start + STOP_CHUNK).min(self.length);
        let width = end - start + 2;
        let starts = frame.codon_starts(start, end, self.length);
        if starts.is_empty() {
            return Vec::new();
        }
        let mut buf = vec![0u8; width];
        let mut sites = Vec::new();
        for &row in active_rows {
            let row_len = self.lengths[row];
            let valid = row_len.saturating_sub(start).min(width);
            if valid < 3 {
                continue;
            }
            self.read(row, start, &mut buf[..valid]);
            for &codon in &starts {
                if codon + 3 > row_len {
                    continue;
                }
                let at = codon - start;
                let bases = [buf[at], buf[at + 1], buf[at + 2]];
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

    // Counts stops of every frame in every row, in parallel over rows with
    // thread-local chunk accumulators and a single pass per window.
    fn scan_stops(&self, frame: &CodonFrame) -> StopScan {
        let chunk_count = self.length.div_ceil(STOP_CHUNK);
        let use_sites = self.length <= SITE_COUNTS_LIMIT;
        let segments = frame.segments(self.length);

        struct Accum {
            rows: Vec<(usize, [u32; 3])>,
            chunks: [Vec<u32>; 3],
            sites: Option<[Vec<u32>; 3]>,
        }

        let init = || Accum {
            rows: Vec::new(),
            chunks: [0, 1, 2].map(|_| vec![0u32; chunk_count]),
            sites: use_sites.then(|| [0, 1, 2].map(|_| vec![0u32; self.length])),
        };

        let merged = (0..self.rows())
            .into_par_iter()
            .fold(init, |mut acc, row| {
                let mut counts = [0u32; 3];
                let row_len = self.lengths[row];
                let mut buffer = vec![0u8; SCAN_SITES + 2];
                let mut start = 0usize;
                while start < row_len {
                    let end = (start + SCAN_SITES).min(row_len);
                    let width = (end + 2).min(row_len) - start;
                    if width < 3 {
                        break;
                    }
                    self.read(row, start, &mut buffer[..width]);
                    let max_codon = end.min(row_len.saturating_sub(2));
                    let mut seg_idx = segments.partition_point(|&(_, se)| se <= start);
                    while seg_idx < segments.len() {
                        let (seg_start, seg_end) = segments[seg_idx];
                        if seg_start >= max_codon {
                            break;
                        }
                        let from = start.max(seg_start);
                        let to = max_codon.min(seg_end.saturating_sub(2));
                        for codon in from..to {
                            let f = (codon - seg_start) % 3;
                            let at = codon - start;
                            let bases = [buffer[at], buffer[at + 1], buffer[at + 2]];
                            if translate_codon(&bases, &frame.table) == STOP {
                                counts[f] += 1;
                                acc.chunks[f][codon / STOP_CHUNK] += 1;
                                if let Some(sites) = acc.sites.as_mut() {
                                    sites[f][codon] += 1;
                                }
                            }
                        }
                        seg_idx += 1;
                    }
                    start = end;
                }
                acc.rows.push((row, counts));
                acc
            })
            .reduce(init, |mut a, b| {
                a.rows.extend(b.rows);
                for f in 0..3 {
                    for (dst, &src) in a.chunks[f].iter_mut().zip(&b.chunks[f]) {
                        *dst += src;
                    }
                }
                if let (Some(sa), Some(sb)) = (a.sites.as_mut(), &b.sites) {
                    for f in 0..3 {
                        for (dst, &src) in sa[f].iter_mut().zip(&sb[f]) {
                            *dst += src;
                        }
                    }
                }
                a
            });

        let mut rows = [0, 1, 2].map(|_| vec![0u32; self.rows()]);
        for (row, counts) in merged.rows {
            for f in 0..3 {
                rows[f][row] = counts[f];
            }
        }
        StopScan {
            table: frame.table,
            anchors: frame.anchors.clone(),
            rows,
            chunks: merged.chunks,
            site_counts: merged.sites,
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
        // Anchors past alignment length are clamped cleanly.
        let oversized = CodonFrame::new(GeneticCodes::StandardCode, 0, &[20]);
        assert_eq!(oversized.codon_start(4, 5), None);
        assert_eq!(oversized.codon_start(2, 5), Some(0));
        assert_eq!(oversized.codon_start(21, 5), None);
    }

    #[test]
    fn test_codon_tile_and_translate_at() {
        let view = fixture();
        let frame = CodonFrame::new(GeneticCodes::StandardCode, 0, &[]);
        let tile = view.codon_tile(0, 4, 0, 12, &frame);
        let rows: Vec<&[u8]> = tile.codes.chunks(12).collect();
        assert_eq!(rows[0], b"MMMKKKLLLWWW");
        assert_eq!(rows[1], b"MMM***LLLWWW");
        assert_eq!(rows[2], b"MMM!!!LLLWWW");
        assert_eq!(rows[3], b"MMMKKKLLLXXX");
        assert_eq!(tile.phases, vec![0, 1, 2, 0, 1, 2, 0, 1, 2, 0, 1, 2]);
        assert_eq!(view.translate_at(1, 4, &frame), Some((*b"TAA", b'*')));
        assert_eq!(view.translate_at(0, 15, &frame), None);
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
        assert_eq!(view.translate_at(0, 8, &frame), None);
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
    fn test_stop_search_and_inclusive() {
        let (view, _dir) = open(">a\nTAAATGTAG\n>b\nATGTAAATG\n");
        let frame = CodonFrame::new(GeneticCodes::StandardCode, 0, &[]);
        assert_eq!(view.find_stop(&frame, 0, 0, true, false), Some((1, 3)));
        assert_eq!(view.find_stop(&frame, 0, 0, true, true), Some((0, 0)));
        assert_eq!(view.find_stop(&frame, 1, 8, false, true), Some((0, 6)));
        assert_eq!(view.next_stop(&frame, 0, 0, true), Some((1, 3)));
        assert_eq!(view.next_stop(&frame, 0, 6, true), None);
        assert_eq!(view.next_stop(&frame, 0, 6, false), Some((1, 3)));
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
