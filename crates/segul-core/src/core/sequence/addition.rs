//! Add sequence to a file.
//!
//! Support adding many sequences at once.
//! The destination file and the sequences can
//! be in different formats, but the file name,
//! excluding the extension, (file stem) must be the same.
//! Input sequences can also be an alignment files.
//! However, SEGUL will output unaligned sequences
//! by excluding the gaps and missing data
//! from the the resulting file.
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::Mutex,
};

use colored::Colorize;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::{
    core::OutputPrint,
    helper::{
        files,
        sequence::SeqParser,
        types::{DataType, Header, InputFmt, OutputFmt, SeqMatrix},
        utils,
    },
    report::{
        DirSnapshot, ReportContext, RunReportBuilder, WrittenReport, report_path,
        spec::{SequenceAddParams, TaskKind, canonical},
        stats::TaskCounts,
    },
    writer::sequences::SeqWriter,
};

pub struct SequenceAddition<'a> {
    /// Input sequence files to be added.
    input_files: &'a [PathBuf],
    /// Input sequence file format.
    input_fmt: &'a InputFmt,
    /// Data type of the sequences.
    datatype: &'a DataType,
    /// Destination file to add the sequences.
    output: &'a Path,
    /// Output file format.
    output_fmt: &'a OutputFmt,
    /// Include or not include skipped files.
    /// If true, skipped files will be written to the output.
    /// in the same format as the output.
    added_only: bool,
    report_context: ReportContext,
}

impl Default for SequenceAddition<'_> {
    fn default() -> Self {
        Self {
            input_files: &[],
            input_fmt: &InputFmt::Auto,
            datatype: &DataType::Dna,
            output: Path::new("output"),
            output_fmt: &OutputFmt::Fasta,
            added_only: false,
            report_context: ReportContext::default(),
        }
    }
}

impl OutputPrint for SequenceAddition<'_> {}

impl<'a> SequenceAddition<'a> {
    pub fn new(
        input_files: &'a [PathBuf],
        input_fmt: &'a InputFmt,
        datatype: &'a DataType,
        output: &'a Path,
        output_fmt: &'a OutputFmt,
        added_only: bool,
    ) -> Self {
        Self {
            input_files,
            input_fmt,
            datatype,
            output,
            output_fmt,
            added_only,
            report_context: ReportContext::default(),
        }
    }

    /// Attach frontend provenance and SHA-256 checksum settings for `report.json`.
    pub fn with_report_context(mut self, context: ReportContext) -> Self {
        self.report_context = context;
        self
    }

    /// Add sequences to destination files or a single destination file and write
    /// a unified `report.json`.
    pub fn add_with_report(
        &self,
        dest_files: &[PathBuf],
        dest_fmt: &InputFmt,
        single_file: bool,
        include_filename: bool,
    ) -> anyhow::Result<WrittenReport> {
        let mut sorted = self.input_files.to_vec();
        alphanumeric_sort::sort_path_slice(&mut sorted);
        let mut sorted_dest = dest_files.to_vec();
        alphanumeric_sort::sort_path_slice(&mut sorted_dest);
        let params = SequenceAddParams {
            input_format: canonical::input_fmt(self.input_fmt).to_string(),
            dest_format: canonical::input_fmt(dest_fmt).to_string(),
            datatype: canonical::datatype(self.datatype).to_string(),
            output_format: canonical::output_fmt(self.output_fmt).to_string(),
            added_only: self.added_only,
            single_file,
            include_filename,
        };
        let snapshot = DirSnapshot::capture(self.output);
        let builder = RunReportBuilder::new(TaskKind::SequenceAdd, &self.report_context)
            .primary_inputs(&sorted)
            .auxiliary_inputs(sorted_dest.iter().cloned().map(|p| ("destination", p)))
            .parameters(&params)?;
        if single_file {
            let dest = sorted_dest
                .first()
                .ok_or_else(|| anyhow::anyhow!("No destination file provided"))?;
            self.try_add_single(dest, include_filename)?;
        } else {
            self.try_add(&sorted_dest, dest_fmt)?;
        }
        let written = snapshot.written_files(self.output);
        let counts = TaskCounts {
            files_read: sorted.len() + sorted_dest.len(),
            files_written: written.len(),
            items_processed: Some(written.len()),
            items_skipped: None,
        };
        let report_file = report_path(self.output, None);
        builder
            .outputs(self.output, written.into_iter().map(|p| ("sequences", p)))
            .statistics(&counts)?
            .write_report(&report_file)
    }

