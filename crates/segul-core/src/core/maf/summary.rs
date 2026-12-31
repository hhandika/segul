//! Summarize MAF files: blocks, species, reference coverage, and gaps.
//!
//! Writes two CSV files to the output directory:
//! - `{prefix}_per_file.csv`: one row per MAF file.
//! - `{prefix}_per_species.csv`: one row per species in each file. With more than
//!   one input file, rows with `path` set to `all` combine every file.
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::{Context, Result};
use colored::Colorize;
use indexmap::IndexMap;
use rayon::prelude::*;

use super::block::{self, BlockReader, RefBlock, SampleNaming, SpeciesResolver, count_bytes};
use crate::{
    helper::{
        progress::{self, ProgressReporter},
        utils,
    },
    report::{
        ReportContext, RunReport, RunReportBuilder, report_path,
        spec::{MafSummaryParams, TaskKind, canonical},
        stats::{MafFileSummaryReport, MafSpeciesSummaryReport, MafSummaryReport},
    },
};

/// Default prefix of the summary files.
pub const DEFAULT_SUMMARY_PREFIX: &str = "maf_summary";
// Path label for rows that combine every input file.
const ALL_FILES: &str = "all";

#[derive(Debug, Default, Clone)]
struct FileStats {
    path: String,
    blocks: usize,
    blocks_no_ref: usize,
    ref_chroms: HashMap<String, usize>,
    ref_bases: usize,
    aligned_columns: usize,
    min_block_columns: Option<usize>,
    max_block_columns: usize,
    species_in_blocks: usize,
    score_sum: f64,
    scored_blocks: usize,
    gaps: usize,
    cells: usize,
    duplicate_rows: usize,
    species: IndexMap<String, SpeciesStats>,
}

#[derive(Debug, Default, Clone)]
struct SpeciesStats {
    blocks_present: usize,
    aligned_columns: usize,
    bases: usize,
    gaps: usize,
    n_count: usize,
    ref_bases_covered: usize,
}

impl SpeciesStats {
    fn add(&mut self, other: &SpeciesStats) {
        self.blocks_present += other.blocks_present;
        self.aligned_columns += other.aligned_columns;
        self.bases += other.bases;
        self.gaps += other.gaps;
        self.n_count += other.n_count;
        self.ref_bases_covered += other.ref_bases_covered;
    }
}

impl FileStats {
    /// Add a block. `species` holds the statistics of the samples of the file, in
    /// the order the reader numbers them.
    fn add_block(&mut self, block: &RefBlock, species: &mut Vec<(Arc<str>, SpeciesStats)>) {
        let ncols = block.ncols();
        self.blocks += 1;
        match self.ref_chroms.get_mut(block.source) {
            Some(size) => *size = block.src_size,
            None => {
                self.ref_chroms
                    .insert(block.source.to_string(), block.src_size);
            }
        }
        self.ref_bases += block.end - block.start;
        self.aligned_columns += ncols;
        self.min_block_columns = Some(self.min_block_columns.map_or(ncols, |m| m.min(ncols)));
        self.max_block_columns = self.max_block_columns.max(ncols);
        self.species_in_blocks += block.nrows();
        if let Some(score) = block.score {
            self.score_sum += score;
            self.scored_blocks += 1;
        }
        self.duplicate_rows += block.duplicates;
        let has_ref_gaps = block.end - block.start < ncols;
        for (idx, sample, row) in block.rows() {
            let gaps = count_bytes(row, |b| b == b'-');
            let covered = if has_ref_gaps {
                count_covered(row, block.ref_text)
            } else {
                ncols - gaps
            };
            while species.len() <= idx {
                species.push((Arc::clone(sample), SpeciesStats::default()));
            }
            let (name, stats) = &mut species[idx];
            if stats.blocks_present == 0 {
                *name = Arc::clone(sample);
            }
            stats.blocks_present += 1;
            stats.aligned_columns += ncols;
            stats.bases += ncols - gaps;
            stats.gaps += gaps;
            stats.n_count += count_bytes(row, |b| matches!(b, b'N' | b'n' | b'?'));
            stats.ref_bases_covered += covered;
            self.gaps += gaps;
            self.cells += ncols;
        }
    }

    fn ref_chrom_size_total(&self) -> usize {
        self.ref_chroms.values().sum()
    }
}

