//! Generate alignment summary statistics
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::channel;

use anyhow::Context;
use indexmap::IndexSet;
use rayon::prelude::*;

use crate::helper::files;
use crate::helper::finder::IDs;
use crate::helper::sequence::SeqParser;
use crate::helper::types::{DataType, InputFmt, TaxonRecords};
use crate::helper::utils;
use crate::report::spec::{AlignSummaryParams, TaskKind, canonical};
use crate::report::{ReportContext, RunReport, RunReportBuilder, WrittenReport, report_path};
use crate::stats::align_report::AlignReport;
use crate::stats::sequence::{
    CharMatrix, CharStats, CharSummary, Completeness, SiteSummary, Sites, Taxa,
};
use crate::writer::summary::{CsvWriter, SummaryWriter};

pub use crate::stats::sequence::DEFAULT_INTERVAL;

/// Folder of per-locus taxon summaries inside the output directory.
pub const PER_LOCUS_DIR: &str = "per_locus";

/// Files written by [`AlignmentSummary::summarize_all`] and
/// [`AlignmentSummary::summarize_per_locus`].
#[derive(Debug, Clone)]
pub struct AlignSummaryFiles {
    /// Per-locus statistics (`locus_summary.csv`).
    pub locus: PathBuf,
    /// Per-taxon statistics (`taxon_summary.csv`).
    pub taxon: PathBuf,
    /// Text summary (`alignment_summary.txt`).
    pub text: PathBuf,
    /// Unified provenance and statistics JSON (`report.json`).
    pub report: PathBuf,
    /// Taxon statistics of each locus (`per_locus/<locus>.csv`), when requested.
    pub per_locus_dir: Option<PathBuf>,
}

pub struct AlignmentSummary<'a> {
    input_fmt: &'a InputFmt,
    output: &'a Path,
    datatype: &'a DataType,
    ntax: usize,
    interval: usize,
    report_context: ReportContext,
}

impl<'a> AlignmentSummary<'a> {
    /// Create a summary task. `interval` is the completeness step in percent;
    /// pass [`DEFAULT_INTERVAL`] (5) unless the user picks another. Values
    /// of 0 or above 100 fall back to the default.
    pub fn new(
        input_fmt: &'a InputFmt,
        output: &'a Path,
        interval: usize,
        datatype: &'a DataType,
    ) -> Self {
        Self {
            input_fmt,
            output,
            ntax: 0,
            interval: if (1..=100).contains(&interval) {
                interval
            } else {
                DEFAULT_INTERVAL
            },
            datatype,
            report_context: ReportContext::default(),
        }
    }

    /// Attach frontend provenance and SHA-256 checksum settings for `report.json`.
    pub fn with_report_context(mut self, context: ReportContext) -> Self {
        self.report_context = context;
        self
    }

    /// Write the text, taxon, and locus summaries. Returns the written files.
    pub fn summarize_all(&mut self, files: &[PathBuf], prefix: Option<&str>) -> AlignSummaryFiles {
        self.try_summarize_all(files, prefix)
            .expect("Failed writing alignment summary")
    }

    /// Same as [`Self::summarize_all`], returning an error instead of
    /// panicking, such as when an output file already exists.
    pub fn try_summarize_all(
        &mut self,
        files: &[PathBuf],
        prefix: Option<&str>,
    ) -> anyhow::Result<AlignSummaryFiles> {
        self.write_summary(files, prefix, false)
    }

    /// Write every summary of [`Self::summarize_all`], plus the taxon
    /// statistics of each locus in `per_locus/`. Returns the written files.
    pub fn summarize_per_locus(
        &mut self,
        files: &[PathBuf],
        prefix: Option<&str>,
    ) -> anyhow::Result<AlignSummaryFiles> {
        self.write_summary(files, prefix, true)
    }

    pub fn summarize_locus(&mut self, files: &[PathBuf], prefix: Option<&str>) {
        self.summarize_locus_with_report(files, prefix)
            .expect("Failed writing per-locus summary report");
    }

