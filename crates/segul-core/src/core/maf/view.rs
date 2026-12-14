//! Read MAF files for interactive viewers.
//!
//! Opening a file indexes its alignment blocks: where each starts in the
//! file, its score, and its place on the reference, the first sequence of
//! each block. Blocks are read one at a time on request, so viewers never
//! hold a whole genome alignment in memory. Plain and gzipped files open;
//! gzipped files have no random access, so reading a block decompresses
//! the file up to it.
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

use std::collections::HashMap;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use flate2::read::MultiGzDecoder;

use crate::helper::types::DnaStrand;
use crate::parser::maf::{MafAlignment, MafSequence};

const BUF_SIZE: usize = 1 << 16;
const GAP: u8 = b'-';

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
        if code == GAP {
            return None;
        }
        let before = self.text[..column].iter().filter(|&&c| c != GAP).count();
        Some(self.start + before as u64 + 1)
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
                .filter(|&c| row.text[c] != GAP)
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
    pub max_score: Option<f64>,
    pub max_sequences: usize,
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
    pub bins: Vec<MafOverviewBin>,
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
    sequence_count: usize,
    columns: usize,
}

/// An open MAF file. Blocks are read on request.
#[derive(Debug)]
pub struct MafView {
    path: PathBuf,
    is_gzip: bool,
    blocks: Vec<BlockEntry>,
    species: Vec<String>,
    references: Vec<String>,
    reference_sizes: Vec<u64>,
}

