//! Convert partitioned sequence file to another format.
use std::path::Path;

use anyhow::Result;
use colored::Colorize;

use crate::core::PartitionPrint;
use crate::helper::types::{DataType, PartitionFmt};
use crate::helper::utils;
use crate::parser::partition::PartitionParser;
use crate::report::spec::PartitionConvertParams;
use crate::report::spec::canonical;
use crate::report::stats::TaskCounts;
use crate::report::{ReportContext, RunReportBuilder, TaskKind, WrittenReport, report_path};
use crate::writer::partition::PartWriter;

impl PartitionPrint for PartitionConverter<'_> {}

/// Convert partitioned sequence file to another format.
///
/// It accepts input in in-file NEXUS, NEXUS, and RaXML format.
pub struct PartitionConverter<'a> {
    /// Input path in in-file NEXUS, NEXUS, or RaXML format.
    input: &'a Path,
    input_partition_fmt: &'a PartitionFmt,
    output: &'a Path,
    output_partition_fmt: &'a PartitionFmt,
    report_ctx: ReportContext,
}

impl<'a> PartitionConverter<'a> {
    /// Create a new PartConverter instance.
    pub fn new(
        input: &'a Path,
        input_partition_fmt: &'a PartitionFmt,
        output: &'a Path,
        output_partition_fmt: &'a PartitionFmt,
    ) -> Self {
        Self {
            input,
            input_partition_fmt,
            output,
            output_partition_fmt,
            report_ctx: ReportContext::default(),
        }
    }

    /// Attach report provenance context for `report.json` generation.
    pub fn with_report_context(mut self, ctx: ReportContext) -> Self {
        self.report_ctx = ctx;
        self
    }

    /// Convert partitioned sequence file to another format, panicking on failure.
    ///
    /// # Example
    /// ```
    /// use std::path::Path;
    /// use segul_core::core::align::partition::PartitionConverter;
    /// use segul_core::helper::partition::construct_partition_path;
    /// use segul_core::helper::types::{DataType, PartitionFmt};
    /// use tempfile::TempDir;
    ///
    /// let input = Path::new("../../tests/files/partition/partition.nex");
    /// let output_dir = TempDir::with_prefix("temp").unwrap();
    /// let output_file = output_dir.path().join("partition");
    /// let final_output = construct_partition_path(&output_file, &PartitionFmt::Raxml);
    /// let handle = PartitionConverter::new(
    ///    input,
    ///    &PartitionFmt::Charset,
    ///    &final_output,
    ///    &PartitionFmt::Raxml,
    /// );
    /// handle.convert(&DataType::Dna, false);
    /// ```
    pub fn convert(&self, datatype: &DataType, is_uncheck: bool) {
        self.try_convert(datatype, is_uncheck)
            .unwrap_or_else(|err| panic!("{err}"));
    }

    /// Convert partitioned sequence file to another format, returning an error on failure.
    pub fn try_convert(&self, datatype: &DataType, is_uncheck: bool) -> Result<()> {
        let partitions =
            PartitionParser::new(self.input, self.input_partition_fmt, is_uncheck).try_parse()?;
        self.print_partition_info(self.input, &partitions.len());
        let spin = utils::set_spinner();
        spin.set_message("Converting partitions...");
        let writer = PartWriter::new(
            self.output,
            &partitions,
            self.output_partition_fmt,
            datatype,
        );
        writer.try_write_partition()?;
        spin.finish_with_message("Finished converting partitions!\n");
        self.print_output_info();
        Ok(())
    }

    /// Convert a partition file and write a `report.json` alongside the output.
    pub fn try_convert_with_report(
        &self,
        datatype: &DataType,
        is_uncheck: bool,
    ) -> Result<WrittenReport> {
        let output_dir = self
            .output
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let params = PartitionConvertParams {
            datatype: canonical::datatype(datatype).to_string(),
            input_partition_format: canonical::partition_fmt(self.input_partition_fmt).to_string(),
            output_partition_format: canonical::partition_fmt(self.output_partition_fmt)
                .to_string(),
            skip_checking: is_uncheck,
        };
        let builder = RunReportBuilder::new(TaskKind::PartitionConvert, &self.report_ctx)
            .primary_inputs(&[self.input.to_path_buf()])
            .parameters(&params)?;
        self.try_convert(datatype, is_uncheck)?;
        let counts = TaskCounts {
            files_read: 1,
            files_written: 1,
            items_processed: Some(1),
            items_skipped: None,
        };
        builder
            .outputs(output_dir, [("partition", self.output.to_path_buf())])
            .statistics(&counts)?
            .write_report(&report_path(output_dir, None))
    }

    fn print_output_info(&self) {
        log::info!("{}", "Output".yellow());
        log::info!("{:18}: {}", "Output path", self.output.display());
    }
}

#[cfg(test)]
mod test {
    use std::fmt::Write;
    use std::fs;

    use tempfile::TempDir;

    use super::*;

    #[test]
    fn test_report_times_the_conversion() {
        let dir = TempDir::new().unwrap();
        let input = dir.path().join("input.txt");
        let mut text = String::new();
        for i in 0..20_000 {
            writeln!(text, "DNA, locus_{i} = {}-{}", i * 10 + 1, (i + 1) * 10).unwrap();
        }
        fs::write(&input, text).unwrap();
        let output = dir.path().join("output.nex");
        let written =
            PartitionConverter::new(&input, &PartitionFmt::Raxml, &output, &PartitionFmt::Nexus)
                .try_convert_with_report(&DataType::Dna, false)
                .unwrap();
        assert!(output.is_file());
        assert!(written.report.run.elapsed_ms > 0);
    }
}
