//! Read MAF files for interactive viewers.
//!
//! Opening a file indexes its alignment blocks: where each starts in the
//! file, its score, and its place on the reference, the first sequence of
//! each block. Blocks are read one at a time on request, so viewers never
//! hold a whole genome alignment in memory. Plain, gzipped, and BGZF files
//! open; BGZF files support random access, while plain gzipped files stream
//! forward with a cursor and cache recent blocks.
//!
//! # Example
//!
//! ```
//! use std::path::Path;
//! use segul_core::core::maf::view::MafView;
//!
//! let view = MafView::open(Path::new("../../tests/files/maf/simple.maf")).unwrap();
//! assert_eq!(view.block_count(), 3);
//! assert_eq!(view.reference(), Some("hg18.chr7"));
//! let block = view.block(1).unwrap();
//! assert_eq!(block.rows[0].text, b"TAAAGA");
//! ```

use std::collections::{HashMap, VecDeque};
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, bail};
use flate2::read::{GzDecoder, MultiGzDecoder};

use crate::helper::types::DnaStrand;
use crate::parser::maf::MafSequence;

const BUF_SIZE: usize = 1 << 16;
const BLOCK_CACHE_CAP: usize = 32;
const GAP: u8 = b'-';
const DOT_GAP: u8 = b'.';

/// Where a block sits on its reference, and its size.
#[derive(Debug, Clone, PartialEq)]
pub struct MafBlockSummary {
    /// Zero-based block number in file order.
    pub index: usize,
    pub score: Option<f64>,
    /// Source name of the block's first sequence, such as `hg38.chr22`.
    pub reference: String,
    /// Zero-based start and exclusive end on the strand given.
    pub start: u64,
    pub end: u64,
    pub is_reverse: bool,
    /// Sequences in the block.
    pub sequence_count: usize,
    /// Alignment columns.
    pub columns: usize,
}

/// One `s` line of a block.
#[derive(Debug, Clone, PartialEq)]
pub struct MafRow {
    pub source: String,
    pub species: String,
    /// Zero-based start on the strand given.
    pub start: u64,
    pub size: u64,
    pub is_reverse: bool,
    pub source_size: u64,
    pub text: Vec<u8>,
}

impl MafRow {
    /// One-based position of the base at `column` on this row's strand, or
    /// `None` at a gap or past the end.
    pub fn position_at(&self, column: usize) -> Option<u64> {
        let code = *self.text.get(column)?;
        if is_gap(code) {
            return None;
        }
        let before = self.text[..column].iter().filter(|&&c| !is_gap(c)).count();
        Some(self.start + before as u64 + 1)
    }

    /// Block column holding one-based strand `position`, or `None` when
    /// outside this row.
    pub fn column_of_position(&self, position: u64) -> Option<usize> {
        if position <= self.start || position > self.start + self.size {
            return None;
        }
        let mut seen = 0u64;
        for (column, &code) in self.text.iter().enumerate() {
            if !is_gap(code) {
                seen += 1;
                if self.start + seen == position {
                    return Some(column);
                }
            }
        }
        None
    }
}

/// One `i` line: how a sequence joins the blocks before and after.
#[derive(Debug, Clone, PartialEq)]
pub struct MafContext {
    pub source: String,
    pub left_status: String,
    pub left_count: u64,
    pub right_status: String,
    pub right_count: u64,
}

/// One `e` line: a sequence with no bases in the block.
#[derive(Debug, Clone, PartialEq)]
pub struct MafEmptyRow {
    pub source: String,
    pub species: String,
    pub start: u64,
    pub size: u64,
    pub is_reverse: bool,
    pub source_size: u64,
    /// `C`, `I`, `M`, `n` or `T`, as written in the file.
    pub status: String,
}

/// A block read from the file.
#[derive(Debug, Clone, PartialEq)]
pub struct MafBlock {
    pub index: usize,
    pub score: Option<f64>,
    pub columns: usize,
    pub rows: Vec<MafRow>,
    pub contexts: Vec<MafContext>,
    pub empty_rows: Vec<MafEmptyRow>,
}

impl MafBlock {
    /// Columns where the first sequence, the reference, has a base.
    pub fn reference_columns(&self) -> Vec<usize> {
        match self.rows.first() {
            Some(row) => (0..row.text.len())
                .filter(|&c| !is_gap(row.text[c]))
                .collect(),
            None => Vec::new(),
        }
    }
}

/// Blocks grouped into one bar of an overview.
#[derive(Debug, Clone, PartialEq)]
pub struct MafOverviewBin {
    /// First block in the bin, or the nearest one after an empty bin.
    pub first_block: usize,
    pub block_count: usize,
    pub min_score: Option<f64>,
    pub max_score: Option<f64>,
    pub max_sequences: usize,
    /// Reference bases covered within this bin.
    pub aligned_bases: u64,
    /// Share of reference columns that are gaps across blocks in this bin.
    pub gap_fraction: f64,
    /// Blocks in this bin that have at least one reverse-strand sequence.
    pub reverse_blocks: usize,
}

/// Blocks along the reference, or in file order when blocks have several
/// references.
#[derive(Debug, Clone, PartialEq)]
pub struct MafOverview {
    pub is_by_position: bool,
    /// Zero-based start and exclusive end of the reference stretch the
    /// blocks cover, when `is_by_position`.
    pub start: u64,
    pub end: u64,
    pub min_score: Option<f64>,
    pub max_score: Option<f64>,
    pub bins: Vec<MafOverviewBin>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Compression {
    Plain,
    Gzip,
    Bgzf,
}

// A block's place in the file and on the reference.
#[derive(Debug, Clone)]
struct BlockEntry {
    offset: u64,
    score: Option<f64>,
    reference: usize,
    start: u64,
    size: u64,
    is_reverse: bool,
    has_reverse_row: bool,
    sequence_count: usize,
    columns: usize,
    species_mask: u64,
    extra_species: Option<Box<[usize]>>,
}

impl BlockEntry {
    fn add_species(&mut self, id: usize) {
        if id < 64 {
            self.species_mask |= 1u64 << id;
            return;
        }
        let mut extra: Vec<usize> = self
            .extra_species
            .as_ref()
            .map(|s| s.to_vec())
            .unwrap_or_default();
        if !extra.contains(&id) {
            extra.push(id);
            self.extra_species = Some(extra.into_boxed_slice());
        }
    }