    pub fn add(&self, dest_file: &[PathBuf], dest_fmt: &InputFmt) {
        self.try_add(dest_file, dest_fmt)
            .expect("Failed adding sequences");
    }

    pub fn add_single(&self, dest_file: &Path, include_filename: bool) {
        self.try_add_single(dest_file, include_filename)
            .expect("Failed adding sequences");
    }

    fn try_add(&self, dest_file: &[PathBuf], dest_fmt: &InputFmt) -> anyhow::Result<()> {
        let spinner = utils::set_spinner();
        spinner.set_message("Adding sequences...");
        let counter = self.add_sequences(dest_file, dest_fmt)?;
        spinner.finish_with_message("Finished adding sequences.\n");
        let mut total_written = 0;
        if !self.added_only {
            let skipped_files = self.get_skipped_files(&counter, dest_file);
            total_written = self.write_skip_files(&skipped_files)?;
        }
        self.print_multi_sequence_info(&counter, total_written);
        Ok(())
    }

    fn try_add_single(&self, dest_file: &Path, include_filename: bool) -> anyhow::Result<()> {
        let spinner = utils::set_spinner();
        spinner.set_message("Adding sequences...");
        let to_matrix = Mutex::new(SeqMatrix::new());
        let counter = Mutex::new(SingleSequenceCounter::new());
        self.input_files.par_iter().for_each(|input| {
            let input_matrix = self.get_matrix(input, self.input_fmt);
            input_matrix.iter().for_each(|(name, sequence)| {
                let sequence_name = if include_filename {
                    let input_stem = self.get_file_stem(input);
                    format!("{}_{}", name, input_stem)
                } else {
                    name.to_string()
                };
                let mut to_matrix = to_matrix.lock().expect("Failed to lock to_matrix.");
                if to_matrix.contains_key(&sequence_name) {
                    counter.lock().expect("Failed to lock counter.").skip();
                } else {
                    to_matrix.insert(sequence_name, sequence);
                    counter
                        .lock()
                        .expect("Failed to lock counter.")
                        .add(sequence);
                }
            });
        });
        spinner.finish_with_message("Finished adding sequences.\n");
        let mut to_matrix = to_matrix.into_inner().expect("Failed to get to_matrix.");
        self.clean_missing_data(&mut to_matrix);
        if to_matrix.is_empty() {
            log::warn!("No sequences to add. Exiting...");
            return Ok(());
        }
        self.write_output(&to_matrix, dest_file)?;
        self.print_single_sequence_info(&counter.into_inner().expect("Failed to get counter."));
        Ok(())
    }

    fn add_sequences(
        &self,
        dest_file: &[PathBuf],
        dest_fmt: &InputFmt,
    ) -> anyhow::Result<SequenceCounter> {
        let dest_collection = self.create_dest_library(dest_file);
        let counter = Mutex::new(SequenceCounter::new(
            self.input_files.len(),
            dest_file.len(),
        ));
        self.input_files.par_iter().try_for_each(|input| {
            let input_stem = self.get_file_stem(input);
            match dest_collection.get(&input_stem) {
                Some(dest_file) => {
                    let input_matrix = self.get_matrix(input, self.input_fmt);
                    let dest_matrix =
                        self.create_final_matrix(input_matrix, dest_file, dest_fmt, &counter);
                    match dest_matrix {
                        Some(matrix) => {
                            self.write_output(&matrix, dest_file)?;
                            counter
                                .lock()
                                .expect("Failed to lock counter.")
                                .add_file(&input_stem);
                        }
                        None => {
                            counter
                                .lock()
                                .expect("Failed to lock counter.")
                                .skip_file(&input_stem);
                        }
                    }
                }
                None => {
                    log::warn!("No destination file found for {}. Skipping...", input_stem);
                    counter
                        .lock()
                        .expect("Failed to lock counter.")
                        .skip_file(&input_stem);
                }
            };
            anyhow::Ok(())
        })?;
        let mut counter = counter.into_inner().expect("Failed to get counter.");
        counter.calculate_mean();
        Ok(counter)
    }

