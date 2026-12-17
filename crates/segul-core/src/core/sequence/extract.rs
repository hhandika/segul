//! Extract sequences from a collection of sequence files.
//!
//! Support extraction of sequences based on matching IDs or regular expressions.
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use anyhow::Context;
use colored::Colorize;
use rayon::prelude::*;
use regex::Regex;

use crate::core::OutputPrint;
use crate::helper::sequence::{SeqCheck, SeqParser};
use crate::helper::types::{DataType, Header, InputFmt, OutputFmt, SeqMatrix};
use crate::helper::{files, utils};
use crate::report::spec::{SequenceExtractParams, TaskKind};
use crate::report::stats::TaskCounts;
use crate::report::{DirSnapshot, ReportContext, RunReportBuilder, WrittenReport, report_path};
use crate::writer::sequences::SeqWriter;

impl OutputPrint for SequenceExtraction<'_> {}

/// Extraction options
pub enum SeqExtractionParameters {
    /// Use regular expression to match sequence IDs
    Regex(String),
    /// Match sequence IDs from a list of IDs
    Id(Vec<String>),
    None,
}

/// Extract sequences from a collection of sequence files.
/// See each type for available options.
pub struct SequenceExtraction<'a> {
    /// Input format of the sequence files
    input_fmt: &'a InputFmt,
    /// Extraction options
    opts: &'a SeqExtractionParameters,
    /// Data type of the sequences
    datatype: &'a DataType,
    /// Output directory
    output_dir: &'a Path,
    /// Output format of the sequence files
    output_fmt: &'a OutputFmt,
    report_context: ReportContext,
}

impl<'a> SequenceExtraction<'a> {
    /// Create a new `Extract` instance
    pub fn new(
        input_fmt: &'a InputFmt,
        datatype: &'a DataType,
        opts: &'a SeqExtractionParameters,
        output_dir: &'a Path,
        output_fmt: &'a OutputFmt,
    ) -> Self {
        Self {
            input_fmt,
            datatype,
            opts,
            output_dir,
            output_fmt,
            report_context: ReportContext::default(),
        }
    }

    /// Attach frontend provenance and SHA-256 checksum settings for `report.json`.
    pub fn with_report_context(mut self, context: ReportContext) -> Self {
        self.report_context = context;
        self
    }

    /// Extract sequences and write a unified `report.json`.
    pub fn extract_with_report(
        &self,
        files: &[PathBuf],
        params: SequenceExtractParams,
        auxiliary: &[(String, PathBuf)],
    ) -> anyhow::Result<WrittenReport> {
        let mut sorted = files.to_vec();
        alphanumeric_sort::sort_path_slice(&mut sorted);
        let snapshot = DirSnapshot::capture(self.output_dir);
        let builder = RunReportBuilder::new(TaskKind::SequenceExtract, &self.report_context)
            .primary_inputs(&sorted)
            .auxiliary_inputs(auxiliary.iter().map(|(r, p)| (r.as_str(), p.clone())))
            .parameters(&params)?;
        self.try_extract(&sorted)?;
        let written = snapshot.written_files(self.output_dir);
        let counts = TaskCounts {
            files_read: sorted.len(),
            files_written: written.len(),
            items_processed: Some(written.len()),
            items_skipped: Some(sorted.len().saturating_sub(written.len())),
        };
        let report_file = report_path(self.output_dir, None);
        builder
            .outputs(
                self.output_dir,
                written.into_iter().map(|p| ("sequences", p)),
            )
            .statistics(&counts)?
            .write_report(&report_file)
    }

    /// Extract sequences with matching IDs or regular expressions
    pub fn extract(&self, files: &[PathBuf]) {
        self.try_extract(files)
            .expect("Failed extracting sequences");
    }

