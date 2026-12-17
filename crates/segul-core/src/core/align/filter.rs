//! Filtering alignment based on selected criteria.
//!
//! The alignment filtering work on the alignment level.
//! Currently available options are:
//! 1. Minimum number of taxa. Filter alignment that has an equal or more number of taxa than the specified number.
//! 2. Minimum alignment length. Filter alignment that has an equal or more alignment length than the specified number.
//! 3. Minimum parsimony informative sites. Filter alignment that has an equal or more parsimony informative sites than the specified number.
//! 4. Percentage of parsimony informative sites. Filter alignment that has an equal or more percentage of parsimony informative sites than the specified number.
//! 4. Taxon all. Filter alignment that contains all specified taxa.
//!
use std::fs;
use std::io::Result;
use std::path::{Path, PathBuf};
use std::sync::mpsc::channel;

use colored::Colorize;
use indexmap::IndexSet;
use rayon::prelude::*;

use crate::core::align::concat::AlignmentConcatenation;
use crate::helper::concat::ConcatParams;
use crate::helper::sequence::SeqParser;
use crate::helper::types::{DataType, Header, InputFmt, OutputFmt, PartitionFmt, SeqMatrix};
use crate::helper::{files, utils};
use crate::parser::fasta;
use crate::parser::nexus::Nexus;
use crate::parser::phylip::Phylip;
use crate::report::spec::{AlignFilterCriterion, AlignFilterParams, TaskKind};
use crate::report::stats::FilterStats;
use crate::report::{DirSnapshot, ReportContext, RunReportBuilder, WrittenReport, report_path};
use crate::stats::sequence;
use crate::writer::ensure_new_file;

pub enum FilteringParameters {
    /// Filtered by minimum number of taxa.
    MinTax(usize),
    /// Filtered by minimum alignment length.
    MinLen(usize),
    /// Filtered by maximum alignment length.
    MaxLen(usize),
    /// Filtered by minimum parsimony informative sites.
    MinParsInf(usize),
    /// Filtered by minimum parsimony informative sites.
    MaxParsInf(usize),
    /// Filtered by percentage of parsimony informative sites.
    PercInf(f64),
    /// Filtered by taxa proportion of missing data. The value is in percentage.
    /// Missing data is defined as a gap "-" or missing data "?"
    MissingData(f64),
    /// Filtered by taxa that contains all specified taxa.
    TaxonAll(Vec<String>),
}

pub struct AlignmentFiltering<'a> {
    files: &'a [PathBuf],
    input_fmt: &'a InputFmt,
    datatype: &'a DataType,
    output: &'a Path,
    params: &'a FilteringParameters,
    concat: Option<ConcatParams>,
    report_context: ReportContext,
}

impl<'a> AlignmentFiltering<'a> {
    /// Create a new alignment filtering instance.
    pub fn new(
        files: &'a [PathBuf],
        input_fmt: &'a InputFmt,
        datatype: &'a DataType,
        output: &'a Path,
        params: &'a FilteringParameters,
    ) -> Self {
        Self {
            files,
            input_fmt,
            datatype,
            output,
            params,
            concat: None,
            report_context: ReportContext::default(),
        }
    }

    /// Attach frontend provenance and SHA-256 checksum settings for `report.json`.
    pub fn with_report_context(mut self, context: ReportContext) -> Self {
        self.report_context = context;
        self
    }

    /// Filter the alignment based on the selected criteria.
    pub fn filter(&mut self) {
        let mut ftr_aln: Vec<PathBuf> = if let FilteringParameters::PercInf(perc_inf) = self.params
        {
            self.par_ftr_perc_inf(perc_inf)
        } else {
            self.par_ftr_aln()
        };
        alphanumeric_sort::sort_path_slice(&mut ftr_aln);

        assert!(!ftr_aln.is_empty(), "No alignments left after filtering!");

        match &self.concat {
            Some(concat) => self
                .concat_results(
                    &mut ftr_aln,
                    &concat.part_fmt,
                    &concat.output_fmt,
                    &concat.prefix,
                )
                .expect("Failed concatenating filtered alignments"),
            None => {
                let spin = utils::set_spinner();
                fs::create_dir_all(self.output).expect("CANNOT CREATE A TARGET DIRECTORY");
                spin.set_message("Copying matching alignments...");
                self.par_copy_files(&ftr_aln).expect("Failed copying files");
                spin.finish_with_message("Finished copying files!\n");
                self.print_output(ftr_aln.len());
            }
        }
    }

