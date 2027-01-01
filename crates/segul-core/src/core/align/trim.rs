//! Remove sites by missing data, informativeness, or entropy.

mod plan;

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use ahash::AHashMap as HashMap;
use anyhow::{Context, bail};
use colored::Colorize;
use rayon::prelude::*;

use crate::{
    core::OutputPrint,
    core::align::view::PartitionTrack,
    helper::{
        files,
        partition::{construct_partition_path, infer_partition_fmt},
        sequence::SeqParser,
        types::{DataType, Header, InputFmt, OutputFmt, PartitionFmt, SeqMatrix},
        utils,
    },
    parser::partition::PartitionParser,
    report::{
        DirSnapshot, ReportContext, RunReportBuilder, WrittenReport,
        paths::relative_posix,
        report_path,
        spec::{AlignTrimCriterion, AlignTrimParams, TaskKind, canonical},
        stats::{TrimEntry, TrimSiteStats, TrimStats, TrimStatus, TrimTaxon},
    },
    writer::{create_csv_writer, partition::PartWriter, sequences::SeqWriter},
};

pub use plan::{RemovalReason, RemovedRange, SiteRecord, TrimOptions, TrimPlan, site_stats};

const TRIMMED_DIR: &str = "trimmed_alignments";
const REMOVED_DIR: &str = "removed_alignments";
const SUMMARY_FILE: &str = "trimming_summary.csv";
const REMOVED_FILE: &str = "removed_sites.csv";

/// A single trimming criterion. Use [`TrimOptions`] to combine them.
pub enum TrimmingParameters {
    /// Keep sites with at most this share of missing data
    MissingData(f64),
    /// Trim based on a threshold of Parsimony Informative sites (PIS)
    /// PIS is the number of sites that have at least two different states
    /// and at least two of the states have a minimum frequency of 2
    ParsInf(usize),
    /// No trimming parameters
    None,
}

impl From<&TrimmingParameters> for TrimOptions {
    fn from(params: &TrimmingParameters) -> Self {
        Self::new(match *params {
            TrimmingParameters::MissingData(max_missing) => {
                vec![AlignTrimCriterion::MissingData { max_missing }]
            }
            TrimmingParameters::ParsInf(min_pars_inf) => {
                vec![AlignTrimCriterion::ParsInf { min_pars_inf }]
            }
            TrimmingParameters::None => Vec::new(),
        })
    }
}

/// Trim alignment data structure
pub struct AlignmentTrimming<'a> {
    /// List of input files
    pub input_files: &'a [PathBuf],
    /// Input format of alignment files
    pub input_fmt: &'a InputFmt,
    /// Data type of sequences
    pub datatype: &'a DataType,
    /// Output directory
    pub output_dir: &'a Path,
    /// Output format of sequence files
    pub output_fmt: &'a OutputFmt,
    /// Trimming parameters
    pub params: &'a TrimmingParameters,
    options: Option<TrimOptions>,
    partition: Option<PathBuf>,
    report_context: ReportContext,
}

impl Default for AlignmentTrimming<'_> {
    fn default() -> Self {
        Self {
            input_files: &[],
            input_fmt: &InputFmt::Fasta,
            datatype: &DataType::Dna,
            output_dir: Path::new(""),
            output_fmt: &OutputFmt::Fasta,
            params: &TrimmingParameters::MissingData(0.1),
            options: None,
            partition: None,
            report_context: ReportContext::default(),
        }
    }
}

impl OutputPrint for AlignmentTrimming<'_> {}

impl<'a> AlignmentTrimming<'a> {
    /// Create a new AlignmentTrimming instance
    pub fn new(
        input_files: &'a [PathBuf],
        input_fmt: &'a InputFmt,
        datatype: &'a DataType,
        output_dir: &'a Path,
        output_fmt: &'a OutputFmt,
        params: &'a TrimmingParameters,
    ) -> Self {
        Self {
            input_files,
            input_fmt,
            datatype,
            output_dir,
            output_fmt,
            params,
            options: None,
            partition: None,
            report_context: ReportContext::default(),
        }
    }

