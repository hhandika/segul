//! Read alignments for interactive viewers.
//!
//! Residues are read on request in small tiles, so viewers only touch the
//! part of the alignment in view. FASTA files with regular line widths are
//! memory-mapped and indexed by byte offset, like `samtools faidx`. Other
//! files are parsed by SEGUL and kept in memory.
//!
//! # Example
//!
//! ```
//! use std::path::Path;
//! use segul_core::core::align::view::AlignmentView;
//! use segul_core::helper::types::{DataType, InputFmt};
//!
//! let path = Path::new("../../tests/files/simple.fas");
//! let view = AlignmentView::open(path, &InputFmt::Auto, &DataType::Ignore).unwrap();
//! let summary = view.summary();
//! assert_eq!(summary.names, vec!["ABCD", "CDEF"]);
//! assert!(summary.is_dna);
//! // The first three sites of both sequences, row after row.
//! assert_eq!(view.tile(0, 2, 0, 3), b"AGTATG".to_vec());
//! ```

use std::collections::HashMap;
use std::ffi::OsStr;
use std::fs::File;
use std::io::{BufRead, BufReader, Read};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};

use memchr::memchr;
use memmap2::Mmap;
use rayon::prelude::*;

use crate::helper::partition::{construct_partition_path, infer_partition_fmt};
use crate::helper::types::{DataType, InputFmt, Partition, PartitionFmt, SiteRange};
use crate::parser::fasta::Fasta;
use crate::parser::nexus::Nexus;
use crate::parser::partition::PartitionParser;
use crate::parser::phylip::Phylip;
use crate::stats::sequence::SiteTally;

mod codon;
mod edit;
mod report;

pub use codon::{CodonFrame, CodonTile, NO_CODON, NO_PHASE, StopSummary};

const DNA_CHARS: &[u8] = b"ACGTUNRYSWKMBDHV";
// Share of residues that must be nucleotide codes to call a file DNA.
const DNA_THRESHOLD: f64 = 0.9;
// Residues read from the start of each row to guess the data type.
const DNA_SAMPLE_PER_ROW: usize = 4096;
const DNA_SAMPLE_TOTAL: usize = 1 << 20;
// Sites between stored ungapped counts. Lookups scan at most this many.
const UNGAPPED_STEP: usize = 4096;
// Sites counted together for window statistics. Blocks are counted in
// parallel, only when a window over them is asked for, and then kept.
const STAT_BLOCK: usize = 4096;
const GAP: u8 = b'-';
const MISSING: u8 = b'?';

/// Names and shape of an open alignment.
#[derive(Debug, Clone, PartialEq)]
pub struct AlignmentSummary {
    pub names: Vec<String>,
    /// Residues in each row.
    pub lengths: Vec<usize>,
    /// Longest sequence length.
    pub length: usize,
    /// Whether every sequence has the same length.
    pub is_aligned: bool,
    /// Whether the sequences are DNA rather than amino acids.
    pub is_dna: bool,
}

/// Statistics of a run of sites, such as a window or partition.
#[derive(Debug, Clone, PartialEq)]
pub struct WindowStat {
    /// Zero-based first site.
    pub start: usize,
    /// Exclusive last site.
    pub end: usize,
    /// Share of cells that are gaps, missing data, or past a sequence's end.
    pub gap_fraction: f64,
    /// Share of sites with more than one residue, ignoring gaps and ambiguity
    /// codes.
    pub variable_fraction: f64,
    /// Share of parsimony-informative sites: at least two states, each in
    /// at least two rows. Ambiguity codes are ignored.
    pub informative_fraction: f64,
    /// Mean Shannon entropy of the sites, in bits, ignoring gaps and
    /// ambiguity codes. Sites without any other residue are left out.
    pub mean_entropy: f64,
    /// Share of G and C among A, C, G, and T. None for amino acids and where
    /// there are no bases.
    pub gc_fraction: Option<f64>,
    /// Share of residues that are ambiguity codes, such as N or X.
    pub ambiguous_fraction: f64,
}

/// Statistics of a whole alignment, defined as in `segul align summary`.
#[derive(Debug, Clone, PartialEq)]
pub struct AlignmentTotals {
    /// Sites with at least one residue other than gaps and ambiguity codes.
    /// The site shares below are out of these.
    pub sites: usize,
    /// Share of cells that are gaps, missing data, or past a sequence's end.
    pub gap_fraction: f64,
    pub variable_fraction: f64,
    pub informative_fraction: f64,
    /// Share of sites where every taxon has data.
    pub complete_fraction: f64,
    /// Mean Shannon entropy of the sites, in bits.
    pub mean_entropy: f64,
    /// Share of G and C among A, C, G, and T. None for amino acids and where
    /// there are no bases.
    pub gc_fraction: Option<f64>,
    /// Share of residues that are ambiguity codes, such as N or X.
    pub ambiguous_fraction: f64,
}

#[deprecated(since = "0.26.0", note = "Renamed to `WindowStat`")]
pub type ChunkStat = WindowStat;

// Taxon bins, site bins, and the occupancy grid counted for them.
type OccupancyCache = (usize, usize, Arc<Vec<f32>>);

/// An open sequence file. Residues are read on request.
pub struct AlignmentView {
    // Names and shape after edits.
    names: Vec<String>,
    lengths: Vec<usize>,
    length: usize,
    is_aligned: bool,
    is_dna: bool,
    store: Store,
    // The file, its format, and row lengths as read, before edits.
    path: PathBuf,
    input_fmt: InputFmt,
    source_lengths: Vec<usize>,
    // Rows and sites shown, and the edits that can be undone or redone.
    layout: edit::Layout,
    edits: edit::History,
    // Per-site counts of each STAT_BLOCK sites counted so far.
    site_blocks: RwLock<HashMap<usize, Arc<SiteBlock>>>,
    // Residues before every UNGAPPED_STEP sites, per row, built on first use.
    ungapped: Mutex<HashMap<usize, Vec<usize>>>,
    // Last occupancy grid, with its taxon and site bins.
    occupancy: Mutex<Option<OccupancyCache>>,
    // Stop codon counts of the last genetic code and segment layout.
    stops: Mutex<Option<Arc<codon::StopScan>>>,
}

impl AlignmentView {
    /// Opens a FASTA, NEXUS, or PHYLIP file. `InputFmt::Auto` infers the
    /// format from the extension. `DataType::Ignore` guesses DNA or amino
    /// acids from the residues; `Dna` and `Aa` set it.
    pub fn open(path: &Path, input_fmt: &InputFmt, datatype: &DataType) -> anyhow::Result<Self> {
        let input_fmt = match input_fmt {
            InputFmt::Auto => Self::format_of(path)?,
            other => *other,
        };
        let indexed = match input_fmt {
            InputFmt::Fasta => FastaIndex::build(path)?,
            _ => None,
        };
        let (names, store) = match indexed {
            Some(index) => (index.names, Store::Mapped(index.map, index.records)),
            None => Self::parse(path, &input_fmt)?,
        };
        let mut view = Self::new(names, store, path.to_path_buf(), input_fmt);
        match datatype {
            DataType::Dna => view.is_dna = true,
            DataType::Aa => view.is_dna = false,
            DataType::Ignore => (),
        }
        Ok(view)
    }

    /// Names and shape of the alignment.
    pub fn summary(&self) -> AlignmentSummary {
        AlignmentSummary {
            names: self.names.clone(),
            lengths: self.lengths.clone(),
            length: self.length,
            is_aligned: self.is_aligned,
            is_dna: self.is_dna,
        }
    }

    /// Number of sequences.
    pub fn rows(&self) -> usize {
        self.names.len()
    }

    /// Longest sequence length.
    pub fn length(&self) -> usize {
        self.length
    }

    /// Residues in `row`.
    pub fn row_len(&self, row: usize) -> usize {
        self.lengths[row]
    }

    /// Name of the sequence at `row`.
    pub fn name(&self, row: usize) -> &str {
        &self.names[row]
    }

    /// All sequence names, in file order.
    pub fn names(&self) -> &[String] {
        &self.names
    }

    /// Whether every sequence has the same length.
    pub fn is_aligned(&self) -> bool {
        self.is_aligned
    }

    /// Whether the sequences are DNA rather than amino acids.
    pub fn is_dna(&self) -> bool {
        self.is_dna
    }