    fn has_species(&self, id: usize) -> bool {
        if id < 64 {
            (self.species_mask & (1u64 << id)) != 0
        } else {
            self.extra_species.as_ref().is_some_and(|s| s.contains(&id))
        }
    }
}

struct ReaderState {
    cache: VecDeque<(usize, Arc<MafBlock>)>,
    plain: Option<File>,
    bgzf: Option<BgzfReader>,
    gzip: Option<(u64, BufReader<MultiGzDecoder<BufReader<File>>>)>,
}

impl ReaderState {
    fn new() -> Self {
        Self {
            cache: VecDeque::with_capacity(BLOCK_CACHE_CAP),
            plain: None,
            bgzf: None,
            gzip: None,
        }
    }

    fn get_cached(&mut self, index: usize) -> Option<Arc<MafBlock>> {
        let pos = self.cache.iter().position(|(i, _)| *i == index)?;
        let item = self.cache.remove(pos)?;
        let arc = Arc::clone(&item.1);
        self.cache.push_back(item);
        Some(arc)
    }

    fn insert_cached(&mut self, index: usize, block: Arc<MafBlock>) {
        if let Some(pos) = self.cache.iter().position(|(i, _)| *i == index) {
            self.cache.remove(pos);
        } else if self.cache.len() >= BLOCK_CACHE_CAP {
            self.cache.pop_front();
        }
        self.cache.push_back((index, block));
    }
}

/// An open MAF file. Blocks are read on request.
pub struct MafView {
    path: PathBuf,
    compression: Compression,
    blocks: Vec<BlockEntry>,
    species: Vec<String>,
    references: Vec<String>,
    reference_sizes: Vec<u64>,
    aligned_bases: u64,
    max_sequences: usize,
    is_disjoint_sorted: bool,
    min_start: u64,
    max_end: u64,
    state: Mutex<ReaderState>,
}

impl std::fmt::Debug for MafView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MafView")
            .field("path", &self.path)
            .field("compression", &self.compression)
            .field("blocks", &self.blocks.len())
            .field("species", &self.species)
            .field("references", &self.references)
            .finish()
    }
}

impl MafView {
    /// Indexes the blocks of a MAF file, plain, gzipped, or BGZF-compressed.
    pub fn open(path: &Path) -> Result<Self> {
        let compression = detect_compression(path)?;
        let mut view = Self {
            path: path.to_path_buf(),
            compression,
            blocks: Vec::new(),
            species: Vec::new(),
            references: Vec::new(),
            reference_sizes: Vec::new(),
            aligned_bases: 0,
            max_sequences: 0,
            is_disjoint_sorted: true,
            min_start: u64::MAX,
            max_end: 0,
            state: Mutex::new(ReaderState::new()),
        };
        if view.compression == Compression::Bgzf && view.index_bgzf().is_err() {
            // A file that starts with a BC extra field but mixes non-BGZF members
            // falls back to plain gzip streaming.
            view.reset_index();
            view.compression = Compression::Gzip;
            view.index_stream()?;
        } else if view.compression != Compression::Bgzf {
            view.index_stream()?;
        }
        Ok(view)
    }