    /// Trim by `options`, which replace the parameters given to `new`.
    pub fn with_options(mut self, options: TrimOptions) -> Self {
        self.options = Some(options);
        self
    }

    /// Update the partitions in `path` along with a single input alignment.
    /// Without it, partitions in the alignment or next to it are used.
    pub fn with_partition(mut self, path: Option<PathBuf>) -> Self {
        self.partition = path;
        self
    }

    /// Attach frontend provenance and SHA-256 checksum settings for `report.json`.
    pub fn with_report_context(mut self, context: ReportContext) -> Self {
        self.report_context = context;
        self
    }

    /// Trim alignment files based on the given parameters
    pub fn trim(&self) {
        self.trim_with_report().expect("Failed trimming alignments");
    }

    /// Trim alignment files and write a unified `report.json`.
    pub fn trim_with_report(&self) -> anyhow::Result<WrittenReport> {
        let options = match &self.options {
            Some(options) => options.clone(),
            None => self.params.into(),
        };
        options.validate()?;
        if self.partition.is_some() && self.input_files.len() != 1 {
            bail!("A partition file needs a single input alignment");
        }
        let mut sorted = self.input_files.to_vec();
        alphanumeric_sort::sort_path_slice(&mut sorted);
        let params = AlignTrimParams {
            input_format: canonical::input_fmt(self.input_fmt).to_string(),
            datatype: canonical::datatype(self.datatype).to_string(),
            output_format: canonical::output_fmt(self.output_fmt).to_string(),
            criteria: options.criteria.clone(),
            codon: options.codon,
            ends_only: options.ends_only,
            min_block: options.min_block,
            save_removed: options.save_removed,
        };
        let snapshot = DirSnapshot::capture(self.output_dir);
        let auxiliary = self.partition.iter().map(|p| ("partition", p.clone()));
        let builder = RunReportBuilder::new(TaskKind::AlignTrim, &self.report_context)
            .primary_inputs(&sorted)
            .auxiliary_inputs(auxiliary)
            .parameters(&params)?;
        let spinner = utils::set_spinner();
        spinner.set_message("Trimming alignment files...");
        let base_dir = crate::report::paths::common_base_dir(&sorted);
        let (trimmed, stats) = self.trim_files(&sorted, &options, &base_dir)?;
        spinner.set_message("Writing summary...");
        self.write_summary(&trimmed)?;
        self.write_removed_sites(&trimmed)?;
        spinner.finish_with_message("Alignment files trimmed successfully\n");
        self.print_output_info(&stats);

        let output_pairs = snapshot
            .written_files(self.output_dir)
            .into_iter()
            .map(|path| (self.output_role(&path), path))
            .collect::<Vec<_>>();
        let report_file = report_path(self.output_dir, None);
        builder
            .outputs(self.output_dir, output_pairs)
            .statistics(&stats)?
            .write_report(&report_file)
    }

    // Trim every file and sum the results, in the order of `files`.
    fn trim_files(
        &self,
        files: &[PathBuf],
        options: &TrimOptions,
        base_dir: &Path,
    ) -> anyhow::Result<(Vec<TrimmedFile>, TrimStats)> {
        let taxa = Mutex::new(HashMap::new());
        let trimmed = files
            .par_iter()
            .map(|file| {
                self.trim_file(file, options, base_dir, &taxa)
                    .with_context(|| format!("Failed trimming {}", file.display()))
            })
            .collect::<anyhow::Result<Vec<TrimmedFile>>>()?;
        let mut before = TrimSiteStats::default();
        let mut after = TrimSiteStats::default();
        for entry in trimmed.iter().map(|t| &t.entry) {
            entry.before.iter().for_each(|s| before.add(s));
            entry.after.iter().for_each(|s| after.add(s));
        }
        let taxa = taxa.into_inner().unwrap_or_else(|e| e.into_inner());
        let mut taxa: Vec<TrimTaxon> = taxa
            .into_iter()
            .map(|(name, taxon)| TrimTaxon { name, ..taxon })
            .collect();
        taxa.sort_by(|a, b| alphanumeric_sort::compare_str(&a.name, &b.name));
        let stats = TrimStats {
            files: trimmed.len(),
            entries: trimmed.iter().map(|t| t.entry.clone()).collect(),
            before: Some(before),
            after: Some(after),
            taxa,
        };
        Ok((trimmed, stats))
    }

