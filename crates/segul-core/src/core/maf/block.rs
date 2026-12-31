//! Normalize MAF blocks: sample naming and reference orientation.
use std::{
    collections::{HashMap, HashSet},
    io::{BufRead, Read},
    path::Path,
    sync::Arc,
};

use anyhow::{Context, Result, bail};

use crate::{
    helper::{
        alphabet, files,
        types::{DnaStrand, SeqMatrix},
    },
    parser::maf::{MafBlock, MafReader},
};

/// How MAF source names (e.g. `hg18.chr7`) become sample names.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SampleNaming {
    /// Use the text before the first dot (`hg18.chr7` becomes `hg18`).
    /// Sources without a dot are used as they are.
    #[default]
    AssemblyPrefix,
    /// Use the full source name. Each chromosome becomes its own sample.
    FullSource,
}

/// Map MAF source names to sample names and chromosomes.
pub(crate) struct SpeciesResolver {
    naming: SampleNaming,
    // Listed species with a dot, longest first, so the most specific name matches.
    dotted: Vec<String>,
    keep: Option<HashSet<String>>,
}

impl SpeciesResolver {
    /// Listed species name sources that contain dots, such as
    /// `GCF_000001405.40.NC_000001.11`, and limit output to those species.
    pub(crate) fn new(naming: SampleNaming, species: Option<&[String]>) -> Self {
        let mut dotted: Vec<String> = species
            .unwrap_or_default()
            .iter()
            .filter(|name| name.contains('.'))
            .cloned()
            .collect();
        dotted.sort_by(|a, b| b.len().cmp(&a.len()).then(a.cmp(b)));
        Self {
            naming,
            keep: species.map(|s| s.iter().cloned().collect()),
            dotted,
        }
    }

    /// Sample name of a MAF source.
    pub(crate) fn sample<'a>(&self, source: &'a str) -> &'a str {
        match (self.listed_prefix(source), self.naming) {
            (Some(name), _) => name,
            (None, SampleNaming::FullSource) => source,
            (None, SampleNaming::AssemblyPrefix) => before_dot(source),
        }
    }

    /// Chromosome part of a MAF source: the text after the sample prefix and a dot,
    /// or the whole source when there is no dot.
    pub(crate) fn chrom<'a>(&self, source: &'a str) -> &'a str {
        let prefix = self
            .listed_prefix(source)
            .unwrap_or_else(|| before_dot(source));
        match source.get(prefix.len() + 1..) {
            Some(chrom) if !chrom.is_empty() => chrom,
            _ => source,
        }
    }

    /// Whether a sample is written to the output.
    pub(crate) fn is_kept(&self, sample: &str) -> bool {
        self.keep.as_ref().is_none_or(|keep| keep.contains(sample))
    }

    /// The longest listed species that the source starts with.
    fn listed_prefix<'a>(&self, source: &'a str) -> Option<&'a str> {
        let dotted = self.dotted.iter().find(|name| {
            source
                .strip_prefix(name.as_str())
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
        });
        if let Some(name) = dotted {
            return Some(&source[..name.len()]);
        }
        // Any other listed species ends at the first dot.
        let name = before_dot(source);
        let is_listed = self.keep.as_ref().is_some_and(|keep| keep.contains(name));
        is_listed.then_some(name)
    }
}

fn before_dot(source: &str) -> &str {
    source.split('.').next().unwrap_or(source)
}

/// A MAF block oriented to the forward strand of its reference sequence.
/// Borrows from the [`BlockReader`] that read it.
pub(crate) struct RefBlock<'a> {
    /// Full MAF source of the reference row, e.g. `hg18.chr7`.
    pub source: &'a str,
    /// Reference chromosome, e.g. `chr7`.
    pub chrom: &'a str,
    /// Zero-based, half-open reference interval on the forward strand.
    pub start: usize,
    pub end: usize,
    pub src_size: usize,
    pub score: Option<f64>,
    /// The reference row, used for coordinates even if not written.
    pub ref_text: &'a [u8],
    /// Whether the reference row is written to the output.
    pub has_ref_row: bool,
    /// Rows dropped because a sample appeared more than once.
    pub duplicates: usize,
    block: &'a MafBlock,
    rows: &'a [BlockRow],
    samples: &'a [Sample],
}