    fn get_skipped_files(&self, counter: &SequenceCounter, dest_files: &[PathBuf]) -> Vec<PathBuf> {
        dest_files
            .iter()
            .filter(|file| !counter.added_files.contains(&self.get_file_stem(file)))
            .cloned()
            .collect()
    }

    fn write_skip_files(&self, skipped_files: &[PathBuf]) -> anyhow::Result<usize> {
        skipped_files.par_iter().try_for_each(|file| {
            let final_matrix = self.get_matrix(file, self.input_fmt);
            self.write_output(&final_matrix, file)
        })?;
        Ok(skipped_files.len())
    }

    fn create_final_matrix(
        &self,
        input_matrix: SeqMatrix,
        dest_file: &Path,
        dest_fmt: &InputFmt,
        counter: &Mutex<SequenceCounter>,
    ) -> Option<SeqMatrix> {
        let mut dest_matrix = self.get_matrix(dest_file, dest_fmt);
        let mut added_count = 0;
        input_matrix.iter().for_each(|(name, sequence)| {
            if dest_matrix.contains_key(name) {
                counter
                    .lock()
                    .expect("Failed to lock counter.")
                    .skip_sequence(sequence);
            } else {
                dest_matrix.insert(name.to_string(), sequence);
                counter
                    .lock()
                    .expect("Failed to lock counter.")
                    .add_sequence(sequence);
                added_count += 1;
            }
        });
        if added_count > 0 {
            self.clean_missing_data(&mut dest_matrix);
            Some(dest_matrix)
        } else {
            None
        }
    }

    fn create_dest_library(&self, dest_file: &[PathBuf]) -> HashMap<String, PathBuf> {
        let dest_collection: Mutex<HashMap<String, PathBuf>> = Mutex::new(HashMap::new());
        dest_file.par_iter().for_each(|file| {
            let file_stem = self.get_file_stem(file);
            let mut dest_collection = dest_collection
                .lock()
                .expect("Failed to lock dest_collection.");
            dest_collection.insert(file_stem, file.clone());
        });
        dest_collection
            .into_inner()
            .expect("Failed to get dest_collection.")
    }

    fn get_file_stem(&self, file: &Path) -> String {
        file.file_stem()
            .expect("Failed to get file stem.")
            .to_string_lossy()
            .to_string()
    }

    fn get_matrix(&self, input: &Path, input_fmt: &InputFmt) -> SeqMatrix {
        let (seq, _) = SeqParser::new(input, self.datatype).parse(input_fmt);
        seq
    }

    fn clean_missing_data(&self, matrix: &mut SeqMatrix) {
        matrix.remove_bytes(|b| b == b'?' || b == b'-');
    }

    fn write_output(&self, final_matrix: &SeqMatrix, file: &Path) -> anyhow::Result<()> {
        let output_path = files::create_output_fname(self.output, file, self.output_fmt);
        let mut header: Header = Header::new();
        header.from_seq_matrix(final_matrix, false);
        SeqWriter::new(&output_path, final_matrix, &header).write_sequence(self.output_fmt)
    }