/// Columns with a base in both the row and the reference.
fn count_covered(row: &[u8], ref_text: &[u8]) -> usize {
    // Short chunks for the same reason as in `count_bytes`.
    row.chunks(u8::MAX as usize)
        .zip(ref_text.chunks(u8::MAX as usize))
        .map(|(row, reference)| {
            let covered = row
                .iter()
                .zip(reference)
                .map(|(&b, &r)| u8::from(b != b'-') & u8::from(r != b'-'));
            usize::from(covered.sum::<u8>())
        })
        .sum()
}

/// Summarize MAF files.
///
/// # Example
/// ```
/// use std::path::PathBuf;
/// use segul_core::core::maf::summary::MafSummary;
///
/// let output = tempfile::TempDir::with_prefix("maf-summary").unwrap();
/// let files = vec![PathBuf::from("../../tests/files/maf/simple.maf")];
/// MafSummary::new(&files, output.path(), None).summarize().unwrap();
/// assert!(output.path().join("maf_summary_per_file.csv").exists());
/// assert!(output.path().join("maf_summary_per_species.csv").exists());
/// ```
/// Files written by [`MafSummary::try_summarize_with_report`].
#[derive(Debug, Clone)]
pub struct MafSummaryFiles {
    pub per_file: PathBuf,
    pub per_species: PathBuf,
    pub report: PathBuf,
    pub run_report: RunReport,
}

pub struct MafSummary<'a> {
    input_files: &'a [PathBuf],
    output_dir: &'a Path,
    prefix: Option<&'a str>,
    naming: SampleNaming,
    ref_species: Option<String>,
    species: Option<Vec<String>>,
    progress: Option<&'a dyn ProgressReporter>,
    report_context: ReportContext,
}