/// A row written to the output.
#[derive(Clone, Copy)]
pub(crate) struct BlockRow {
    /// Position of the sample in the samples of the file.
    sample: usize,
    /// Position of the sequence line in the block.
    line: usize,
}

impl<'a> RefBlock<'a> {
    /// Number of alignment columns.
    pub(crate) fn ncols(&self) -> usize {
        self.ref_text.len()
    }

    /// Number of rows written to the output.
    pub(crate) fn nrows(&self) -> usize {
        self.rows.len()
    }

    /// Rows written to the output, reference first when kept. Each has the
    /// position of its sample in the file, the sample name, and the sequence.
    pub(crate) fn rows(&self) -> impl Iterator<Item = (usize, &'a Arc<str>, &'a [u8])> + use<'a> {
        let (block, samples) = (self.block, self.samples);
        self.rows.iter().map(move |row| {
            let text = block.text(&block.rows[row.line]);
            (row.sample, &samples[row.sample].name, text)
        })
    }

    /// Copy the rows to a matrix.
    pub(crate) fn to_matrix(&self) -> SeqMatrix {
        let mut matrix = SeqMatrix::with_capacity(self.nrows(), self.nrows() * self.ncols());
        for (_, sample, row) in self.rows() {
            matrix.push_with(sample.to_string(), |data| data.extend_from_slice(row));
        }
        matrix
    }
}

struct Sample {
    name: Arc<str>,
    is_kept: bool,
    // The last block with this sample, to find duplicates.
    last_block: usize,
}

/// Samples of a file, numbered in order of appearance.
#[derive(Default)]
struct SampleList {
    samples: Vec<Sample>,
    by_name: HashMap<Arc<str>, usize>,
    // Blocks list samples in a similar order, so the next one is usually near.
    next: usize,
}

impl SampleList {
    const NEAR: usize = 4;

    fn find_or_add(&mut self, name: &str, resolver: &SpeciesResolver) -> usize {
        let near = self.samples.iter().skip(self.next).take(Self::NEAR);
        let idx = match near.zip(self.next..).find(|(s, _)| &*s.name == name) {
            Some((_, idx)) => idx,
            None => match self.by_name.get(name) {
                Some(&idx) => idx,
                None => self.add(name, resolver),
            },
        };
        self.next = idx + 1;
        idx
    }

    fn add(&mut self, name: &str, resolver: &SpeciesResolver) -> usize {
        let idx = self.samples.len();
        let name: Arc<str> = Arc::from(name);
        self.by_name.insert(Arc::clone(&name), idx);
        self.samples.push(Sample {
            is_kept: resolver.is_kept(&name),
            name,
            last_block: 0,
        });
        idx
    }
}

/// Read the blocks of a MAF file one at a time, reusing the same memory.
pub(crate) struct BlockReader<'a, R> {
    reader: MafReader<R>,
    file: &'a Path,
    resolver: &'a SpeciesResolver,
    ref_sample: &'a str,
    block: MafBlock,
    rows: Vec<BlockRow>,
    samples: SampleList,
    ref_source: String,
    ref_chrom: String,
    blocks_read: usize,
}

impl<'a> BlockReader<'a, Box<dyn BufRead + Send>> {
    pub(crate) fn open(
        file: &'a Path,
        resolver: &'a SpeciesResolver,
        ref_sample: &'a str,
    ) -> Result<Self> {
        let reader = files::open_reader(file)?;
        Ok(Self::new(reader, file, resolver, ref_sample))
    }
}