    fn trim_file(
        &self,
        file: &Path,
        options: &TrimOptions,
        base_dir: &Path,
        taxa: &Mutex<HashMap<String, TrimTaxon>>,
    ) -> anyhow::Result<TrimmedFile> {
        let (matrix, header) = SeqParser::new(file, self.datatype).get_alignment(self.input_fmt);
        let is_dna = *self.datatype == DataType::Dna;
        let ntax = matrix.len();
        let rows: Vec<&[u8]> = matrix.values().collect();
        let sites = SiteRecord::tally(&rows, is_dna);
        let track = self.find_partitions(file, header.nchar)?;
        let blocks: Vec<(usize, usize)> = track
            .iter()
            .flat_map(|track| track.blocks.iter().map(|b| (b.start, b.end)))
            .collect();
        let plan = options.plan(&sites, ntax, is_dna, &blocks)?;
        let kept_sites = plan.kept_sites();
        if kept_sites > 0 {
            self.write_trimmed(file, &matrix, &plan, track.as_ref())?;
        }
        if options.save_removed && kept_sites < plan.length {
            let runs: Vec<(usize, usize)> = plan.removed.iter().map(|r| (r.start, r.end)).collect();
            self.write_sites(&matrix, &runs, &self.output_dir.join(REMOVED_DIR), file)?;
        }
        let status = match kept_sites {
            0 => TrimStatus::Emptied,
            n if n == plan.length => TrimStatus::Unchanged,
            _ => TrimStatus::Trimmed,
        };
        let entry = TrimEntry {
            path: relative_posix(file, base_dir),
            initial_sites: plan.length,
            final_sites: kept_sites,
            removed_sites: plan.removed_sites(),
            status: Some(status),
            reasons: plan
                .reasons()
                .into_iter()
                .map(|(reason, count)| (reason.as_str().to_string(), count))
                .collect(),
            gap_cutoff: plan.gap_cutoff,
            before: Some(site_stats(&sites, ntax, is_dna)),
            after: (kept_sites > 0).then(|| plan.stats_after(&sites, ntax, is_dna)),
            emptied_taxa: count_taxa(&matrix, &plan, taxa),
        };
        Ok(TrimmedFile {
            path: file.to_path_buf(),
            entry,
            removed: plan.removed,
        })
    }

    // Partitions are only followed for a single alignment. Those of a folder
    // of loci hold one locus each.
    fn find_partitions(&self, file: &Path, nchar: usize) -> anyhow::Result<Option<PartitionTrack>> {
        if let Some(path) = &self.partition {
            let fmt = infer_partition_fmt(path)?;
            let partitions = PartitionParser::new(path, &fmt, true).try_parse()?;
            return PartitionTrack::new(path.clone(), false, partitions, nchar)
                .with_context(|| format!("No partitions of the alignment in {}", path.display()))
                .map(Some);
        }
        if self.input_files.len() != 1 {
            return Ok(None);
        }
        Ok(PartitionTrack::detect(file, nchar).unwrap_or_else(|err| {
            log::warn!("Skipping partitions that cannot be read: {err:#}");
            None
        }))
    }