    /// Upper-case residue at `site` of `row`, or none past the row's end.
    pub fn residue(&self, row: usize, site: usize) -> Option<u8> {
        if row < self.rows() && site < self.lengths[row] {
            Some(self.read_residue(row, site))
        } else {
            None
        }
    }

    /// Residues of `row_count` rows from `row_start`, `site_count` sites each
    /// from `site_start`, row after row. Cells past a row's end are zero.
    pub fn tile(
        &self,
        row_start: usize,
        row_count: usize,
        site_start: usize,
        site_count: usize,
    ) -> Vec<u8> {
        let rows = row_start.min(self.rows())..(row_start + row_count).min(self.rows());
        let mut out = vec![0u8; rows.len() * site_count];
        for (row, cells) in rows.zip(out.chunks_exact_mut(site_count.max(1))) {
            self.read(row, site_start, cells);
        }
        out
    }

    /// Residues of `rows` at `width` evenly spaced sites, row after row, for
    /// an overview. Cells past a row's end are zero.
    pub fn sample(&self, rows: &[usize], width: usize) -> Vec<u8> {
        let mut out = vec![0u8; rows.len() * width];
        for (&row, cells) in rows.iter().zip(out.chunks_exact_mut(width.max(1))) {
            if row >= self.rows() {
                continue;
            }
            for (x, cell) in cells.iter_mut().enumerate() {
                let site = x * self.length / width;
                if site < self.lengths[row] {
                    *cell = self.read_residue(row, site);
                }
            }
        }
        out
    }

    /// Gap and variable-site shares of up to `count` windows of `window_size`
    /// sites, from window `first`. Only the sites of those windows are read;
    /// their counts are kept, so later calls and other window sizes reuse them.
    pub fn window_stats(&self, window_size: usize, first: usize, count: usize) -> Vec<WindowStat> {
        let size = window_size.max(1);
        let start = first.saturating_mul(size).min(self.length);
        let end = first
            .saturating_add(count)
            .saturating_mul(size)
            .min(self.length);
        if start >= end {
            return Vec::new();
        }
        let blocks = self.site_blocks(start..end);
        let first_block = start / STAT_BLOCK;
        (start..end)
            .step_by(size)
            .map(|window_start| {
                let window_end = (window_start + size).min(end);
                self.stat_of(&blocks, first_block, window_start, window_end)
            })
            .collect()
    }

    /// Gap and variable-site shares of sites `start..end`, such as one
    /// partition. Counts are shared with `window_stats`.
    pub fn range_stats(&self, start: usize, end: usize) -> WindowStat {
        let end = end.min(self.length);
        let start = start.min(end);
        if start == end {
            return SiteSums::default().window(start, end, self.rows(), self.is_dna);
        }
        let blocks = self.site_blocks(start..end);
        self.stat_of(&blocks, start / STAT_BLOCK, start, end)
    }

    #[deprecated(since = "0.26.0", note = "Renamed to `window_stats`")]
    pub fn chunk_stats(&self, chunk_size: usize, first: usize, count: usize) -> Vec<WindowStat> {
        self.window_stats(chunk_size, first, count)
    }

    /// Statistics of the whole alignment split into `bins` runs of sites as
    /// even as possible, for an overview graph. Site occupancy, the share
    /// of taxa with data, is `1.0 - gap_fraction`. Counts are shared with
    /// `window_stats`.
    pub fn site_profile(&self, bins: usize) -> Vec<WindowStat> {
        let bins = bins.min(self.length);
        if bins == 0 {
            return Vec::new();
        }
        let blocks = self.site_blocks(0..self.length);
        (0..bins)
            .map(|i| {
                let start = i * self.length / bins;
                let end = (i + 1) * self.length / bins;
                self.stat_of(&blocks, 0, start, end)
            })
            .collect()
    }

    /// Statistics of the whole alignment. Counts are shared with
    /// `window_stats`.
    pub fn totals(&self) -> AlignmentTotals {
        let blocks = self.site_blocks(0..self.length);
        let sums = self.sum_sites(&blocks, 0, 0, self.length);
        AlignmentTotals {
            sites: sums.counted,
            gap_fraction: share(sums.gaps, self.length as u64 * self.rows() as u64),
            variable_fraction: share(sums.variable as u64, sums.counted as u64),
            informative_fraction: share(sums.informative as u64, sums.counted as u64),
            complete_fraction: share(sums.complete as u64, sums.counted as u64),
            mean_entropy: sums.mean_entropy(),
            gc_fraction: sums.gc_fraction(self.is_dna),
            ambiguous_fraction: sums.ambiguous_fraction(self.length, self.rows()),
        }
    }

    /// Share of cells with data in each taxon bin and site bin, bin row
    /// after bin row, for a missing-data map. Taxa and sites are split into
    /// runs as even as possible; bins are capped at the taxa and sites
    /// there are. Gaps, missing data, and cells past a row's end count as
    /// no data. The last grid is kept, so redraws reuse it.
    pub fn occupancy_grid(&self, row_bins: usize, site_bins: usize) -> Arc<Vec<f32>> {
        let row_bins = row_bins.min(self.rows());
        let site_bins = site_bins.min(self.length);
        if let Ok(cache) = self.occupancy.lock()
            && let Some((rows, sites, grid)) = cache.as_ref()
            && (*rows, *sites) == (row_bins, site_bins)
        {
            return Arc::clone(grid);
        }
        let grid = Arc::new(self.count_occupancy(row_bins, site_bins));
        if let Ok(mut cache) = self.occupancy.lock() {
            *cache = Some((row_bins, site_bins, Arc::clone(&grid)));
        }
        grid
    }

    /// One-based position of `site` in `row` without gaps, or none on a gap.
    pub fn ungapped_position(&self, row: usize, site: usize) -> Option<usize> {
        if row >= self.rows() || site >= self.lengths[row] {
            return None;
        }
        if is_gap(self.read_residue(row, site)) {
            return None;
        }
        let step = site / UNGAPPED_STEP;
        let before = {
            let mut cache = self.ungapped.lock().ok()?;
            let counts = cache
                .entry(row)
                .or_insert_with(|| self.ungapped_counts(row));
            counts[step]
        };
        let start = step * UNGAPPED_STEP;
        let mut cells = vec![0u8; site + 1 - start];
        self.read(row, start, &mut cells);
        let residues = cells.iter().filter(|&&c| !is_gap(c)).count();
        Some(before + residues)
    }

    /// Rows in FASTA format, in alignment order.
    pub fn fasta(&self, rows: &[usize]) -> String {
        let mut rows: Vec<usize> = rows.iter().copied().filter(|&r| r < self.rows()).collect();
        rows.sort_unstable();
        rows.dedup();
        let mut out = String::new();
        for row in rows {
            let mut cells = vec![0u8; self.lengths[row]];
            self.read(row, 0, &mut cells);
            out.push('>');
            out.push_str(&self.names[row]);
            out.push('\n');
            out.push_str(&String::from_utf8_lossy(&cells));
            out.push('\n');
        }
        out
    }

    fn new(names: Vec<String>, store: Store, path: PathBuf, input_fmt: InputFmt) -> Self {
        let lengths: Vec<usize> = (0..names.len()).map(|row| store.len(row)).collect();
        let length = lengths.iter().copied().max().unwrap_or(0);
        let is_aligned = lengths.iter().all(|&l| l == length);
        let is_dna = Self::guess_dna(&store, &lengths);
        let layout = edit::Layout::new(names.clone(), length);
        Self {
            names,
            source_lengths: lengths.clone(),
            lengths,
            length,
            is_aligned,
            is_dna,
            store,
            path,
            input_fmt,
            edits: edit::History::new(layout.clone()),
            layout,
            site_blocks: RwLock::new(HashMap::new()),
            ungapped: Mutex::new(HashMap::new()),
            occupancy: Mutex::new(None),
            stops: Mutex::new(None),
        }
    }

    // Residues of edited `row` from edited `site` into `out`, stopping at
    // the row's end.
    fn read(&self, row: usize, site: usize, out: &mut [u8]) {
        self.layout.read(&self.store, row, site, out);
    }

    // Residue at edited `site` of edited `row`, which must hold it.
    fn read_residue(&self, row: usize, site: usize) -> u8 {
        self.layout.residue(&self.store, row, site)
    }