    /// Returns whether `path` holds at least one valid MAF alignment block
    /// without indexing the entire file.
    pub fn has_block(path: &Path) -> Result<bool> {
        let compression = detect_compression(path)?;
        let file =
            File::open(path).with_context(|| format!("Failed opening {}", path.display()))?;
        let mut reader: Box<dyn BufRead> = match compression {
            Compression::Plain => Box::new(BufReader::with_capacity(BUF_SIZE, file)),
            Compression::Gzip | Compression::Bgzf => Box::new(BufReader::with_capacity(
                BUF_SIZE,
                MultiGzDecoder::new(BufReader::new(file)),
            )),
        };
        let mut line = Vec::new();
        let mut in_block = false;
        loop {
            line.clear();
            if reader.read_until(b'\n', &mut line)? == 0 {
                return Ok(false);
            }
            let text = line.trim_ascii();
            if text.is_empty() {
                in_block = false;
            } else if is_a_line(text) {
                in_block = true;
            } else if is_tag(text, b's') {
                if !in_block {
                    bail!("Sequence line is outside a block");
                }
                if parse_s_summary(text).is_ok() {
                    return Ok(true);
                }
            }
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn is_gzip(&self) -> bool {
        matches!(self.compression, Compression::Gzip | Compression::Bgzf)
    }

    pub fn block_count(&self) -> usize {
        self.blocks.len()
    }

    /// Reference bases covered by all indexed blocks.
    pub fn aligned_bases(&self) -> u64 {
        self.aligned_bases
    }

    /// Highest number of `s` rows present in any single block.
    pub fn max_sequences(&self) -> usize {
        self.max_sequences
    }

    /// Species in the order they first appear. The species is the part of
    /// a source name before the first dot: `hg38` in `hg38.chr22`.
    pub fn species(&self) -> &[String] {
        &self.species
    }

    /// The reference sequence when every block shares one.
    pub fn reference(&self) -> Option<&str> {
        match self.references.as_slice() {
            [only] => Some(only),
            _ => None,
        }
    }

    /// Length of the shared reference sequence, as the file gives it.
    pub fn reference_length(&self) -> Option<u64> {
        self.reference().map(|_| self.reference_sizes[0])
    }

    /// Where block `index` sits on its reference.
    pub fn block_summary(&self, index: usize) -> Option<MafBlockSummary> {
        let block = self.blocks.get(index)?;
        Some(MafBlockSummary {
            index,
            score: block.score,
            reference: self.references[block.reference].clone(),
            start: block.start,
            end: block.start + block.size,
            is_reverse: block.is_reverse,
            sequence_count: block.sequence_count,
            columns: block.columns,
        })
    }

    /// Up to `count` block summaries starting at block `start`.
    pub fn block_summaries(&self, start: usize, count: usize) -> Vec<MafBlockSummary> {
        let start = start.min(self.blocks.len());
        let end = start.saturating_add(count).min(self.blocks.len());
        (start..end).filter_map(|i| self.block_summary(i)).collect()
    }

    /// Reads block `index` from the file, using the block cache and reusable
    /// stream cursor when available.
    pub fn block(&self, index: usize) -> Result<MafBlock> {
        let entry = self
            .blocks
            .get(index)
            .with_context(|| format!("Failed finding block {}", index + 1))?;
        let mut state = self
            .state
            .lock()
            .map_err(|_| anyhow::anyhow!("MAF reader lock poisoned"))?;
        if let Some(cached) = state.get_cached(index) {
            return Ok((*cached).clone());
        }
        let block = self
            .read_entry(&mut state, index, entry.offset)
            .with_context(|| format!("Failed reading block {}", index + 1))?;
        let arc = Arc::new(block);
        state.insert_cached(index, Arc::clone(&arc));
        Ok((*arc).clone())
    }

    /// Blocks grouped into `bins` bars. With one reference, bars follow the
    /// stretch of it the blocks cover; otherwise they follow file order.
    pub fn overview(&self, bins: usize) -> MafOverview {
        let bin_count = bins.max(1);
        let is_by_position = self.references.len() == 1;
        let start = if self.blocks.is_empty() {
            0
        } else {
            self.min_start
        };
        let end = self.max_end.max(start + 1);
        let span = end - start;
        let mut out: Vec<MafOverviewBin> = (0..bin_count)
            .map(|_| MafOverviewBin {
                first_block: usize::MAX,
                block_count: 0,
                min_score: None,
                max_score: None,
                max_sequences: 0,
                aligned_bases: 0,
                gap_fraction: 0.0,
                reverse_blocks: 0,
            })
            .collect();
        let mut col_sums = vec![0u64; bin_count];
        let mut size_sums = vec![0u64; bin_count];
        let mut min_score: Option<f64> = None;
        let mut max_score: Option<f64> = None;
        let total = self.blocks.len().max(1);

        for (i, block) in self.blocks.iter().enumerate() {
            if let Some(score) = block.score {
                min_score = Some(min_score.map_or(score, |m| m.min(score)));
                max_score = Some(max_score.map_or(score, |m| m.max(score)));
            }
            let (first_bin, last_bin) = if is_by_position {
                let b_start = block.start.max(start);
                let b_end = (block.start + block.size).max(b_start + 1).min(end);
                let fb = ((b_start.saturating_sub(start) as u128 * bin_count as u128)
                    / span as u128) as usize;
                let lb = (((b_end - 1).saturating_sub(start) as u128 * bin_count as u128)
                    / span as u128) as usize;
                (fb.min(bin_count - 1), lb.min(bin_count - 1))
            } else {
                let b = (i * bin_count / total).min(bin_count - 1);
                (b, b)
            };
            let has_reverse = usize::from(block.is_reverse || block.has_reverse_row);
            for bin in first_bin..=last_bin {
                let overlap = if is_by_position {
                    if block.size == 0 {
                        0
                    } else {
                        let bin_start =
                            start + (bin as u128 * span as u128 / bin_count as u128) as u64;
                        let bin_end = if bin + 1 == bin_count {
                            end
                        } else {
                            start + ((bin + 1) as u128 * span as u128 / bin_count as u128) as u64
                        };
                        (block.start + block.size)
                            .min(bin_end)
                            .saturating_sub(block.start.max(bin_start))
                    }
                } else {
                    block.size
                };
                let slot = &mut out[bin];
                slot.first_block = slot.first_block.min(i);
                slot.block_count += 1;
                slot.max_sequences = slot.max_sequences.max(block.sequence_count);
                slot.aligned_bases += overlap;
                slot.reverse_blocks += has_reverse;
                col_sums[bin] += block.columns as u64;
                size_sums[bin] += block.size;
                if let Some(score) = block.score {
                    slot.min_score = Some(slot.min_score.map_or(score, |m| m.min(score)));
                    slot.max_score = Some(slot.max_score.map_or(score, |m| m.max(score)));
                }
            }
        }
        for bin in 0..bin_count {
            let cols = col_sums[bin];
            if cols > 0 {
                out[bin].gap_fraction = cols.saturating_sub(size_sums[bin]) as f64 / cols as f64;
            }
        }
        // Empty bins point to the next block that has one.
        let mut next = self.blocks.len().saturating_sub(1);
        for slot in out.iter_mut().rev() {
            if slot.block_count == 0 {
                slot.first_block = next;
            } else {
                next = slot.first_block;
            }
        }
        MafOverview {
            is_by_position,
            start: if is_by_position { start } else { 0 },
            end: if is_by_position { end } else { 0 },
            min_score,
            max_score,
            bins: out,
        }
    }

    /// Share of blocks in each species bin and overview bin that include those
    /// species, row-major (`species_bins * site_bins`), in `0.0..=1.0`.
    pub fn species_grid(&self, species_bins: usize, site_bins: usize) -> Vec<f32> {
        let total_species = self.species.len();
        let row_bins = species_bins.min(total_species);
        let col_bins = site_bins.max(1);
        if row_bins == 0 || self.blocks.is_empty() {
            return Vec::new();
        }
        let is_by_position = self.references.len() == 1;
        let start = self.min_start;
        let end = self.max_end.max(start + 1);
        let span = end - start;
        let total_blocks = self.blocks.len().max(1);

        let mut present = vec![0u64; row_bins * col_bins];
        let mut block_counts = vec![0u64; col_bins];
        let species_ranges: Vec<(usize, usize)> = (0..row_bins)
            .map(|r| {
                (
                    r * total_species / row_bins,
                    (r + 1) * total_species / row_bins,
                )
            })
            .collect();

        for (i, block) in self.blocks.iter().enumerate() {
            let (first_bin, last_bin) = if is_by_position {
                let b_start = block.start.max(start);
                let b_end = (block.start + block.size).max(b_start + 1).min(end);
                let fb = ((b_start.saturating_sub(start) as u128 * col_bins as u128) / span as u128)
                    as usize;
                let lb = (((b_end - 1).saturating_sub(start) as u128 * col_bins as u128)
                    / span as u128) as usize;
                (fb.min(col_bins - 1), lb.min(col_bins - 1))
            } else {
                let b = (i * col_bins / total_blocks).min(col_bins - 1);
                (b, b)
            };
            for count in &mut block_counts[first_bin..=last_bin] {
                *count += 1;
            }
            for (r, &(s_from, s_to)) in species_ranges.iter().enumerate() {
                let mut hits = 0u64;
                for s in s_from..s_to {
                    if block.has_species(s) {
                        hits += 1;
                    }
                }
                if hits > 0 {
                    for c in first_bin..=last_bin {
                        present[r * col_bins + c] += hits;
                    }
                }
            }
        }

        let mut grid = vec![0.0f32; row_bins * col_bins];
        for (r, &(s_from, s_to)) in species_ranges.iter().enumerate() {
            let taxa = (s_to - s_from) as f64;
            for c in 0..col_bins {
                let denom = taxa * block_counts[c] as f64;
                if denom > 0.0 {
                    grid[r * col_bins + c] = (present[r * col_bins + c] as f64 / denom) as f32;
                }
            }
        }
        grid
    }

    /// Resolves `name` to a reference sequence: exact match first, otherwise
    /// the part after the species dot (such as `chr22` for `hg38.chr22`).
    pub fn resolve_reference(&self, name: &str) -> Option<&str> {
        self.references
            .iter()
            .find(|r| r.as_str() == name)
            .or_else(|| {
                self.references
                    .iter()
                    .find(|r| r.split_once('.').is_some_and(|(_, rest)| rest == name))
            })
            .map(String::as_str)
    }

    /// The block holding zero-based `position` on the reference, or the
    /// nearest block after it. With `reference`, only blocks on that
    /// sequence count (exact or short name after species dot).
    pub fn find_block(&self, reference: Option<&str>, position: u64) -> Option<usize> {
        let reference_id = match reference {
            Some(name) => {
                let resolved = self.resolve_reference(name)?;
                Some(self.references.iter().position(|r| r == resolved)?)
            }
            None => None,
        };
        if self.is_disjoint_sorted && self.references.len() == 1 {
            let idx = self
                .blocks
                .partition_point(|b| b.start + b.size <= position);
            return (idx < self.blocks.len()).then_some(idx);
        }
        let mut nearest: Option<(u64, usize)> = None;
        for (i, block) in self.blocks.iter().enumerate() {
            if reference_id.is_some_and(|id| block.reference != id) {
                continue;
            }
            if position >= block.start && position < block.start + block.size {
                return Some(i);
            }
            if block.start > position {
                let distance = block.start - position;
                if nearest.is_none_or(|(d, _)| distance < d) {
                    nearest = Some((distance, i));
                }
            }
        }
        nearest.map(|(_, i)| i)
    }

    /// Reference names of the blocks, in the order they first appear.
    pub fn references(&self) -> &[String] {
        &self.references
    }

    fn reset_index(&mut self) {
        self.blocks.clear();
        self.species.clear();
        self.references.clear();
        self.reference_sizes.clear();
        self.aligned_bases = 0;
        self.max_sequences = 0;
        self.is_disjoint_sorted = true;
        self.min_start = u64::MAX;
        self.max_end = 0;
    }

    fn index_bgzf(&mut self) -> Result<()> {
        let mut reader = BgzfReader::open(&self.path)?;
        self.index_with(&mut reader)?;
        if let Ok(mut state) = self.state.lock() {
            state.bgzf = Some(reader);
        }
        Ok(())
    }

    fn index_stream(&mut self) -> Result<()> {
        let file = File::open(&self.path)
            .with_context(|| format!("Failed opening {}", self.path.display()))?;
        let mut reader: Box<dyn BufRead> = match self.compression {
            Compression::Plain => Box::new(BufReader::with_capacity(BUF_SIZE, file)),
            Compression::Gzip | Compression::Bgzf => Box::new(BufReader::with_capacity(
                BUF_SIZE,
                MultiGzDecoder::new(BufReader::new(file)),
            )),
        };
        let mut offset = 0u64;
        let mut species_ids: HashMap<String, usize> = HashMap::new();
        let mut reference_ids: HashMap<String, usize> = HashMap::new();
        let mut last_end: Option<u64> = None;
        let mut line = Vec::new();
        let mut line_number = 0usize;
        let mut current: Option<BlockEntry> = None;
        let mut saw_header = false;
        loop {
            line.clear();
            let read = reader.read_until(b'\n', &mut line)?;
            if read == 0 {
                break;
            }
            let line_start = offset;
            offset += read as u64;
            line_number += 1;
            self.process_index_line(
                &line,
                line_start,
                line_number,
                &mut current,
                &mut saw_header,
                &mut species_ids,
                &mut reference_ids,
                &mut last_end,
            )?;
        }
        if let Some(block) = current.take() {
            self.push_block(block, &mut last_end);
        }
        self.finish_index(saw_header)
    }

    fn index_with(&mut self, reader: &mut BgzfReader) -> Result<()> {
        let mut species_ids: HashMap<String, usize> = HashMap::new();
        let mut reference_ids: HashMap<String, usize> = HashMap::new();
        let mut last_end: Option<u64> = None;
        let mut line = Vec::new();
        let mut line_number = 0usize;
        let mut current: Option<BlockEntry> = None;
        let mut saw_header = false;
        loop {
            let line_start = reader.virtual_offset();
            line.clear();
            let read = reader.read_until(b'\n', &mut line)?;
            if read == 0 {
                break;
            }
            line_number += 1;
            self.process_index_line(
                &line,
                line_start,
                line_number,
                &mut current,
                &mut saw_header,
                &mut species_ids,
                &mut reference_ids,
                &mut last_end,
            )?;
        }
        if let Some(block) = current.take() {
            self.push_block(block, &mut last_end);
        }
        self.finish_index(saw_header)
    }

    #[allow(clippy::too_many_arguments)]
    fn process_index_line(
        &mut self,
        line: &[u8],
        line_start: u64,
        line_number: usize,
        current: &mut Option<BlockEntry>,
        saw_header: &mut bool,
        species_ids: &mut HashMap<String, usize>,
        reference_ids: &mut HashMap<String, usize>,
        last_end: &mut Option<u64>,
    ) -> Result<()> {
        let text = line.trim_ascii();
        if text.is_empty() {
            if let Some(block) = current.take() {
                self.push_block(block, last_end);
            }
            return Ok(());
        }
        if text.starts_with(b"##maf") {
            *saw_header = true;
            return Ok(());
        }
        if is_a_line(text) {
            if let Some(block) = current.take() {
                self.push_block(block, last_end);
            }
            *current = Some(BlockEntry {
                offset: line_start,
                score: score_of(text),
                reference: usize::MAX,
                start: 0,
                size: 0,
                is_reverse: false,
                has_reverse_row: false,
                sequence_count: 0,
                columns: 0,
                species_mask: 0,
                extra_species: None,
            });
            return Ok(());
        }
        if is_tag(text, b's') {
            let Some(block) = current.as_mut() else {
                bail!("Sequence line {line_number} is outside a block");
            };
            let parsed = parse_s_summary(text)
                .with_context(|| format!("Invalid MAF sequence line {line_number}"))?;
            let source = std::str::from_utf8(parsed.source)
                .map(std::borrow::Cow::Borrowed)
                .unwrap_or_else(|_| String::from_utf8_lossy(parsed.source));
            let species = species_of(&source);
            let species_id = if let Some(&id) = species_ids.get(species) {
                id
            } else {
                let id = self.species.len();
                species_ids.insert(species.to_string(), id);
                self.species.push(species.to_string());
                id
            };
            block.add_species(species_id);
            if parsed.is_reverse {
                block.has_reverse_row = true;
            }
            if block.sequence_count == 0 {
                let ref_id = if let Some(&id) = reference_ids.get(source.as_ref()) {
                    id
                } else {
                    let id = self.references.len();
                    let owned = source.into_owned();
                    reference_ids.insert(owned.clone(), id);
                    self.references.push(owned);
                    self.reference_sizes.push(parsed.src_size);
                    id
                };
                block.reference = ref_id;
                block.start = parsed.start;
                block.size = parsed.size;
                block.is_reverse = parsed.is_reverse;
                block.columns = parsed.columns;
            }
            block.sequence_count += 1;
        }
        Ok(())
    }

    fn finish_index(&self, saw_header: bool) -> Result<()> {
        if self.blocks.is_empty() {
            if saw_header {
                bail!("No alignment blocks found");
            }
            bail!("Not a MAF file: no alignment blocks found");
        }
        Ok(())
    }

    // Keeps blocks that hold at least one sequence.
    fn push_block(&mut self, block: BlockEntry, last_end: &mut Option<u64>) {
        if block.sequence_count == 0 {
            return;
        }
        self.aligned_bases += block.size;
        self.max_sequences = self.max_sequences.max(block.sequence_count);
        self.min_start = self.min_start.min(block.start);
        self.max_end = self.max_end.max(block.start + block.size);
        if let Some(prev_end) = *last_end
            && block.start < prev_end
        {
            self.is_disjoint_sorted = false;
        }
        *last_end = Some(block.start + block.size);
        self.blocks.push(block);
    }

    fn read_entry(&self, state: &mut ReaderState, index: usize, offset: u64) -> Result<MafBlock> {
        match self.compression {
            Compression::Plain => {
                if state.plain.is_none() {
                    state.plain = Some(
                        File::open(&self.path)
                            .with_context(|| format!("Failed opening {}", self.path.display()))?,
                    );
                }
                let file = state.plain.as_mut().expect("Plain file just opened");
                file.seek(SeekFrom::Start(offset))?;
                let mut reader = BufReader::with_capacity(BUF_SIZE, file);
                let (block, _) = read_block(&mut reader, index)?;
                Ok(block)
            }
            Compression::Bgzf => {
                if state.bgzf.is_none() {
                    state.bgzf = Some(BgzfReader::open(&self.path)?);
                }
                let reader = state.bgzf.as_mut().expect("BGZF reader just opened");
                reader.seek_virtual(offset)?;
                let (block, _) = read_block(reader, index)?;
                Ok(block)
            }
            Compression::Gzip => {
                let need_reset = match state.gzip.as_ref() {
                    Some((cursor, _)) => offset < *cursor,
                    None => true,
                };
                if need_reset {
                    let file = File::open(&self.path)
                        .with_context(|| format!("Failed opening {}", self.path.display()))?;
                    let decoder = BufReader::with_capacity(
                        BUF_SIZE,
                        MultiGzDecoder::new(BufReader::new(file)),
                    );
                    state.gzip = Some((0, decoder));
                }
                let (cursor, decoder) = state.gzip.as_mut().expect("Gzip reader just opened");
                if offset > *cursor {
                    let skip = offset - *cursor;
                    let skipped = io::copy(&mut decoder.take(skip), &mut io::sink())?;
                    *cursor += skipped;
                }
                let (block, consumed) = read_block(decoder, index)?;
                *cursor += consumed;
                Ok(block)
            }
        }
    }
}

/// Species part of a MAF source name: `hg38` in `hg38.chr22`.
pub fn species_of(source: &str) -> &str {
    source
        .split_once('.')
        .map_or(source, |(species, _)| species)
}

fn is_gap(code: u8) -> bool {
    code == GAP || code == DOT_GAP
}

fn is_tag(text: &[u8], tag: u8) -> bool {
    text.first() == Some(&tag) && text.get(1).is_some_and(u8::is_ascii_whitespace)
}

fn is_a_line(text: &[u8]) -> bool {
    text == b"a" || is_tag(text, b'a')
}

struct SequenceSummary<'a> {
    source: &'a [u8],
    start: u64,
    size: u64,
    is_reverse: bool,
    src_size: u64,
    columns: usize,
}

fn parse_s_summary(line: &[u8]) -> Result<SequenceSummary<'_>> {
    let mut parts = line
        .split(|b| b.is_ascii_whitespace())
        .filter(|b| !b.is_empty());
    let _tag = parts.next();
    let source = parts.next().context("Missing MAF sequence source")?;
    let start = parse_u64_bytes(parts.next().context("Missing MAF start")?, "start")?;
    let size = parse_u64_bytes(parts.next().context("Missing MAF size")?, "size")?;
    let strand = parts.next().context("Missing MAF strand")?;
    let is_reverse = match strand {
        b"+" => false,
        b"-" => true,
        other => bail!("invalid strand '{}'", String::from_utf8_lossy(other)),
    };
    let src_size = parse_u64_bytes(parts.next().context("Missing MAF srcSize")?, "srcSize")?;
    let text = parts.next().context("Missing MAF sequence text")?;
    if parts.next().is_some() {
        bail!("expected 7 fields in a sequence line (s src start size strand srcSize text)");
    }
    Ok(SequenceSummary {
        source,
        start,
        size,
        is_reverse,
        src_size,
        columns: text.len(),
    })
}