    /// Write per-locus and combined summaries and return the `report.json`.
    pub fn summarize_locus_with_report(
        &mut self,
        files: &[PathBuf],
        prefix: Option<&str>,
    ) -> anyhow::Result<WrittenReport> {
        let written = self.summarize_per_locus(files, prefix)?;
        let report = RunReport::from_path(&written.report)?;
        Ok(WrittenReport {
            path: written.report,
            report,
        })
    }

    fn write_summary(
        &mut self,
        files: &[PathBuf],
        prefix: Option<&str>,
        per_locus: bool,
    ) -> anyhow::Result<AlignSummaryFiles> {
        self.check_datatype();
        // Before any file is written, so a clash leaves nothing behind.
        if per_locus {
            files::check_unique_stems(files)?;
        }
        let params = AlignSummaryParams {
            input_format: canonical::input_fmt(self.input_fmt).to_string(),
            datatype: canonical::datatype(self.datatype).to_string(),
            interval: self.interval,
            per_locus,
            prefix: prefix.map(str::to_string),
        };
        let builder = RunReportBuilder::new(TaskKind::AlignSummary, &self.report_context)
            .primary_inputs(files)
            .parameters(&params)?;
        let spin = utils::set_spinner();
        spin.set_message("Indexing alignments...");
        let ids = self.get_id(files);
        self.ntax = ids.len();
        spin.set_message("Computing alignment stats...");
        let mut stats: Vec<(Sites, CharMatrix, Taxa)> = self.par_get_stats(files);
        stats.sort_by(|a, b| alphanumeric_sort::compare_path(&a.0.path, &b.0.path));
        let (sites, dna, complete) = self.summarize_char_matrix(&stats);
        let taxon_records = self.summarize_taxa(&ids, &stats);
        spin.finish_with_message("Finished computing summary stats!\n");
        let text = SummaryWriter::new(&sites, &dna, &complete, self.datatype)
            .write(self.output, prefix)?;
        let csv = CsvWriter::new(self.output, prefix, self.datatype);
        let taxon = csv.write_taxon_summary(&taxon_records)?;
        let locus = csv.write_locus_summary(&stats)?;
        let mut outputs = vec![
            ("locus_summary", locus.clone()),
            ("taxon_summary", taxon.clone()),
            ("text_summary", text.clone()),
        ];
        let mut align_report = AlignReport::new(
            &sites,
            &dna,
            &complete,
            &stats,
            &taxon_records,
            self.datatype,
        );
        let per_locus_dir = if per_locus {
            let dir = self.output.join(PER_LOCUS_DIR);
            fs::create_dir_all(&dir)
                .with_context(|| format!("Failed creating {}", dir.display()))?;
            let csv = CsvWriter::new(&dir, prefix, self.datatype);
            for (site, _, taxa) in &stats {
                let path = csv.write_per_locus_summary(&site.path, taxa)?;
                outputs.push(("per_locus_summary", path));
            }
            log::info!("{:18}: {}", "Per locus dir", dir.display());
            align_report = align_report.with_per_locus(&stats, self.datatype);
            Some(dir)
        } else {
            None
        };
        let report = report_path(self.output, prefix);
        builder
            .outputs(self.output, outputs)
            .statistics(&align_report)?
            .write_to(&report)?;
        log::info!("{:18}: {}", "Report", report.display());
        Ok(AlignSummaryFiles {
            locus,
            taxon,
            text,
            report,
            per_locus_dir,
        })
    }