    fn format_of(path: &Path) -> anyhow::Result<InputFmt> {
        let ext = path
            .extension()
            .and_then(OsStr::to_str)
            .map(str::to_ascii_lowercase)
            .unwrap_or_default();
        match ext.as_str() {
            "fa" | "fasta" | "fna" | "fsa" | "fas" => Ok(InputFmt::Fasta),
            "nex" | "nxs" | "nexus" => Ok(InputFmt::Nexus),
            "phy" | "phylip" | "ph" => Ok(InputFmt::Phylip),
            _ => anyhow::bail!(
                "Failed to infer the format of {}. Use a FASTA, NEXUS, or PHYLIP extension",
                path.display()
            ),
        }
    }

    fn parse(path: &Path, input_fmt: &InputFmt) -> anyhow::Result<(Vec<String>, Store)> {
        if !path.is_file() {
            anyhow::bail!("Failed to open {}: no such file", path.display());
        }
        let datatype = DataType::Ignore;
        let matrix = match input_fmt {
            InputFmt::Fasta => {
                let mut fasta = Fasta::new(path, &datatype);
                fasta.try_parse()?;
                fasta.matrix
            }
            InputFmt::Nexus => {
                let mut nexus = Nexus::new(path, &datatype);
                nexus.try_parse()?;
                nexus.matrix
            }
            InputFmt::Phylip => {
                let mut phylip = Phylip::new(path, &datatype);
                phylip.try_parse()?;
                phylip.matrix
            }
            InputFmt::Auto => return Self::parse(path, &Self::format_of(path)?),
        };
        let mut names = Vec::with_capacity(matrix.len());
        let mut rows = Vec::with_capacity(matrix.len());
        for (name, mut seq) in matrix.into_rows() {
            seq.make_ascii_uppercase();
            names.push(name);
            rows.push(seq);
        }
        Ok((names, Store::Memory(rows)))
    }

    // Guesses the data type from the start of each row.
    fn guess_dna(store: &Store, lengths: &[usize]) -> bool {
        let per_row = (DNA_SAMPLE_TOTAL / lengths.len().max(1)).clamp(1, DNA_SAMPLE_PER_ROW);
        let mut residues = 0usize;
        let mut nucleotides = 0usize;
        let mut cells = Vec::new();
        for (row, &len) in lengths.iter().enumerate() {
            cells.resize(len.min(per_row), 0);
            store.read(row, 0, &mut cells);
            for &c in &cells {
                if c == GAP || c == MISSING || c == b'.' {
                    continue;
                }
                residues += 1;
                if DNA_CHARS.contains(&c) {
                    nucleotides += 1;
                }
            }
        }
        residues == 0 || nucleotides as f64 / residues as f64 >= DNA_THRESHOLD
    }

    // Counts of every block over `sites`, in order, counting missing ones in
    // parallel.
    fn site_blocks(&self, sites: Range<usize>) -> Vec<Arc<SiteBlock>> {
        let ids = sites.start / STAT_BLOCK..sites.end.div_ceil(STAT_BLOCK);
        let missing: Vec<usize> = match self.site_blocks.read() {
            Ok(cache) => ids.clone().filter(|id| !cache.contains_key(id)).collect(),
            Err(_) => ids.clone().collect(),
        };
        let counted: Vec<(usize, Arc<SiteBlock>)> = missing
            .into_par_iter()
            .map(|id| (id, Arc::new(self.count_block(id))))
            .collect();
        let mut cache = match self.site_blocks.write() {
            Ok(cache) => cache,
            Err(poisoned) => poisoned.into_inner(),
        };
        cache.extend(counted);
        ids.map(|id| Arc::clone(&cache[&id])).collect()
    }

    fn count_block(&self, id: usize) -> SiteBlock {
        let start = id * STAT_BLOCK;
        let width = self.length.saturating_sub(start).min(STAT_BLOCK);
        let rows = self.rows() as u32;
        let mut tally = SiteTally::new(self.is_dna, width);
        let mut cells = vec![0u8; width];
        for (row, &len) in self.lengths.iter().enumerate() {
            let cells = &mut cells[..len.saturating_sub(start).min(width)];
            self.read(row, start, cells);
            tally.add_row(cells);
        }
        let mut block = SiteBlock::with_capacity(width);
        for site in 0..width {
            let content = tally.content(site);
            // Sites past a row's end count as gaps.
            block.gaps.push(rows - content.filled);
            block.counted.push(content.states > 0);
            block.variable.push(content.states > 1);
            block.informative.push(content.shared_states > 1);
            block.entropy.push(content.entropy);
            block.ambiguous.push(content.ambiguous);
            if self.is_dna {
                let (gc, bases) = tally.gc(site);
                block.gc.push(gc);
                block.other.push(content.filled - content.ambiguous - bases);
            }
        }
        block.drop_empty();
        block
    }

    // Shares of sites `start..end` from `blocks`, which begin at block
    // `first_block` and cover the range.
    fn stat_of(
        &self,
        blocks: &[Arc<SiteBlock>],
        first_block: usize,
        start: usize,
        end: usize,
    ) -> WindowStat {
        self.sum_sites(blocks, first_block, start, end)
            .window(start, end, self.rows(), self.is_dna)
    }

    fn sum_sites(
        &self,
        blocks: &[Arc<SiteBlock>],
        first_block: usize,
        start: usize,
        end: usize,
    ) -> SiteSums {
        let rows = self.rows() as u64;
        let mut sums = SiteSums::default();
        let mut site = start;
        while site < end {
            let block = &blocks[site / STAT_BLOCK - first_block];
            let block_start = site / STAT_BLOCK * STAT_BLOCK;
            let to = end.min(block_start + STAT_BLOCK);
            sums.add(block, site - block_start..to - block_start, rows);
            site = to;
        }
        sums
    }

    // Data share per taxon bin and site bin, reading each row once.
    fn count_occupancy(&self, row_bins: usize, site_bins: usize) -> Vec<f32> {
        if row_bins == 0 || site_bins == 0 {
            return Vec::new();
        }
        let rows = self.rows();
        let length = self.length;
        (0..row_bins)
            .into_par_iter()
            .flat_map_iter(|bin| {
                let row_range = bin * rows / row_bins..(bin + 1) * rows / row_bins;
                let mut filled = vec![0u64; site_bins];
                let mut cells = vec![0u8; STAT_BLOCK];
                for row in row_range.clone() {
                    let len = self.lengths[row];
                    let mut start = 0;
                    while start < len {
                        let end = (start + STAT_BLOCK).min(len);
                        let cells = &mut cells[..end - start];
                        self.read(row, start, cells);
                        for (i, &code) in cells.iter().enumerate() {
                            if !is_gap(code) {
                                filled[(start + i) * site_bins / length] += 1;
                            }
                        }
                        start = end;
                    }
                }
                let taxa = row_range.len() as u64;
                (0..site_bins).map(move |i| {
                    let sites = ((i + 1) * length / site_bins - i * length / site_bins) as u64;
                    filled[i] as f32 / (taxa * sites).max(1) as f32
                })
            })
            .collect()
    }

    fn ungapped_counts(&self, row: usize) -> Vec<usize> {
        let len = self.lengths[row];
        let mut counts = Vec::with_capacity(len / UNGAPPED_STEP + 1);
        let mut cells = vec![0u8; UNGAPPED_STEP];
        let mut total = 0;
        let mut start = 0;
        loop {
            counts.push(total);
            if start >= len {
                break;
            }
            let end = (start + UNGAPPED_STEP).min(len);
            let cells = &mut cells[..end - start];
            self.read(row, start, cells);
            total += cells.iter().filter(|&&c| !is_gap(c)).count();
            start = end;
        }
        counts
    }
}

/// Whether `code` is a gap or missing data.
pub fn is_gap(code: u8) -> bool {
    code == GAP || code == MISSING
}

/// Partitions of a concatenated alignment, read from a NEXUS sets block in
/// the alignment or from a `<name>_partition` file next to it.
#[derive(Debug, Clone, PartialEq)]
pub struct PartitionTrack {
    /// File the partitions were read from.
    pub source: PathBuf,
    /// Whether the partitions came from the alignment file itself.
    pub is_embedded: bool,
    /// Partitions in file order, without those past the alignment's end.
    pub partitions: Vec<Partition>,
    /// Bands of sites in order, without overlaps.
    pub blocks: Vec<PartitionBlock>,
}

