//! Convert MAF blocks into per-locus alignments.
//!
//! Each block is oriented to the forward strand of the reference sequence and its
//! sources are renamed to sample names (`hg18.chr7` becomes `hg18`). Then:
//!
//! - With a BED file, a block is assigned to every region it overlaps on the same
//!   chromosome, clipped to the region, and merged with other blocks of the region
//!   across all input files. Samples missing from a block are padded with gaps.
//! - Without a BED file, each block is written to its own file, or blocks are merged
//!   per reference chromosome.
use std::{
    collections::{BTreeMap, HashMap},
    fmt::Display,
    fs,
    path::{Path, PathBuf},
    str::FromStr,
};

use anyhow::{Context, Result};
use colored::Colorize;
use rayon::prelude::*;

use super::{
    block::{self, BlockReader, RefBlock, SampleNaming, SpeciesResolver},
    clip::clip_columns,
    filter::BlockFilter,
    locus::{LocusPiece, LocusStats, build_locus},
    open::{OpenLoci, RegionClaims},
    region::{Region, RegionIndex, sanitize_name},
};
use crate::{
    core::OutputPrint,
    helper::{
        files,
        progress::{self, ProgressReporter},
        types::{DnaStrand, Header, OutputFmt, SeqMatrix},
        utils,
    },
    parser::bed::BedParser,
    report::{
        DirSnapshot, ReportContext, RunReportBuilder, WrittenReport, report_path,
        spec::{MafConvertParams, TaskKind, canonical},
        stats::MafConvertStats,
    },
    writer::sequences::SeqWriter,
};

/// Directory for blocks that match no BED region.
pub const UNMATCHED_DIR: &str = "unmatched";
/// Default name of the locus report, without the `.csv` extension.
pub const DEFAULT_REPORT_PREFIX: &str = "maf_convert";
// Blocks written together when each block is its own file.
const WRITE_BATCH: usize = 1024;

/// How blocks are grouped into output files when no BED file is given.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum MafGrouping {
    /// One file per block, named `{chrom}-{start}-{end}`.
    #[default]
    Block,
    /// One file per reference chromosome, with blocks merged in coordinate order.
    Chrom,
}

impl FromStr for MafGrouping {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "block" => Ok(Self::Block),
            "chrom" => Ok(Self::Chrom),
            _ => Err(format!("{} is not a valid MAF grouping", s)),
        }
    }
}

impl Display for MafGrouping {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Block => write!(f, "block"),
            Self::Chrom => write!(f, "chrom"),
        }
    }
}

/// Counts from a MAF conversion.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct MafConvertReport {
    pub files: usize,
    pub blocks_read: usize,
    /// Blocks without a row from the reference species.
    pub blocks_no_ref: usize,
    pub blocks_filtered: usize,
    /// Blocks that overlap no BED region.
    pub blocks_unmatched: usize,
    /// Rows dropped because a sample appeared more than once in a block.
    pub duplicate_rows: usize,
    /// Block pieces dropped because they overlap another piece of the same locus.
    pub overlapping_pieces: usize,
    pub loci_written: usize,
    /// BED regions without any aligned data.
    pub loci_empty: usize,
}

#[derive(Default)]
struct BlockCounts {
    read: usize,
    no_ref: usize,
    filtered: usize,
    duplicates: usize,
}

impl MafConvertReport {
    fn add_counts(&mut self, counts: &BlockCounts) {
        self.blocks_read += counts.read;
        self.blocks_no_ref += counts.no_ref;
        self.blocks_filtered += counts.filtered;
        self.duplicate_rows += counts.duplicates;
    }
}

/// A block that matches no BED region.
struct UnmatchedBlock {
    file_idx: usize,
    block_idx: usize,
    name: String,
    matrix: SeqMatrix,
}

/// What a file adds to a conversion with a BED file.
#[derive(Default)]
struct FileRegions {
    counts: BlockCounts,
    unmatched_count: usize,
    unmatched: Vec<UnmatchedBlock>,
    loci: Vec<FinishedLocus>,
}

struct FinishedLocus {
    id: usize,
    stats: LocusStats,
    is_written: bool,
}

/// Inputs shared by all files.
struct BlockSource<'a> {
    resolver: &'a SpeciesResolver,
    ref_sample: &'a str,
}

/// Convert MAF files to FASTA, NEXUS, or PHYLIP alignments.
///
/// # Example
/// ```
/// use std::path::{Path, PathBuf};
/// use segul_core::core::maf::convert::MafConverter;
/// use segul_core::helper::types::OutputFmt;
///
/// let output = tempfile::TempDir::with_prefix("maf").unwrap();
/// let files = vec![PathBuf::from("../../tests/files/maf/simple.maf")];
/// let report = MafConverter::new(&files, output.path(), &OutputFmt::Fasta)
///     .convert()
///     .unwrap();
/// assert_eq!(report.loci_written, 3);
/// assert!(output.path().join("chr7-27578828-27578866.fas").exists());
/// ```
pub struct MafConverter<'a> {
    input_files: &'a [PathBuf],
    output_dir: &'a Path,
    output_fmt: &'a OutputFmt,
    bed: Option<&'a Path>,
    grouping: MafGrouping,
    clip: bool,
    strand_aware: bool,
    naming: SampleNaming,
    ref_species: Option<String>,
    filter: BlockFilter,
    write_unmatched: bool,
    prefix: Option<String>,
    progress: Option<&'a dyn ProgressReporter>,
    report_context: ReportContext,
}