impl MafView {
    /// Indexes the blocks of a MAF file, plain or gzipped.
    pub fn open(path: &Path) -> Result<Self> {
        let mut view = Self {
            path: path.to_path_buf(),
            is_gzip: is_gzip(path)?,
            blocks: Vec::new(),
            species: Vec::new(),
            references: Vec::new(),
            reference_sizes: Vec::new(),
        };
        view.index()?;
        Ok(view)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn is_gzip(&self) -> bool {
        self.is_gzip
    }

    pub fn block_count(&self) -> usize {
        self.blocks.len()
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

    /// Reads block `index` from the file.
    pub fn block(&self, index: usize) -> Result<MafBlock> {
        let entry = self
            .blocks
            .get(index)
            .with_context(|| format!("Failed finding block {}", index + 1))?;
        let mut reader = self.reader_at(entry.offset)?;
        read_block(&mut reader, index)
            .with_context(|| format!("Failed reading block {}", index + 1))
    }

    /// Blocks grouped into `bins` bars. With one reference, bars follow the
    /// stretch of it the blocks cover; otherwise they follow file order.
    pub fn overview(&self, bins: usize) -> MafOverview {
        let bin_count = bins.max(1);
        let is_by_position = self.references.len() == 1;
        let start = self.blocks.iter().map(|b| b.start).min().unwrap_or(0);
        let end = self
            .blocks
            .iter()
            .map(|b| b.start + b.size)
            .max()
            .unwrap_or(0)
            .max(start + 1);
        let mut out: Vec<MafOverviewBin> = (0..bin_count)
            .map(|_| MafOverviewBin {
                first_block: usize::MAX,
                block_count: 0,
                max_score: None,
                max_sequences: 0,
            })
            .collect();
        let total = self.blocks.len().max(1);
        for (i, block) in self.blocks.iter().enumerate() {
            let bin = if is_by_position {
                let offset = block.start.saturating_sub(start).min(end - start - 1);
                (offset as u128 * bin_count as u128 / (end - start) as u128) as usize
            } else {
                i * bin_count / total
            };
            let slot = &mut out[bin.min(bin_count - 1)];
            slot.first_block = slot.first_block.min(i);
            slot.block_count += 1;
            slot.max_sequences = slot.max_sequences.max(block.sequence_count);
            if let Some(score) = block.score {
                slot.max_score = Some(slot.max_score.map_or(score, |m| m.max(score)));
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
            bins: out,
        }
    }

    /// The block holding zero-based `position` on the reference, or the
    /// nearest block after it. With `reference`, only blocks on that
    /// sequence count.
    pub fn find_block(&self, reference: Option<&str>, position: u64) -> Option<usize> {
        let reference_id = match reference {
            Some(name) => Some(self.references.iter().position(|r| r == name)?),
            None => None,
        };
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

    fn index(&mut self) -> Result<()> {
        let mut reader = self.reader_at(0)?;
        let mut species_ids: HashMap<String, usize> = HashMap::new();
        let mut reference_ids: HashMap<String, usize> = HashMap::new();
        let mut line = Vec::new();
        let mut offset: u64 = 0;
        let mut line_number = 0;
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
            let text = line.trim_ascii();
            match text.first() {
                None => {
                    if let Some(block) = current.take() {
                        self.push_block(block);
                    }
                }
                Some(b'#') if text.starts_with(b"##maf") => saw_header = true,
                Some(b'a') => {
                    if let Some(block) = current.take() {
                        self.push_block(block);
                    }
                    current = Some(BlockEntry {
                        offset: line_start,
                        score: score_of(text),
                        reference: usize::MAX,
                        start: 0,
                        size: 0,
                        is_reverse: false,
                        sequence_count: 0,
                        columns: 0,
                    });
                }
                Some(b's') => {
                    let Some(block) = current.as_mut() else {
                        bail!("Sequence line {line_number} is outside a block");
                    };
                    let source = field(text, 1)
                        .with_context(|| format!("Invalid MAF sequence line {line_number}"))?;
                    let species = species_of(&source);
                    if !species_ids.contains_key(species) {
                        species_ids.insert(species.to_string(), self.species.len());
                        self.species.push(species.to_string());
                    }
                    if block.sequence_count == 0 {
                        let sequence = MafSequence::from_buf(text)
                            .with_context(|| format!("Invalid MAF sequence line {line_number}"))?;
                        let next_id = self.references.len();
                        let id = *reference_ids
                            .entry(sequence.source.clone())
                            .or_insert(next_id);
                        if id == next_id {
                            self.references.push(sequence.source.clone());
                            self.reference_sizes.push(sequence.src_size as u64);
                        }
                        block.reference = id;
                        block.start = sequence.start as u64;
                        block.size = sequence.size as u64;
                        block.is_reverse = matches!(sequence.strand, DnaStrand::Reverse);
                        block.columns = sequence.text.len();
                    }
                    block.sequence_count += 1;
                }
                _ => {}
            }
        }
        if let Some(block) = current.take() {
            self.push_block(block);
        }
        if self.blocks.is_empty() {
            if saw_header {
                bail!("No alignment blocks found");
            }
            bail!("Not a MAF file: no alignment blocks found");
        }
        Ok(())
    }

    // Keeps blocks that hold at least one sequence.
    fn push_block(&mut self, block: BlockEntry) {
        if block.sequence_count > 0 {
            self.blocks.push(block);
        }
    }

    fn reader_at(&self, offset: u64) -> Result<Box<dyn BufRead>> {
        let mut file = File::open(&self.path)
            .with_context(|| format!("Failed opening {}", self.path.display()))?;
        if self.is_gzip {
            let mut decoder =
                BufReader::with_capacity(BUF_SIZE, MultiGzDecoder::new(BufReader::new(file)));
            // Gzip has no random access; read past the earlier blocks.
            io::copy(&mut (&mut decoder).take(offset), &mut io::sink())?;
            return Ok(Box::new(decoder));
        }
        file.seek(SeekFrom::Start(offset))?;
        Ok(Box::new(BufReader::with_capacity(BUF_SIZE, file)))
    }
}

/// Species part of a MAF source name: `hg38` in `hg38.chr22`.
pub fn species_of(source: &str) -> &str {
    source
        .split_once('.')
        .map_or(source, |(species, _)| species)
}

// Whether `path` is gzipped, by its first bytes.
fn is_gzip(path: &Path) -> Result<bool> {
    let mut file =
        File::open(path).with_context(|| format!("Failed opening {}", path.display()))?;
    let mut magic = [0u8; 2];
    let read = file.read(&mut magic)?;
    Ok(read == 2 && magic == [0x1F, 0x8B])
}

fn score_of(line: &[u8]) -> Option<f64> {
    let mut alignment = MafAlignment::new();
    alignment.parse_scores(&String::from_utf8_lossy(line));
    alignment.score
}

// Reads one block, starting at its `a` line.
fn read_block(reader: &mut dyn BufRead, index: usize) -> Result<MafBlock> {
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
    loop {
        line.clear();
        if reader.read_until(b'\n', &mut line)? == 0 {
            break;
        }
        let text = line.trim_ascii();
        match text.first() {
            None if started => break,
            None => {}
            Some(b'a') if started => break,
            Some(b'a') => {
                block.score = score_of(text);
                started = true;
            }
            Some(b's') => {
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
            }
            Some(b'i') => block.contexts.push(parse_context(text)?),
            Some(b'e') => block.empty_rows.push(parse_empty_row(text)?),
            _ => {}
        }
    }
    if !started {
        bail!("Block starts with no alignment line");
    }
    Ok(block)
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

fn field(line: &[u8], index: usize) -> Option<String> {
    line.split(|b| b.is_ascii_whitespace())
        .filter(|f| !f.is_empty())
        .nth(index)
        .map(|f| String::from_utf8_lossy(f).into_owned())
}

fn number(value: &str, name: &str) -> Result<u64> {
    value
        .parse()
        .with_context(|| format!("Invalid {name} '{value}'"))
}

#[cfg(test)]
mod test {
    use std::fs;
    use std::io::Write;

    use flate2::Compression;
    use flate2::write::GzEncoder;
    use tempfile::TempDir;

    use super::*;

    const FIXTURE: &str = "../../tests/files/maf/simple.maf";

    fn write(dir: &TempDir, name: &str, content: &[u8]) -> PathBuf {
        let path = dir.path().join(name);
        fs::write(&path, content).expect("Failed writing test file");
        path
    }

    #[test]
    fn test_index_blocks() {
        let view = MafView::open(Path::new(FIXTURE)).unwrap();
        assert_eq!(view.block_count(), 3);
        assert_eq!(view.species(), ["hg18", "panTro1", "baboon", "mm4", "rn3"]);
        assert_eq!(view.reference(), Some("hg18.chr7"));
        assert_eq!(view.reference_length(), Some(158545518));
        let first = view.block_summary(0).unwrap();
        assert_eq!(first.score, Some(23262.0));
        assert_eq!(first.start, 27578828);
        assert_eq!(first.end, 27578828 + 38);
        assert_eq!(first.sequence_count, 5);
        assert_eq!(view.block_summary(1).unwrap().columns, 6);
        assert!(view.block_summary(3).is_none());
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
        let columns = block.reference_columns();
        assert_eq!(columns.len(), 38);
        assert!(!columns.contains(&3));
    }

    #[test]
    fn test_context_and_empty_lines() {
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
              s hg38.chr1 300 2 + 1000 GA\n",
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
        assert_eq!(view.find_block(Some("hg38.chr1"), 150), Some(1));
        assert_eq!(view.find_block(Some("hg38.chr2"), 150), None);
        assert_eq!(view.find_block(None, 900), None);
    }

    #[test]
    fn test_read_gzipped() {
        let dir = TempDir::new().unwrap();
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder
            .write_all(&fs::read(FIXTURE).unwrap())
            .expect("Failed compressing fixture");
        let path = write(&dir, "simple.maf.gz", &encoder.finish().unwrap());
        let view = MafView::open(&path).unwrap();
        assert!(view.is_gzip());
        assert_eq!(view.block_count(), 3);
        assert_eq!(view.block(2).unwrap().rows[3].species, "mm4");
    }

    #[test]
    fn test_overview_bins() {
        let view = MafView::open(Path::new(FIXTURE)).unwrap();
        let overview = view.overview(4);
        assert!(overview.is_by_position);
        assert_eq!(overview.start, 27578828);
        assert_eq!(overview.end, 27707221 + 13);
        assert_eq!(overview.bins[0].block_count, 1);
        assert_eq!(overview.bins[0].max_score, Some(23262.0));
        // Empty bins point to the next block.
        assert!(overview.bins.iter().all(|b| b.first_block < 3));
        assert_eq!(
            overview.bins.iter().map(|b| b.block_count).sum::<usize>(),
            3
        );
    }

    #[test]
    fn test_rejects_non_maf() {
        let dir = TempDir::new().unwrap();
        let path = write(&dir, "reads.fq", b"@r1\nACGT\n+\nIIII\n");
        let error = MafView::open(&path).unwrap_err().to_string();
        assert!(error.contains("Not a MAF file"));
        let empty = write(&dir, "empty.maf", b"##maf version=1\n");
        let error = MafView::open(&empty).unwrap_err().to_string();
        assert_eq!(error, "No alignment blocks found");
    }
}