/// Sites drawn as one band. Partitions that interleave, such as codon
/// positions of a gene, share one block over their whole span.
#[derive(Debug, Clone, PartialEq)]
pub struct PartitionBlock {
    /// Zero-based first site.
    pub start: usize,
    /// Exclusive last site.
    pub end: usize,
    /// Partition name, or the shared prefix of interleaved partitions.
    pub name: String,
    /// Indices into `PartitionTrack::partitions`.
    pub partitions: Vec<usize>,
}

impl PartitionTrack {
    /// Finds the partitions of `alignment`, which has `length` sites. Returns
    /// none when there are no partitions, and an error when a partition file
    /// exists but cannot be read.
    pub fn detect(alignment: &Path, length: usize) -> anyhow::Result<Option<Self>> {
        if matches!(AlignmentView::format_of(alignment), Ok(InputFmt::Nexus))
            && let Some(partitions) = Self::read_embedded(alignment)?
        {
            return Ok(Self::new(alignment.to_path_buf(), true, partitions, length));
        }
        for fmt in [PartitionFmt::Nexus, PartitionFmt::Raxml] {
            let path = construct_partition_path(alignment, &fmt);
            if !path.is_file() {
                continue;
            }
            let fmt = infer_partition_fmt(&path)?;
            let partitions = PartitionParser::new(&path, &fmt, true).try_parse()?;
            return Ok(Self::new(path, false, partitions, length));
        }
        Ok(None)
    }

    /// Builds the track from `partitions`, dropping sites past `length`.
    /// Returns none when no partition falls within the alignment.
    pub fn new(
        source: PathBuf,
        is_embedded: bool,
        partitions: Vec<Partition>,
        length: usize,
    ) -> Option<Self> {
        let partitions: Vec<Partition> = partitions
            .into_iter()
            .filter(|p| p.start >= 1 && p.start <= length)
            .collect();
        let mut spans: Vec<(usize, usize, usize)> = partitions
            .iter()
            .enumerate()
            .flat_map(|(i, p)| {
                p.effective_ranges()
                    .iter()
                    .filter(|r| r.start >= 1 && r.start <= length)
                    .map(|r| (r.start - 1, r.end.min(length), i))
                    .collect::<Vec<_>>()
            })
            .collect();
        spans.sort_unstable();
        let mut blocks: Vec<PartitionBlock> = Vec::new();
        for (start, end, index) in spans {
            match blocks.last_mut() {
                Some(block) if start < block.end => {
                    block.end = block.end.max(end);
                    if !block.partitions.contains(&index) {
                        block.partitions.push(index);
                    }
                }
                _ => blocks.push(PartitionBlock {
                    start,
                    end,
                    name: String::new(),
                    partitions: vec![index],
                }),
            }
        }
        if blocks.is_empty() {
            return None;
        }
        for block in &mut blocks {
            block.name = Self::block_name(&partitions, &block.partitions);
        }
        Some(Self {
            source,
            is_embedded,
            partitions,
            blocks,
        })
    }

    /// The partitions after sites are removed, leaving `length` of them.
    /// `new_site` gives the new position of a zero-based site, or none when it
    /// was removed. Partitions without sites left are dropped.
    pub(crate) fn remap(
        &self,
        length: usize,
        new_site: impl Fn(usize) -> Option<usize>,
    ) -> Option<Self> {
        let partitions = self
            .partitions
            .iter()
            .filter_map(|partition| {
                let ranges: Vec<SiteRange> = partition
                    .effective_ranges()
                    .iter()
                    .flat_map(|range| Self::remap_range(range, &new_site))
                    .collect();
                (!ranges.is_empty()).then(|| {
                    Partition::from_ranges(&partition.gene, ranges, partition.model.clone())
                })
            })
            .collect();
        Self::new(self.source.clone(), self.is_embedded, partitions, length)
    }

    // Sites left of one-based `range`. Codon position ranges keep their step
    // where deletions allow.
    fn remap_range(range: &SiteRange, new_site: impl Fn(usize) -> Option<usize>) -> Vec<SiteRange> {
        let step = range.step.max(1);
        let mut ranges: Vec<SiteRange> = Vec::new();
        let sites = (range.start.max(1) - 1..range.end).step_by(step);
        for site in sites.filter_map(new_site) {
            let site = site + 1;
            match ranges.last_mut() {
                Some(last) if site == last.end + step => last.end = site,
                _ => ranges.push(SiteRange::with_step(site, site, step)),
            }
        }
        ranges
    }

    /// Number of blocks.
    pub fn len(&self) -> usize {
        self.blocks.len()
    }

    /// Whether the track has no blocks.
    pub fn is_empty(&self) -> bool {
        self.blocks.is_empty()
    }

    /// Block holding zero-based `site`.
    pub fn block_at(&self, site: usize) -> Option<usize> {
        let index = self
            .blocks
            .partition_point(|b| b.start <= site)
            .checked_sub(1)?;
        (site < self.blocks[index].end).then_some(index)
    }

    /// Partition holding zero-based `site`.
    pub fn partition_at(&self, site: usize) -> Option<usize> {
        let block = &self.blocks[self.block_at(site)?];
        let site = site + 1;
        block.partitions.iter().copied().find(|&i| {
            self.partitions[i].effective_ranges().iter().any(|r| {
                site >= r.start && site <= r.end && (site - r.start).is_multiple_of(r.step.max(1))
            })
        })
    }

    /// Blocks overlapping sites `start..end`.
    pub fn blocks_in(&self, start: usize, end: usize) -> &[PartitionBlock] {
        let first = self.blocks.partition_point(|b| b.end <= start);
        let last = self.blocks.partition_point(|b| b.start < end);
        &self.blocks[first..last.max(first)]
    }

    /// First block starting after `site`.
    pub fn next_block(&self, site: usize) -> Option<usize> {
        let index = self.blocks.partition_point(|b| b.start <= site);
        (index < self.blocks.len()).then_some(index)
    }

    /// Last block starting before `site`.
    pub fn prev_block(&self, site: usize) -> Option<usize> {
        self.blocks
            .partition_point(|b| b.start < site)
            .checked_sub(1)
    }

    /// Index of the block named `name`, ignoring case.
    pub fn find(&self, name: &str) -> Option<usize> {
        self.blocks
            .iter()
            .position(|b| b.name.eq_ignore_ascii_case(name))
            .or_else(|| {
                let index = self
                    .partitions
                    .iter()
                    .position(|p| p.gene.eq_ignore_ascii_case(name))?;
                self.blocks
                    .iter()
                    .position(|b| b.partitions.contains(&index))
            })
    }

    // Reads only the part of a NEXUS alignment after its matrix, so large
    // files are not loaded twice.
    fn read_embedded(path: &Path) -> anyhow::Result<Option<Vec<Partition>>> {
        let mut reader = BufReader::new(File::open(path)?);
        let mut line = Vec::new();
        let mut tail = Vec::new();
        loop {
            line.clear();
            if reader.read_until(b'\n', &mut line)? == 0 {
                return Ok(None);
            }
            let lower = line.trim_ascii_start().to_ascii_lowercase();
            if lower.starts_with(b"begin sets") || lower.starts_with(b"begin assumptions") {
                tail.extend_from_slice(&line);
                break;
            }
        }
        reader.read_to_end(&mut tail)?;
        let text = String::from_utf8_lossy(&tail);
        let lower = text.to_ascii_lowercase();
        // An empty sets block holds no partitions.
        if !lower.contains("charset") && !lower.contains("charpartition") {
            return Ok(None);
        }
        let partitions = PartitionParser::new(path, &PartitionFmt::Nexus, true)
            .try_parse_nexus_from(&mut text.as_bytes())?;
        Ok(Some(partitions))
    }