impl OutputPrint for MafConverter<'_> {}

impl<'a> MafConverter<'a> {
    pub fn new(
        input_files: &'a [PathBuf],
        output_dir: &'a Path,
        output_fmt: &'a OutputFmt,
    ) -> Self {
        Self {
            input_files,
            output_dir,
            output_fmt,
            bed: None,
            grouping: MafGrouping::default(),
            clip: true,
            strand_aware: false,
            naming: SampleNaming::default(),
            ref_species: None,
            filter: BlockFilter::default(),
            write_unmatched: false,
            prefix: None,
            progress: None,
            report_context: ReportContext::default(),
        }
    }

    /// Attach frontend provenance and SHA-256 checksum settings for `report.json`.
    pub fn with_report_context(mut self, context: ReportContext) -> Self {
        self.report_context = context;
        self
    }

    /// Report per-file progress to `reporter`, which can also cancel the run.
    pub fn with_progress(mut self, reporter: &'a dyn ProgressReporter) -> Self {
        self.progress = Some(reporter);
        self
    }

    /// Assign blocks to the regions in a BED file.
    pub fn with_bed(mut self, bed: &'a Path) -> Self {
        self.bed = Some(bed);
        self
    }

    /// Group blocks without a BED file. Ignored when a BED file is set.
    pub fn with_grouping(mut self, grouping: MafGrouping) -> Self {
        self.grouping = grouping;
        self
    }

    /// Clip blocks to BED regions (default). When off, overlapping blocks are kept whole.
    pub fn with_clip(mut self, clip: bool) -> Self {
        self.clip = clip;
        self
    }

    /// Reverse complement loci whose BED strand is `-`.
    pub fn with_strand_aware(mut self, strand_aware: bool) -> Self {
        self.strand_aware = strand_aware;
        self
    }

    pub fn with_naming(mut self, naming: SampleNaming) -> Self {
        self.naming = naming;
        self
    }

    /// Reference species. Defaults to the species of the first sequence in the first block.
    pub fn with_ref_species(mut self, ref_species: Option<String>) -> Self {
        self.ref_species = ref_species;
        self
    }

    pub fn with_filter(mut self, filter: BlockFilter) -> Self {
        self.filter = filter;
        self
    }

    /// Write blocks that match no BED region to the `unmatched` directory.
    pub fn with_unmatched(mut self, write_unmatched: bool) -> Self {
        self.write_unmatched = write_unmatched;
        self
    }

    /// Name of the locus report written with a BED file, without the extension.
    pub fn with_prefix(mut self, prefix: Option<String>) -> Self {
        self.prefix = prefix;
        self
    }

    pub fn convert(&self) -> Result<MafConvertReport> {
        let mut input_files = self.input_files.to_vec();
        input_files.sort();
        let resolver = SpeciesResolver::new(self.naming, self.filter.species.as_deref());
        let ref_sample = match &self.ref_species {
            Some(species) => species.clone(),
            None => block::first_sample(&input_files, &resolver)?,
        };
        fs::create_dir_all(self.output_dir).with_context(|| {
            format!(
                "Failed creating output directory {}",
                self.output_dir.display()
            )
        })?;
        let spin = utils::set_spinner();
        spin.set_message("Converting MAF files...");
        progress::report_start(self.progress, input_files.len());
        let source = BlockSource {
            resolver: &resolver,
            ref_sample: &ref_sample,
        };
        let mut report = match (self.bed, self.grouping) {
            (Some(bed), _) => self.convert_regions(bed, &input_files, &source)?,
            (None, MafGrouping::Block) => self.convert_blocks(&input_files, &source)?,
            (None, MafGrouping::Chrom) => self.convert_chroms(&input_files, &source)?,
        };
        report.files = input_files.len();
        spin.finish_with_message("Finished converting MAF files!\n");
        self.print_output_info(&ref_sample, &report);
        Ok(report)
    }