impl<'a, R: Read> BlockReader<'a, R> {
    /// `file` is only used in error messages.
    pub(crate) fn new(
        reader: R,
        file: &'a Path,
        resolver: &'a SpeciesResolver,
        ref_sample: &'a str,
    ) -> Self {
        Self {
            reader: MafReader::new(reader),
            file,
            resolver,
            ref_sample,
            block: MafBlock::default(),
            rows: Vec::new(),
            samples: SampleList::default(),
            ref_source: String::new(),
            ref_chrom: String::new(),
            blocks_read: 0,
        }
    }

    /// Read the next block. The outer option is `None` at the end of the file, and
    /// the inner one is `None` when the block has no reference row.
    pub(crate) fn next_block(&mut self) -> Result<Option<Option<RefBlock<'_>>>> {
        let has_block = self
            .reader
            .next_block(&mut self.block)
            .with_context(|| format!("Failed reading {}", self.file.display()))?;
        if !has_block {
            return Ok(None);
        }
        self.blocks_read += 1;
        let (file, number) = (self.file, self.blocks_read);
        self.normalize()
            .map(Some)
            .with_context(|| format!("Invalid block {} in {}", number, file.display()))
    }

    fn normalize(&mut self) -> Result<Option<RefBlock<'_>>> {
        let block = &self.block;
        let Some(ref_idx) = block
            .rows
            .iter()
            .position(|row| self.resolver.sample(&block.source(row)) == self.ref_sample)
        else {
            return Ok(None);
        };
        let reference = block.rows[ref_idx].clone();
        let ncols = reference.text.len();
        if let Some(row) = block.rows.iter().find(|row| row.text.len() != ncols) {
            bail!(
                "rows in a block have different lengths: {} has {} columns, expected {}",
                block.source(row),
                row.text.len(),
                ncols
            );
        }
        let source = block.source(&reference);
        let ref_bases = ncols - count_bytes(block.text(&reference), |b| b == b'-');
        if ref_bases != reference.size {
            bail!(
                "reference {} at {} has {} bases but its size is {}",
                source,
                reference.start,
                ref_bases,
                reference.size
            );
        }
        let is_reverse = reference.strand == DnaStrand::Reverse;
        let start = if is_reverse {
            reference
                .src_size
                .checked_sub(reference.start + reference.size)
                .with_context(|| format!("invalid coordinates for {}", source))?
        } else {
            reference.start
        };
        if self.ref_source != source {
            self.ref_source = source.into_owned();
            self.ref_chrom = self.resolver.chrom(&self.ref_source).to_string();
        }
        let (has_ref_row, duplicates) = self.select_rows(ref_idx);
        if is_reverse {
            for row in &self.block.rows {
                alphabet::reverse_complement_in_place(&mut self.block.data[row.text.clone()]);
            }
        }
        Ok(Some(RefBlock {
            source: &self.ref_source,
            chrom: &self.ref_chrom,
            start,
            end: start + reference.size,
            src_size: reference.src_size,
            score: self.block.score,
            ref_text: self.block.text(&self.block.rows[ref_idx]),
            has_ref_row,
            duplicates,
            block: &self.block,
            rows: &self.rows,
            samples: &self.samples.samples,
        }))
    }

    /// List the rows to write: the reference first, then the first row of each other
    /// sample. Returns whether the reference is kept, and the number of duplicates.
    fn select_rows(&mut self, ref_idx: usize) -> (bool, usize) {
        self.rows.clear();
        self.samples.next = 0;
        let has_ref_row = self.resolver.is_kept(self.ref_sample);
        let mut duplicates = 0;
        let others = (0..self.block.rows.len()).filter(|&line| line != ref_idx);
        for line in std::iter::once(ref_idx).chain(others) {
            let source = self.block.source(&self.block.rows[line]);
            let name = self.resolver.sample(&source);
            let idx = self.samples.find_or_add(name, self.resolver);
            let sample = &mut self.samples.samples[idx];
            let is_repeated = sample.last_block == self.blocks_read;
            if is_repeated && (sample.is_kept || name == self.ref_sample) {
                duplicates += 1;
            } else if sample.is_kept {
                self.rows.push(BlockRow { sample: idx, line });
            }
            sample.last_block = self.blocks_read;
        }
        (has_ref_row, duplicates)
    }
}