    fn print_multi_sequence_info(&self, counter: &SequenceCounter, total_written: usize) {
        self.print_output();
        log::info!("\n{}", "File Summary".yellow());
        log::info!("{:18}: {}", "Total input files", counter.total_input_files);
        log::info!(
            "{:18}: {}",
            "Total dest files",
            counter.total_destination_files
        );
        log::info!("{:18}: {}", "Files skipped", counter.skipped_file_counts);
        log::info!("{:18}: {}", "Files added", counter.total_file_added);
        log::info!(
            "{:18}: {}\n",
            "Files written",
            counter.total_file_added + total_written
        );
        log::info!("{}", "Sequences Summary".yellow());
        log::info!(
            "{:18}: {}",
            "Total sequences",
            counter.total_sequence_counts
        );
        log::info!("{:18}: {}", "Sequence skipped", counter.skipped_sequences);
        log::info!("{:18}: {}", "Sequence added", counter.total_sequence_added);
        log::info!("{:18}: {:.2}", "Mean length", counter.mean_length);
        if counter.total_sequence_added > 0 {
            log::info!("{:18}: {:.2}", "Mean added", counter.mean_added_sequences);
            log::info!(
                "{:18}: {:.2}",
                "Mean added length",
                counter.mean_added_length
            );
        }
    }

    fn print_single_sequence_info(&self, counter: &SingleSequenceCounter) {
        self.print_output();
        log::info!("\n{}", "File Summary".yellow());
        log::info!("{:18}: {}", "Total input files", self.input_files.len());
        log::info!(
            "{:18}: {}",
            "Files skipped",
            counter.skipped_sequence_counts
        );
        log::info!("{:18}: {}", "Files added", counter.sequence_counts);
        log::info!("{:18}: {:.2}", "Mean length", counter.mean_length_added);
    }

    fn print_output(&self) {
        log::info!("{}", "Output".yellow());
        log::info!("{:18}: {}", "Directory", self.output.display());
        self.print_output_fmt(self.output_fmt);
    }
}

struct SingleSequenceCounter {
    /// Total sequence added
    sequence_counts: usize,
    /// Skipped sequence counts
    skipped_sequence_counts: usize,
    /// Mean length of the sequence
    mean_length_added: f64,
    /// Total length of the sequence
    total_length_added: usize,
}

impl SingleSequenceCounter {
    fn new() -> Self {
        Self {
            sequence_counts: 0,
            skipped_sequence_counts: 0,
            mean_length_added: 0.0,
            total_length_added: 0,
        }
    }

    fn add(&mut self, sequence: &[u8]) {
        self.sequence_counts += 1;
        self.total_length_added += sequence.len();
        self.calculate_mean();
    }

    fn skip(&mut self) {
        self.skipped_sequence_counts += 1;
    }