    /// Convert MAF files and write a unified `report.json`.
    pub fn convert_with_report(&self, auxiliary: &[(String, PathBuf)]) -> Result<WrittenReport> {
        let mut input_files = self.input_files.to_vec();
        alphanumeric_sort::sort_path_slice(&mut input_files);
        let resolver = SpeciesResolver::new(self.naming, self.filter.species.as_deref());
        let resolved_ref = match &self.ref_species {
            Some(species) => species.clone(),
            None => block::first_sample(&input_files, &resolver)?,
        };
        let params = MafConvertParams {
            output_format: canonical::output_fmt(self.output_fmt).to_string(),
            group_by: self.grouping.to_string(),
            clip: self.clip,
            strand_aware: self.strand_aware,
            naming: canonical::sample_naming(self.naming).to_string(),
            ref_species: self.ref_species.clone(),
            resolved_ref_species: Some(resolved_ref),
            species: self.filter.species.clone(),
            min_block_len: self.filter.min_ref_len,
            min_species: self.filter.min_species,
            min_score: self.filter.min_score,
            write_unmatched: self.write_unmatched,
            prefix: self.prefix.clone(),
        };
        let mut aux: Vec<(String, PathBuf)> = auxiliary.to_vec();
        if let Some(bed) = self.bed
            && !aux.iter().any(|(r, _)| r == "bed")
        {
            aux.push((String::from("bed"), bed.to_path_buf()));
        }
        let snapshot = DirSnapshot::capture(self.output_dir);
        let builder = RunReportBuilder::new(TaskKind::MafConvert, &self.report_context)
            .primary_inputs(&input_files)
            .auxiliary_inputs(aux)
            .parameters(&params)?;
        let report = self.convert()?;
        let stats = MafConvertStats {
            files: report.files,
            blocks_read: report.blocks_read,
            blocks_no_ref: report.blocks_no_ref,
            blocks_filtered: report.blocks_filtered,
            blocks_unmatched: report.blocks_unmatched,
            duplicate_rows: report.duplicate_rows,
            overlapping_pieces: report.overlapping_pieces,
            loci_written: report.loci_written,
            loci_empty: report.loci_empty,
        };
        let written = snapshot.written_files(self.output_dir);
        let output_pairs = written
            .into_iter()
            .map(|p| {
                let role = if p.extension().and_then(|e| e.to_str()) == Some("csv") {
                    "locus_report"
                } else {
                    "alignment"
                };
                (role, p)
            })
            .collect::<Vec<_>>();
        let report_file = report_path(self.output_dir, self.prefix.as_deref());
        builder
            .outputs(self.output_dir, output_pairs)
            .statistics(&stats)?
            .write_report(&report_file)
    }

    /// Loci are written as soon as a file has passed them, so only a few are kept in
    /// memory. This is not possible for loci with blocks in several files, or blocks
    /// that are out of order. A second read collects those.
    fn convert_regions(
        &self,
        bed: &Path,
        input_files: &[PathBuf],
        source: &BlockSource,
    ) -> Result<MafConvertReport> {
        let index = RegionIndex::from_bed(&BedParser::new(bed).parse()?);
        let claims = RegionClaims::new(index.regions().len());
        let results = input_files
            .par_iter()
            .enumerate()
            .map(|(file_idx, file)| {
                progress::track(self.progress, file, || {
                    self.convert_file_regions(file_idx, file, &index, &claims, source)
                })
            })
            .collect::<Result<Vec<FileRegions>>>()?;
        self.start_writing()?;
        let mut report = MafConvertReport::default();
        let mut loci = vec![(LocusStats::default(), false); index.regions().len()];
        let mut unmatched = Vec::new();
        for result in results {
            report.add_counts(&result.counts);
            report.blocks_unmatched += result.unmatched_count;
            unmatched.extend(result.unmatched);
            for locus in result.loci {
                loci[locus.id] = (locus.stats, locus.is_written);
            }
        }
        if claims.has_repeats() {
            for (id, (_, is_written)) in loci.iter().enumerate() {
                if *is_written && claims.is_repeated(id) {
                    let output = self.output_path(self.output_dir, &index.regions()[id].label);
                    fs::remove_file(&output)
                        .with_context(|| format!("Failed replacing {}", output.display()))?;
                }
            }
            for locus in self.convert_repeated(input_files, &index, &claims, source)? {
                loci[locus.id] = (locus.stats, locus.is_written);
            }
        }
        report.overlapping_pieces = loci.iter().map(|(s, _)| s.overlapping).sum();
        report.loci_written = loci.iter().filter(|(_, w)| *w).count();
        report.loci_empty = loci.len() - report.loci_written;
        self.write_report(&index, &loci)?;
        if self.write_unmatched && !unmatched.is_empty() {
            unmatched.sort_by_key(|block| (block.file_idx, block.block_idx));
            let mut names: HashMap<String, usize> = HashMap::new();
            let mut batch = unmatched
                .into_iter()
                .map(|block| (unique_name(&mut names, block.name), block.matrix))
                .collect();
            self.write_batch(&self.output_dir.join(UNMATCHED_DIR), &mut batch)?;
        }
        Ok(report)
    }