fn parse_u64_bytes(bytes: &[u8], name: &str) -> Result<u64> {
    let text = std::str::from_utf8(bytes)
        .with_context(|| format!("invalid {name} '{}'", String::from_utf8_lossy(bytes)))?;
    text.parse::<u64>()
        .with_context(|| format!("invalid {name} '{text}'"))
}

fn detect_compression(path: &Path) -> Result<Compression> {
    let mut file =
        File::open(path).with_context(|| format!("Failed opening {}", path.display()))?;
    let mut magic = [0u8; 2];
    let read = file.read(&mut magic)?;
    if read < 2 || magic != [0x1F, 0x8B] {
        return Ok(Compression::Plain);
    }
    if BgzfReader::has_bc_subfield(&mut file)? {
        Ok(Compression::Bgzf)
    } else {
        Ok(Compression::Gzip)
    }
}

fn score_of(line: &[u8]) -> Option<f64> {
    for part in line.split(|b| b.is_ascii_whitespace()) {
        if let Some(val) = part.strip_prefix(b"score=")
            && let Ok(s) = std::str::from_utf8(val)
            && let Ok(score) = s.parse::<f64>()
            && score.is_finite()
        {
            return Some(score);
        }
    }
    None
}

// Reads one block, starting at its `a` line, returning the block and the
// exact number of bytes consumed from `reader`.
fn read_block(reader: &mut dyn BufRead, index: usize) -> Result<(MafBlock, u64)> {
    let mut block = MafBlock {
        index,
        score: None,
        columns: 0,
        rows: Vec::new(),
        contexts: Vec::new(),
        empty_rows: Vec::new(),
    };
    let mut line = Vec::new();
    let mut started = false;
    let mut consumed = 0u64;
    loop {
        if started {
            let peek = reader.fill_buf()?;
            if peek.is_empty() {
                break;
            }
            if peek[0] == b'a' && (peek.len() == 1 || peek[1].is_ascii_whitespace()) {
                break;
            }
        }
        line.clear();
        let read = reader.read_until(b'\n', &mut line)?;
        if read == 0 {
            break;
        }
        consumed += read as u64;
        let text = line.trim_ascii();
        if text.is_empty() {
            if started {
                break;
            }
            continue;
        }
        if is_a_line(text) {
            block.score = score_of(text);
            started = true;
        } else if is_tag(text, b's') {
            let sequence = MafSequence::from_buf(text)?;
            if block.rows.is_empty() {
                block.columns = sequence.text.len();
            }
            block.rows.push(MafRow {
                species: species_of(&sequence.source).to_string(),
                source: sequence.source,
                start: sequence.start as u64,
                size: sequence.size as u64,
                is_reverse: matches!(sequence.strand, DnaStrand::Reverse),
                source_size: sequence.src_size as u64,
                text: sequence.text,
            });
        } else if is_tag(text, b'i') {
            block.contexts.push(parse_context(text)?);
        } else if is_tag(text, b'e') {
            block.empty_rows.push(parse_empty_row(text)?);
        }
    }
    if !started {
        bail!("Block starts with no alignment line");
    }
    Ok((block, consumed))
}

