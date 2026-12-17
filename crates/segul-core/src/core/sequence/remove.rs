use std::collections::HashSet;
use std::path::{Path, PathBuf};

use colored::Colorize;
use rayon::prelude::*;
use regex::Regex;

use crate::core::OutputPrint;
use crate::helper::files;
use crate::helper::finder::IDs;
use crate::helper::sequence::{SeqCheck, SeqParser};
use crate::helper::types::{DataType, Header, InputFmt, OutputFmt, SeqMatrix};
use crate::helper::utils;
use crate::report::spec::{SequenceRemoveParams, TaskKind, canonical};
use crate::report::stats::TaskCounts;
use crate::report::{DirSnapshot, ReportContext, RunReportBuilder, WrittenReport, report_path};
use crate::writer::sequences::SeqWriter;

impl OutputPrint for SequenceRemoval<'_> {}

pub enum SeqRemovalParameters {
    Id(Vec<String>),
    Regex(String),
}

pub struct SequenceRemoval<'a> {
    input_fmt: &'a InputFmt,
    datatype: &'a DataType,
    output_dir: &'a Path,
    output_fmt: &'a OutputFmt,
    opts: &'a SeqRemovalParameters,
    report_context: ReportContext,
}

impl<'a> SequenceRemoval<'a> {
    pub fn new(
        input_fmt: &'a InputFmt,
        datatype: &'a DataType,
        output_dir: &'a Path,
        output_fmt: &'a OutputFmt,
        opts: &'a SeqRemovalParameters,
    ) -> Self {
        Self {
            input_fmt,
            datatype,
            output_dir,
            output_fmt,
            opts,
            report_context: ReportContext::default(),
        }
    }

    /// Attach frontend provenance and SHA-256 checksum settings for `report.json`.
    pub fn with_report_context(mut self, context: ReportContext) -> Self {
        self.report_context = context;
        self
    }

    /// Remove sequences and write a unified `report.json`.
    pub fn remove_with_report(&self, files: &[PathBuf]) -> anyhow::Result<WrittenReport> {
        let mut sorted = files.to_vec();
        alphanumeric_sort::sort_path_slice(&mut sorted);
        let (mode, ids, regex) = match self.opts {
            SeqRemovalParameters::Id(ids) => ("id".to_string(), Some(ids.clone()), None),
            SeqRemovalParameters::Regex(re) => ("regex".to_string(), None, Some(re.clone())),
        };
        let params = SequenceRemoveParams {
            input_format: canonical::input_fmt(self.input_fmt).to_string(),
            datatype: canonical::datatype(self.datatype).to_string(),
            output_format: canonical::output_fmt(self.output_fmt).to_string(),
            mode,
            ids,
            regex,
        };
        let snapshot = DirSnapshot::capture(self.output_dir);
        let builder = RunReportBuilder::new(TaskKind::SequenceRemove, &self.report_context)
            .primary_inputs(&sorted)
            .parameters(&params)?;
        self.try_remove(&sorted)?;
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

    pub fn remove(&self, files: &[PathBuf]) {
        self.try_remove(files).expect("Failed removing sequences");
    }

    fn try_remove(&self, files: &[PathBuf]) -> anyhow::Result<()> {
        let spin = utils::set_spinner();
        spin.set_message("Removing sequences...");
        match self.opts {
            SeqRemovalParameters::Id(ids) => self.par_remove(files, ids)?,
            SeqRemovalParameters::Regex(re) => {
                let ids = self.find_matching_ids(files, re);
                self.par_remove(files, &ids)?;
            }
        }
        spin.finish_with_message("Finished removing sequences!\n");
        self.print_output_info();
        Ok(())
    }

    fn find_matching_ids(&self, files: &[PathBuf], re: &str) -> Vec<String> {
        let ids = IDs::new(files, self.input_fmt, self.datatype).id_unique();
        let re = Regex::new(re).expect("Failed parsing regex");
        let mut matching_ids = Vec::with_capacity(ids.len());
        ids.iter().for_each(|id| {
            if re.is_match(id) {
                matching_ids.push(id.to_string());
            }
        });
        matching_ids.shrink_to_fit();
        matching_ids
    }

    fn par_remove(&self, files: &[PathBuf], ids: &[String]) -> anyhow::Result<()> {
        files.par_iter().try_for_each(|file| {
            let (matrix, header) = self.remove_sequence(file, ids);
            if matrix.is_empty() {
                return Ok(());
            }
            self.write_output(&matrix, &header, file)
        })
    }

    fn write_output(&self, matrix: &SeqMatrix, header: &Header, file: &Path) -> anyhow::Result<()> {
        let output_path = files::create_output_fname(self.output_dir, file, self.output_fmt);
        SeqWriter::new(&output_path, matrix, header).write_sequence(self.output_fmt)
    }

    fn remove_sequence(&self, fpath: &Path, ids: &[String]) -> (SeqMatrix, Header) {
        let (mut matrix, header) = SeqParser::new(fpath, self.datatype).parse(self.input_fmt);
        let id_set: HashSet<&str> = ids.iter().map(String::as_str).collect();
        matrix.retain(|id, _| !id_set.contains(id));

        let fnl_header = if !matrix.is_empty() && header.ntax != matrix.len() {
            self.get_header(&matrix)
        } else {
            header
        };
        (matrix, fnl_header)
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

    fn print_output_info(&self) {
        log::info!("{}", "Output".yellow());
        log::info!("{:18}: {}", "Output dir", self.output_dir.display());
        self.print_output_fmt(self.output_fmt);
    }
}

#[cfg(test)]
mod test {
    use super::*;

    macro_rules! input {
        ($remove: ident) => {
            let input_fmt = InputFmt::Fasta;
            let datatype = DataType::Dna;

            let opts = SeqRemovalParameters::Regex(String::from("^abc"));
            let output_dir = Path::new(".");
            let output_fmt = OutputFmt::Fasta;
            let $remove =
                SequenceRemoval::new(&input_fmt, &datatype, output_dir, &output_fmt, &opts);
        };
    }

    #[test]
    fn test_remove_seq() {
        let ids = vec![String::from("ABCD")];
        input!(remove);
        let file = Path::new("../../tests/files/simple.fas");
        let (_, header) = remove.remove_sequence(file, &ids);
        assert_eq!(header.ntax, 1);
    }

    #[test]
    fn test_remove_regex() {
        let re = String::from("(?i)^abc");
        input!(remove);
        let file = PathBuf::from("../../tests/files/simple.fas");
        let files = [file.clone()];
        let ids = remove.find_matching_ids(&files, &re);
        let (_, header) = remove.remove_sequence(&file, &ids);
        assert_eq!(header.ntax, 1);
    }
}