    /// Assign the blocks of a file to regions, and write each locus once the file
    /// has passed it.
    fn convert_file_regions(
        &self,
        file_idx: usize,
        file: &Path,
        index: &RegionIndex,
        claims: &RegionClaims,
        source: &BlockSource,
    ) -> Result<FileRegions> {
        let mut result = FileRegions::default();
        let mut open = OpenLoci::default();
        result.counts = self.stream_blocks(file, source, |block_idx, block| {
            open.close_before(block.chrom, block.start);
            if open.is_batch_ready() {
                result
                    .loci
                    .extend(self.write_loci(open.take_closed(), index, claims, source)?);
            }
            let hits = index.overlapping(block.chrom, block.source, block.start, block.end);
            if hits.is_empty() {
                result.unmatched_count += 1;
                if self.write_unmatched {
                    result.unmatched.push(UnmatchedBlock {
                        file_idx,
                        block_idx,
                        name: block_name(block),
                        matrix: block.to_matrix(),
                    });
                }
            }
            for id in hits {
                let region = &index.regions()[id];
                let Some(piece) = self.region_piece(block, region, file_idx, block_idx) else {
                    continue;
                };
                if claims.claim(id, file_idx) && !open.add(id, region.end, piece) {
                    claims.repeat(id);
                }
            }
            Ok(())
        })?;
        open.close_all();
        result
            .loci
            .extend(self.write_loci(open.take_closed(), index, claims, source)?);
        Ok(result)
    }

    /// Read the files again for the loci that could not be written the first time.
    fn convert_repeated(
        &self,
        input_files: &[PathBuf],
        index: &RegionIndex,
        claims: &RegionClaims,
        source: &BlockSource,
    ) -> Result<Vec<FinishedLocus>> {
        let results = input_files
            .par_iter()
            .enumerate()
            .map(|(file_idx, file)| {
                let mut pieces: Vec<(usize, LocusPiece)> = Vec::new();
                self.stream_blocks(file, source, |block_idx, block| {
                    let hits = index.overlapping(block.chrom, block.source, block.start, block.end);
                    for id in hits.into_iter().filter(|&id| claims.is_repeated(id)) {
                        let region = &index.regions()[id];
                        let piece = self.region_piece(block, region, file_idx, block_idx);
                        pieces.extend(piece.map(|piece| (id, piece)));
                    }
                    Ok(())
                })?;
                Ok(pieces)
            })
            .collect::<Result<Vec<Vec<(usize, LocusPiece)>>>>()?;
        let mut by_region: BTreeMap<usize, Vec<LocusPiece>> = BTreeMap::new();
        for (id, piece) in results.into_iter().flatten() {
            by_region.entry(id).or_default().push(piece);
        }
        by_region
            .into_par_iter()
            .map(|(id, pieces)| self.write_locus(id, pieces, index, source))
            .collect()
    }

    /// Part of a block that belongs to a region.
    fn region_piece(
        &self,
        block: &RefBlock,
        region: &Region,
        file_idx: usize,
        block_idx: usize,
    ) -> Option<LocusPiece> {
        if !self.clip {
            return Some(Self::whole_piece(block, file_idx, block_idx));
        }
        let columns = clip_columns(block.ref_text, block.start, region.start, region.end)?;
        let ref_range = block.start.max(region.start)..block.end.min(region.end);
        Some(LocusPiece::new(
            block, columns, ref_range, file_idx, block_idx,
        ))
    }

    fn write_loci(
        &self,
        loci: Vec<(usize, Vec<LocusPiece>)>,
        index: &RegionIndex,
        claims: &RegionClaims,
        source: &BlockSource,
    ) -> Result<Vec<FinishedLocus>> {
        loci.into_par_iter()
            .filter(|(id, _)| !claims.is_repeated(*id))
            .map(|(id, pieces)| self.write_locus(id, pieces, index, source))
            .collect()
    }

    fn write_locus(
        &self,
        id: usize,
        pieces: Vec<LocusPiece>,
        index: &RegionIndex,
        source: &BlockSource,
    ) -> Result<FinishedLocus> {
        let region = &index.regions()[id];
        let reverse = self.strand_aware && region.strand == DnaStrand::Reverse;
        let (matrix, stats) = build_locus(pieces, source.ref_sample, reverse);
        if let Some(matrix) = &matrix {
            self.write_matrix(self.output_dir, &region.label, matrix)?;
        }
        Ok(FinishedLocus {
            id,
            stats,
            is_written: matrix.is_some(),
        })
    }

    fn convert_chroms(
        &self,
        input_files: &[PathBuf],
        source: &BlockSource,
    ) -> Result<MafConvertReport> {
        let results = input_files
            .par_iter()
            .enumerate()
            .map(|(file_idx, file)| {
                let mut pieces: HashMap<String, Vec<LocusPiece>> = HashMap::new();
                let counts = progress::track(self.progress, file, || {
                    self.stream_blocks(file, source, |block_idx, block| {
                        let piece = Self::whole_piece(block, file_idx, block_idx);
                        match pieces.get_mut(block.chrom) {
                            Some(chrom) => chrom.push(piece),
                            None => {
                                pieces.insert(block.chrom.to_string(), vec![piece]);
                            }
                        }
                        Ok(())
                    })
                })?;
                Ok((pieces, counts))
            })
            .collect::<Result<Vec<(HashMap<String, Vec<LocusPiece>>, BlockCounts)>>>()?;
        let mut report = MafConvertReport::default();
        let mut by_chrom: BTreeMap<String, Vec<LocusPiece>> = BTreeMap::new();
        for (pieces, counts) in results {
            report.add_counts(&counts);
            for (chrom, chrom_pieces) in pieces {
                by_chrom.entry(chrom).or_default().extend(chrom_pieces);
            }
        }
        self.start_writing()?;
        let stats = by_chrom
            .into_par_iter()
            .map(|(chrom, pieces)| {
                let (matrix, stats) = build_locus(pieces, source.ref_sample, false);
                if let Some(matrix) = matrix {
                    self.write_matrix(self.output_dir, &sanitize_name(&chrom), &matrix)?;
                }
                Ok(stats)
            })
            .collect::<Result<Vec<LocusStats>>>()?;
        report.overlapping_pieces = stats.iter().map(|s| s.overlapping).sum();
        report.loci_written = stats
            .iter()
            .filter(|s| s.columns > 0 && s.samples > 0)
            .count();
        Ok(report)
    }