impl<'a> MafSummary<'a> {
    pub fn new(input_files: &'a [PathBuf], output_dir: &'a Path, prefix: Option<&'a str>) -> Self {
        Self {
            input_files,
            output_dir,
            prefix,
            naming: SampleNaming::default(),
            ref_species: None,
            species: None,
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

    pub fn with_naming(mut self, naming: SampleNaming) -> Self {
        self.naming = naming;
        self
    }

    /// Reference species. Defaults to the species of the first sequence in the first block.
    pub fn with_ref_species(mut self, ref_species: Option<String>) -> Self {
        self.ref_species = ref_species;
        self
    }

    /// Report only these species. Also names sources whose species contain dots.
    pub fn with_species(mut self, species: Option<Vec<String>>) -> Self {
        self.species = species;
        self
    }

    /// Write the summary files. Returns their paths: per file, then per species.
    pub fn summarize(&self) -> Result<(PathBuf, PathBuf)> {
        let files = self.try_summarize_with_report()?;
        Ok((files.per_file, files.per_species))
    }

    /// Write the summary CSVs and unified `report.json`.
    pub fn try_summarize_with_report(&self) -> Result<MafSummaryFiles> {
        let mut input_files = self.input_files.to_vec();
        alphanumeric_sort::sort_path_slice(&mut input_files);
        let resolver = SpeciesResolver::new(self.naming, self.species.as_deref());
        let ref_sample = match &self.ref_species {
            Some(species) => species.clone(),
            None => block::first_sample(&input_files, &resolver)?,
        };
        let params = MafSummaryParams {
            naming: canonical::sample_naming(self.naming).to_string(),
            ref_species: self.ref_species.clone(),
            resolved_ref_species: Some(ref_sample.clone()),
            species: self.species.clone(),
            prefix: self.prefix.map(str::to_string),
        };
        let builder = RunReportBuilder::new(TaskKind::MafSummary, &self.report_context)
            .primary_inputs(&input_files)
            .parameters(&params)?;
        let spin = utils::set_spinner();
        spin.set_message("Summarizing MAF files...");
        progress::report_start(self.progress, input_files.len());
        let stats = input_files
            .par_iter()
            .map(|file| {
                progress::track(self.progress, file, || {
                    self.summarize_file(file, &resolver, &ref_sample)
                })
            })
            .collect::<Result<Vec<FileStats>>>()?;
        progress::report_stage(self.progress, "Writing summary");
        fs::create_dir_all(self.output_dir).with_context(|| {
            format!(
                "Failed creating output directory {}",
                self.output_dir.display()
            )
        })?;
        let prefix = self.prefix.unwrap_or(DEFAULT_SUMMARY_PREFIX);
        let per_file = self.output_dir.join(format!("{}_per_file.csv", prefix));
        let per_species = self.output_dir.join(format!("{}_per_species.csv", prefix));
        self.write_per_file(&per_file, &stats, &ref_sample)?;
        self.write_per_species(&per_species, &stats, &ref_sample)?;
        let summary_report = build_maf_summary_report(&stats, &ref_sample);
        let report = report_path(self.output_dir, self.prefix);
        let run_report = builder
            .outputs(
                self.output_dir,
                [
                    ("per_file", per_file.clone()),
                    ("per_species", per_species.clone()),
                ],
            )
            .statistics(&summary_report)?
            .write_to(&report)?;
        spin.finish_with_message("Finished summarizing MAF files!\n");
        self.print_output_info(&stats, &ref_sample, &per_file, &per_species);
        Ok(MafSummaryFiles {
            per_file,
            per_species,
            report,
            run_report,
        })
    }

    fn summarize_file(
        &self,
        file: &Path,
        resolver: &SpeciesResolver,
        ref_sample: &str,
    ) -> Result<FileStats> {
        let mut stats = FileStats {
            path: file.display().to_string(),
            ..Default::default()
        };
        let mut species = Vec::new();
        let mut reader = BlockReader::open(file, resolver, ref_sample)?;
        while let Some(block) = reader.next_block()? {
            // Checked per block, so a cancelled run stops mid-file.
            progress::check_cancelled(self.progress)?;
            match block {
                Some(block) => stats.add_block(&block, &mut species),
                None => stats.blocks_no_ref += 1,
            }
        }
        stats.species = species
            .into_iter()
            .filter(|(_, species)| species.blocks_present > 0)
            .map(|(name, species)| (name.to_string(), species))
            .collect();
        Ok(stats)
    }

    fn write_per_file(&self, path: &Path, stats: &[FileStats], ref_sample: &str) -> Result<()> {
        let mut writer = crate::writer::create_csv_writer(path)?;
        writer.write_record([
            "path",
            "ref_species",
            "blocks",
            "blocks_no_ref",
            "species",
            "ref_chromosomes",
            "ref_chrom_size_total",
            "ref_bases",
            "ref_genome_coverage",
            "aligned_columns",
            "mean_block_columns",
            "min_block_columns",
            "max_block_columns",
            "mean_block_ref_len",
            "mean_species_per_block",
            "mean_score",
            "gap_proportion",
            "duplicate_rows",
        ])?;
        for file in stats {
            let mean_score = if file.scored_blocks > 0 {
                format!("{:.4}", file.score_sum / file.scored_blocks as f64)
            } else {
                String::new()
            };
            writer.write_record([
                file.path.clone(),
                ref_sample.to_string(),
                file.blocks.to_string(),
                file.blocks_no_ref.to_string(),
                file.species.len().to_string(),
                file.ref_chroms.len().to_string(),
                file.ref_chrom_size_total().to_string(),
                file.ref_bases.to_string(),
                ratio(file.ref_bases, file.ref_chrom_size_total()),
                file.aligned_columns.to_string(),
                ratio(file.aligned_columns, file.blocks),
                file.min_block_columns.unwrap_or(0).to_string(),
                file.max_block_columns.to_string(),
                ratio(file.ref_bases, file.blocks),
                ratio(file.species_in_blocks, file.blocks),
                mean_score,
                ratio(file.gaps, file.cells),
                file.duplicate_rows.to_string(),
            ])?;
        }
        writer.flush()?;
        Ok(())
    }

    fn write_per_species(&self, path: &Path, stats: &[FileStats], ref_sample: &str) -> Result<()> {
        let mut writer = crate::writer::create_csv_writer(path)?;
        writer.write_record([
            "path",
            "name",
            "blocks_present",
            "block_proportion",
            "aligned_columns",
            "bases",
            "gaps",
            "gap_proportion",
            "n_count",
            "ref_bases_covered",
            "ref_coverage",
        ])?;
        let mut rows: Vec<(String, usize, usize, IndexMap<String, SpeciesStats>)> = stats
            .iter()
            .map(|f| (f.path.clone(), f.blocks, f.ref_bases, f.species.clone()))
            .collect();
        if stats.len() > 1 {
            let mut combined: IndexMap<String, SpeciesStats> = IndexMap::new();
            for file in stats {
                for (name, species) in &file.species {
                    combined.entry(name.clone()).or_default().add(species);
                }
            }
            let blocks = stats.iter().map(|f| f.blocks).sum();
            let ref_bases = stats.iter().map(|f| f.ref_bases).sum();
            rows.push((ALL_FILES.to_string(), blocks, ref_bases, combined));
        }
        for (path, blocks, ref_bases, species) in rows {
            for (name, s) in sorted_species(&species, ref_sample) {
                writer.write_record([
                    path.clone(),
                    name.to_string(),
                    s.blocks_present.to_string(),
                    ratio(s.blocks_present, blocks),
                    s.aligned_columns.to_string(),
                    s.bases.to_string(),
                    s.gaps.to_string(),
                    ratio(s.gaps, s.aligned_columns),
                    s.n_count.to_string(),
                    s.ref_bases_covered.to_string(),
                    ratio(s.ref_bases_covered, ref_bases),
                ])?;
            }
        }
        writer.flush()?;
        Ok(())
    }

    fn print_output_info(
        &self,
        stats: &[FileStats],
        ref_sample: &str,
        per_file: &Path,
        per_species: &Path,
    ) {
        let blocks: usize = stats.iter().map(|f| f.blocks).sum();
        let no_ref: usize = stats.iter().map(|f| f.blocks_no_ref).sum();
        log::info!("{}", "Summary".yellow());
        log::info!("{:18}: {}", "Reference", ref_sample);
        log::info!("{:18}: {}", "Files", utils::fmt_num(&stats.len()));
        log::info!("{:18}: {}", "Blocks", utils::fmt_num(&blocks));
        log::info!("{:18}: {}\n", "No reference", utils::fmt_num(&no_ref));
        log::info!("{}", "Output".yellow());
        log::info!("{:18}: {}", "Per file", per_file.display());
        log::info!("{:18}: {}", "Per species", per_species.display());
    }
}

fn build_maf_summary_report(stats: &[FileStats], ref_sample: &str) -> MafSummaryReport {
    let opt_ratio = |num: usize, den: usize| -> Option<f64> {
        if den == 0 {
            None
        } else {
            Some(num as f64 / den as f64)
        }
    };
    let files = stats
        .iter()
        .map(|file| MafFileSummaryReport {
            path: crate::report::paths::to_posix_string(Path::new(&file.path)),
            blocks: file.blocks,
            blocks_no_ref: file.blocks_no_ref,
            species: file.species.len(),
            ref_chromosomes: file.ref_chroms.len(),
            ref_chrom_size_total: file.ref_chrom_size_total(),
            ref_bases: file.ref_bases,
            ref_genome_coverage: opt_ratio(file.ref_bases, file.ref_chrom_size_total()),
            aligned_columns: file.aligned_columns,
            mean_block_columns: opt_ratio(file.aligned_columns, file.blocks),
            min_block_columns: file.min_block_columns.unwrap_or(0),
            max_block_columns: file.max_block_columns,
            mean_block_ref_len: opt_ratio(file.ref_bases, file.blocks),
            mean_species_per_block: opt_ratio(file.species_in_blocks, file.blocks),
            mean_score: if file.scored_blocks > 0 {
                Some(file.score_sum / file.scored_blocks as f64)
            } else {
                None
            },
            gap_proportion: opt_ratio(file.gaps, file.cells),
            duplicate_rows: file.duplicate_rows,
        })
        .collect();

    let mut rows: Vec<(String, usize, usize, IndexMap<String, SpeciesStats>)> = stats
        .iter()
        .map(|f| {
            (
                crate::report::paths::to_posix_string(Path::new(&f.path)),
                f.blocks,
                f.ref_bases,
                f.species.clone(),
            )
        })
        .collect();
    if stats.len() > 1 {
        let mut combined: IndexMap<String, SpeciesStats> = IndexMap::new();
        for file in stats {
            for (name, species) in &file.species {
                combined.entry(name.clone()).or_default().add(species);
            }
        }
        let blocks = stats.iter().map(|f| f.blocks).sum();
        let ref_bases = stats.iter().map(|f| f.ref_bases).sum();
        rows.push((ALL_FILES.to_string(), blocks, ref_bases, combined));
    }

    let mut species = Vec::new();
    for (path, blocks, ref_bases, map) in rows {
        for (name, s) in sorted_species(&map, ref_sample) {
            species.push(MafSpeciesSummaryReport {
                path: path.clone(),
                name: name.to_string(),
                blocks_present: s.blocks_present,
                block_proportion: opt_ratio(s.blocks_present, blocks),
                aligned_columns: s.aligned_columns,
                bases: s.bases,
                gaps: s.gaps,
                gap_proportion: opt_ratio(s.gaps, s.aligned_columns),
                n_count: s.n_count,
                ref_bases_covered: s.ref_bases_covered,
                ref_coverage: opt_ratio(s.ref_bases_covered, ref_bases),
            });
        }
    }

    MafSummaryReport {
        ref_species: ref_sample.to_string(),
        files,
        species,
    }
}

/// Reference first, then the other species alphabetically.
fn sorted_species<'a>(
    species: &'a IndexMap<String, SpeciesStats>,
    ref_sample: &str,
) -> Vec<(&'a str, &'a SpeciesStats)> {
    let mut sorted: Vec<(&str, &SpeciesStats)> =
        species.iter().map(|(k, v)| (k.as_str(), v)).collect();
    sorted.sort_by(|a, b| (a.0 != ref_sample, a.0).cmp(&(b.0 != ref_sample, b.0)));
    sorted
}

/// Format a ratio with four decimals, or in scientific notation when it is too
/// small to show, such as the coverage of a large genome. Empty when undefined.
fn ratio(numerator: usize, denominator: usize) -> String {
    if denominator == 0 {
        return String::new();
    }
    let value = numerator as f64 / denominator as f64;
    if value > 0.0 && value < 0.0001 {
        format!("{:.4e}", value)
    } else {
        format!("{:.4}", value)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::Ordering;

    use super::*;
    use crate::helper::progress::{CancelAfter, Cancelled};
    use tempfile::TempDir;

    fn read_csv(path: &Path) -> Vec<HashMap<String, String>> {
        let mut reader = csv::Reader::from_path(path).unwrap();
        let headers = reader.headers().unwrap().clone();
        reader
            .records()
            .map(|r| {
                let r = r.unwrap();
                headers
                    .iter()
                    .map(|h| h.to_string())
                    .zip(r.iter().map(|v| v.to_string()))
                    .collect()
            })
            .collect()
    }

    #[test]
    fn test_cancelled_mid_file() {
        let output = TempDir::with_prefix("maf-summary").unwrap();
        let files = vec![PathBuf::from("../../tests/files/maf/simple.maf")];
        let reporter = CancelAfter::new(2);
        let error = MafSummary::new(&files, output.path(), None)
            .with_progress(&reporter)
            .summarize()
            .unwrap_err();
        assert!(error.downcast_ref::<Cancelled>().is_some());
        assert_eq!(reporter.finished.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn test_simple_summary() {
        let output = TempDir::with_prefix("maf-summary").unwrap();
        let files = vec![PathBuf::from("../../tests/files/maf/simple.maf")];
        let (per_file, per_species) = MafSummary::new(&files, output.path(), Some("simple"))
            .summarize()
            .unwrap();
        assert!(per_file.ends_with("simple_per_file.csv"));
        let file = &read_csv(&per_file)[0];
        assert_eq!(file["ref_species"], "hg18");
        assert_eq!(file["blocks"], "3");
        assert_eq!(file["species"], "5");
        assert_eq!(file["aligned_columns"], "61");
        assert_eq!(file["ref_bases"], "57");
        assert_eq!(file["ref_chrom_size_total"], "158545518");
        assert_eq!(file["min_block_columns"], "6");
        assert_eq!(file["max_block_columns"], "42");
        let species = read_csv(&per_species);
        let names: Vec<&str> = species.iter().map(|r| r["name"].as_str()).collect();
        assert_eq!(names, ["hg18", "baboon", "mm4", "panTro1", "rn3"]);
        let row = |name: &str| species.iter().find(|r| r["name"] == name).unwrap();
        assert_eq!(row("rn3")["blocks_present"], "2");
        assert_eq!(row("rn3")["bases"], "46");
        assert_eq!(row("rn3")["ref_bases_covered"], "43");
        assert_eq!(row("mm4")["ref_bases_covered"], "56");
        assert_eq!(row("hg18")["gaps"], "4");
        assert_eq!(row("hg18")["ref_coverage"], "1.0000");
        assert_eq!(file["ref_genome_coverage"], "3.5952e-7");
    }

    #[test]
    fn test_combined_rows_for_many_files() {
        let output = TempDir::with_prefix("maf-summary-many").unwrap();
        let files = vec![
            PathBuf::from("../../tests/files/maf/simple.maf"),
            PathBuf::from("../../tests/files/maf/simple.maf"),
        ];
        let (_, per_species) = MafSummary::new(&files, output.path(), None)
            .with_species(Some(vec!["hg18".to_string(), "rn3".to_string()]))
            .summarize()
            .unwrap();
        let species = read_csv(&per_species);
        let all: Vec<_> = species.iter().filter(|r| r["path"] == ALL_FILES).collect();
        assert_eq!(all.len(), 2);
        assert_eq!(all[1]["name"], "rn3");
        assert_eq!(all[1]["blocks_present"], "4");
    }
}