    fn block_name(partitions: &[Partition], indices: &[usize]) -> String {
        let first = &partitions[indices[0]].gene;
        if indices.len() == 1 {
            return first.clone();
        }
        let mut prefix = first.as_str();
        for &i in &indices[1..] {
            let gene = &partitions[i].gene;
            let shared = prefix
                .char_indices()
                .zip(gene.chars())
                .find(|((_, a), b)| a != b)
                .map_or(prefix.len().min(gene.len()), |((at, _), _)| at);
            prefix = &prefix[..shared];
        }
        // Cut at a separator so `gene_Subset1` and `gene_Subset2` give `gene`.
        let is_separator = |c: char| matches!(c, '_' | '-' | '.');
        let at_boundary = indices.iter().all(|&i| {
            let gene = &partitions[i].gene;
            gene[prefix.len()..].chars().next().is_none_or(is_separator)
        });
        if !at_boundary {
            prefix = prefix.rfind(is_separator).map_or("", |at| &prefix[..at]);
        }
        let prefix = prefix.trim_end_matches(is_separator);
        if prefix.is_empty() {
            format!("{} +{}", first, indices.len() - 1)
        } else {
            prefix.to_string()
        }
    }
}

/// Per-site counts of a block of sites, behind the window statistics.
/// Counts that are zero at every site are kept as empty vectors.
struct SiteBlock {
    /// Rows with a gap, missing data, or no residue at each site.
    gaps: Vec<u32>,
    /// Whether a site holds any residue besides ambiguity codes.
    counted: Vec<bool>,
    /// Whether a site holds more than one residue.
    variable: Vec<bool>,
    /// Whether a site is parsimony informative.
    informative: Vec<bool>,
    /// Shannon entropy, in bits.
    entropy: Vec<f32>,
    /// Rows with an ambiguity code.
    ambiguous: Vec<u32>,
    /// Rows with G or C. DNA only.
    gc: Vec<u32>,
    /// Rows with a residue that is neither a base nor an ambiguity code. DNA
    /// only.
    other: Vec<u32>,
}

impl SiteBlock {
    fn with_capacity(width: usize) -> Self {
        Self {
            gaps: Vec::with_capacity(width),
            counted: Vec::with_capacity(width),
            variable: Vec::with_capacity(width),
            informative: Vec::with_capacity(width),
            entropy: Vec::with_capacity(width),
            ambiguous: Vec::with_capacity(width),
            gc: Vec::new(),
            other: Vec::new(),
        }
    }

    // Ambiguity codes and unusual characters are rare, so most blocks of a
    // long alignment need no counts of them.
    fn drop_empty(&mut self) {
        for counts in [&mut self.ambiguous, &mut self.gc, &mut self.other] {
            if counts.iter().all(|&c| c == 0) {
                *counts = Vec::new();
            }
        }
    }
}

/// Counts added up over a run of sites.
#[derive(Default)]
struct SiteSums {
    gaps: u64,
    counted: usize,
    variable: usize,
    informative: usize,
    complete: usize,
    entropy: f64,
    ambiguous: u64,
    gc: u64,
    bases: u64,
}

impl SiteSums {
    fn add(&mut self, block: &SiteBlock, range: Range<usize>, rows: u64) {
        let sum = |counts: &[u32]| -> u64 {
            counts
                .get(range.clone())
                .map_or(0, |c| c.iter().map(|&n| u64::from(n)).sum())
        };
        let count = |flags: &[bool]| flags[range.clone()].iter().filter(|&&f| f).count();
        let gaps = sum(&block.gaps);
        let ambiguous = sum(&block.ambiguous);
        self.gaps += gaps;
        self.ambiguous += ambiguous;
        self.gc += sum(&block.gc);
        self.bases += rows * range.len() as u64 - gaps - ambiguous - sum(&block.other);
        self.counted += count(&block.counted);
        self.variable += count(&block.variable);
        self.informative += count(&block.informative);
        self.complete += range
            .clone()
            .filter(|&i| block.counted[i] && block.gaps[i] == 0)
            .count();
        self.entropy += block.entropy[range]
            .iter()
            .map(|&e| f64::from(e))
            .sum::<f64>();
    }

    fn window(&self, start: usize, end: usize, rows: usize, is_dna: bool) -> WindowStat {
        let sites = end - start;
        WindowStat {
            start,
            end,
            gap_fraction: share(self.gaps, sites as u64 * rows as u64),
            variable_fraction: share(self.variable as u64, sites as u64),
            informative_fraction: share(self.informative as u64, sites as u64),
            mean_entropy: self.mean_entropy(),
            gc_fraction: self.gc_fraction(is_dna),
            ambiguous_fraction: self.ambiguous_fraction(sites, rows),
        }
    }

    fn mean_entropy(&self) -> f64 {
        self.entropy / self.counted.max(1) as f64
    }

    fn gc_fraction(&self, is_dna: bool) -> Option<f64> {
        (is_dna && self.bases > 0).then(|| share(self.gc, self.bases))
    }

    fn ambiguous_fraction(&self, sites: usize, rows: usize) -> f64 {
        let cells = sites as u64 * rows as u64;
        share(self.ambiguous, cells - self.gaps)
    }
}

// `count / total`, or zero when `total` is zero.
fn share(count: u64, total: u64) -> f64 {
    if total == 0 {
        0.0
    } else {
        count as f64 / total as f64
    }
}

/// Where residues are read from.
enum Store {
    /// A memory-mapped FASTA file and where each sequence sits in it.
    Mapped(Mmap, Vec<FastaRecord>),
    /// Upper-case residues parsed by SEGUL, one row per taxon.
    Memory(Vec<Vec<u8>>),
}

impl Store {
    fn len(&self, row: usize) -> usize {
        match self {
            Store::Mapped(_, records) => records[row].len,
            Store::Memory(rows) => rows[row].len(),
        }
    }

    fn residue(&self, row: usize, site: usize) -> u8 {
        match self {
            Store::Mapped(map, records) => map[records[row].offset_of(site)].to_ascii_uppercase(),
            Store::Memory(rows) => rows[row][site],
        }
    }

    /// Copies upper-case residues of `row` from `site` into `out`, stopping
    /// at the row's end.
    fn read(&self, row: usize, site: usize, out: &mut [u8]) {
        match self {
            Store::Mapped(map, records) => records[row].read(map, site, out),
            Store::Memory(rows) => {
                let seq = &rows[row];
                if site < seq.len() {
                    let n = out.len().min(seq.len() - site);
                    out[..n].copy_from_slice(&seq[site..site + n]);
                }
            }
        }
    }
}

/// A sequence in a FASTA file, laid out like a `samtools faidx` record.
#[derive(Debug, PartialEq)]
struct FastaRecord {
    /// Byte offset of the first residue.
    offset: usize,
    /// Residues in the sequence.
    len: usize,
    /// Residues on every full line.
    line_bases: usize,
    /// Bytes on every full line, including the line ending.
    line_bytes: usize,
}

impl FastaRecord {
    fn offset_of(&self, site: usize) -> usize {
        self.offset + site / self.line_bases * self.line_bytes + site % self.line_bases
    }

    fn read(&self, map: &[u8], site: usize, out: &mut [u8]) {
        let end = (site + out.len()).min(self.len);
        let mut site = site;
        let mut written = 0;
        while site < end {
            let in_line = site % self.line_bases;
            let take = (self.line_bases - in_line).min(end - site);
            let from = self.offset_of(site);
            let cells = &mut out[written..written + take];
            cells.copy_from_slice(&map[from..from + take]);
            cells.make_ascii_uppercase();
            site += take;
            written += take;
        }
    }
}

/// Byte offsets of every sequence in a FASTA file.
struct FastaIndex {
    map: Mmap,
    names: Vec<String>,
    records: Vec<FastaRecord>,
}

impl FastaIndex {
    /// Indexes a FASTA file, or none when its lines are too irregular to
    /// index, such as wrapped lines of different widths.
    fn build(path: &Path) -> anyhow::Result<Option<FastaIndex>> {
        let file = File::open(path)
            .map_err(|e| anyhow::anyhow!("Failed to open {}: {e}", path.display()))?;
        if file.metadata()?.len() == 0 {
            anyhow::bail!("Failed to read {}: the file is empty", path.display());
        }
        // SAFETY: the map is only read. Changing the file while it is open
        // shows changed residues; viewers reopen files to refresh them.
        let map = unsafe { Mmap::map(&file)? };
        Ok(Self::scan(&map).map(|(names, records)| FastaIndex {
            map,
            names,
            records,
        }))
    }