    fn convert_blocks(
        &self,
        input_files: &[PathBuf],
        source: &BlockSource,
    ) -> Result<MafConvertReport> {
        let mut report = MafConvertReport::default();
        let mut names: HashMap<String, usize> = HashMap::new();
        let mut batch: Vec<(String, SeqMatrix)> = Vec::new();
        // Files are read in order so repeated names get the same suffix on every run.
        for file in input_files {
            let counts = progress::track(self.progress, file, || {
                self.stream_blocks(file, source, |_, block| {
                    let name = unique_name(&mut names, block_name(block));
                    batch.push((name, block.to_matrix()));
                    if batch.len() >= WRITE_BATCH {
                        report.loci_written += self.write_batch(self.output_dir, &mut batch)?;
                    }
                    Ok(())
                })
            })?;
            report.add_counts(&counts);
        }
        self.start_writing()?;
        report.loci_written += self.write_batch(self.output_dir, &mut batch)?;
        Ok(report)
    }

    /// Stops if the run was cancelled while reading, then reports the write step.
    fn start_writing(&self) -> Result<()> {
        progress::check_cancelled(self.progress)?;
        progress::report_stage(self.progress, "Writing loci");
        Ok(())
    }

    /// Stream the alignment blocks of a file, normalized and filtered.
    fn stream_blocks<F>(
        &self,
        file: &Path,
        source: &BlockSource,
        mut on_block: F,
    ) -> Result<BlockCounts>
    where
        F: FnMut(usize, &RefBlock) -> Result<()>,
    {
        let mut counts = BlockCounts::default();
        let mut reader = BlockReader::open(file, source.resolver, source.ref_sample)?;
        while let Some(block) = reader.next_block()? {
            // Checked per block, so a cancelled run stops mid-file.
            progress::check_cancelled(self.progress)?;
            let block_idx = counts.read;
            counts.read += 1;
            match block {
                None => counts.no_ref += 1,
                Some(block) => {
                    counts.duplicates += block.duplicates;
                    if self.filter.passes(&block) {
                        on_block(block_idx, &block)?;
                    } else {
                        counts.filtered += 1;
                    }
                }
            }
        }
        Ok(counts)
    }

    fn whole_piece(block: &RefBlock, file_idx: usize, block_idx: usize) -> LocusPiece {
        LocusPiece::new(
            block,
            0..block.ncols(),
            block.start..block.end,
            file_idx,
            block_idx,
        )
    }

    /// Write and clear a batch of blocks, one file each. Returns the number written.
    fn write_batch(&self, dir: &Path, batch: &mut Vec<(String, SeqMatrix)>) -> Result<usize> {
        let written = batch
            .par_iter()
            .map(|(name, matrix)| {
                if matrix.is_empty() {
                    return Ok(0);
                }
                self.write_matrix(dir, name, matrix)?;
                Ok(1)
            })
            .collect::<Result<Vec<usize>>>()?
            .into_iter()
            .sum();
        batch.clear();
        Ok(written)
    }

    fn output_path(&self, dir: &Path, stem: &str) -> PathBuf {
        files::create_output_fname_from_stem(dir, stem, self.output_fmt)
    }

    fn write_matrix(&self, dir: &Path, stem: &str, matrix: &SeqMatrix) -> Result<()> {
        let output = self.output_path(dir, stem);
        let mut header = Header::new();
        header.from_seq_matrix(matrix, true);
        SeqWriter::new(&output, matrix, &header)
            .write_sequence(self.output_fmt)
            .with_context(|| format!("Failed writing {}", output.display()))
    }

    fn write_report(&self, index: &RegionIndex, loci: &[(LocusStats, bool)]) -> Result<()> {
        let prefix = self.prefix.as_deref().unwrap_or(DEFAULT_REPORT_PREFIX);
        let path = self.output_dir.join(format!("{}.csv", prefix));
        let mut writer = crate::writer::create_csv_writer(&path)?;
        writer.write_record([
            "locus",
            "chrom",
            "start",
            "end",
            "strand",
            "blocks",
            "ref_bases",
            "aligned_columns",
            "samples",
            "written",
        ])?;
        for (region, (stats, written)) in index.regions().iter().zip(loci) {
            writer.write_record([
                region.label.clone(),
                region.chrom.clone(),
                region.start.to_string(),
                region.end.to_string(),
                region.strand.to_string(),
                stats.blocks.to_string(),
                stats.ref_bases.to_string(),
                stats.columns.to_string(),
                stats.samples.to_string(),
                written.to_string(),
            ])?;
        }
        writer.flush()?;
        Ok(())
    }

