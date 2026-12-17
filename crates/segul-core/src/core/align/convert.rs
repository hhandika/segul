//! Convert sequence format from one to another.
use std::path::{Path, PathBuf};

use colored::Colorize;
use rayon::prelude::*;

use crate::core::OutputPrint;
use crate::helper::sequence::SeqParser;
use crate::helper::types::{DataType, Header, InputFmt, OutputFmt, SeqMatrix};
use crate::helper::{files, utils};
use crate::report::spec::{AlignConvertParams, TaskKind, canonical};
use crate::report::stats::TaskCounts;
use crate::report::{DirSnapshot, ReportContext, RunReportBuilder, WrittenReport, report_path};
use crate::writer::sequences::SeqWriter;

impl OutputPrint for AlignmentConversion<'_> {}

/// Convert sequence format
pub struct AlignmentConversion<'a> {
    input_fmt: &'a InputFmt,
    output_fmt: &'a OutputFmt,
    datatype: &'a DataType,
    sort: bool,
    report_context: ReportContext,
}

impl<'a> AlignmentConversion<'a> {
    pub fn new(
        input_fmt: &'a InputFmt,
        output_fmt: &'a OutputFmt,
        datatype: &'a DataType,
        sort: bool,
    ) -> Self {
        Self {
            input_fmt,
            output_fmt,
            datatype,
            sort,
            report_context: ReportContext::default(),
        }
    }

    /// Attach frontend provenance and SHA-256 checksum settings for `report.json`.
    pub fn with_report_context(mut self, context: ReportContext) -> Self {
        self.report_context = context;
        self
    }

    pub fn convert(&self, files: &[PathBuf], output: &Path) {
        self.convert_with_report(files, output)
            .expect("Failed converting alignments");
    }

    /// Convert alignments and write a unified `report.json`.
    pub fn convert_with_report(
        &self,
        files: &[PathBuf],
        output: &Path,
    ) -> anyhow::Result<WrittenReport> {
        let mut sorted = files.to_vec();
        alphanumeric_sort::sort_path_slice(&mut sorted);
        let params = AlignConvertParams {
            input_format: canonical::input_fmt(self.input_fmt).to_string(),
            datatype: canonical::datatype(self.datatype).to_string(),
            output_format: canonical::output_fmt(self.output_fmt).to_string(),
            sort: self.sort,
        };
        let snapshot = DirSnapshot::capture(output);
        let builder = RunReportBuilder::new(TaskKind::AlignConvert, &self.report_context)
            .primary_inputs(&sorted)
            .parameters(&params)?;
        let spin = utils::set_spinner();
        spin.set_message("Converting sequence format...");
        sorted.par_iter().try_for_each(|file| {
            let output_fname = files::create_output_fname(output, file, self.output_fmt);
            self.convert_any(file, &output_fname)
        })?;
        spin.finish_with_message("Finished converting sequence format!\n");
        self.print_output_info(output);
        let written = snapshot.written_files(output);
        let counts = TaskCounts {
            files_read: sorted.len(),
            files_written: written.len(),
            items_processed: Some(written.len()),
            items_skipped: None,
        };
        let report_file = report_path(output, None);
        builder
            .outputs(output, written.into_iter().map(|p| ("alignment", p)))
            .statistics(&counts)?
            .write_report(&report_file)
    }

    fn convert_any(&self, input: &Path, output: &Path) -> anyhow::Result<()> {
        if self.sort {
            self.convert_sorted(input, output)
        } else {
            self.convert_unsorted(input, output)
        }
    }

    fn convert_unsorted(&self, input: &Path, output: &Path) -> anyhow::Result<()> {
        let (matrix, header) = self.get_sequence(input);
        self.write_results(&matrix, header, output)
    }

    fn convert_sorted(&self, input: &Path, output: &Path) -> anyhow::Result<()> {
        let (mut matrix, header) = self.get_sequence(input);
        matrix.sort_keys();
        self.write_results(&matrix, header, output)
    }

    fn get_sequence(&self, input: &Path) -> (SeqMatrix, Header) {
        let seq = SeqParser::new(input, self.datatype);
        seq.parse(self.input_fmt)
    }

    fn write_results(
        &self,
        matrix: &SeqMatrix,
        header: Header,
        output: &Path,
    ) -> anyhow::Result<()> {
        SeqWriter::new(output, matrix, &header).write_sequence(self.output_fmt)
    }

    fn print_output_info(&self, output: &Path) {
        log::info!("{}", "Output".yellow());
        log::info!("{:18}: {}", "Output dir", output.display());
        self.print_output_fmt(self.output_fmt);
    }
}

#[cfg(test)]
mod test {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn test_convert_rerun_returns_error() {
        let output = TempDir::with_prefix("test").expect("Failed to create temp dir");
        let files: Vec<PathBuf> = ["gene_1.nex", "gene_2.nex"]
            .iter()
            .map(|f| PathBuf::from("../../tests/files/alignments").join(f))
            .collect();
        let convert =
            AlignmentConversion::new(&InputFmt::Nexus, &OutputFmt::Fasta, &DataType::Dna, false);
        convert.convert_with_report(&files, output.path()).unwrap();
        let error = convert
            .convert_with_report(&files, output.path())
            .expect_err("Rerun into the same folder should fail");
        assert!(error.to_string().contains("already exists"), "{error}");
    }
}