    fn write_trimmed(
        &self,
        file: &Path,
        matrix: &SeqMatrix,
        plan: &TrimPlan,
        track: Option<&PartitionTrack>,
    ) -> anyhow::Result<()> {
        let output =
            self.write_sites(matrix, &plan.kept, &self.output_dir.join(TRIMMED_DIR), file)?;
        let Some(track) = track else {
            return Ok(());
        };
        let Some(trimmed) = track.remap(plan.kept_sites(), |site| plan.trimmed_site(site)) else {
            return Ok(());
        };
        let is_nexus = matches!(self.output_fmt, OutputFmt::Nexus | OutputFmt::NexusInt);
        let (path, fmt) = if track.is_embedded && is_nexus {
            (output, PartitionFmt::Charset)
        } else {
            let fmt = match track.is_embedded {
                true => PartitionFmt::Nexus,
                false => infer_partition_fmt(&track.source)?,
            };
            (construct_partition_path(&output, &fmt), fmt)
        };
        PartWriter::new(&path, &trimmed.partitions, &fmt, self.datatype)
            .try_write_partition()
            .with_context(|| format!("Failed writing partitions to {}", path.display()))
    }

    // Write only the sites in `runs`, named after `file`.
    fn write_sites(
        &self,
        matrix: &SeqMatrix,
        runs: &[(usize, usize)],
        dir: &Path,
        file: &Path,
    ) -> anyhow::Result<PathBuf> {
        let output_path = files::create_output_fname(dir, file, self.output_fmt);
        let sites: usize = runs.iter().map(|(start, end)| end - start).sum();
        let mut subset = SeqMatrix::with_capacity(matrix.len(), matrix.len() * sites);
        for (id, seq) in matrix.iter() {
            subset.push_with(id.clone(), |buf| {
                for &(start, end) in runs {
                    buf.extend_from_slice(&seq[start.min(seq.len())..end.min(seq.len())]);
                }
            });
        }
        let mut header = Header::new();
        header.from_seq_matrix(&subset, true);
        SeqWriter::new(&output_path, &subset, &header).write_sequence(self.output_fmt)?;
        Ok(output_path)
    }

    fn write_summary(&self, trimmed: &[TrimmedFile]) -> anyhow::Result<()> {
        let mut writer = create_csv_writer(&self.output_dir.join(SUMMARY_FILE))?;
        writer.write_record([
            "parent_path",
            "file_name",
            "site_count_before",
            "site_count_after",
            "site_removed",
            "status",
            "informative_before",
            "informative_after",
            "prop_missing_before",
            "prop_missing_after",
            "mean_entropy_before",
            "mean_entropy_after",
            "gc_before",
            "gc_after",
            "gap_cutoff",
            "emptied_taxa",
        ])?;
        let decimal = |value: Option<f64>| value.map_or(String::new(), |v| format!("{v:.6}"));
        for TrimmedFile { path, entry, .. } in trimmed {
            let (before, after) = (entry.before.as_ref(), entry.after.as_ref());
            let count = |stats: Option<&TrimSiteStats>| {
                stats.map_or(String::new(), |s| s.informative.to_string())
            };
            writer.write_record([
                path.parent().unwrap_or(Path::new("")).display().to_string(),
                file_name(path),
                entry.initial_sites.to_string(),
                entry.final_sites.to_string(),
                entry.removed_sites.to_string(),
                match entry.status {
                    Some(TrimStatus::Emptied) => "emptied",
                    Some(TrimStatus::Unchanged) => "unchanged",
                    _ => "trimmed",
                }
                .to_string(),
                count(before),
                count(after),
                decimal(before.map(TrimSiteStats::prop_missing)),
                decimal(after.map(TrimSiteStats::prop_missing)),
                decimal(before.map(|s| s.mean_entropy)),
                decimal(after.map(|s| s.mean_entropy)),
                decimal(before.and_then(TrimSiteStats::gc)),
                decimal(after.and_then(TrimSiteStats::gc)),
                decimal(entry.gap_cutoff),
                entry.emptied_taxa.len().to_string(),
            ])?;
        }
        writer.flush()?;
        Ok(())
    }