    fn print_output_info(&self, ref_sample: &str, report: &MafConvertReport) {
        log::info!("{}", "Blocks".yellow());
        log::info!("{:18}: {}", "Reference", ref_sample);
        log::info!("{:18}: {}", "Read", utils::fmt_num(&report.blocks_read));
        log::info!(
            "{:18}: {}",
            "No reference",
            utils::fmt_num(&report.blocks_no_ref)
        );
        log::info!(
            "{:18}: {}",
            "Filtered",
            utils::fmt_num(&report.blocks_filtered)
        );
        if self.bed.is_some() {
            log::info!(
                "{:18}: {}",
                "Unmatched",
                utils::fmt_num(&report.blocks_unmatched)
            );
        }
        if report.duplicate_rows > 0 {
            log::warn!("{:18}: {}", "Duplicate rows", report.duplicate_rows);
        }
        if report.overlapping_pieces > 0 {
            log::warn!("{:18}: {}", "Overlaps dropped", report.overlapping_pieces);
        }
        log::info!("");
        log::info!("{}", "Output".yellow());
        log::info!("{:18}: {}", "Output dir", self.output_dir.display());
        log::info!(
            "{:18}: {}",
            "Files written",
            utils::fmt_num(&report.loci_written)
        );
        if self.bed.is_some() {
            log::info!(
                "{:18}: {}",
                "Empty loci",
                utils::fmt_num(&report.loci_empty)
            );
        }
        self.print_output_fmt(self.output_fmt);
    }
}

fn block_name(block: &RefBlock) -> String {
    sanitize_name(&format!("{}-{}-{}", block.chrom, block.start, block.end))
}