// `i src leftStatus leftCount rightStatus rightCount`
fn parse_context(line: &[u8]) -> Result<MafContext> {
    let fields = fields(line, 6).context("Invalid MAF information line")?;
    Ok(MafContext {
        source: fields[1].clone(),
        left_status: fields[2].clone(),
        left_count: number(&fields[3], "leftCount")?,
        right_status: fields[4].clone(),
        right_count: number(&fields[5], "rightCount")?,
    })
}

// `e src start size strand srcSize status`
fn parse_empty_row(line: &[u8]) -> Result<MafEmptyRow> {
    let fields = fields(line, 7).context("Invalid MAF empty line")?;
    Ok(MafEmptyRow {
        species: species_of(&fields[1]).to_string(),
        source: fields[1].clone(),
        start: number(&fields[2], "start")?,
        size: number(&fields[3], "size")?,
        is_reverse: fields[4] == "-",
        source_size: number(&fields[5], "srcSize")?,
        status: fields[6].clone(),
    })
}

fn fields(line: &[u8], count: usize) -> Option<Vec<String>> {
    let fields: Vec<String> = line
        .split(|b| b.is_ascii_whitespace())
        .filter(|f| !f.is_empty())
        .map(|f| String::from_utf8_lossy(f).into_owned())
        .collect();
    (fields.len() >= count).then_some(fields)
}