    fn calculate_mean(&mut self) {
        if self.sequence_counts > 0 {
            self.mean_length_added = self.total_length_added as f64 / self.sequence_counts as f64;
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct SequenceCounter {
    total_input_files: usize,
    total_destination_files: usize,
    total_file_added: usize,
    /// Store file stem
    added_files: HashSet<String>,
    /// Store file stem
    skipped_files: Vec<String>,
    skipped_file_counts: usize,
    skipped_sequences: usize,
    total_sequence_counts: usize,
    total_sequence_added: usize,
    mean_added_sequences: f64,
    mean_length: f64,
    total_length: usize,
    total_added_length: usize,
    mean_added_length: f64,
}

impl SequenceCounter {
    fn new(total_input_files: usize, total_destination_files: usize) -> Self {
        Self {
            total_input_files,
            total_destination_files,
            total_file_added: 0,
            added_files: HashSet::new(),
            skipped_files: Vec::new(),
            skipped_file_counts: 0,
            total_sequence_added: 0,
            skipped_sequences: 0,
            total_sequence_counts: 0,
            mean_added_sequences: 0.0,
            mean_length: 0.0,
            total_length: 0,
            total_added_length: 0,
            mean_added_length: 0.0,
        }
    }

    fn calculate_mean(&mut self) {
        if self.total_file_added > 0 {
            self.mean_added_sequences =
                self.total_sequence_added as f64 / self.total_sequence_counts as f64;
            self.mean_added_length =
                self.total_added_length as f64 / self.total_sequence_added as f64;
        }
        self.mean_length = self.total_length as f64 / self.total_sequence_counts as f64;
    }

    fn add_sequence(&mut self, sequence: &[u8]) {
        self.total_sequence_counts += 1;
        self.total_sequence_added += 1;
        self.total_length += sequence.len();
        self.total_added_length += sequence.len();
    }

    fn skip_sequence(&mut self, sequence: &[u8]) {
        self.total_sequence_counts += 1;
        self.skipped_sequences += 1;
        self.total_length += sequence.len();
    }

    fn skip_file(&mut self, file_stem: &str) {
        self.skipped_file_counts += 1;
        self.skipped_files.push(file_stem.to_string());
    }

    fn add_file(&mut self, file_stem: &str) {
        self.total_file_added += 1;
        self.added_files.insert(file_stem.to_string());
    }
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;

    #[test]
    fn test_stat_counter() {
        let mut counter = SequenceCounter::new(2, 2);
        counter.add_sequence(b"ATCG");
        counter.add_sequence(b"ATCG");
        counter.skip_sequence(b"ATCG");
        counter.skip_sequence(b"ATCG");
        counter.add_file("file");
        counter.calculate_mean();
        assert_eq!(counter.total_input_files, 2);
        assert_eq!(counter.total_sequence_counts, 4);
        assert_eq!(counter.total_sequence_added, 2);
        assert_eq!(counter.skipped_sequences, 2);
        assert_eq!(counter.total_file_added, 1);
        assert_eq!(counter.skipped_file_counts, 0);
        assert_eq!(counter.mean_added_sequences, 0.5);
        assert_eq!(counter.mean_length, 4.0);
        assert_eq!(counter.total_length, 16);
        assert_eq!(counter.total_added_length, 8);
        assert_eq!(counter.mean_added_length, 4.0);
    }

    #[test]
    fn test_sequence_addition() {
        let input_files = vec![
            PathBuf::from("../../tests/files/gappy/gene_1.nex"),
            PathBuf::from("../../tests/files/gappy/gene_2.nex"),
        ];
        let dest_files = vec![
            PathBuf::from("../../tests/files/alignments/gene_1.nex"),
            PathBuf::from("../../tests/files/alignments/gene_2.nex"),
        ];
        let output = TempDir::with_prefix("temp").unwrap();
        let addition = SequenceAddition::new(
            &input_files,
            &InputFmt::Auto,
            &DataType::Dna,
            output.path(),
            &OutputFmt::Fasta,
            false,
        );
        let counter = addition
            .add_sequences(&dest_files, &InputFmt::Auto)
            .unwrap();
        assert_eq!(counter.total_input_files, 2);
        assert_eq!(counter.total_sequence_added, 2);
        assert_eq!(counter.skipped_sequences, 3);
        let output_files = output.path().read_dir().unwrap();
        assert_eq!(output_files.count(), 2);
        output.close().unwrap();
    }

    #[test]
    fn test_finding_skipped_files() {
        let mut counter = SequenceCounter::new(2, 3);
        counter.add_file("gene_1");
        let dest_files = vec![
            PathBuf::from("../../tests/files/alignments/gene_1.nex"),
            PathBuf::from("../../tests/files/alignments/gene_2.nex"),
            PathBuf::from("../../tests/files/alignments/gene_3.nex"),
        ];
        let addition = SequenceAddition::default();
        let skipped_files = addition.get_skipped_files(&counter, &dest_files);
        assert_eq!(skipped_files.len(), 2);
    }

    #[test]
    fn test_adding_single_file() {
        let input_files = vec![
            PathBuf::from("../../tests/files/gappy/gene_1.nex"),
            PathBuf::from("../../tests/files/gappy/gene_2.nex"),
        ];
        let output = TempDir::with_prefix("temp").unwrap();
        let addition = SequenceAddition::new(
            &input_files,
            &InputFmt::Auto,
            &DataType::Dna,
            output.path(),
            &OutputFmt::Fasta,
            false,
        );
        let dest_file = PathBuf::from("uce");
        addition.add_single(&dest_file, true);
        let output_files = output.path().read_dir().unwrap();
        assert_eq!(output_files.count(), 1);
        assert!(
            output.path().join("uce.fas").exists(),
            "Output file does not exist"
        );
        output.close().unwrap();
    }
}