/// Return `base` the first time, then `base-2`, `base-3`, and so on.
fn unique_name(names: &mut HashMap<String, usize>, base: String) -> String {
    let count = names.entry(base.clone()).or_insert(0);
    *count += 1;
    if *count == 1 {
        base
    } else {
        format!("{}-{}", base, count)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::helper::progress::CancelAfter;
    use std::io::Write;

    use flate2::{Compression, write::GzEncoder};
    use tempfile::TempDir;

    const SIMPLE_MAF: &str = "../../tests/files/maf/simple.maf";
    const SIMPLE_REGIONS: &str = "../../tests/files/bed/simple_regions.bed";

    #[test]
    fn test_cancelled_mid_file() {
        let output = TempDir::with_prefix("maf-convert").unwrap();
        let files = vec![PathBuf::from(SIMPLE_MAF)];
        let reporter = CancelAfter::new(2);
        let error = MafConverter::new(&files, output.path(), &OutputFmt::Fasta)
            .with_progress(&reporter)
            .convert()
            .unwrap_err();
        assert!(error.downcast_ref::<progress::Cancelled>().is_some());
        assert_eq!(
            reporter.finished.load(std::sync::atomic::Ordering::Relaxed),
            0
        );
    }

    fn read_fasta(path: &Path) -> Vec<(String, String)> {
        let text = fs::read_to_string(path).unwrap();
        let mut records = Vec::new();
        for entry in text.split('>').skip(1) {
            let mut lines = entry.lines();
            let id = lines.next().unwrap().trim().to_string();
            records.push((id, lines.collect::<String>()));
        }
        records
    }

    fn output_names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.path().is_file())
            .map(|e| e.file_name().to_string_lossy().to_string())
            .collect();
        names.sort();
        names
    }

    fn sequence_of(records: &[(String, String)], id: &str) -> String {
        records
            .iter()
            .find(|(name, _)| name == id)
            .unwrap()
            .1
            .clone()
    }

    #[test]
    fn test_blocks_without_bed() {
        let output = TempDir::with_prefix("maf-blocks").unwrap();
        let files = vec![PathBuf::from(SIMPLE_MAF)];
        let report = MafConverter::new(&files, output.path(), &OutputFmt::Fasta)
            .convert()
            .unwrap();
        assert_eq!(report.blocks_read, 3);
        assert_eq!(
            output_names(output.path()),
            [
                "chr7-27578828-27578866.fas",
                "chr7-27699739-27699745.fas",
                "chr7-27707221-27707234.fas"
            ]
        );
        let records = read_fasta(&output.path().join("chr7-27578828-27578866.fas"));
        let ids: Vec<&str> = records.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(ids, ["hg18", "panTro1", "baboon", "mm4", "rn3"]);
    }

    #[test]
    fn test_repeated_blocks_get_suffixes() {
        let output = TempDir::with_prefix("maf-twice").unwrap();
        let files = vec![PathBuf::from(SIMPLE_MAF), PathBuf::from(SIMPLE_MAF)];
        let report = MafConverter::new(&files, output.path(), &OutputFmt::Fasta)
            .convert()
            .unwrap();
        assert_eq!(report.loci_written, 6);
        assert!(output.path().join("chr7-27578828-27578866-2.fas").exists());
    }

    #[test]
    fn test_group_by_chrom() {
        let output = TempDir::with_prefix("maf-chrom").unwrap();
        let files = vec![PathBuf::from(SIMPLE_MAF)];
        MafConverter::new(&files, output.path(), &OutputFmt::Fasta)
            .with_grouping(MafGrouping::Chrom)
            .convert()
            .unwrap();
        let records = read_fasta(&output.path().join("chr7.fas"));
        assert!(records.iter().all(|(_, seq)| seq.len() == 61));
        assert!(sequence_of(&records, "rn3").ends_with(&"-".repeat(13)));
    }

    #[test]
    fn test_bed_regions() {
        let output = TempDir::with_prefix("maf-bed").unwrap();
        let files = vec![PathBuf::from(SIMPLE_MAF)];
        let bed = PathBuf::from(SIMPLE_REGIONS);
        let report = MafConverter::new(&files, output.path(), &OutputFmt::Fasta)
            .with_bed(&bed)
            .convert()
            .unwrap();
        assert_eq!(report.loci_written, 4);
        assert_eq!(report.loci_empty, 2);
        assert_eq!(
            output_names(output.path()),
            [
                "clipA-chr7-27578830-27578834.fas",
                "gapIns-chr7-27578848-27578852.fas",
                "locA-chr7-27578828-27578866.fas",
                "locMerge-chr7-27699739-27707234.fas",
                "maf_convert.csv",
            ]
        );
        let clip = read_fasta(&output.path().join("clipA-chr7-27578830-27578834.fas"));
        assert_eq!(sequence_of(&clip, "hg18"), "A-GGG");
        assert_eq!(sequence_of(&clip, "mm4"), "ATGGG");
        assert_eq!(sequence_of(&clip, "rn3"), "A-GGG");
        let insertion = read_fasta(&output.path().join("gapIns-chr7-27578848-27578852.fas"));
        assert_eq!(sequence_of(&insertion, "hg18"), "GA---AT");
        assert_eq!(sequence_of(&insertion, "rn3"), "GAGTTGT");
        let merged = read_fasta(&output.path().join("locMerge-chr7-27699739-27707234.fas"));
        assert_eq!(sequence_of(&merged, "hg18"), "TAAAGAgcagctgaaaaca");
        assert_eq!(
            sequence_of(&merged, "rn3"),
            format!("taagga{}", "-".repeat(13))
        );
        let report_csv = fs::read_to_string(output.path().join("maf_convert.csv")).unwrap();
        assert!(report_csv.starts_with("locus,chrom,start,end,strand,blocks"));
        assert!(report_csv.contains("noData-chr7-1-100,chr7,1,100,+,0,0,0,0,false"));
        assert!(report_csv.contains("otherChr-chr8-27578828-27578866"));
    }

    #[test]
    fn test_strand_aware_and_no_clip() {
        let output = TempDir::with_prefix("maf-strand").unwrap();
        let files = vec![PathBuf::from(SIMPLE_MAF)];
        let bed = PathBuf::from(SIMPLE_REGIONS);
        MafConverter::new(&files, output.path(), &OutputFmt::Fasta)
            .with_bed(&bed)
            .with_strand_aware(true)
            .with_clip(false)
            .convert()
            .unwrap();
        let merged = read_fasta(&output.path().join("locMerge-chr7-27699739-27707234.fas"));
        assert_eq!(sequence_of(&merged, "hg18"), "tgttttcagctgcTCTTTA");
        let clip = read_fasta(&output.path().join("clipA-chr7-27578830-27578834.fas"));
        assert_eq!(sequence_of(&clip, "hg18").len(), 42);
    }

    #[test]
    fn test_filters_and_unmatched() {
        let output = TempDir::with_prefix("maf-filter").unwrap();
        let files = vec![PathBuf::from(SIMPLE_MAF)];
        let filter = BlockFilter {
            min_ref_len: Some(10),
            species: Some(vec!["hg18".to_string(), "mm4".to_string()]),
            ..Default::default()
        };
        let report = MafConverter::new(&files, output.path(), &OutputFmt::Fasta)
            .with_filter(filter)
            .convert()
            .unwrap();
        assert_eq!(report.blocks_filtered, 1);
        let records = read_fasta(&output.path().join("chr7-27707221-27707234.fas"));
        let ids: Vec<&str> = records.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(ids, ["hg18", "mm4"]);

        let output = TempDir::with_prefix("maf-unmatched").unwrap();
        let bed = output.path().join("other.bed");
        fs::write(&bed, "chr1\t0\t10\tx\n").unwrap();
        let out_dir = output.path().join("out");
        let report = MafConverter::new(&files, &out_dir, &OutputFmt::Fasta)
            .with_bed(&bed)
            .with_unmatched(true)
            .convert()
            .unwrap();
        assert_eq!(report.blocks_unmatched, 3);
        assert_eq!(output_names(&out_dir.join(UNMATCHED_DIR)).len(), 3);
    }

    #[test]
    fn test_file_order_and_gzip_do_not_change_output() {
        let input = TempDir::with_prefix("maf-order-input").unwrap();
        let text = fs::read_to_string(SIMPLE_MAF).unwrap();
        let (first, rest) = text.split_at(text.find("a score=5062.0").unwrap());
        let file_a = input.path().join("a.maf");
        fs::write(&file_a, first).unwrap();
        let file_b = input.path().join("b.maf.gz");
        let mut encoder = GzEncoder::new(fs::File::create(&file_b).unwrap(), Compression::fast());
        encoder.write_all(rest.as_bytes()).unwrap();
        encoder.finish().unwrap();
        let bed = PathBuf::from(SIMPLE_REGIONS);
        let run = |files: Vec<PathBuf>, name: &str| {
            let dir = input.path().join(name);
            MafConverter::new(&files, &dir, &OutputFmt::Fasta)
                .with_bed(&bed)
                .with_ref_species(Some("hg18".to_string()))
                .convert()
                .unwrap();
            fs::read_to_string(dir.join("locMerge-chr7-27699739-27707234.fas")).unwrap()
        };
        let forward = run(vec![file_a.clone(), file_b.clone()], "forward");
        let backward = run(vec![file_b, file_a], "backward");
        assert_eq!(forward, backward);
        let whole = TempDir::with_prefix("maf-order-whole").unwrap();
        let files = vec![PathBuf::from(SIMPLE_MAF)];
        MafConverter::new(&files, whole.path(), &OutputFmt::Fasta)
            .with_bed(&bed)
            .convert()
            .unwrap();
        let expected =
            fs::read_to_string(whole.path().join("locMerge-chr7-27699739-27707234.fas")).unwrap();
        assert_eq!(forward, expected);
    }

    /// Convert MAF text, one file per item, and return the output files by name.
    fn convert_texts(texts: &[&str], bed: &str, clip: bool) -> BTreeMap<String, String> {
        let dir = TempDir::with_prefix("maf-texts").unwrap();
        let bed_path = dir.path().join("regions.bed");
        fs::write(&bed_path, bed).unwrap();
        let files: Vec<PathBuf> = (0..texts.len())
            .map(|i| dir.path().join(format!("{i}.maf")))
            .collect();
        for (file, text) in files.iter().zip(texts) {
            fs::write(file, text).unwrap();
        }
        let output = dir.path().join("out");
        MafConverter::new(&files, &output, &OutputFmt::Fasta)
            .with_bed(&bed_path)
            .with_clip(clip)
            .with_ref_species(Some("ref".to_string()))
            .convert()
            .unwrap();
        output_names(&output)
            .into_iter()
            .map(|name| {
                let text = fs::read_to_string(output.join(&name)).unwrap();
                (name, text)
            })
            .collect()
    }

    #[test]
    fn test_block_order_and_split_files_do_not_change_loci() {
        let block = |chrom: &str, start: usize, other: &str| {
            format!(
                "a score=1\ns ref.{chrom} {start} 10 + 200 ACGTACGTAC\n\
                s {other}.x 0 10 + 200 TTTTTCCCCC\n\n"
            )
        };
        let blocks = [
            block("chr1", 0, "a"),
            block("chr1", 10, "b"),
            block("chr1", 20, "a"),
            block("chr1", 50, "c"),
            block("chr2", 0, "a"),
        ];
        let bed = "chr1\t2\t28\tall\nchr1\t5\t8\tfirst\nchr1\t12\t55\tlong\nchr2\t1\t9\tother\n\
            chr1\t80\t90\tnone\n";
        for clip in [true, false] {
            let sorted = convert_texts(&[&blocks.concat()], bed, clip);
            assert_eq!(sorted.len(), 5);
            let mut reversed = blocks.clone();
            reversed.reverse();
            assert_eq!(convert_texts(&[&reversed.concat()], bed, clip), sorted);
            let mixed = [3, 0, 4, 2, 1].map(|i| blocks[i].as_str()).concat();
            assert_eq!(convert_texts(&[&mixed], bed, clip), sorted);
            let split = [blocks[..2].concat(), blocks[2..].concat()];
            let split: Vec<&str> = split.iter().map(|s| s.as_str()).collect();
            assert_eq!(convert_texts(&split, bed, clip), sorted);
            let each: Vec<&str> = blocks.iter().map(|s| s.as_str()).collect();
            assert_eq!(convert_texts(&each, bed, clip), sorted);
        }
    }

    #[test]
    fn test_nexus_output() {
        let output = TempDir::with_prefix("maf-nexus").unwrap();
        let files = vec![PathBuf::from(SIMPLE_MAF)];
        MafConverter::new(&files, output.path(), &OutputFmt::Nexus)
            .convert()
            .unwrap();
        let text = fs::read_to_string(output.path().join("chr7-27578828-27578866.nex")).unwrap();
        assert!(text.to_uppercase().starts_with("#NEXUS"));
    }
}