fn number(value: &str, name: &str) -> Result<u64> {
    value
        .parse()
        .with_context(|| format!("Invalid {name} '{value}'"))
}

/// BGZF reader built on `flate2`, supporting 64-bit virtual offset seeking.
struct BgzfReader {
    file: File,
    block_offset: u64,
    next_block_offset: u64,
    buf: Vec<u8>,
    pos: usize,
    compressed_buf: Vec<u8>,
}

impl BgzfReader {
    fn open(path: &Path) -> Result<Self> {
        let file =
            File::open(path).with_context(|| format!("Failed opening {}", path.display()))?;
        Ok(Self {
            file,
            block_offset: 0,
            next_block_offset: 0,
            buf: Vec::new(),
            pos: 0,
            compressed_buf: Vec::new(),
        })
    }

    // Checks whether an opened file at offset 2 starts with a BGZF member.
    fn has_bc_subfield(file: &mut File) -> Result<bool> {
        file.seek(SeekFrom::Start(0))?;
        Ok(Self::read_member_header(file)?.is_some())
    }

    fn virtual_offset(&self) -> u64 {
        if self.pos < self.buf.len() {
            (self.block_offset << 16) | (self.pos as u64)
        } else {
            self.next_block_offset << 16
        }
    }

    fn seek_virtual(&mut self, voffset: u64) -> io::Result<()> {
        let coffset = voffset >> 16;
        let uoffset = (voffset & 0xFFFF) as usize;
        if self.buf.is_empty() || coffset != self.block_offset {
            self.next_block_offset = coffset;
            self.buf.clear();
            self.pos = 0;
            if !self.read_next_member()? {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "Unexpected EOF seeking BGZF block",
                ));
            }
        }
        self.pos = uoffset.min(self.buf.len());
        Ok(())
    }

    // Parses a BGZF member header starting at `file`'s current position.
    // Returns `Some((bsize, header_and_extra))` when valid BGZF, or `None`.
    fn read_member_header(file: &mut File) -> io::Result<Option<(u16, Vec<u8>)>> {
        let mut fixed = [0u8; 12];
        let mut read = 0usize;
        while read < fixed.len() {
            let n = file.read(&mut fixed[read..])?;
            if n == 0 {
                if read == 0 {
                    return Ok(None);
                }
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "Truncated BGZF header",
                ));
            }
            read += n;
        }
        if fixed[0] != 0x1F || fixed[1] != 0x8B || fixed[2] != 8 || (fixed[3] & 0x04) == 0 {
            return Ok(None);
        }
        let xlen = u16::from_le_bytes([fixed[10], fixed[11]]) as usize;
        let mut header = Vec::with_capacity(12 + xlen);
        header.extend_from_slice(&fixed);
        header.resize(12 + xlen, 0);
        file.read_exact(&mut header[12..])?;
        let extra = &header[12..];
        let mut i = 0usize;
        while i + 4 <= xlen {
            let si1 = extra[i];
            let si2 = extra[i + 1];
            let slen = u16::from_le_bytes([extra[i + 2], extra[i + 3]]) as usize;
            i += 4;
            if i + slen > xlen {
                break;
            }
            if si1 == b'B' && si2 == b'C' && slen == 2 {
                let bsize = u16::from_le_bytes([extra[i], extra[i + 1]]);
                if (bsize as usize) + 1 < 12 + xlen + 8 {
                    return Ok(None);
                }
                return Ok(Some((bsize, header)));
            }
            i += slen;
        }
        Ok(None)
    }

    fn read_next_member(&mut self) -> io::Result<bool> {
        loop {
            self.file.seek(SeekFrom::Start(self.next_block_offset))?;
            let Some((bsize, header)) = Self::read_member_header(&mut self.file)? else {
                // Distinguish clean EOF from trailing non-BGZF data.
                let pos = self.file.stream_position()?;
                let end = self.file.seek(SeekFrom::End(0))?;
                if pos == end {
                    return Ok(false);
                }
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Non-BGZF gzip member encountered",
                ));
            };
            let total = bsize as usize + 1;
            self.compressed_buf.resize(total, 0);
            self.compressed_buf[..header.len()].copy_from_slice(&header);
            self.file
                .read_exact(&mut self.compressed_buf[header.len()..])?;
            self.buf.clear();
            let mut decoder = GzDecoder::new(self.compressed_buf.as_slice());
            decoder.read_to_end(&mut self.buf)?;
            self.block_offset = self.next_block_offset;
            self.next_block_offset += total as u64;
            self.pos = 0;
            if !self.buf.is_empty() {
                return Ok(true);
            }
        }
    }
}