    fn summarize_taxa(
        &self,
        ids: &IndexSet<String>,
        stats: &[(Sites, CharMatrix, Taxa)],
    ) -> BTreeMap<String, TaxonRecords> {
        let mut taxon_summary: BTreeMap<String, TaxonRecords> = BTreeMap::new();
        stats.iter().for_each(|(_, _, taxa)| {
            ids.iter().for_each(|id| {
                if let Some(char_counts) = taxa.records.get(id) {
                    let length = CharStats::from(char_counts).filled();
                    match taxon_summary.get_mut(id) {
                        Some(taxon) => {
                            char_counts.chars.iter().for_each(|(c, count)| {
                                *taxon.char_counts.entry(*c).or_insert(0) += count;
                            });
                            taxon.locus_counts += 1;
                            taxon.total_chars += char_counts.total_chars;
                            taxon.missing_data += char_counts.missing_data;
                            taxon.locus_lengths.push(length);
                            if DataType::Dna == *self.datatype {
                                taxon.gc_count += char_counts.gc_count;
                                taxon.at_count += char_counts.at_count;
                                taxon.nucleotides += char_counts.nucleotides;
                            }
                        }
                        None => {
                            let mut taxon = TaxonRecords::new();
                            taxon.char_counts = char_counts.chars.clone();
                            taxon.locus_counts = 1;
                            taxon.total_chars = char_counts.total_chars;
                            taxon.missing_data = char_counts.missing_data;
                            taxon.locus_lengths.push(length);
                            if DataType::Dna == *self.datatype {
                                taxon.gc_count = char_counts.gc_count;
                                taxon.at_count = char_counts.at_count;
                                taxon.nucleotides = char_counts.nucleotides;
                            }
                            taxon_summary.insert(id.to_string(), taxon);
                        }
                    }
                }
            });
        });

        taxon_summary
    }

    fn get_id(&mut self, files: &[PathBuf]) -> IndexSet<String> {
        IDs::new(files, self.input_fmt, self.datatype).id_unique()
    }

    fn par_get_stats(&self, files: &[PathBuf]) -> Vec<(Sites, CharMatrix, Taxa)> {
        let (send, rec) = channel();
        files.par_iter().for_each_with(send, |s, file| {
            s.send(self.get_stats(file)).unwrap();
        });
        rec.iter().collect()
    }

    fn check_datatype(&mut self) {
        if let DataType::Ignore = self.datatype {
            self.datatype = &DataType::Dna
        }
    }

    fn get_stats(&self, path: &Path) -> (Sites, CharMatrix, Taxa) {
        let aln = SeqParser::new(path, self.datatype);
        let (matrix, header) = aln.get_alignment(self.input_fmt);
        let mut taxa = Taxa::new();
        taxa.summarize_taxa(&matrix, self.datatype);
        let mut dna = CharMatrix::new();
        dna.count_from_taxa(&taxa, &header, self.datatype);
        let mut sites = Sites::new(path);
        sites.get_stats(&matrix, self.datatype);

        (sites, dna, taxa)
    }

    fn summarize_char_matrix(
        &self,
        stats: &[(Sites, CharMatrix, Taxa)],
    ) -> (SiteSummary, CharSummary, Completeness) {
        let (sites, dna): (Vec<Sites>, Vec<CharMatrix>) =
            stats.par_iter().map(|p| (p.0.clone(), p.1.clone())).unzip();
        let mut sum_sites = SiteSummary::new();
        sum_sites.summarize(&sites);
        let mut sum_dna = CharSummary::new();
        sum_dna.summarize(&dna, self.datatype);
        let mut mat_comp = Completeness::new(&self.ntax, self.interval);
        mat_comp.matrix_completeness(&dna);
        (sum_sites, sum_dna, mat_comp)
    }
}

#[cfg(test)]
mod test {
    use super::*;
    use crate::stats::align_report::{LocusLength, LocusTaxon};
    use tempfile::TempDir;

    #[test]
    fn test_summary_rerun_returns_error() {
        let output = TempDir::with_prefix("test").expect("Failed to create temp dir");
        let files = vec![PathBuf::from("../../tests/files/alignments/gene_1.nex")];
        let mut summary = AlignmentSummary::new(&InputFmt::Nexus, output.path(), 5, &DataType::Dna);
        summary.try_summarize_all(&files, Some("test")).unwrap();
        let error = summary
            .try_summarize_all(&files, Some("test"))
            .expect_err("Rerun with the same prefix should fail");
        assert!(error.to_string().contains("already exists"), "{error}");
    }