    // Removed sites as 1-based, inclusive ranges.
    fn write_removed_sites(&self, trimmed: &[TrimmedFile]) -> anyhow::Result<()> {
        let mut writer = create_csv_writer(&self.output_dir.join(REMOVED_FILE))?;
        writer.write_record(["path", "start", "end", "reason"])?;
        for TrimmedFile { entry, removed, .. } in trimmed {
            for range in removed {
                writer.write_record([
                    entry.path.as_str(),
                    &(range.start + 1).to_string(),
                    &range.end.to_string(),
                    range.reason.as_str(),
                ])?;
            }
        }
        writer.flush()?;
        Ok(())
    }

    fn output_role(&self, path: &Path) -> &'static str {
        let parent = path.parent().and_then(Path::file_name);
        match file_name(path).as_str() {
            SUMMARY_FILE => "summary",
            REMOVED_FILE => "removed_sites",
            _ if parent.is_some_and(|p| p == REMOVED_DIR) => "removed_alignment",
            _ if self.is_partition_output(path) => "partition",
            _ => "alignment",
        }
    }

    // A single alignment is written under its own name, so any other file in
    // its folder holds its partitions.
    fn is_partition_output(&self, path: &Path) -> bool {
        matches!(self.input_files, [input] if input.file_stem() != path.file_stem())
    }

    fn print_output_info(&self, stats: &TrimStats) {
        let emptied = stats
            .entries
            .iter()
            .filter(|e| e.status == Some(TrimStatus::Emptied))
            .count();
        if emptied > 0 {
            log::warn!("{emptied} alignments have no sites left and were not written");
        }
        let removed: usize = stats.entries.iter().map(|e| e.removed_sites).sum();
        let initial: usize = stats.entries.iter().map(|e| e.initial_sites).sum();
        log::info!("{}", "Output".yellow());
        log::info!("{:18}: {}", "Directory", self.output_dir.display());
        self.print_output_fmt(self.output_fmt);
        log::info!(
            "{:18}: {} of {} ({:.1}%)",
            "Sites removed",
            utils::fmt_num(&removed),
            utils::fmt_num(&initial),
            100.0 * removed as f64 / initial.max(1) as f64
        );
    }
}