    /// Filter alignments and write a unified `report.json`.
    pub fn filter_with_report(
        &mut self,
        mut report_params: AlignFilterParams,
        auxiliary: &[(String, PathBuf)],
    ) -> anyhow::Result<WrittenReport> {
        let mut sorted = self.files.to_vec();
        alphanumeric_sort::sort_path_slice(&mut sorted);
        let snapshot = DirSnapshot::capture(self.output);
        let builder = RunReportBuilder::new(TaskKind::AlignFilter, &self.report_context)
            .primary_inputs(&sorted)
            .auxiliary_inputs(auxiliary.iter().map(|(r, p)| (r.as_str(), p.clone())));
        let mut ftr_aln: Vec<PathBuf> = if let FilteringParameters::PercInf(perc_inf) = self.params
        {
            self.par_ftr_perc_inf(perc_inf)
        } else {
            self.par_ftr_aln()
        };
        alphanumeric_sort::sort_path_slice(&mut ftr_aln);
        if ftr_aln.is_empty() {
            anyhow::bail!("No alignments left after filtering!");
        }
        let retained_loci = ftr_aln.len();
        let resolved_min_taxa = match &self.params {
            FilteringParameters::MinTax(n) => Some(*n),
            _ => None,
        };
        if let AlignFilterCriterion::MinTaxPercent {
            resolved_min_taxa: slot,
            ..
        } = &mut report_params.criterion
        {
            *slot = resolved_min_taxa;
        }
        let prefix = report_params.prefix.clone();
        match &self.concat {
            Some(concat) => self.concat_results(
                &mut ftr_aln,
                &concat.part_fmt,
                &concat.output_fmt,
                &concat.prefix,
            )?,
            None => {
                let spin = utils::set_spinner();
                fs::create_dir_all(self.output)?;
                spin.set_message("Copying matching alignments...");
                self.par_copy_files(&ftr_aln)?;
                spin.finish_with_message("Finished copying files!\n");
                self.print_output(retained_loci);
            }
        }
        let written = snapshot.written_files(self.output);
        let output_pairs = written
            .into_iter()
            .map(|p| {
                let role = if p
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .is_some_and(|s| s.ends_with("_partition"))
                {
                    "partition"
                } else {
                    "alignment"
                };
                (role, p)
            })
            .collect::<Vec<_>>();
        let stats = FilterStats {
            input_loci: sorted.len(),
            retained_loci,
            dropped_loci: sorted.len().saturating_sub(retained_loci),
            resolved_min_taxa,
            resolved_min_pinf: None,
        };
        let report_file = report_path(self.output, prefix.as_deref());
        builder
            .parameters(&report_params)?
            .outputs(self.output, output_pairs)
            .statistics(&stats)?
            .write_report(&report_file)
    }

    /// Set the concatenation parameters. The resulting alignment will be concatenated.
    pub fn set_concat(
        &mut self,
        output_fmt: &'a OutputFmt,
        part_fmt: &'a PartitionFmt,
        prefix: &'a Path,
    ) {
        self.concat = Some(ConcatParams::new(output_fmt, part_fmt, prefix));
    }