    #[test]
    fn test_summary_report() {
        let output = TempDir::with_prefix("test").expect("Failed to create temp dir");
        let files: Vec<PathBuf> = ["gene_1.nex", "gene_2.nex", "gene_3.nex"]
            .iter()
            .map(|f| PathBuf::from("../../tests/files/alignments").join(f))
            .collect();
        let mut summary = AlignmentSummary::new(&InputFmt::Nexus, output.path(), 5, &DataType::Dna);
        let written = summary.summarize_all(&files, Some("test"));
        assert_eq!(written.report, output.path().join("test_report.json"));
        let run = RunReport::from_path(&written.report).unwrap();
        assert_eq!(run.schema_version, crate::report::SCHEMA_VERSION);
        assert_eq!(run.kind, TaskKind::AlignSummary);
        assert_eq!(run.inputs.primary.len(), 3);
        assert_eq!(run.outputs.files.len(), 3);
        let report = AlignReport::from_path(&written.report).unwrap();
        assert_eq!(report.datatype, "dna");
        assert_eq!(report.summary.loci, 3);
        assert_eq!(report.loci.len(), 3);
        assert_eq!(report.loci[0].name, "gene_1");
        assert_eq!(report.taxa.len(), report.summary.taxa);
        let sites: usize = report.loci.iter().map(|l| l.sites).sum();
        assert_eq!(sites, report.summary.sites);
        let missing: usize = report.loci.iter().map(|l| l.missing).sum();
        assert_eq!(missing, report.summary.missing);
        assert!(report.summary.gc.is_some());
        assert_eq!(report.completeness[0].percent, 100);
        // Taxa share the characters of the loci between them.
        let chars: usize = report.taxa.iter().map(|t| t.chars).sum();
        assert_eq!(chars, report.summary.chars);
        assert!(report.per_locus.is_empty());
        for taxon in &report.taxa {
            let length = taxon.locus_length.as_ref().unwrap();
            let filled = (taxon.chars - taxon.missing) as f64;
            assert!((length.mean * taxon.loci as f64 - filled).abs() < 1e-6);
            assert!(length.min as f64 <= length.median && length.median <= length.max as f64);
        }
        // Counts and proportions agree.
        let locus = &report.loci[0];
        assert_eq!(
            locus.prop_informative,
            locus.informative as f64 / locus.sites as f64
        );
        let gc = locus.gc_count.unwrap() as f64 / locus.nucleotides.unwrap() as f64;
        assert_eq!(locus.gc, Some(gc));
        assert!((gc + locus.at.unwrap() - 1.0).abs() < 1e-9);
        let complete: usize = report.loci.iter().filter_map(|l| l.complete).sum();
        assert_eq!(report.summary.complete, Some(complete));
        let ambiguous: usize = report.taxa.iter().filter_map(|t| t.ambiguous).sum();
        assert_eq!(report.summary.ambiguous, Some(ambiguous));
        assert!(report.summary.mean_entropy.unwrap() > 0.0);
        let counted: usize = locus.char_counts.values().sum();
        assert_eq!(counted, locus.chars);
        let nucleotides: usize = report.loci.iter().filter_map(|l| l.nucleotides).sum();
        assert_eq!(report.summary.nucleotides, Some(nucleotides));
    }