    fn scan(bytes: &[u8]) -> Option<(Vec<String>, Vec<FastaRecord>)> {
        let mut names = Vec::new();
        let mut records = Vec::new();
        let mut lines = Lines { bytes, pos: 0 };
        let mut next = lines.next();
        // Blank lines before the first header.
        while next
            .as_ref()
            .is_some_and(|l| l.content.trim_ascii().is_empty())
        {
            next = lines.next();
        }
        while let Some(header) = next {
            let id = header.content.strip_prefix(b">")?;
            names.push(String::from_utf8_lossy(id.trim_ascii()).into_owned());
            let (record, after) = Self::record(&mut lines)?;
            records.push(record);
            next = after;
        }
        if records.is_empty() {
            return None;
        }
        Some((names, records))
    }

    // Reads the sequence lines after a header, returning the record and the
    // next header.
    fn record<'a>(lines: &mut Lines<'a>) -> Option<(FastaRecord, Option<Line<'a>>)> {
        let mut record = FastaRecord {
            offset: lines.pos,
            len: 0,
            line_bases: 0,
            line_bytes: 0,
        };
        // A line shorter than the first ends the sequence.
        let mut is_closed = false;
        for line in lines.by_ref() {
            let bases = line.content.len();
            if line.content.first() == Some(&b'>') {
                if record.line_bases == 0 {
                    record.line_bases = 1;
                }
                return Some((record, Some(line)));
            }
            if bases == 0 {
                is_closed = true;
                continue;
            }
            let is_padded = line.content[0].is_ascii_whitespace()
                || line.content[bases - 1].is_ascii_whitespace();
            if is_closed || is_padded {
                return None;
            }
            if record.line_bases == 0 {
                record.offset = line.start;
                record.line_bases = bases;
                record.line_bytes = line.bytes;
            } else {
                // The last line of a file may have no line ending.
                let ending = line.bytes - bases;
                let is_other_ending =
                    ending != 0 && ending != record.line_bytes - record.line_bases;
                if bases > record.line_bases || is_other_ending {
                    return None;
                }
            }
            if bases < record.line_bases {
                is_closed = true;
            }
            record.len += bases;
        }
        if record.line_bases == 0 {
            record.line_bases = 1;
        }
        Some((record, None))
    }
}

/// A line of a file, without its line ending.
struct Line<'a> {
    start: usize,
    content: &'a [u8],
    /// Bytes including the line ending.
    bytes: usize,
}

struct Lines<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Iterator for Lines<'a> {
    type Item = Line<'a>;

    fn next(&mut self) -> Option<Line<'a>> {
        if self.pos >= self.bytes.len() {
            return None;
        }
        let start = self.pos;
        let rest = &self.bytes[start..];
        let (mut content, bytes) = match memchr(b'\n', rest) {
            Some(i) => (&rest[..i], i + 1),
            None => (rest, rest.len()),
        };
        if let Some(stripped) = content.strip_suffix(b"\r") {
            content = stripped;
        }
        self.pos += bytes;
        Some(Line {
            start,
            content,
            bytes,
        })
    }
}

#[cfg(test)]
mod test {
    use super::*;
    use crate::helper::sequence::SeqParser;

    use std::fs;

    use tempfile::TempDir;

    fn rows(view: &AlignmentView) -> Vec<Vec<u8>> {
        let width = view.length;
        let tile = view.tile(0, view.rows(), 0, width);
        tile.chunks(width.max(1))
            .zip(&view.lengths)
            .map(|(row, &len)| row[..len].to_vec())
            .collect()
    }

    // The view comes first so it drops before the directory; Windows cannot
    // remove a mapped file.
    fn open(name: &str, content: &str) -> (AlignmentView, TempDir) {
        let dir = TempDir::with_prefix("view").expect("Failed creating a temp dir");
        let path = dir.path().join(name);
        fs::write(&path, content).expect("Failed writing a temp file");
        let view = AlignmentView::open(&path, &InputFmt::Auto, &DataType::Ignore)
            .expect("Failed opening a temp file");
        (view, dir)
    }

    #[test]
    fn test_open_fasta() {
        let path = Path::new("../../tests/files/simple.fas");
        let view = AlignmentView::open(path, &InputFmt::Auto, &DataType::Ignore)
            .expect("Failed loading fixture");
        let summary = view.summary();
        assert!(matches!(view.store, Store::Mapped(..)));
        assert_eq!(summary.names, vec!["ABCD", "CDEF"]);
        assert_eq!(rows(&view)[0], b"AGTATG".to_vec());
        assert_eq!(summary.length, 6);
        assert!(summary.is_aligned);
        assert!(summary.is_dna);
    }

    #[test]
    fn test_open_nexus_fixture() {
        let path = Path::new("../../tests/files/alignments/gene_1.nex");
        let view = AlignmentView::open(path, &InputFmt::Nexus, &DataType::Dna)
            .expect("Failed loading fixture");
        assert!(matches!(view.store, Store::Memory(..)));
        assert!(view.rows() > 0);
        assert!(view.is_aligned());
    }

    #[test]
    fn test_index_matches_segul() {
        let cases = [
            ("single.fas", ">a\nacgt-a\n>b desc\nACGTTA\n"),
            ("wrapped.fas", ">a\nACG\nTAC\nG\n>b\nACG\nTAC\nGT\n\n"),
            ("crlf.fas", ">a\r\nACG\r\nTA\r\n>b\r\nAC-\r\nTA\r\n"),
            ("ragged.fas", ">a\nACGTACGT\n>b\nAC\n>c\n\n"),
            ("no_newline.fas", ">a\nACG\nTA\n>b\nACG\nTA"),
        ];
        for (name, content) in cases {
            let (mapped, dir) = open(name, content);
            assert!(
                matches!(mapped.store, Store::Mapped(..)),
                "{name} was not indexed"
            );
            let path = dir.path().join(name);
            let (names, store) =
                AlignmentView::parse(&path, &InputFmt::Fasta).expect("Failed parsing");
            let parsed = AlignmentView::new(names, store, path, InputFmt::Fasta);
            assert_eq!(mapped.names, parsed.names, "{name}");
            assert_eq!(rows(&mapped), rows(&parsed), "{name}");
        }
    }

    #[test]
    fn test_irregular_fasta_falls_back() {
        let (view, _dir) = open("irregular.fas", ">a\nAC\nACGT\n>b\nACGTAC\n");
        assert!(matches!(view.store, Store::Memory(..)));
        assert_eq!(rows(&view)[0], b"ACACGT".to_vec());
    }

    #[test]
    fn test_upper_case_extension() {
        let (view, _dir) = open("upper.FAS", ">a\nACGT\n");
        assert_eq!(view.length(), 4);
    }