    fn par_ftr_perc_inf(&self, perc_inf: &f64) -> Vec<PathBuf> {
        let spin = utils::set_spinner();
        spin.set_message("Counting parsimony informative sites...");
        let (send, rx) = channel();
        self.files.par_iter().for_each_with(send, |s, file| {
            s.send({
                let pinf = self.get_pars_inf(file);
                (PathBuf::from(file), pinf)
            })
            .unwrap()
        });
        spin.set_message("Finding maximum parsimony informative sites...");
        let ftr_aln: Vec<(PathBuf, usize)> = rx.iter().collect();
        let max_pinf = ftr_aln
            .iter()
            .map(|(_, pinf)| pinf)
            .max()
            .expect("Pinf contain none values");
        spin.finish_with_message("Finished counting pars. inf. sites!\n");
        let min_pinf = self.count_min_pinf(max_pinf, perc_inf);
        log::info!("{:18}: {}", "Max pinf. sites", max_pinf);
        log::info!("{:18}: {}\n", "Min pinf. sites", min_pinf);
        ftr_aln
            .iter()
            .filter(|(_, pinf)| *pinf >= min_pinf)
            .map(|(aln, _)| PathBuf::from(aln))
            .collect()
    }

    fn par_ftr_aln(&self) -> Vec<PathBuf> {
        let spin = utils::set_spinner();
        spin.set_message("Filtering alignments...");
        let (send, rx) = channel();
        self.files
            .par_iter()
            .for_each_with(send, |s, file| match self.params {
                FilteringParameters::MinTax(min_taxa) => {
                    let header = self.get_header(file);
                    if header.ntax >= *min_taxa {
                        s.send(file.to_path_buf()).expect("FAILED GETTING FILES");
                    }
                }
                FilteringParameters::MinLen(nchar) => {
                    let header = self.get_header(file);
                    if header.nchar >= *nchar {
                        s.send(file.to_path_buf()).expect("FAILED GETTING FILES");
                    }
                }
                FilteringParameters::MaxLen(nchar) => {
                    let header = self.get_header(file);
                    if header.nchar <= *nchar {
                        s.send(file.to_path_buf()).expect("FAILED GETTING FILES");
                    }
                }
                FilteringParameters::MinParsInf(pars_inf) => {
                    let pars = self.get_pars_inf(file);
                    if pars >= *pars_inf {
                        s.send(file.to_path_buf()).expect("FAILED GETTING FILES");
                    }
                }
                FilteringParameters::MaxParsInf(pars_inf) => {
                    let pars = self.get_pars_inf(file);
                    if pars <= *pars_inf {
                        s.send(file.to_path_buf()).expect("FAILED GETTING FILES");
                    }
                }
                FilteringParameters::TaxonAll(taxon_id) => {
                    let ids = self.parse_id(file);
                    if taxon_id.iter().all(|id| ids.contains(id)) {
                        s.send(file.to_path_buf()).expect("FAILED GETTING FILES");
                    }
                }
                FilteringParameters::MissingData(perc) => {
                    let missing_data = self.calculate_prop_missing_data(file);
                    if missing_data <= *perc {
                        s.send(file.to_path_buf()).expect("FAILED GETTING FILES");
                    }
                }
                _ => (),
            });

        let ftr_aln = rx.iter().collect();
        spin.finish_with_message("Finished filtering alignments!\n");
        ftr_aln
    }

    fn par_copy_files(&self, match_path: &[PathBuf]) -> Result<()> {
        match_path
            .par_iter()
            .try_for_each(|path| self.copy_files(path))
    }

    fn count_min_pinf(&self, max_inf: &usize, perc_inf: &f64) -> usize {
        (*max_inf as f64 * perc_inf).floor() as usize
    }

    fn concat_results(
        &self,
        ftr_files: &mut [PathBuf],
        part_fmt: &PartitionFmt,
        output_fmt: &OutputFmt,
        prefix: &Path,
    ) -> anyhow::Result<()> {
        let output_dir = files::create_output_fname(self.output, prefix, output_fmt);
        let mut concat =
            AlignmentConcatenation::new(self.input_fmt, &output_dir, output_fmt, part_fmt, prefix);
        concat.concat_with_report(ftr_files, self.datatype, None)?;
        Ok(())
    }