    #[test]
    fn test_per_locus_file_names() {
        let input = TempDir::with_prefix("test").expect("Failed to create temp dir");
        let source = Path::new("../../tests/files/alignments");
        let files: Vec<PathBuf> = ["uce.1.nex", "uce.2.nex", "a,b.nex"]
            .iter()
            .map(|name| {
                let path = input.path().join(name);
                fs::copy(source.join("gene_1.nex"), &path).unwrap();
                path
            })
            .collect();
        let output = input.path().join("out");
        let mut summary = AlignmentSummary::new(&InputFmt::Nexus, &output, 5, &DataType::Dna);
        let written = summary.summarize_per_locus(&files, Some("v1.0")).unwrap();
        let dir = written.per_locus_dir.unwrap();
        for name in ["v1.0_uce.1.csv", "v1.0_uce.2.csv", "v1.0_a,b.csv"] {
            assert!(dir.join(name).is_file(), "{name}");
        }
        assert_eq!(written.locus, output.join("v1.0_locus_summary.csv"));
        assert_eq!(written.taxon, output.join("v1.0_taxon_summary.csv"));
        assert_eq!(written.text, output.join("v1.0_alignment_summary.txt"));
        // Commas in names keep every row at the width of the header.
        let mut csv = csv::Reader::from_path(&written.locus).unwrap();
        let loci: Vec<String> = csv.records().map(|r| r.unwrap()[1].to_string()).collect();
        assert!(loci.contains(&String::from("a,b")));
    }

    #[test]
    fn test_per_locus_same_names_write_nothing() {
        let output = TempDir::with_prefix("test").expect("Failed to create temp dir");
        let gene = PathBuf::from("../../tests/files/alignments/gene_1.nex");
        let files = vec![gene.clone(), gene];
        let out = output.path().join("out");
        let mut summary = AlignmentSummary::new(&InputFmt::Nexus, &out, 5, &DataType::Dna);
        let err = summary.summarize_per_locus(&files, None).unwrap_err();
        assert!(err.to_string().contains("named gene_1"));
        assert!(!out.exists());
    }

    #[test]
    fn test_per_locus_summary() {
        let output = TempDir::with_prefix("test").expect("Failed to create temp dir");
        let files: Vec<PathBuf> = ["gene_1.nex", "gene_2.nex", "gene_3.nex"]
            .iter()
            .map(|f| PathBuf::from("../../tests/files/alignments").join(f))
            .collect();
        let mut summary = AlignmentSummary::new(&InputFmt::Nexus, output.path(), 0, &DataType::Dna);
        let written = summary.summarize_per_locus(&files, None).unwrap();
        let per_locus_dir = written.per_locus_dir.clone().unwrap();
        assert_eq!(per_locus_dir, output.path().join(PER_LOCUS_DIR));
        assert!(per_locus_dir.join("gene_1.csv").is_file());
        assert!(written.locus.is_file());
        assert!(written.taxon.is_file());
        assert!(written.text.is_file());
        let run = RunReport::from_path(&written.report).unwrap();
        // Three combined summaries and three per-locus tables.
        assert_eq!(run.outputs.files.len(), 6);
        let params = serde_json::to_value(&run.parameters).unwrap();
        assert_eq!(params["interval"], DEFAULT_INTERVAL);
        assert_eq!(params["per_locus"], true);
        let report = AlignReport::from_path(&written.report).unwrap();
        assert_eq!(report.per_locus.len(), 3);
        assert_eq!(report.per_locus[0].name, "gene_1");
        let chars: usize = report
            .per_locus
            .iter()
            .flat_map(|l| l.taxa.iter())
            .map(|t| t.chars)
            .sum();
        assert_eq!(chars, report.summary.chars);
        let bases = |t: &LocusTaxon| t.gc_count.unwrap() + t.at_count.unwrap();
        let nucleotides: usize = report
            .per_locus
            .iter()
            .flat_map(|l| l.taxa.iter())
            .map(bases)
            .sum();
        let combined: usize = report.taxa.iter().map(|t| t.nucleotides.unwrap()).sum();
        assert_eq!(nucleotides, combined);
        // The combined lengths come from the per-locus counts.
        for taxon in &report.taxa {
            let lengths: Vec<usize> = report
                .per_locus
                .iter()
                .flat_map(|l| l.taxa.iter())
                .filter(|t| t.name == taxon.name)
                .map(|t| t.chars - t.missing)
                .collect();
            assert_eq!(taxon.locus_length, LocusLength::of(&lengths));
        }
    }
}