impl Read for BgzfReader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let avail = self.fill_buf()?;
        let n = avail.len().min(out.len());
        out[..n].copy_from_slice(&avail[..n]);
        self.consume(n);
        Ok(n)
    }
}

impl BufRead for BgzfReader {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        if self.pos >= self.buf.len() && !self.read_next_member()? {
            return Ok(&[]);
        }
        Ok(&self.buf[self.pos..])
    }

    fn consume(&mut self, amt: usize) {
        self.pos = (self.pos + amt).min(self.buf.len());
    }
}

#[cfg(test)]
mod test {
    use std::fs;
    use std::io::Write;

    use flate2::Compression as FlateCompression;
    use flate2::write::GzEncoder;
    use tempfile::TempDir;

    use super::*;

    const FIXTURE: &str = "../../tests/files/maf/simple.maf";

    fn write(dir: &TempDir, name: &str, content: &[u8]) -> PathBuf {
        let path = dir.path().join(name);
        fs::write(&path, content).expect("Failed writing test file");
        path
    }

    // Encodes `chunks` as separate BGZF members with `BC` extra subfields,
    // followed by the standard empty 28-byte BGZF EOF block.
    fn encode_bgzf(chunks: &[&[u8]]) -> Vec<u8> {
        let mut out = Vec::new();
        for chunk in chunks {
            let mut encoder = GzEncoder::new(Vec::new(), FlateCompression::default());
            encoder.write_all(chunk).unwrap();
            let gz = encoder.finish().unwrap();
            // Insert FEXTRA (0x04) + XLEN=6 + BC(2) + BSIZE(2) into standard 10-byte gzip header.
            assert!(gz.len() >= 18);
            let mut member = Vec::with_capacity(gz.len() + 8);
            member.extend_from_slice(&gz[..3]);
            member.push(gz[3] | 0x04);
            member.extend_from_slice(&gz[4..10]);
            member.extend_from_slice(&6u16.to_le_bytes()); // XLEN
            member.extend_from_slice(b"BC");
            member.extend_from_slice(&2u16.to_le_bytes()); // SLEN
            let bsize = (gz.len() + 8 - 1) as u16;
            member.extend_from_slice(&bsize.to_le_bytes());
            member.extend_from_slice(&gz[10..]);
            out.extend_from_slice(&member);
        }
        // Empty BGZF EOF member.
        let encoder = GzEncoder::new(Vec::new(), FlateCompression::default());
        let gz = encoder.finish().unwrap();
        let mut eof = Vec::with_capacity(gz.len() + 8);
        eof.extend_from_slice(&gz[..3]);
        eof.push(gz[3] | 0x04);
        eof.extend_from_slice(&gz[4..10]);
        eof.extend_from_slice(&6u16.to_le_bytes());
        eof.extend_from_slice(b"BC");
        eof.extend_from_slice(&2u16.to_le_bytes());
        let bsize = (gz.len() + 8 - 1) as u16;
        eof.extend_from_slice(&bsize.to_le_bytes());
        eof.extend_from_slice(&gz[10..]);
        out.extend_from_slice(&eof);
        out
    }

    #[test]
    fn test_index_blocks() {
        let view = MafView::open(Path::new(FIXTURE)).unwrap();
        assert_eq!(view.block_count(), 3);
        assert_eq!(view.species(), ["hg18", "panTro1", "baboon", "mm4", "rn3"]);
        assert_eq!(view.reference(), Some("hg18.chr7"));
        assert_eq!(view.reference_length(), Some(158545518));
        assert_eq!(view.aligned_bases(), 38 + 6 + 13);
        assert_eq!(view.max_sequences(), 5);
        assert!(MafView::has_block(Path::new(FIXTURE)).unwrap());
        let first = view.block_summary(0).unwrap();
        assert_eq!(first.score, Some(23262.0));
        assert_eq!(first.start, 27578828);
        assert_eq!(first.end, 27578828 + 38);
        assert_eq!(first.sequence_count, 5);
        assert_eq!(view.block_summary(1).unwrap().columns, 6);
        assert!(view.block_summary(3).is_none());
        assert_eq!(view.block_summaries(1, 10).len(), 2);
    }

    #[test]
    fn test_read_block() {
        let view = MafView::open(Path::new(FIXTURE)).unwrap();
        let block = view.block(1).unwrap();
        assert_eq!(block.score, Some(5062.0));
        assert_eq!(block.rows.len(), 5);
        assert_eq!(block.rows[4].species, "rn3");
        assert_eq!(block.rows[4].text, b"taagga");
        assert!(view.block(3).is_err());
    }

    #[test]
    fn test_positions_and_reference_columns() {
        let view = MafView::open(Path::new(FIXTURE)).unwrap();
        let block = view.block(0).unwrap();
        let reference = &block.rows[0];
        assert_eq!(reference.position_at(0), Some(27578829));
        assert_eq!(reference.position_at(3), None);
        assert_eq!(reference.position_at(4), Some(27578832));
        assert_eq!(reference.position_at(500), None);
        assert_eq!(reference.column_of_position(27578829), Some(0));
        assert_eq!(reference.column_of_position(27578832), Some(4));
        assert_eq!(reference.column_of_position(27578828), None);
        let columns = block.reference_columns();
        assert_eq!(columns.len(), 38);
        assert!(!columns.contains(&3));
    }