struct TrimmedFile {
    path: PathBuf,
    entry: TrimEntry,
    removed: Vec<RemovedRange>,
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

// Add the residues of each taxon to `totals`, and return the taxa that lost
// all of them.
fn count_taxa(
    matrix: &SeqMatrix,
    plan: &TrimPlan,
    totals: &Mutex<HashMap<String, TrimTaxon>>,
) -> Vec<String> {
    let count = |seq: &[u8]| seq.len() - bytecount::count(seq, b'-') - bytecount::count(seq, b'?');
    let counts: Vec<(&String, usize, usize)> = matrix
        .iter()
        .map(|(name, seq)| {
            let removed = plan
                .removed
                .iter()
                .map(|r| count(&seq[r.start.min(seq.len())..r.end.min(seq.len())]))
                .sum::<usize>();
            let initial = count(seq);
            (name, initial, initial - removed)
        })
        .collect();
    let mut totals = totals.lock().unwrap_or_else(|e| e.into_inner());
    let mut emptied = Vec::new();
    for (name, initial, left) in counts {
        if !totals.contains_key(name) {
            totals.insert(name.clone(), TrimTaxon::default());
        }
        if let Some(total) = totals.get_mut(name) {
            total.initial_loci += usize::from(initial > 0);
            total.final_loci += usize::from(left > 0);
            total.initial_residues += initial;
            total.final_residues += left;
        }
        if initial > 0 && left == 0 {
            emptied.push(name.clone());
        }
    }
    emptied
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;
    use crate::report::RunReport;
    use crate::report::stats::ReportStatistics;

    const INPUT_PATH: &str = "../../tests/files/trimming.fas";

    fn trim(input: &Path, output: &Path, options: TrimOptions) -> TrimStats {
        let files = [input.to_path_buf()];
        let written = AlignmentTrimming::new(
            &files,
            &InputFmt::Auto,
            &DataType::Dna,
            output,
            &OutputFmt::Fasta,
            &TrimmingParameters::None,
        )
        .with_options(options)
        .trim_with_report()
        .unwrap();
        let report = RunReport::from_path(&written.path).unwrap();
        match report.typed_statistics().unwrap() {
            Some(ReportStatistics::Trim(stats)) => stats,
            other => panic!("Unexpected statistics {other:?}"),
        }
    }

    fn missing(max_missing: f64) -> TrimOptions {
        TrimOptions::new(vec![AlignTrimCriterion::MissingData { max_missing }])
    }

    #[test]
    fn test_trim_missing_data() {
        let output = TempDir::with_prefix("test").unwrap();
        let stats = trim(Path::new(INPUT_PATH), output.path(), missing(0.4));
        let entry = &stats.entries[0];
        assert_eq!(entry.initial_sites, 8);
        assert_eq!(entry.final_sites, 7);
        assert_eq!(entry.status, Some(TrimStatus::Trimmed));
        assert_eq!(entry.reasons["missing_data"], 1);
        assert_eq!(entry.before.as_ref().unwrap().missing, 3);
        assert_eq!(entry.after.as_ref().unwrap().missing, 0);
        assert_eq!(stats.taxa.len(), 4);
        assert_eq!(stats.taxa[0].initial_residues, 8);
        assert_eq!(stats.taxa[0].final_residues, 7);
        let removed = std::fs::read_to_string(output.path().join(REMOVED_FILE)).unwrap();
        assert_eq!(
            removed.lines().last(),
            Some("trimming.fas,8,8,missing_data")
        );
    }

    #[test]
    fn test_no_sites_left() {
        let output = TempDir::with_prefix("test").unwrap();
        let input = output.path().join("gappy.fas");
        std::fs::write(&input, ">a\nAC-\n>b\n-CA\n>c\nA-A\n").unwrap();
        let results = output.path().join("out");
        let stats = trim(&input, &results, missing(0.0));
        assert_eq!(stats.entries[0].status, Some(TrimStatus::Emptied));
        assert_eq!(stats.entries[0].final_sites, 0);
        assert_eq!(stats.entries[0].after, None);
        assert_eq!(stats.entries[0].emptied_taxa.len(), 3);
        assert!(!results.join(TRIMMED_DIR).exists());
    }

    #[test]
    fn test_partitions_follow_trimming() {
        let output = TempDir::with_prefix("test").unwrap();
        let input = output.path().join("concat.fas");
        std::fs::write(&input, ">a\nACGT--AC\n>b\nACGT--AC\n").unwrap();
        let partition = output.path().join("concat_partition.txt");
        std::fs::write(&partition, "DNA, one = 1-4\nDNA, two = 5-8\n").unwrap();
        let results = output.path().join("out");
        trim(&input, &results, missing(0.5));
        let text = std::fs::read_to_string(results.join(TRIMMED_DIR).join("concat_partition.txt"))
            .unwrap();
        assert!(text.contains("one = 1-4"), "{text}");
        assert!(text.contains("two = 5-6"), "{text}");
    }

    #[test]
    fn test_old_parameters() {
        let files = [PathBuf::from(INPUT_PATH)];
        let output = TempDir::with_prefix("test").unwrap();
        AlignmentTrimming::new(
            &files,
            &InputFmt::Auto,
            &DataType::Dna,
            output.path(),
            &OutputFmt::Fasta,
            &TrimmingParameters::MissingData(0.4),
        )
        .trim();
        // Trimmed alignments, two tables, and the report.
        assert_eq!(output.path().read_dir().unwrap().count(), 4);
    }
}