    fn copy_files(&self, origin: &Path) -> Result<()> {
        let fname = origin.file_name().unwrap();
        let destination = self.output.join(fname);
        ensure_new_file(&destination).map_err(std::io::Error::other)?;
        fs::copy(origin, destination)?;

        Ok(())
    }

    fn print_output(&self, fcounts: usize) {
        log::info!("{}", "Output".yellow());
        log::info!("{:18}: {}", "File counts", utils::fmt_num(&fcounts));
        log::info!("{:18}: {}", "Dir", self.output.display());
    }

    fn calculate_prop_missing_data(&self, file: &Path) -> f64 {
        let (matrix, header) = self.get_alignment(file);
        let total_chars = header.nchar * header.ntax;
        let missing_data = self.count_missing_data(&matrix);
        missing_data as f64 / total_chars as f64
    }

    fn count_missing_data(&self, matrix: &SeqMatrix) -> usize {
        let bytes = matrix.as_bytes();
        bytecount::count(bytes, b'-') + bytecount::count(bytes, b'?')
    }

    fn get_pars_inf(&self, file: &Path) -> usize {
        let (matrix, _) = self.get_alignment(file);
        sequence::get_pars_inf(&matrix, self.datatype)
    }

    fn parse_id(&self, file: &Path) -> IndexSet<String> {
        match self.input_fmt {
            InputFmt::Fasta => fasta::parse_only_id(file),
            InputFmt::Nexus => Nexus::new(file, self.datatype).parse_only_id(),
            InputFmt::Phylip => Phylip::new(file, self.datatype).parse_only_id(),
            _ => unreachable!("Auto format is not supported. Please, specify input format"),
        }
    }

    fn get_header(&self, file: &Path) -> Header {
        let (_, header) = self.get_alignment(file);
        header
    }

    fn get_alignment(&self, file: &Path) -> (SeqMatrix, Header) {
        let aln = SeqParser::new(file, self.datatype);
        aln.get_alignment(self.input_fmt)
    }
}

#[cfg(test)]
mod test {
    use assert_approx_eq::assert_approx_eq;

    use super::*;
    use crate::helper::finder::SeqFileFinder;

    const PATH: &str = "../../tests/files/pinf/";
    const INPUT_FMT: InputFmt = InputFmt::Fasta;

    #[test]
    fn test_min_pinf() {
        let path = Path::new(PATH);
        let files = SeqFileFinder::new(path).find(&INPUT_FMT);
        let ftr = AlignmentFiltering::new(
            &files,
            &INPUT_FMT,
            &DataType::Dna,
            Path::new("test"),
            &FilteringParameters::PercInf(0.9),
        );

        let pinf = 4;
        let percent = 0.9;
        let percent_2 = 0.5;
        let ftr_aln = ftr.par_ftr_perc_inf(&percent);
        let ftr_aln_2 = ftr.par_ftr_perc_inf(&percent_2);
        assert_eq!(3, ftr.count_min_pinf(&pinf, &percent));
        assert_eq!(1, ftr_aln.len());
        assert_eq!(4, ftr_aln_2.len());
    }

    #[test]
    fn test_all_id() {
        let ids = ["1", "2", "3", "4"];
        let id_2 = ["1", "2", "3"];
        let id_3 = ["1", "2", "3", "4"];
        assert!(!ids.iter().all(|id| id_2.contains(id)));
        assert!(ids.iter().all(|id| id_3.contains(id)));
    }

    #[test]
    fn test_missing_data() {
        let path = Path::new("../../tests/files/gappy/");
        let input_fmt = InputFmt::Nexus;
        let files = SeqFileFinder::new(path).find(&input_fmt);
        let ftr = AlignmentFiltering::new(
            &files,
            &input_fmt,
            &DataType::Dna,
            Path::new("test"),
            &FilteringParameters::MissingData(0.5),
        );
        let file = path.join("gene_1.nex");
        let missing_data = ftr.calculate_prop_missing_data(&file);
        assert_approx_eq!(0.27, missing_data, 2f64);
    }
}