    #[test]
    fn test_dot_gap_handling() {
        let row = MafRow {
            source: String::from("hg38.chr1"),
            species: String::from("hg38"),
            start: 10,
            size: 3,
            is_reverse: false,
            source_size: 100,
            text: b"A.C-T".to_vec(),
        };
        assert_eq!(row.position_at(1), None);
        assert_eq!(row.position_at(2), Some(12));
        assert_eq!(row.column_of_position(13), Some(4));
    }

    #[test]
    fn test_context_and_empty_lines_and_short_ref_find() {
        let dir = TempDir::new().unwrap();
        let path = write(
            &dir,
            "lines.maf",
            b"##maf version=1\n\
              a score=-1.5e2\n\
              s hg38.chr1 100 4 + 1000 AC-GT\n\
              s mm39.chr2 200 5 - 2000 ACTGT\n\
              i mm39.chr2 C 0 I 12\n\
              e rn7.chr3 50 30 + 3000 I\n\
              \n\
              a score=5\n\
              s hg38.chr2 300 2 + 1000 GA\n",
        );
        let view = MafView::open(&path).unwrap();
        let block = view.block(0).unwrap();
        assert_eq!(block.score, Some(-150.0));
        assert_eq!(block.contexts[0].right_status, "I");
        assert_eq!(block.contexts[0].right_count, 12);
        let empty = &block.empty_rows[0];
        assert_eq!(empty.species, "rn7");
        assert_eq!((empty.start, empty.size, empty.source_size), (50, 30, 3000));
        assert_eq!(empty.status, "I");
        assert!(block.rows[1].is_reverse);
        assert_eq!(view.find_block(None, 102), Some(0));
        assert_eq!(view.find_block(Some("hg38.chr2"), 150), Some(1));
        assert_eq!(view.find_block(Some("chr2"), 150), Some(1));
        assert_eq!(view.find_block(Some("hg38.chr9"), 150), None);
        assert_eq!(view.find_block(None, 900), None);
    }

    #[test]
    fn test_read_gzipped_forward_and_backward() {
        let dir = TempDir::new().unwrap();
        let mut encoder = GzEncoder::new(Vec::new(), FlateCompression::default());
        encoder
            .write_all(&fs::read(FIXTURE).unwrap())
            .expect("Failed compressing fixture");
        let path = write(&dir, "simple.maf.gz", &encoder.finish().unwrap());
        let view = MafView::open(&path).unwrap();
        assert!(view.is_gzip());
        assert_eq!(view.compression, Compression::Gzip);
        assert_eq!(view.block_count(), 3);
        // Step forward 0 -> 1 -> 2, then backward 2 -> 0 (cache/rewind).
        assert_eq!(view.block(0).unwrap().rows[0].start, 27578828);
        assert_eq!(view.block(1).unwrap().rows[0].text, b"TAAAGA");
        assert_eq!(view.block(2).unwrap().rows[3].species, "mm4");
        assert_eq!(view.block(0).unwrap().rows[0].start, 27578828);
    }

    #[test]
    fn test_read_bgzf_random_access() {
        let dir = TempDir::new().unwrap();
        let b0 = b"##maf version=1\na score=10\ns hg38.chr1 10 4 + 100 ACGT\n\n";
        let b1 = b"a score=20\ns hg38.chr1 50 4 + 100 TGCA\n";
        let b2 = b"a score=-5\ns hg38.chr1 90 4 + 100 GGGG\ns mm39.chr1 90 4 - 100 CCCC\n";
        let bgzf = encode_bgzf(&[b0, b1, b2]);
        let path = write(&dir, "blocks.maf.gz", &bgzf);
        let view = MafView::open(&path).unwrap();
        assert!(view.is_gzip());
        assert_eq!(view.compression, Compression::Bgzf);
        assert_eq!(view.block_count(), 3);
        // Jump straight to block 2, then back to 0 and 1.
        assert_eq!(view.block(2).unwrap().rows[0].text, b"GGGG");
        assert_eq!(view.block(0).unwrap().rows[0].text, b"ACGT");
        assert_eq!(view.block(1).unwrap().rows[0].text, b"TGCA");
    }

    #[test]
    fn test_overview_bins_spanning_and_species_grid() {
        let dir = TempDir::new().unwrap();
        let path = write(
            &dir,
            "span.maf",
            b"##maf version=1\n\
              a score=-10\n\
              s hg38.chr1 0 60 + 100 ACGT\n\
              s mm39.chr1 0 60 - 100 ACGT\n\
              \n\
              a score=-2\n\
              s hg38.chr1 80 20 + 100 A--T\n",
        );
        let view = MafView::open(&path).unwrap();
        let overview = view.overview(4);
        assert!(overview.is_by_position);
        assert_eq!((overview.start, overview.end), (0, 100));
        assert_eq!(overview.min_score, Some(-10.0));
        assert_eq!(overview.max_score, Some(-2.0));
        // Block 0 spans bins 0 (0..25), 1 (25..50), and 2 (50..75).
        assert_eq!(overview.bins[0].aligned_bases, 25);
        assert_eq!(overview.bins[1].aligned_bases, 25);
        assert_eq!(overview.bins[2].aligned_bases, 10);
        assert_eq!(overview.bins[3].aligned_bases, 20);
        assert_eq!(overview.bins[0].reverse_blocks, 1);
        assert_eq!(overview.bins[3].reverse_blocks, 0);
        let grid = view.species_grid(2, 4);
        assert_eq!(grid.len(), 8);
        // hg38 is in all 4 bins; mm39 is in bins 0..=2, absent from bin 3.
        assert_eq!(grid[0..4], [1.0, 1.0, 1.0, 1.0]);
        assert_eq!(grid[4..8], [1.0, 1.0, 1.0, 0.0]);
    }

    #[test]
    fn test_rejects_non_maf_and_prose_a_lines() {
        let dir = TempDir::new().unwrap();
        let path = write(&dir, "reads.fq", b"@r1\nACGT\n+\nIIII\n");
        let error = MafView::open(&path).unwrap_err().to_string();
        assert!(error.contains("Not a MAF file"));
        assert!(!MafView::has_block(&path).unwrap());

        let prose = write(&dir, "prose.txt", b"another line\nsomething else\n");
        assert!(MafView::open(&prose).is_err());

        let empty = write(&dir, "empty.maf", b"##maf version=1\n");
        let error = MafView::open(&empty).unwrap_err().to_string();
        assert_eq!(error, "No alignment blocks found");
        assert!(!MafView::has_block(&empty).unwrap());
    }
}