    #[test]
    fn test_open_invalid_files_explains_why() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("reads.dat");
        std::fs::write(&path, "@r1\nACGT\n+\nIIII\n").unwrap();
        let cases = [
            (InputFmt::Fasta, "file format is fasta"),
            (InputFmt::Nexus, "invalid nexus format"),
            (InputFmt::Phylip, "relaxed phylip"),
        ];
        for (input_fmt, expected) in cases {
            let err = AlignmentView::open(&path, &input_fmt, &DataType::Ignore)
                .err()
                .expect("Failed rejecting an invalid file");
            assert!(err.to_string().contains(expected), "{err}");
        }
    }

    #[test]
    fn test_open_phylip_and_nexus() {
        let (phylip, _dir) = open("seq.phy", "2 4\na ACGT\nb AC-T\n");
        assert_eq!(rows(&phylip), vec![b"ACGT".to_vec(), b"AC-T".to_vec()]);
        let (nexus, _dir) = open(
            "seq.nex",
            "#NEXUS\nbegin data;\ndimensions ntax=2 nchar=4;\n\
             format datatype=dna missing=? gap=- interleave;\nmatrix\n\
             a AC\nb AC\n\na GT\nb -T\n;\nend;\n",
        );
        assert_eq!(rows(&nexus), vec![b"ACGT".to_vec(), b"AC-T".to_vec()]);
    }

    #[test]
    fn test_tile_pads_past_row_end() {
        let (view, _dir) = open("pad.fas", ">a\nACG\nTA\n>b\nAC\n");
        assert_eq!(view.tile(0, 2, 1, 4), b"CGTAC\0\0\0".to_vec());
        assert_eq!(view.tile(1, 5, 0, 2), b"AC".to_vec());
        assert!(view.tile(5, 2, 0, 2).is_empty());
    }

    #[test]
    fn test_residue() {
        let (view, _dir) = open("residue.fas", ">a\nacg\n>b\nAC\n");
        assert_eq!(view.residue(0, 1), Some(b'C'));
        assert_eq!(view.residue(1, 2), None);
        assert_eq!(view.residue(2, 0), None);
    }

    #[test]
    fn test_sample() {
        let (view, _dir) = open("sample.fas", ">a\nACGTACGT\n>b\nTT\n");
        assert_eq!(view.sample(&[1, 0], 4), b"T\0\0\0AGAG".to_vec());
    }

    #[test]
    fn test_window_stats() {
        let (view, _dir) = open("stats.fas", ">a\nACGT--\n>b\nATGTN-\n>c\nACGA\n");
        let stats = view.window_stats(2, 0, usize::MAX);
        assert_eq!(stats.len(), 3);
        assert_eq!((stats[0].start, stats[0].end), (0, 2));
        assert_eq!(stats[0].variable_fraction, 0.5);
        assert_eq!(stats[0].gap_fraction, 0.0);
        assert_eq!(stats[1].variable_fraction, 0.5);
        assert_eq!(stats[2].gap_fraction, 5.0 / 6.0);
        assert_eq!(stats[2].variable_fraction, 0.0);
    }

    #[test]
    fn test_informative_sites() {
        // Site 1 conserved; site 2 variable, one A only; site 3 two states
        // in two rows each; site 4 informative but for ambiguity codes.
        let content = ">a\nAAAR\n>b\nACAR\n>c\nAAGY\n>d\nAAGY\n";
        let (view, _dir) = open("informative.fas", content);
        let stats = view.window_stats(1, 0, usize::MAX);
        let informative: Vec<f64> = stats.iter().map(|s| s.informative_fraction).collect();
        assert_eq!(informative, vec![0.0, 0.0, 1.0, 0.0]);
        assert_eq!(stats[1].variable_fraction, 1.0);
    }

    #[test]
    fn test_informative_matches_segul() {
        let path = Path::new("../../tests/files/concat.fasta");
        let view = AlignmentView::open(path, &InputFmt::Auto, &DataType::Dna)
            .expect("Failed loading fixture");
        let (matrix, _) = SeqParser::new(path, &DataType::Dna).parse(&InputFmt::Fasta);
        let expected = crate::stats::sequence::get_pars_inf(&matrix, &DataType::Dna);
        let stat = view.range_stats(0, view.length());
        let informative = (stat.informative_fraction * view.length() as f64).round() as usize;
        assert_eq!(informative, expected);
    }

    #[test]
    fn test_entropy() {
        // Conserved; even split; four states; three to one; gaps and
        // ambiguity codes left out; no residues.
        let content = ">a\nAAAAA-\n>b\naACAC-\n>c\nACGAN?\n>d\nACTCR-\n";
        let (view, _dir) = open("entropy.fas", content);
        let stats = view.window_stats(1, 0, usize::MAX);
        let entropy: Vec<f64> = stats.iter().map(|s| s.mean_entropy).collect();
        assert_eq!(&entropy[..3], &[0.0, 1.0, 2.0]);
        assert!((entropy[3] - 0.811_278).abs() < 1e-6);
        assert_eq!(&entropy[4..], &[1.0, 0.0]);
        // The site without residues does not lower the mean.
        let mean = entropy.iter().sum::<f64>() / 5.0;
        assert!((view.range_stats(0, 6).mean_entropy - mean).abs() < 1e-9);
        assert_eq!(view.range_stats(5, 6).gc_fraction, None);
        assert_eq!(view.range_stats(6, 6).mean_entropy, 0.0);
    }

    #[test]
    fn test_gc_and_ambiguous() {
        let content = ">a\nGA-N\n>b\nCAGR\n>c\nAUCT\n";
        let (view, _dir) = open("gc.fas", content);
        let stats = view.window_stats(1, 0, usize::MAX);
        let gc: Vec<Option<f64>> = stats.iter().map(|s| s.gc_fraction).collect();
        // Gaps, ambiguity codes, and U are not bases of the share.
        assert_eq!(gc, [Some(2.0 / 3.0), Some(0.0), Some(1.0), Some(0.0)]);
        let ambiguous: Vec<f64> = stats.iter().map(|s| s.ambiguous_fraction).collect();
        assert_eq!(ambiguous, [0.0, 0.0, 0.0, 2.0 / 3.0]);
        // Ambiguity codes do not make a site variable.
        assert_eq!(stats[3].variable_fraction, 0.0);

        let (view, _dir) = open("gc_aa.fas", ">a\nMKLX\n>b\nMRLE\n");
        assert_eq!(view.totals().gc_fraction, None);
        assert_eq!(view.totals().ambiguous_fraction, 1.0 / 8.0);
    }

    #[test]
    fn test_totals_match_summary() {
        for (path, datatype) in [
            ("../../tests/files/concat.fasta", DataType::Dna),
            ("../../tests/files/alignments/gene_1.nex", DataType::Dna),
            ("../../tests/files/simple_aa.fas", DataType::Aa),
        ] {
            let path = Path::new(path);
            let view = AlignmentView::open(path, &InputFmt::Auto, &datatype)
                .expect("Failed loading fixture");
            let (matrix, header) = SeqParser::new(path, &datatype).parse(&InputFmt::Auto);
            let mut sites = crate::stats::sequence::Sites::new(path);
            sites.get_stats(&matrix, &datatype);
            let mut chars = crate::stats::sequence::CharMatrix::new();
            chars.count_chars(&matrix, &header, &datatype);
            let totals = view.totals();
            let count = |fraction: f64| (fraction * totals.sites as f64).round() as usize;
            assert_eq!(totals.sites, sites.counts);
            assert_eq!(count(totals.variable_fraction), sites.variable);
            assert_eq!(count(totals.informative_fraction), sites.pars_inf);
            assert_eq!(count(totals.complete_fraction), sites.complete);
            assert!((totals.mean_entropy - sites.mean_entropy).abs() < 1e-9);
            assert!((totals.gap_fraction - chars.chars.prop_missing_data).abs() < 1e-9);
            let mut summary = crate::stats::sequence::CharSummary::new();
            summary.summarize(&[chars], &datatype);
            if datatype == DataType::Dna {
                assert_eq!(totals.gc_fraction, Some(summary.gc_content));
            }
        }
    }

    #[test]
    fn test_site_profile() {
        let (view, _dir) = open("profile.fas", ">a\nACGT--\n>b\nATGTN-\n>c\nACGA\n");
        let profile = view.site_profile(3);
        assert_eq!(profile, view.window_stats(2, 0, usize::MAX));
        // Uneven bins still cover every site once.
        let profile = view.site_profile(4);
        assert_eq!(profile.len(), 4);
        assert_eq!(profile[0].start, 0);
        assert_eq!(profile[3].end, 6);
        assert!(profile.windows(2).all(|w| w[0].end == w[1].start));
        // No more bins than sites.
        assert_eq!(view.site_profile(100).len(), 6);
        assert!(view.site_profile(0).is_empty());
    }

    #[test]
    fn test_occupancy_grid() {
        let (view, _dir) = open("grid.fas", ">a\nACGT\n>b\nA-?-\n>c\nAC\n>d\nACGT\n");
        let grid = view.occupancy_grid(2, 2);
        // Rows a-b and c-d, sites 1-2 and 3-4.
        assert_eq!(*grid, vec![0.75, 0.5, 1.0, 0.5]);
        let grid = view.occupancy_grid(10, 10);
        assert_eq!(grid.len(), 4 * 4);
        assert_eq!(&grid[4..8], &[1.0, 0.0, 0.0, 0.0]);
        // The last grid is reused.
        assert!(Arc::ptr_eq(&grid, &view.occupancy_grid(10, 10)));
    }

    #[test]
    fn test_window_stats_ignore_unknowns() {
        let (view, _dir) = open("unknown.fas", ">a\nACGT\n>b\nACGA\n>c\nA-N-\n");
        let stats = view.window_stats(2, 0, usize::MAX);
        assert_eq!(stats.len(), 2);
        // Sites 1-2: one gap in six cells, no variable site.
        assert!((stats[0].gap_fraction - 1.0 / 6.0).abs() < 1e-9);
        assert_eq!(stats[0].variable_fraction, 0.0);
        // Sites 3-4: N is ignored, so only site 4 (T, A) varies.
        assert!((stats[1].gap_fraction - 1.0 / 6.0).abs() < 1e-9);
        assert_eq!(stats[1].variable_fraction, 0.5);
    }

    #[test]
    fn test_window_stats_count_short_rows_as_gaps() {
        let (view, _dir) = open("short.fas", ">a\nACGT\n>b\nAC\n");
        let stats = view.window_stats(4, 0, usize::MAX);
        assert_eq!(stats.len(), 1);
        assert_eq!(stats[0].gap_fraction, 0.25);
        // Changing the window size reuses the per-site counts.
        assert_eq!(view.window_stats(1, 0, usize::MAX).len(), 4);
    }

    #[test]
    fn test_window_stats_across_blocks() {
        // Row b is variable at every 3rd site and stops before the end.
        let a = "A".repeat(3 * STAT_BLOCK);
        let b: String = (0..3 * STAT_BLOCK - 7)
            .map(|i| if i % 3 == 0 { 'C' } else { 'A' })
            .collect();
        let (view, _dir) = open("blocks.fas", &format!(">a\n{a}\n>b\n{b}\n"));
        let size = 1000;
        let all = view.window_stats(size, 0, usize::MAX);
        assert_eq!(all.len(), (3 * STAT_BLOCK).div_ceil(size));
        // A run of windows matches the same windows of the whole.
        let part = view.window_stats(size, 3, 6);
        assert_eq!(part, all[3..9].to_vec());
        // Window 4 (sites 4000-4999) crosses the first block boundary.
        assert_eq!(all[4].variable_fraction, 0.333);
        let last = all.last().unwrap();
        assert_eq!(last.end, 3 * STAT_BLOCK);
        let sites = (last.end - last.start) as f64;
        assert_eq!(last.gap_fraction, 7.0 / (2.0 * sites));
        assert!(view.window_stats(size, 999, 5).is_empty());
    }

    #[test]
    fn test_ungapped_position() {
        let (view, _dir) = open("ungapped.fas", ">a\nA--C?G\n");
        let positions: Vec<Option<usize>> = (0..7).map(|s| view.ungapped_position(0, s)).collect();
        assert_eq!(
            positions,
            vec![Some(1), None, None, Some(2), None, Some(3), None]
        );
    }

    #[test]
    fn test_ungapped_position_across_steps() {
        let seq = "A-".repeat(UNGAPPED_STEP + 10);
        let (view, _dir) = open("long.fas", &format!(">a\n{seq}\n"));
        let site = 2 * (UNGAPPED_STEP + 5);
        assert_eq!(view.ungapped_position(0, site), Some(UNGAPPED_STEP + 6));
    }

    #[test]
    fn test_fasta() {
        let (view, _dir) = open("copy.fas", ">a\nac-t\n>b\nGGCC\n>c\nTTAA\n");
        assert_eq!(view.fasta(&[2, 0]), ">a\nAC-T\n>c\nTTAA\n");
    }

    #[test]
    fn test_amino_acid_detection() {
        let path = Path::new("../../tests/files/simple_aa.fas");
        let view = AlignmentView::open(path, &InputFmt::Fasta, &DataType::Ignore)
            .expect("Failed loading fixture");
        assert!(!view.is_dna());
        assert!(view.is_aligned());
    }

    #[test]
    fn test_datatype_override() {
        let path = Path::new("../../tests/files/simple_aa.fas");
        let view = AlignmentView::open(path, &InputFmt::Fasta, &DataType::Dna)
            .expect("Failed loading fixture");
        assert!(view.is_dna());
    }

    #[test]
    fn test_unaligned_length() {
        let (view, _dir) = open("unaligned.fas", ">a\nACGT\n>b\nACGTAC\n");
        assert_eq!(view.length(), 6);
        assert!(!view.is_aligned());
    }

    #[test]
    fn test_unknown_extension() {
        let open = AlignmentView::open(Path::new("seq.txt"), &InputFmt::Auto, &DataType::Ignore);
        assert!(open.is_err());
    }

    #[test]
    fn test_missing_file() {
        let path = Path::new("../../tests/files/missing.nex");
        assert!(AlignmentView::open(path, &InputFmt::Auto, &DataType::Ignore).is_err());
        let path = Path::new("../../tests/files/missing.fas");
        assert!(AlignmentView::open(path, &InputFmt::Auto, &DataType::Ignore).is_err());
    }

    fn track(path: &str) -> Option<PartitionTrack> {
        let path = Path::new(path);
        let view = AlignmentView::open(path, &InputFmt::Auto, &DataType::Ignore)
            .expect("Failed loading fixture");
        PartitionTrack::detect(path, view.length()).expect("Failed reading partitions")
    }

    #[test]
    fn test_partitions_embedded() {
        let track = track("../../tests/files/view/concat_charset.nex").expect("No partitions");
        assert!(track.is_embedded);
        let names: Vec<&str> = track.blocks.iter().map(|b| b.name.as_str()).collect();
        assert_eq!(names, vec!["locus1", "locus2", "locus3"]);
        assert_eq!((track.blocks[1].start, track.blocks[1].end), (5, 10));
    }

    #[test]
    fn test_partitions_sidecar() {
        let track = track("../../tests/files/view/concat.fas").expect("No partitions");
        assert!(!track.is_embedded);
        assert!(track.source.ends_with("concat_partition.txt"));
        assert_eq!(track.len(), 3);
    }

    #[test]
    fn test_partitions_none() {
        assert!(track("../../tests/files/simple.fas").is_none());
        // An empty sets block holds no partitions.
        assert!(track("../../tests/files/complete.nex").is_none());
    }

    #[test]
    fn test_partitions_codon_share_block() {
        let track = track("../../tests/files/view/codon.fas").expect("No partitions");
        let names: Vec<&str> = track.blocks.iter().map(|b| b.name.as_str()).collect();
        assert_eq!(names, vec!["geneA", "geneB"]);
        assert_eq!(track.blocks[0].partitions, vec![0, 1, 2]);
        assert_eq!(track.partition_at(0), Some(0));
        assert_eq!(track.partition_at(4), Some(1));
        assert_eq!(track.partition_at(8), Some(2));
        assert_eq!(track.find("geneA_Subset2"), Some(0));
    }

    #[test]
    fn test_partitions_lookup() {
        let parts = vec![
            Partition::from_range("a", 1, 5),
            Partition::from_range("b", 6, 10),
            Partition::from_range("c", 21, 30),
            Partition::from_range("past_end", 41, 50),
        ];
        let track =
            PartitionTrack::new(PathBuf::from("p.txt"), false, parts, 30).expect("No partitions");
        assert_eq!(track.partitions.len(), 3);
        assert_eq!(track.block_at(0), Some(0));
        assert_eq!(track.block_at(4), Some(0));
        assert_eq!(track.block_at(5), Some(1));
        assert_eq!(track.block_at(15), None);
        assert_eq!(track.block_at(29), Some(2));
        assert_eq!(track.next_block(0), Some(1));
        assert_eq!(track.next_block(15), Some(2));
        assert_eq!(track.next_block(20), None);
        assert_eq!(track.prev_block(5), Some(0));
        assert_eq!(track.prev_block(7), Some(1));
        assert_eq!(track.prev_block(0), None);
        let names: Vec<&str> = track
            .blocks_in(8, 22)
            .iter()
            .map(|b| b.name.as_str())
            .collect();
        assert_eq!(names, vec!["b", "c"]);
        assert!(track.blocks_in(10, 20).is_empty());
        assert_eq!(track.find("C"), Some(2));
    }

    #[test]
    fn test_range_stats_matches_window() {
        let path = Path::new("../../tests/files/view/concat.fas");
        let view = AlignmentView::open(path, &InputFmt::Auto, &DataType::Ignore)
            .expect("Failed loading fixture");
        let window = view.window_stats(5, 1, 1);
        assert_eq!(view.range_stats(5, 10), window[0]);
        assert_eq!(view.range_stats(10, 15).variable_fraction, 1.0);
        assert_eq!(view.range_stats(20, 30).end, 15);
    }
}