/// Count the bytes that match.
pub(crate) fn count_bytes(bytes: &[u8], matches: impl Fn(u8) -> bool) -> usize {
    // Counts of short chunks fit in a byte, so the compiler can check many at once.
    bytes
        .chunks(u8::MAX as usize)
        .map(|chunk| usize::from(chunk.iter().map(|&b| u8::from(matches(b))).sum::<u8>()))
        .sum()
}

/// Sample name of the first sequence in the first alignment block of the files.
pub(crate) fn first_sample(
    files: &[std::path::PathBuf],
    resolver: &SpeciesResolver,
) -> Result<String> {
    for file in files {
        if let Some(source) = first_source(file)? {
            return Ok(resolver.sample(&source).to_string());
        }
    }
    bail!("No MAF alignment blocks found in the input files")
}

fn first_source(file: &Path) -> Result<Option<String>> {
    let mut reader = MafReader::new(files::open_reader(file)?);
    let mut block = MafBlock::default();
    let has_block = reader
        .next_block(&mut block)
        .with_context(|| format!("Failed reading {}", file.display()))?;
    Ok(has_block.then(|| block.source(&block.rows[0]).into_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reader<'a>(
        text: &'a str,
        resolver: &'a SpeciesResolver,
        ref_sample: &'a str,
    ) -> BlockReader<'a, &'a [u8]> {
        BlockReader::new(text.as_bytes(), Path::new("test.maf"), resolver, ref_sample)
    }

    fn rows(block: &RefBlock) -> Vec<(String, String)> {
        block
            .rows()
            .map(|(_, name, row)| (name.to_string(), String::from_utf8_lossy(row).to_string()))
            .collect()
    }

    fn pairs(rows: &[(&str, &str)]) -> Vec<(String, String)> {
        rows.iter()
            .map(|(name, row)| (name.to_string(), row.to_string()))
            .collect()
    }

    #[test]
    fn test_default_naming() {
        let resolver = SpeciesResolver::new(SampleNaming::AssemblyPrefix, None);
        assert_eq!(resolver.sample("hg18.chr7"), "hg18");
        assert_eq!(resolver.chrom("hg18.chr7"), "chr7");
        assert_eq!(resolver.sample("baboon"), "baboon");
        assert_eq!(resolver.chrom("baboon"), "baboon");
        assert_eq!(resolver.chrom("hg18.chrUn.random"), "chrUn.random");
    }

    #[test]
    fn test_full_source_naming() {
        let resolver = SpeciesResolver::new(SampleNaming::FullSource, None);
        assert_eq!(resolver.sample("hg18.chr7"), "hg18.chr7");
        assert_eq!(resolver.chrom("hg18.chr7"), "chr7");
    }

    #[test]
    fn test_listed_species_with_dots() {
        let species = vec!["GCF_000001405".to_string(), "GCF_000001405.40".to_string()];
        let resolver = SpeciesResolver::new(SampleNaming::AssemblyPrefix, Some(&species));
        let source = "GCF_000001405.40.NC_000001.11";
        assert_eq!(resolver.sample(source), "GCF_000001405.40");
        assert_eq!(resolver.chrom(source), "NC_000001.11");
        assert!(resolver.is_kept("GCF_000001405.40"));
        assert!(!resolver.is_kept("mm10"));
    }

    #[test]
    fn test_listed_species_with_full_source() {
        let species = vec!["hg18".to_string()];
        let resolver = SpeciesResolver::new(SampleNaming::FullSource, Some(&species));
        assert_eq!(resolver.sample("hg18.chr7"), "hg18");
        assert_eq!(resolver.sample("mm4.chr6"), "mm4.chr6");
        assert_eq!(resolver.chrom("mm4.chr6"), "chr6");
    }

    #[test]
    fn test_reference_first_and_duplicates() {
        let resolver = SpeciesResolver::new(SampleNaming::AssemblyPrefix, None);
        let text = "a\ns mm4.chr6 0 3 + 100 AC-T\ns hg18.chr7 10 4 + 100 ACGT\n\
            s mm4.chr1 0 4 + 100 ACGA\n\na\ns hg18.chr7 14 1 + 100 A\ns mm4.chr6 3 1 + 100 G\n";
        let mut reader = reader(text, &resolver, "hg18");
        let block = reader.next_block().unwrap().unwrap().unwrap();
        assert_eq!(rows(&block), pairs(&[("hg18", "ACGT"), ("mm4", "AC-T")]));
        assert_eq!(block.duplicates, 1);
        assert_eq!((block.chrom, block.start, block.end), ("chr7", 10, 14));
        let block = reader.next_block().unwrap().unwrap().unwrap();
        assert_eq!(rows(&block), pairs(&[("hg18", "A"), ("mm4", "G")]));
        assert_eq!(block.duplicates, 0);
        assert!(reader.next_block().unwrap().is_none());
    }

    #[test]
    fn test_reference_not_kept() {
        let species = vec!["mm4".to_string()];
        let resolver = SpeciesResolver::new(SampleNaming::AssemblyPrefix, Some(&species));
        let text = "a\ns hg18.chr7 0 1 + 100 A\ns hg18.chr8 0 1 + 100 A\n\
            s rn3.chr1 0 1 + 100 C\ns rn3.chr2 0 1 + 100 C\ns mm4.chr6 0 1 + 100 G\n";
        let mut reader = reader(text, &resolver, "hg18");
        let block = reader.next_block().unwrap().unwrap().unwrap();
        assert!(!block.has_ref_row);
        assert_eq!(rows(&block), pairs(&[("mm4", "G")]));
        // Repeated rows of samples that are left out do not count.
        assert_eq!(block.duplicates, 1);
        assert_eq!(block.ref_text, b"A");
    }

    #[test]
    fn test_minus_strand_reference_is_normalized() {
        let resolver = SpeciesResolver::new(SampleNaming::AssemblyPrefix, None);
        let text = "a\ns ref.chr1 90 5 - 100 ACGTT\ns other.chr1 0 4 + 100 AC-TT\n";
        let mut reader = reader(text, &resolver, "ref");
        let block = reader.next_block().unwrap().unwrap().unwrap();
        assert_eq!((block.start, block.end), (5, 10));
        assert_eq!(block.ref_text, b"AACGT");
        assert_eq!(rows(&block), pairs(&[("ref", "AACGT"), ("other", "AA-GT")]));
    }

    #[test]
    fn test_missing_reference_and_unequal_rows() {
        let resolver = SpeciesResolver::new(SampleNaming::AssemblyPrefix, None);
        let text = "a\ns mm4.chr6 0 4 + 100 ACGT\n\n\
            a\ns hg18.chr7 0 4 + 100 ACGT\ns mm4.chr6 0 3 + 100 ACG\n";
        let mut reader = reader(text, &resolver, "hg18");
        assert!(reader.next_block().unwrap().unwrap().is_none());
        assert!(reader.next_block().is_err());
    }

    #[test]
    fn test_count_bytes() {
        let bytes = [b"-A".repeat(400), b"-".to_vec()].concat();
        assert_eq!(count_bytes(&bytes, |b| b == b'-'), 401);
        assert_eq!(count_bytes(b"", |b| b == b'-'), 0);
    }

    #[test]
    fn test_first_sample() {
        let resolver = SpeciesResolver::new(SampleNaming::AssemblyPrefix, None);
        let files = vec![std::path::PathBuf::from("../../tests/files/maf/simple.maf")];
        assert_eq!(first_sample(&files, &resolver).unwrap(), "hg18");
    }
}