    fn try_extract(&self, files: &[PathBuf]) -> anyhow::Result<()> {
        let file_counts = AtomicUsize::new(0);
        let spin = utils::set_spinner();
        spin.set_message("Extracting sequences with matching IDs...");
        let compiled_re = match self.opts {
            SeqExtractionParameters::Regex(re) => {
                Some(Regex::new(re).with_context(|| format!("Invalid regular expression: {re}"))?)
            }
            SeqExtractionParameters::Id(_) => None,
            SeqExtractionParameters::None => anyhow::bail!("Please, specify a matching parameter!"),
        };
        let id_set: Option<HashSet<&str>> = match self.opts {
            SeqExtractionParameters::Id(ids) => Some(ids.iter().map(String::as_str).collect()),
            _ => None,
        };
        files
            .par_iter()
            .try_for_each(|file| -> anyhow::Result<()> {
                let (mut matrix, _) = SeqParser::new(file, self.datatype).parse(self.input_fmt);
                match (&compiled_re, &id_set) {
                    (Some(re), _) => matrix.retain(|id, _| re.is_match(id)),
                    (_, Some(ids)) => matrix.retain(|id, _| ids.contains(id)),
                    _ => unreachable!(),
                }
                if !matrix.is_empty() {
                    let header = self.get_header(&matrix);
                    let output_name =
                        files::create_output_fname(self.output_dir, file, self.output_fmt);
                    SeqWriter::new(&output_name, &matrix, &header)
                        .write_sequence(self.output_fmt)?;
                    file_counts.fetch_add(1, Ordering::Relaxed);
                }
                Ok(())
            })?;
        spin.finish_with_message("Finished extracting sequences!\n");
        let counts = file_counts.load(Ordering::Relaxed);
        if counts == 0 {
            anyhow::bail!("No matching IDs found!");
        }
        self.print_output_info(&counts, self.output_dir, self.output_fmt);
        Ok(())
    }

    #[cfg(test)]
    fn get_matrix(&self, mut matrix: SeqMatrix) -> SeqMatrix {
        match self.opts {
            SeqExtractionParameters::Regex(re) => {
                let re = Regex::new(re).expect("Failed capturing nexus commands");
                matrix.retain(|id, _| re.is_match(id));
            }
            SeqExtractionParameters::Id(ids) => {
                let id_set: HashSet<&str> = ids.iter().map(String::as_str).collect();
                matrix.retain(|id, _| id_set.contains(id));
            }
            SeqExtractionParameters::None => panic!("Please, specify a matching parameter!"),
        }
        matrix
    }

    #[cfg(test)]
    fn match_id(&self, id: &str, re: &str) -> bool {
        let re = Regex::new(re).expect("Failed capturing nexus commands");
        re.is_match(id)
    }

    fn get_header(&self, matrix: &SeqMatrix) -> Header {
        let mut seq_info = SeqCheck::new();
        seq_info.check(matrix);
        let mut header = Header::new();
        header.aligned = seq_info.is_alignment;
        header.nchar = seq_info.longest;
        header.ntax = matrix.len();
        header
    }

    fn print_output_info(&self, file_counts: &usize, output: &Path, output_fmt: &OutputFmt) {
        log::info!("{}", "Output".yellow());
        log::info!("{:18}: {}", "File counts", utils::fmt_num(file_counts));
        log::info!("{:18}: {}", "Output dir", output.display());
        self.print_output_fmt(output_fmt);
    }
}

#[cfg(test)]
mod tests {

    use super::*;

    #[test]
    fn test_match_id() {
        let id = "Bunomys_penitus";
        let re = "(?i)(Penitus)$";
        let output_dir = Path::new("../../tests/files");
        let output_fmt = OutputFmt::Fasta;
        let extract = SequenceExtraction::new(
            &InputFmt::Fasta,
            &DataType::Dna,
            &SeqExtractionParameters::None,
            output_dir,
            &output_fmt,
        );
        assert!(extract.match_id(id, re));
    }

    #[test]
    fn test_get_matrix_re() {
        let re = SeqExtractionParameters::Regex(String::from("(?i)(celebensis)"));
        let file = Path::new("../../tests/files/complete.nex");
        let output_dir = Path::new("../../tests/files");
        let output_fmt = OutputFmt::Fasta;
        let extract = SequenceExtraction::new(
            &InputFmt::Nexus,
            &DataType::Dna,
            &re,
            output_dir,
            &output_fmt,
        );
        let (seq, _) = SeqParser::new(file, extract.datatype).parse(extract.input_fmt);
        let matrix = extract.get_matrix(seq);
        assert_eq!(2, matrix.len());
    }

    #[test]
    fn test_get_matrix_id() {
        let re = SeqExtractionParameters::Id(vec![String::from("Taeromys_calitrichus_NMVZ27408")]);
        let file = Path::new("../../tests/files/complete.nex");
        let output_dir = Path::new("../../tests/files");
        let output_fmt = OutputFmt::Fasta;
        let extract = SequenceExtraction::new(
            &InputFmt::Nexus,
            &DataType::Dna,
            &re,
            output_dir,
            &output_fmt,
        );
        let (seq, _) = SeqParser::new(file, extract.datatype).parse(extract.input_fmt);
        let matrix = extract.get_matrix(seq);
        assert_eq!(1, matrix.len());
    }
}
