//! Compute pairwise genetic distances for each locus alignment.
//!
//! Each alignment gets its own square distance matrix,
//! written to `output_dir/per_locus/<locus>.csv`.
//! A summary of each locus's pairwise distances
//! is written to `output_dir/<prefix>_summary.csv`.
//!
//! With a [`SampleGrouping`], the mean distance within and between groups,
//! such as populations or species, is written for each locus to
//! `output_dir/per_locus_group/<locus>.csv` and pooled across loci to
//! `output_dir/<prefix>_group_mean.csv`, with pair counts in
//! `output_dir/<prefix>_group_pairs.csv`.
//!
//! The diagonal of the sample and group matrices follows [`MatrixDiagonal`].
//! By default, sample matrices hold zero and group mean matrices hold the
//! within-group mean.
//!
//! With long format enabled, all pairwise distances across loci are written to
//! `output_dir/<prefix>_pairwise_long.csv`, and with grouping, all group
//! statistics to `output_dir/<prefix>_group_long.csv`.
//!
//! Every statistic, pooled across loci, is written as JSON to
//! `output_dir/distance-report.json`, see
//! [`DistanceReport`](crate::stats::distance_report::DistanceReport).
pub mod group;
mod report;

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result};
use colored::Colorize;
use rayon::prelude::*;
use serde::Serialize;

use crate::compute::{ComputeBackend, default_compute_backend};
use crate::helper::files;
use crate::helper::sequence::SeqParser;
use crate::helper::types::{DataType, InputFmt, SeqMatrix};
use crate::helper::utils;
use crate::report::spec::{AlignDistanceParams, DistanceGroupingSpec, TaskKind, canonical};
use crate::report::{ReportContext, RunReportBuilder, report_path};
pub use crate::stats::distance::MatrixTriangle;
use crate::stats::distance::planes::DnaPlanes;
use crate::stats::distance::{self, BaseFreqs, DistanceModel, DistanceSummary, PairCounts};
use crate::writer::{create_csv_writer, create_new_file};

use group::{GroupAssignment, GroupDistances, SampleGrouping};
use report::{MAX_MATRIX_SAMPLES, ReportAccumulator};

const PER_LOCUS_DIR: &str = "per_locus";
const PER_LOCUS_GROUP_DIR: &str = "per_locus_group";
const LONG_TMP_DIR: &str = ".pairwise_long_tmp";
const DEFAULT_PREFIX: &str = "distance";
/// Locus name of the pooled rows in the long group table.
const ALL_LOCI: &str = "all";

/// What to write on the diagonal of the sample and group matrices.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MatrixDiagonal {
    /// Write zero.
    Zero,
    /// Leave the diagonal empty.
    Blank,
    /// Write `NA`.
    Na,
    /// Write the mean distance within each group on the group mean matrices.
    /// Requires grouping. Sample matrices hold zero.
    GroupMean,
    /// Write the highest distance within each group on the group mean matrices.
    /// Requires grouping. Sample matrices hold zero.
    GroupMax,
}

impl MatrixDiagonal {
    /// Whether the diagonal only applies to group matrices.
    pub fn requires_grouping(&self) -> bool {
        matches!(self, Self::GroupMean | Self::GroupMax)
    }
}

impl std::str::FromStr for MatrixDiagonal {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "zero" => Ok(Self::Zero),
            "blank" => Ok(Self::Blank),
            "na" => Ok(Self::Na),
            "mean" => Ok(Self::GroupMean),
            "max" => Ok(Self::GroupMax),
            _ => Err(format!("{} is not a valid matrix diagonal", s)),
        }
    }
}

/// Files written by [`AlignmentDistance::compute`].
#[derive(Debug, Clone)]
pub struct DistanceFiles {
    /// Per-locus summary (`<prefix>_summary.csv`).
    pub summary: PathBuf,
    /// Directory of per-locus distance matrices (`per_locus/<locus>.csv`).
    pub per_locus_dir: PathBuf,
    /// Pooled group mean matrix, written with grouping.
    pub group_mean: Option<PathBuf>,
    /// Long-format pairwise distances, written with the long format.
    pub pairwise_long: Option<PathBuf>,
    /// Every statistic as JSON (`distance-report.json`).
    pub report: PathBuf,
}

/// Compute pairwise distances for alignments.
pub struct AlignmentDistance<'a> {
    /// The input format of the alignment files.
    input_fmt: &'a InputFmt,
    /// The data type of the alignment files. Use DNA or amino acid.
    datatype: &'a DataType,
    /// The distance model.
    model: &'a DistanceModel,
    /// The output directory.
    output_dir: &'a Path,
    /// Which part of the distance matrix to write. Defaults to the full matrix.
    triangle: MatrixTriangle,
    /// What to write on the diagonal. Defaults to zero on sample matrices
    /// and the within-group mean on group mean matrices.
    diagonal: Option<MatrixDiagonal>,
    /// How to group samples for group mean distances. Defaults to no grouping.
    grouping: Option<SampleGrouping>,
    /// Whether to write long-format tables. Defaults to false.
    long_format: bool,
    report_context: ReportContext,
    grouping_spec: Option<DistanceGroupingSpec>,
    resolved_grouping_spec: Option<DistanceGroupingSpec>,
    group_map_path: Option<PathBuf>,
    compute: Arc<dyn ComputeBackend>,
}

impl<'a> AlignmentDistance<'a> {
    pub fn new(
        input_fmt: &'a InputFmt,
        datatype: &'a DataType,
        model: &'a DistanceModel,
        output_dir: &'a Path,
    ) -> Self {
        Self {
            input_fmt,
            datatype,
            model,
            output_dir,
            triangle: MatrixTriangle::Full,
            diagonal: None,
            grouping: None,
            long_format: false,
            report_context: ReportContext::default(),
            grouping_spec: None,
            resolved_grouping_spec: None,
            group_map_path: None,
            compute: default_compute_backend(),
        }
    }

    /// Attach a compute backend (for example `segul-gpu`) to accelerate pairwise counts.
    pub fn with_compute(mut self, compute: Arc<dyn ComputeBackend>) -> Self {
        self.compute = compute;
        self
    }

    /// Attach frontend provenance and SHA-256 checksum settings for `report.json`.
    pub fn with_report_context(mut self, context: ReportContext) -> Self {
        self.report_context = context;
        self
    }

    /// Record the requested and resolved grouping configuration for `report.json`.
    pub fn with_grouping_specs(
        mut self,
        requested: Option<DistanceGroupingSpec>,
        resolved: Option<DistanceGroupingSpec>,
    ) -> Self {
        self.grouping_spec = requested;
        self.resolved_grouping_spec = resolved;
        self
    }

    /// Record an auxiliary sample group map file for `report.json`.
    pub fn with_group_map_path(mut self, path: PathBuf) -> Self {
        self.group_map_path = Some(path);
        self
    }

    /// Write only the lower or upper triangle of each distance matrix,
    /// leaving the other triangle empty.
    pub fn with_triangle(mut self, triangle: MatrixTriangle) -> Self {
        self.triangle = triangle;
        self
    }

    /// Set what to write on the diagonal of the sample and group matrices.
    pub fn with_diagonal(mut self, diagonal: MatrixDiagonal) -> Self {
        self.diagonal = Some(diagonal);
        self
    }

    /// Compute the mean distance within and between groups of samples.
    pub fn with_grouping(mut self, grouping: SampleGrouping) -> Self {
        self.grouping = Some(grouping);
        self
    }

    /// Write all pairwise distances, and group statistics when grouping is set,
    /// as long-format tables with one row per pair across all loci.
    pub fn with_long_format(mut self, long_format: bool) -> Self {
        self.long_format = long_format;
        self
    }

    /// Compute pairwise distances for each alignment.
    /// Panics if the model is not valid for the data type.
    /// Example:
    /// ```rust
    /// use std::path::PathBuf;
    /// use segul_core::core::align::distance::AlignmentDistance;
    /// use segul_core::helper::types::{DataType, InputFmt};
    /// use segul_core::stats::distance::DistanceModel;
    /// use tempfile::TempDir;
    ///
    /// let files = vec![PathBuf::from("../../tests/files/alignments/gene_2.nex")];
    /// let output = TempDir::with_prefix("temp").unwrap();
    /// let handle = AlignmentDistance::new(
    ///     &InputFmt::Nexus,
    ///     &DataType::Dna,
    ///     &DistanceModel::Uncorrected,
    ///     output.path(),
    /// );
    /// handle.compute(&files, None);
    /// assert!(output.path().join("per_locus").join("gene_2.csv").exists());
    /// assert!(output.path().join("distance_summary.csv").exists());
    /// ```
    pub fn compute(&self, files: &[PathBuf], prefix: Option<&str>) -> DistanceFiles {
        self.try_compute(files, prefix)
            .expect("Failed computing pairwise distances")
    }

    /// Same as [`Self::compute`], but returns an error instead of panicking,
    /// such as when an output file already exists.
    pub fn try_compute(&self, files: &[PathBuf], prefix: Option<&str>) -> Result<DistanceFiles> {
        assert!(
            self.model.is_valid_for(self.datatype),
            "The {} model is not valid for {} data",
            self.model,
            self.datatype
        );
        files::check_unique_stems(files)?;
        let params = AlignDistanceParams {
            input_format: canonical::input_fmt(self.input_fmt).to_string(),
            datatype: canonical::datatype(self.datatype).to_string(),
            model: canonical::distance_model(self.model).to_string(),
            triangle: canonical::matrix_triangle(self.triangle).to_string(),
            diagonal: self
                .diagonal
                .map(|d| canonical::matrix_diagonal(d).to_string()),
            long_format: self.long_format,
            grouping: self.grouping_spec.clone(),
            resolved_grouping: self.resolved_grouping_spec.clone(),
            prefix: prefix.map(str::to_string),
        };
        let mut aux = Vec::new();
        if let Some(map_path) = &self.group_map_path {
            aux.push(("group_map", map_path.clone()));
        }
        self.compute.reset_gpu_dispatches();
        let report_builder = RunReportBuilder::new(TaskKind::AlignDistance, &self.report_context)
            .primary_inputs(files)
            .auxiliary_inputs(aux)
            .parameters(&params)
            .expect("Failed serializing distance parameters");
        let report_path = report_path(self.output_dir, prefix);
        let prefix = prefix.unwrap_or(DEFAULT_PREFIX);
        let spin = utils::set_spinner();
        spin.set_message("Computing pairwise distances...");
        let accumulator = Mutex::new(ReportAccumulator::new(MAX_MATRIX_SAMPLES));
        let mut results = self.par_compute(files, &accumulator)?;
        results.sort_by(|a, b| alphanumeric_sort::compare_path(&a.summary.path, &b.summary.path));
        spin.set_message("Writing summary...");
        let summaries: Vec<&LocusDistance> = results.iter().map(|r| &r.summary).collect();
        let summary = self.write_summary(&summaries, prefix)?;
        let mut outputs = vec![("Summary", summary.clone())];
        let mut report_outputs: Vec<(&str, PathBuf)> = vec![("summary", summary.clone())];
        for r in &results {
            let locus = self.get_locus_id(&r.summary.path);
            let matrix_path =
                files::path_from_stem(&self.output_dir.join(PER_LOCUS_DIR), &locus, "csv");
            if matrix_path.is_file() {
                report_outputs.push(("per_locus_matrix", matrix_path));
            }
            if r.groups.is_some() {
                let group_path = files::path_from_stem(
                    &self.output_dir.join(PER_LOCUS_GROUP_DIR),
                    &locus,
                    "csv",
                );
                if group_path.is_file() {
                    report_outputs.push(("per_locus_group", group_path));
                }
            }
        }
        let mut group_mean = None;
        let pooled = self.grouping.as_ref().map(|_| pool_groups(&results));
        if let Some(pooled) = &pooled {
            spin.set_message("Writing group mean distances...");
            let group_outputs = self.write_group_outputs(&results, pooled, prefix)?;
            group_mean = group_outputs.first().map(|(_, path)| path.clone());
            for (label, path) in &group_outputs {
                let role = match *label {
                    "Group mean" => "group_mean",
                    "Group pairs" => "group_pairs",
                    "Group long" => "group_long",
                    _ => "group_output",
                };
                report_outputs.push((role, path.clone()));
            }
            outputs.extend(group_outputs);
        }
        let mut pairwise_long = None;
        if self.long_format {
            spin.set_message("Writing long-format pairwise distances...");
            let path = self.write_pairwise_long(&results, prefix)?;
            pairwise_long = Some(path.clone());
            report_outputs.push(("pairwise_long", path.clone()));
            outputs.push(("Pairwise long", path));
        }
        spin.set_message("Writing report...");
        let accumulator = accumulator
            .into_inner()
            .expect("Failed to collect distance statistics");
        if accumulator.has_no_matrix() {
            log::info!(
                "The report leaves out the sample matrix for more than {} samples",
                utils::fmt_num(&MAX_MATRIX_SAMPLES)
            );
        }
        let dist_report = accumulator.into_report(
            self.datatype,
            self.model,
            &summaries,
            self.grouping.as_ref().zip(pooled.as_ref()),
        );
        report_builder
            .compute_device(&self.compute.used_device_info())
            .outputs(self.output_dir, report_outputs)
            .statistics(&dist_report)?
            .write_to(&report_path)?;
        outputs.push(("Report", report_path.clone()));
        spin.finish_with_message("Finished computing pairwise distances!\n");
        self.log_unassigned(&results);
        self.print_output_info(results.len(), &outputs);
        Ok(DistanceFiles {
            summary,
            per_locus_dir: self.output_dir.join(PER_LOCUS_DIR),
            group_mean,
            pairwise_long,
            report: report_path,
        })
    }

    fn par_compute(
        &self,
        files: &[PathBuf],
        accumulator: &Mutex<ReportAccumulator>,
    ) -> Result<Vec<LocusResult>> {
        let matrix_dir = self.output_dir.join(PER_LOCUS_DIR);
        fs::create_dir_all(&matrix_dir).context("Failed to create output directory")?;
        if self.grouping.is_some() {
            fs::create_dir_all(self.output_dir.join(PER_LOCUS_GROUP_DIR))
                .context("Failed to create output directory")?;
        }
        if self.long_format {
            fs::create_dir_all(self.output_dir.join(LONG_TMP_DIR))
                .context("Failed to create temporary directory")?;
        }
        files
            .par_iter()
            .enumerate()
            .map(|(index, file)| self.compute_locus(index, file, &matrix_dir, accumulator))
            .collect()
    }

    fn compute_locus(
        &self,
        index: usize,
        file: &Path,
        matrix_dir: &Path,
        accumulator: &Mutex<ReportAccumulator>,
    ) -> Result<LocusResult> {
        let (matrix, header) = SeqParser::new(file, self.datatype).get_alignment(self.input_fmt);
        let distances = self.compute_distances(&matrix);
        let locus = self.get_locus_id(file);
        let output_path = files::path_from_stem(matrix_dir, &locus, "csv");
        self.write_matrix(&output_path, &matrix, &distances)?;
        let ids: Vec<String> = matrix.keys().cloned().collect();
        accumulator
            .lock()
            .expect("Failed to pool distance statistics")
            .add(&ids, &distances);
        let assignment = self.grouping.as_ref().map(|g| g.assign(&ids));
        let groups = assignment
            .as_ref()
            .map(|a| self.compute_group_distances(a, &distances));
        if let Some(groups) = &groups {
            let path =
                files::path_from_stem(&self.output_dir.join(PER_LOCUS_GROUP_DIR), &locus, "csv");
            self.write_group_mean_matrix(&path, groups)?;
        }
        let long_path = if self.long_format {
            let path = self.long_tmp_path(index);
            self.write_locus_long(&path, &locus, &ids, assignment.as_ref(), &distances)?;
            Some(path)
        } else {
            None
        };
        Ok(LocusResult {
            summary: LocusDistance::new(file, self.model, header.nchar, &distances),
            unassigned: assignment.map(|a| a.unassigned()).unwrap_or_default(),
            groups,
            long_path,
        })
    }

    fn compute_distances(&self, matrix: &SeqMatrix) -> PairDistances {
        let ntax = matrix.len();
        let nchar = matrix.values().next().map_or(0, |seq| seq.len());
        let offload = ntax >= 2 && nchar > 0 && self.compute.offloads_pairwise_counts(ntax, nchar);
        let is_dna = !matches!(self.datatype, DataType::Aa);
        if is_dna && !offload {
            return self.compute_packed_dna(matrix);
        }
        let seqs: Vec<Vec<u8>> = matrix
            .values()
            .map(|seq| distance::encode_bytes(seq, self.datatype))
            .collect();
        let freqs = match self.model {
            DistanceModel::TamuraNei => BaseFreqs::from_encoded(&seqs),
            _ => BaseFreqs::default(),
        };
        if offload {
            let mut flat = Vec::with_capacity(ntax * nchar);
            for seq in &seqs {
                flat.extend_from_slice(seq);
            }
            match self
                .compute
                .pairwise_counts(&flat, ntax, nchar, is_dna, None)
            {
                Ok(Some(flat_counts)) => {
                    let mut pairs = Vec::with_capacity(ntax);
                    let mut cursor = 0usize;
                    for i in 0..ntax {
                        let row_len = ntax - i - 1;
                        let mut row = Vec::with_capacity(row_len);
                        for site_counts in &flat_counts[cursor..cursor + row_len] {
                            let counts = PairCounts::from(*site_counts);
                            let dist = self.model.distance(&counts, self.datatype, &freqs);
                            row.push((counts.sites, dist));
                        }
                        cursor += row_len;
                        pairs.push(row);
                    }
                    return PairDistances { ntax, pairs };
                }
                Ok(None) => {}
                Err(err) => {
                    log::warn!(
                        "GPU pairwise distance computation failed ({}); falling back to CPU",
                        err
                    );
                }
            }
        }
        // Upper triangle of the matrix, row by row
        let pairs = (0..ntax)
            .into_par_iter()
            .map(|i| {
                (i + 1..ntax)
                    .map(|j| {
                        let counts = PairCounts::new(&seqs[i], &seqs[j], self.datatype);
                        let distance = self.model.distance(&counts, self.datatype, &freqs);
                        (counts.sites, distance)
                    })
                    .collect::<Vec<_>>()
            })
            .collect();
        PairDistances { ntax, pairs }
    }

    fn compute_packed_dna(&self, matrix: &SeqMatrix) -> PairDistances {
        let seqs: Vec<&[u8]> = matrix.values().collect();
        let planes = DnaPlanes::new(&seqs);
        let freqs = match self.model {
            DistanceModel::TamuraNei => planes.base_freqs(),
            _ => BaseFreqs::default(),
        };
        let pairs = planes.map_pairs(|counts| {
            let distance = self.model.distance(counts, self.datatype, &freqs);
            (counts.sites, distance)
        });
        PairDistances {
            ntax: seqs.len(),
            pairs,
        }
    }

    fn write_matrix(
        &self,
        output_path: &Path,
        matrix: &SeqMatrix,
        distances: &PairDistances,
    ) -> Result<()> {
        let mut writer = create_csv_writer(output_path)?;
        let ids: Vec<&String> = matrix.keys().collect();
        let mut header = vec![""];
        header.extend(ids.iter().map(|id| id.as_str()));
        writer.write_record(&header)?;
        for (i, id) in ids.iter().enumerate() {
            let mut row = vec![id.to_string()];
            row.extend((0..ids.len()).map(|j| {
                if i == j {
                    self.fmt_diagonal()
                } else if self.triangle.includes(i, j) {
                    fmt_distance(distances.get(i, j))
                } else {
                    String::new()
                }
            }));
            writer.write_record(&row)?;
        }
        writer.flush()?;
        Ok(())
    }

    fn fmt_diagonal(&self) -> String {
        match self.diagonal {
            Some(MatrixDiagonal::Blank) => String::new(),
            Some(MatrixDiagonal::Na) => fmt_distance(None),
            _ => fmt_distance(Some(0.0)),
        }
    }

    fn fmt_group_diagonal(&self, groups: &GroupDistances, group: &str) -> String {
        let within = groups.get(group, group);
        match self.diagonal {
            Some(MatrixDiagonal::Zero) => fmt_distance(Some(0.0)),
            Some(MatrixDiagonal::Blank) => String::new(),
            Some(MatrixDiagonal::Na) => fmt_distance(None),
            Some(MatrixDiagonal::GroupMax) => fmt_distance(within.max),
            Some(MatrixDiagonal::GroupMean) | None => fmt_distance(within.mean()),
        }
    }

    fn compute_group_distances(
        &self,
        assignment: &GroupAssignment,
        distances: &PairDistances,
    ) -> GroupDistances {
        let mut groups = GroupDistances::default();
        assignment
            .groups
            .iter()
            .flatten()
            .for_each(|g| groups.add_group(g));
        for i in 0..distances.ntax {
            for j in i + 1..distances.ntax {
                let pair = (&assignment.groups[i], &assignment.groups[j]);
                if let ((Some(a), Some(b)), Some(d)) = (pair, distances.get(i, j)) {
                    groups.add(a, b, d);
                }
            }
        }
        groups
    }

    /// Write a group by group matrix of mean distances.
    /// The diagonal follows [`MatrixDiagonal`].
    fn write_group_mean_matrix(&self, output_path: &Path, groups: &GroupDistances) -> Result<()> {
        self.write_group_matrix(output_path, groups, |a, b| {
            if a == b {
                self.fmt_group_diagonal(groups, a)
            } else {
                fmt_distance(groups.get(a, b).mean())
            }
        })
    }

    /// Write a group by group matrix with `cell` giving the value for each pair of groups.
    fn write_group_matrix(
        &self,
        output_path: &Path,
        groups: &GroupDistances,
        cell: impl Fn(&str, &str) -> String,
    ) -> Result<()> {
        let mut writer = create_csv_writer(output_path)?;
        let names = groups.names();
        let mut header = vec![""];
        header.extend(names.iter());
        writer.write_record(&header)?;
        for (i, a) in names.iter().enumerate() {
            let mut row = vec![a.to_string()];
            row.extend(names.iter().enumerate().map(|(j, b)| {
                if self.triangle.includes(i, j) {
                    cell(a, b)
                } else {
                    String::new()
                }
            }));
            writer.write_record(&row)?;
        }
        writer.flush()?;
        Ok(())
    }

    fn write_group_outputs(
        &self,
        results: &[LocusResult],
        pooled: &GroupDistances,
        prefix: &str,
    ) -> Result<Vec<(&'static str, PathBuf)>> {
        let mean_path = self.prefixed_path(prefix, "group_mean");
        self.write_group_mean_matrix(&mean_path, pooled)?;
        let pairs_path = self.prefixed_path(prefix, "group_pairs");
        self.write_group_matrix(&pairs_path, pooled, |a, b| groups_pairs(pooled, a, b))?;
        let mut outputs = vec![("Group mean", mean_path), ("Group pairs", pairs_path)];
        if self.long_format {
            let long_path = self.prefixed_path(prefix, "group_long");
            self.write_group_long(&long_path, results, pooled)?;
            outputs.push(("Group long", long_path));
        }
        Ok(outputs)
    }

    fn write_group_long(
        &self,
        output_path: &Path,
        results: &[LocusResult],
        pooled: &GroupDistances,
    ) -> Result<()> {
        let mut writer = create_csv_writer(output_path)?;
        writer.write_record([
            "locus", "group_1", "group_2", "n_pairs", "mean", "sd", "min", "max",
        ])?;
        let loci = results
            .iter()
            .filter_map(|r| Some((r.summary.locus.as_str(), r.groups.as_ref()?)));
        for (locus, groups) in loci.chain(std::iter::once((ALL_LOCI, pooled))) {
            let names = groups.names();
            for (i, a) in names.iter().enumerate() {
                for b in &names[i..] {
                    let stats = groups.get(a, b);
                    writer.write_record([
                        locus.to_string(),
                        a.to_string(),
                        b.to_string(),
                        stats.n_pairs.to_string(),
                        fmt_distance(stats.mean()),
                        fmt_distance(stats.sd()),
                        fmt_distance(stats.min),
                        fmt_distance(stats.max),
                    ])?;
                }
            }
        }
        writer.flush()?;
        Ok(())
    }

    /// Write the pairwise distances of a locus as long-format rows without a header.
    fn write_locus_long(
        &self,
        output_path: &Path,
        locus: &str,
        ids: &[String],
        assignment: Option<&GroupAssignment>,
        distances: &PairDistances,
    ) -> Result<()> {
        let mut writer = csv::WriterBuilder::new()
            .has_headers(false)
            .from_path(output_path)
            .with_context(|| format!("Failed to create {}", output_path.display()))?;
        for i in 0..distances.ntax {
            for j in i + 1..distances.ntax {
                let (sites, distance) = distances.pairs[i][j - i - 1];
                let mut row = vec![locus.to_string(), ids[i].to_string(), ids[j].to_string()];
                if let Some(assignment) = assignment {
                    row.push(assignment.groups[i].clone().unwrap_or_default());
                    row.push(assignment.groups[j].clone().unwrap_or_default());
                }
                row.push(sites.to_string());
                row.push(fmt_distance(distance));
                writer.write_record(&row)?;
            }
        }
        writer.flush()?;
        Ok(())
    }

    /// Join the per-locus long-format rows in locus order and remove the temporary files.
    fn write_pairwise_long(&self, results: &[LocusResult], prefix: &str) -> Result<PathBuf> {
        let output_path = self.prefixed_path(prefix, "pairwise_long");
        let mut writer = BufWriter::new(create_new_file(&output_path)?);
        let mut header = vec!["locus", "sample_1", "sample_2"];
        if self.grouping.is_some() {
            header.extend(["group_1", "group_2"]);
        }
        header.extend(["compared_sites", "distance"]);
        writeln!(writer, "{}", header.join(","))?;
        for path in results.iter().filter_map(|r| r.long_path.as_ref()) {
            let mut rows =
                File::open(path).with_context(|| format!("Failed to open {}", path.display()))?;
            io::copy(&mut rows, &mut writer)?;
        }
        writer.flush()?;
        fs::remove_dir_all(self.output_dir.join(LONG_TMP_DIR))
            .context("Failed to remove temporary long-format files")?;
        Ok(output_path)
    }

    fn long_tmp_path(&self, index: usize) -> PathBuf {
        self.output_dir
            .join(LONG_TMP_DIR)
            .join(index.to_string())
            .with_extension("csv")
    }

    fn prefixed_path(&self, prefix: &str, name: &str) -> PathBuf {
        files::path_from_stem(self.output_dir, &format!("{}_{}", prefix, name), "csv")
    }

    fn log_unassigned(&self, results: &[LocusResult]) {
        let unassigned: HashSet<&str> = results
            .iter()
            .flat_map(|r| r.unassigned.iter().map(|id| id.as_str()))
            .collect();
        if !unassigned.is_empty() {
            log::warn!(
                "{} samples match no group and are left out of group means",
                utils::fmt_num(&unassigned.len())
            );
        }
    }

    fn write_summary(&self, summary: &[&LocusDistance], prefix: &str) -> Result<PathBuf> {
        let output_path = self.prefixed_path(prefix, "summary");
        let mut writer = create_csv_writer(&output_path)?;
        for s in summary {
            writer.serialize(s)?;
        }
        writer.flush()?;
        Ok(output_path)
    }

    fn get_locus_id(&self, file: &Path) -> String {
        file.file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string()
    }

    fn print_output_info(&self, locus_counts: usize, outputs: &[(&str, PathBuf)]) {
        log::info!("{}", "Output".yellow());
        log::info!("{:18}: {}", "Distance model", self.model);
        let device_info = self.compute.used_device_info();
        if device_info.is_gpu {
            log::info!("{:18}: {}", "Compute device", device_info);
        }
        log::info!("{:18}: {}", "Locus counts", utils::fmt_num(&locus_counts));
        log::info!("{:18}: {}", "Output dir", self.output_dir.display());
        outputs
            .iter()
            .for_each(|(label, path)| log::info!("{:18}: {}", label, path.display()));
        log::info!("");
    }
}

/// Group statistics of every locus, merged.
fn pool_groups(results: &[LocusResult]) -> GroupDistances {
    let mut pooled = GroupDistances::default();
    results
        .iter()
        .filter_map(|r| r.groups.as_ref())
        .for_each(|g| pooled.merge(g));
    pooled
}

fn groups_pairs(groups: &GroupDistances, a: &str, b: &str) -> String {
    groups.get(a, b).n_pairs.to_string()
}

fn fmt_distance(distance: Option<f64>) -> String {
    match distance {
        Some(d) => format!("{:.6}", d),
        None => String::from("NA"),
    }
}

/// Pairwise distances of a locus stored as the upper triangle of the matrix.
struct PairDistances {
    ntax: usize,
    /// `pairs[i][j - i - 1]` holds (compared sites, distance) for `i < j`.
    pairs: Vec<Vec<(usize, Option<f64>)>>,
}

impl PairDistances {
    fn get(&self, i: usize, j: usize) -> Option<f64> {
        match i.cmp(&j) {
            std::cmp::Ordering::Equal => Some(0.0),
            std::cmp::Ordering::Less => self.pairs[i][j - i - 1].1,
            std::cmp::Ordering::Greater => self.pairs[j][i - j - 1].1,
        }
    }

    fn iter(&self) -> impl Iterator<Item = &(usize, Option<f64>)> {
        self.pairs.iter().flatten()
    }
}

/// Everything computed for a locus.
struct LocusResult {
    summary: LocusDistance,
    /// Samples without a group. Empty without grouping.
    unassigned: Vec<String>,
    groups: Option<GroupDistances>,
    /// Temporary file with the long-format rows of the locus.
    long_path: Option<PathBuf>,
}

/// Summary of pairwise distances for a locus.
#[derive(Debug, Serialize)]
struct LocusDistance {
    locus: String,
    path: PathBuf,
    model: String,
    ntax: usize,
    nchar: usize,
    pairs: usize,
    undefined_pairs: usize,
    min: Option<f64>,
    max: Option<f64>,
    mean: Option<f64>,
    median: Option<f64>,
    sd: Option<f64>,
    mean_compared_sites: Option<f64>,
}

impl LocusDistance {
    fn new(path: &Path, model: &DistanceModel, nchar: usize, distances: &PairDistances) -> Self {
        let values: Vec<f64> = distances.iter().filter_map(|(_, d)| *d).collect();
        let pairs = distances.iter().count();
        let total_sites: usize = distances.iter().map(|(sites, _)| sites).sum();
        let mean_compared_sites = if pairs > 0 {
            Some(total_sites as f64 / pairs as f64)
        } else {
            None
        };
        let summary = DistanceSummary::new(&values);
        Self {
            locus: path
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .to_string(),
            path: path.to_path_buf(),
            model: model.to_string(),
            ntax: distances.ntax,
            nchar,
            pairs,
            undefined_pairs: pairs - values.len(),
            min: summary.min,
            max: summary.max,
            mean: summary.mean,
            median: summary.median,
            sd: summary.sd,
            mean_compared_sites,
        }
    }
}

#[cfg(test)]
mod tests {
    use assert_approx_eq::assert_approx_eq;
    use tempfile::TempDir;

    use super::*;
    use crate::stats::distance_report::DistanceReport;

    /// Write a FASTA alignment to `dir` and return its path.
    /// ABCD vs ABCE: 1 diff over 6 sites. ABCF has a gap, so
    /// ABCD vs ABCF: 1 diff over 5 sites.
    fn write_test_locus(dir: &Path) -> PathBuf {
        let path = dir.join("locus_1.fas");
        fs::write(&path, ">ABCD\nACGTAC\n>ABCE\nACGTAT\n>ABCF\nAC-TTC\n").unwrap();
        path
    }

    /// Write two loci for two species. Locus 2 has a single sp2 sample.
    /// Locus 1: within sp1 1/6, within sp2 1/6, between (1 + 2 + 2 + 3) / 24.
    /// Locus 2: within sp1 1/4, between (2 + 3) / 8.
    fn write_group_loci(dir: &Path) -> Vec<PathBuf> {
        let locus_1 = dir.join("locus_1.fas");
        fs::write(
            &locus_1,
            ">sp1_a\nACGTAC\n>sp1_b\nACGTAT\n>sp2_a\nTCGTAC\n>sp2_b\nTCGAAC\n",
        )
        .unwrap();
        let locus_2 = dir.join("locus_2.fas");
        fs::write(&locus_2, ">sp1_a\nAAAA\n>sp1_b\nAAAT\n>sp2_a\nTTAA\n").unwrap();
        vec![locus_2, locus_1]
    }

    fn compute_grouped(output: &Path, long_format: bool) {
        let input = TempDir::with_prefix("temp").unwrap();
        let files = write_group_loci(input.path());
        AlignmentDistance::new(
            &InputFmt::Fasta,
            &DataType::Dna,
            &DistanceModel::Uncorrected,
            output,
        )
        .with_grouping(SampleGrouping::from_delimiter('_', 1).unwrap())
        .with_long_format(long_format)
        .compute(&files, None);
    }

    fn read_lines(path: &Path) -> Vec<String> {
        fs::read_to_string(path)
            .unwrap()
            .lines()
            .map(|l| l.to_string())
            .collect()
    }

    #[test]
    fn test_rerun_returns_error() {
        let files = vec![PathBuf::from("../../tests/files/alignments/gene_2.nex")];
        let output = TempDir::with_prefix("temp").unwrap();
        let handle = AlignmentDistance::new(
            &InputFmt::Nexus,
            &DataType::Dna,
            &DistanceModel::Uncorrected,
            output.path(),
        );
        handle.try_compute(&files, None).unwrap();
        let err = handle.try_compute(&files, None).unwrap_err();
        assert!(err.to_string().contains("already exists"));
    }

    #[test]
    fn test_group_means() {
        let output = TempDir::with_prefix("temp").unwrap();
        compute_grouped(output.path(), false);
        let locus_1 = output.path().join(PER_LOCUS_GROUP_DIR).join("locus_1.csv");
        assert_eq!(
            read_lines(&locus_1),
            [",sp1,sp2", "sp1,0.166667,0.333333", "sp2,0.333333,0.166667"]
        );
        let locus_2 = output.path().join(PER_LOCUS_GROUP_DIR).join("locus_2.csv");
        assert_eq!(
            read_lines(&locus_2),
            [",sp1,sp2", "sp1,0.250000,0.625000", "sp2,0.625000,NA"]
        );
        // Pooled over all pairs: within sp1 (1/6 + 1/4) / 2,
        // between (8/6 + 5/4) / 6, and within sp2 a single pair of 1/6.
        let pooled = output.path().join("distance_group_mean.csv");
        assert_eq!(
            read_lines(&pooled),
            [",sp1,sp2", "sp1,0.208333,0.430556", "sp2,0.430556,0.166667"]
        );
        let pairs = output.path().join("distance_group_pairs.csv");
        assert_eq!(read_lines(&pairs), [",sp1,sp2", "sp1,2,6", "sp2,6,1"]);
        assert!(!output.path().join("distance_pairwise_long.csv").exists());
        assert!(!output.path().join("distance_group_long.csv").exists());
    }

    #[test]
    fn test_group_matrix_triangle() {
        let input = TempDir::with_prefix("temp").unwrap();
        let output = TempDir::with_prefix("temp").unwrap();
        let files = write_group_loci(input.path());
        AlignmentDistance::new(
            &InputFmt::Fasta,
            &DataType::Dna,
            &DistanceModel::Uncorrected,
            output.path(),
        )
        .with_triangle(MatrixTriangle::Lower)
        .with_diagonal(MatrixDiagonal::Blank)
        .with_grouping(SampleGrouping::from_delimiter('_', 1).unwrap())
        .compute(&files, Some("test"));
        let pooled = output.path().join("test_group_mean.csv");
        assert_eq!(read_lines(&pooled), [",sp1,sp2", "sp1,,", "sp2,0.430556,"]);
    }

    #[test]
    fn test_group_diagonal() {
        // Pooled within sp1: mean (1/6 + 1/4) / 2, max 1/4.
        // Pooled within sp2: a single pair of 1/6.
        for (diagonal, expected) in [
            (
                MatrixDiagonal::Zero,
                ["sp1,0.000000,0.430556", "sp2,0.430556,0.000000"],
            ),
            (MatrixDiagonal::Na, ["sp1,NA,0.430556", "sp2,0.430556,NA"]),
            (
                MatrixDiagonal::GroupMean,
                ["sp1,0.208333,0.430556", "sp2,0.430556,0.166667"],
            ),
            (
                MatrixDiagonal::GroupMax,
                ["sp1,0.250000,0.430556", "sp2,0.430556,0.166667"],
            ),
        ] {
            let input = TempDir::with_prefix("temp").unwrap();
            let output = TempDir::with_prefix("temp").unwrap();
            let files = write_group_loci(input.path());
            AlignmentDistance::new(
                &InputFmt::Fasta,
                &DataType::Dna,
                &DistanceModel::Uncorrected,
                output.path(),
            )
            .with_diagonal(diagonal)
            .with_grouping(SampleGrouping::from_delimiter('_', 1).unwrap())
            .compute(&files, None);
            let pooled = read_lines(&output.path().join("distance_group_mean.csv"));
            assert_eq!(pooled[1..], expected, "{:?}", diagonal);
            // A group with a single sample has no within-group distance.
            let locus_2 = read_lines(&output.path().join(PER_LOCUS_GROUP_DIR).join("locus_2.csv"));
            if diagonal.requires_grouping() {
                assert_eq!(locus_2[2], "sp2,0.625000,NA", "{:?}", diagonal);
                // Sample matrices hold zero.
                let samples = read_lines(&output.path().join(PER_LOCUS_DIR).join("locus_2.csv"));
                assert!(samples[1].starts_with("sp1_a,0.000000,"), "{}", samples[1]);
            }
            // Pair counts always keep the within-group counts on the diagonal.
            let pairs = read_lines(&output.path().join("distance_group_pairs.csv"));
            assert_eq!(pairs[1..], ["sp1,2,6", "sp2,6,1"]);
        }
    }

    #[test]
    fn test_long_format() {
        let output = TempDir::with_prefix("temp").unwrap();
        compute_grouped(output.path(), true);
        let lines = read_lines(&output.path().join("distance_pairwise_long.csv"));
        assert_eq!(lines.len(), 10);
        assert_eq!(
            lines[0],
            "locus,sample_1,sample_2,group_1,group_2,compared_sites,distance"
        );
        assert_eq!(lines[1], "locus_1,sp1_a,sp1_b,sp1,sp1,6,0.166667");
        assert_eq!(lines[6], "locus_1,sp2_a,sp2_b,sp2,sp2,6,0.166667");
        assert_eq!(lines[9], "locus_2,sp1_b,sp2_a,sp1,sp2,4,0.750000");

        let lines = read_lines(&output.path().join("distance_group_long.csv"));
        assert_eq!(lines.len(), 10);
        assert_eq!(lines[0], "locus,group_1,group_2,n_pairs,mean,sd,min,max");
        assert_eq!(lines[6], "locus_2,sp2,sp2,0,NA,NA,NA,NA");
        assert!(lines[8].starts_with("all,sp1,sp2,6,0.430556,"));
        assert!(!output.path().join(LONG_TMP_DIR).exists());
    }

    #[test]
    fn test_long_format_without_grouping() {
        let input = TempDir::with_prefix("temp").unwrap();
        let output = TempDir::with_prefix("temp").unwrap();
        let file = write_test_locus(input.path());
        AlignmentDistance::new(
            &InputFmt::Fasta,
            &DataType::Dna,
            &DistanceModel::Uncorrected,
            output.path(),
        )
        .with_long_format(true)
        .compute(&[file], None);
        let lines = read_lines(&output.path().join("distance_pairwise_long.csv"));
        assert_eq!(
            lines,
            [
                "locus,sample_1,sample_2,compared_sites,distance",
                "locus_1,ABCD,ABCE,6,0.166667",
                "locus_1,ABCD,ABCF,5,0.200000",
                "locus_1,ABCE,ABCF,5,0.400000",
            ]
        );
        assert!(!output.path().join("distance_group_long.csv").exists());
        assert!(!output.path().join(PER_LOCUS_GROUP_DIR).exists());
    }

    #[test]
    fn test_unassigned_samples_in_long_format() {
        let input = TempDir::with_prefix("temp").unwrap();
        let output = TempDir::with_prefix("temp").unwrap();
        let file = write_test_locus(input.path());
        AlignmentDistance::new(
            &InputFmt::Fasta,
            &DataType::Dna,
            &DistanceModel::Uncorrected,
            output.path(),
        )
        .with_grouping(SampleGrouping::from_regex("^ABC[DE]").unwrap())
        .with_long_format(true)
        .compute(&[file], None);
        let lines = read_lines(&output.path().join("distance_pairwise_long.csv"));
        assert_eq!(lines[2], "locus_1,ABCD,ABCF,ABCD,,5,0.200000");
        let pooled = output.path().join("distance_group_mean.csv");
        assert_eq!(
            read_lines(&pooled),
            [",ABCD,ABCE", "ABCD,NA,0.166667", "ABCE,0.166667,NA"]
        );
    }

    #[test]
    fn test_compute_distances() {
        let input = TempDir::with_prefix("temp").unwrap();
        let file = write_test_locus(input.path());
        let (matrix, _) = SeqParser::new(&file, &DataType::Dna).get_alignment(&InputFmt::Fasta);
        let handle = AlignmentDistance::new(
            &InputFmt::Fasta,
            &DataType::Dna,
            &DistanceModel::Uncorrected,
            Path::new("."),
        );
        let distances = handle.compute_distances(&matrix);
        assert_eq!(distances.ntax, 3);
        assert_eq!(distances.get(0, 0), Some(0.0));
        assert_approx_eq!(distances.get(0, 1).unwrap(), 1.0 / 6.0);
        assert_approx_eq!(distances.get(0, 2).unwrap(), 1.0 / 5.0);
        assert_eq!(distances.get(2, 0), distances.get(0, 2));
        assert_eq!(distances.pairs[0][1].0, 5);
    }

    #[test]
    fn test_packed_dna_matches_encoded_for_all_models() {
        let path = Path::new("../../tests/files/alignments/gene_2.nex");
        let (matrix, _) = SeqParser::new(path, &DataType::Dna).get_alignment(&InputFmt::Nexus);
        let encoded: Vec<Vec<u8>> = matrix
            .values()
            .map(|seq| distance::encode_bytes(seq, &DataType::Dna))
            .collect();
        for model in [
            DistanceModel::Uncorrected,
            DistanceModel::JukesCantor,
            DistanceModel::Kimura2P,
            DistanceModel::TamuraNei,
        ] {
            let freqs = match model {
                DistanceModel::TamuraNei => BaseFreqs::from_encoded(&encoded),
                _ => BaseFreqs::default(),
            };
            let handle =
                AlignmentDistance::new(&InputFmt::Nexus, &DataType::Dna, &model, Path::new("."));
            let distances = handle.compute_distances(&matrix);
            assert_eq!(distances.ntax, encoded.len());
            for (i, row) in distances.pairs.iter().enumerate() {
                assert_eq!(row.len(), encoded.len() - i - 1);
                for (offset, pair) in row.iter().enumerate() {
                    let other = &encoded[i + 1 + offset];
                    let counts = PairCounts::new(&encoded[i], other, &DataType::Dna);
                    let expected = model.distance(&counts, &DataType::Dna, &freqs);
                    assert_eq!(*pair, (counts.sites, expected), "{model}");
                }
            }
        }
    }

    #[test]
    fn test_compute_output() {
        let input = TempDir::with_prefix("temp").unwrap();
        let output = TempDir::with_prefix("temp").unwrap();
        let file = write_test_locus(input.path());
        let handle = AlignmentDistance::new(
            &InputFmt::Fasta,
            &DataType::Dna,
            &DistanceModel::Uncorrected,
            output.path(),
        );
        handle.compute(&[file], Some("test"));

        let matrix_path = output.path().join(PER_LOCUS_DIR).join("locus_1.csv");
        let content = fs::read_to_string(matrix_path).unwrap();
        let lines: Vec<&str> = content.lines().collect();
        assert_eq!(lines[0], ",ABCD,ABCE,ABCF");
        assert_eq!(lines[1], "ABCD,0.000000,0.166667,0.200000");
        assert_eq!(lines[3], "ABCF,0.200000,0.400000,0.000000");

        let summary_path = output.path().join("test_summary.csv");
        let mut reader = csv::Reader::from_path(summary_path).unwrap();
        let headers = reader.headers().unwrap().clone();
        let record = reader.records().next().unwrap().unwrap();
        let field = |name: &str| {
            let idx = headers.iter().position(|h| h == name).unwrap();
            record.get(idx).unwrap().to_string()
        };
        assert_eq!(field("locus"), "locus_1");
        assert_eq!(field("model"), "p-distance");
        assert_eq!(field("ntax"), "3");
        assert_eq!(field("nchar"), "6");
        assert_eq!(field("pairs"), "3");
        assert_eq!(field("undefined_pairs"), "0");
        assert_approx_eq!(field("max").parse::<f64>().unwrap(), 0.4);
        assert_approx_eq!(field("median").parse::<f64>().unwrap(), 0.2);
    }

    #[test]
    fn test_matrix_triangle() {
        let input = TempDir::with_prefix("temp").unwrap();
        let file = write_test_locus(input.path());
        for (triangle, expected) in [
            (
                MatrixTriangle::Lower,
                [
                    "ABCD,0.000000,,",
                    "ABCE,0.166667,0.000000,",
                    "ABCF,0.200000,0.400000,0.000000",
                ],
            ),
            (
                MatrixTriangle::Upper,
                [
                    "ABCD,0.000000,0.166667,0.200000",
                    "ABCE,,0.000000,0.400000",
                    "ABCF,,,0.000000",
                ],
            ),
        ] {
            let output = TempDir::with_prefix("temp").unwrap();
            AlignmentDistance::new(
                &InputFmt::Fasta,
                &DataType::Dna,
                &DistanceModel::Uncorrected,
                output.path(),
            )
            .with_triangle(triangle)
            .compute(std::slice::from_ref(&file), None);
            let matrix_path = output.path().join(PER_LOCUS_DIR).join("locus_1.csv");
            let content = fs::read_to_string(matrix_path).unwrap();
            let lines: Vec<&str> = content.lines().skip(1).collect();
            assert_eq!(lines, expected, "{:?}", triangle);
        }
    }

    #[test]
    fn test_matrix_diagonal() {
        let input = TempDir::with_prefix("temp").unwrap();
        let file = write_test_locus(input.path());
        for (diagonal, expected) in [
            (
                MatrixDiagonal::Blank,
                [",,", "0.166667,,", "0.200000,0.400000,"],
            ),
            (
                MatrixDiagonal::Na,
                ["NA,,", "0.166667,NA,", "0.200000,0.400000,NA"],
            ),
            (
                MatrixDiagonal::GroupMax,
                [
                    "0.000000,,",
                    "0.166667,0.000000,",
                    "0.200000,0.400000,0.000000",
                ],
            ),
        ] {
            let output = TempDir::with_prefix("temp").unwrap();
            AlignmentDistance::new(
                &InputFmt::Fasta,
                &DataType::Dna,
                &DistanceModel::Uncorrected,
                output.path(),
            )
            .with_triangle(MatrixTriangle::Lower)
            .with_diagonal(diagonal)
            .compute(std::slice::from_ref(&file), None);
            let matrix_path = output.path().join(PER_LOCUS_DIR).join("locus_1.csv");
            let content = fs::read_to_string(matrix_path).unwrap();
            // Drop the header row and the sample ID column
            let lines: Vec<&str> = content
                .lines()
                .skip(1)
                .map(|line| line.split_once(',').unwrap().1)
                .collect();
            assert_eq!(lines, expected, "{:?}", diagonal);
        }
    }

    #[test]
    fn test_matrix_diagonal_from_str() {
        assert_eq!("na".parse::<MatrixDiagonal>(), Ok(MatrixDiagonal::Na));
        assert_eq!(
            "mean".parse::<MatrixDiagonal>(),
            Ok(MatrixDiagonal::GroupMean)
        );
        assert_eq!(
            "max".parse::<MatrixDiagonal>(),
            Ok(MatrixDiagonal::GroupMax)
        );
        assert!(MatrixDiagonal::GroupMean.requires_grouping());
        assert!(!MatrixDiagonal::Na.requires_grouping());
        assert!("one".parse::<MatrixDiagonal>().is_err());
    }

    #[test]
    fn test_matrix_triangle_from_str() {
        assert_eq!("lower".parse::<MatrixTriangle>(), Ok(MatrixTriangle::Lower));
        assert!("diagonal".parse::<MatrixTriangle>().is_err());
    }

    #[test]
    fn test_single_taxon_locus() {
        let output = TempDir::with_prefix("temp").unwrap();
        let file = PathBuf::from("../../tests/files/alignments/gene_1.nex");
        let handle = AlignmentDistance::new(
            &InputFmt::Nexus,
            &DataType::Dna,
            &DistanceModel::Kimura2P,
            output.path(),
        );
        let accumulator = Mutex::new(ReportAccumulator::new(MAX_MATRIX_SAMPLES));
        let results = handle.par_compute(&[file], &accumulator).unwrap();
        assert_eq!(results[0].summary.pairs, 0);
        assert_eq!(results[0].summary.mean, None);
    }

    #[test]
    fn test_report() {
        let output = TempDir::with_prefix("temp").unwrap();
        compute_grouped(output.path(), false);
        let report = DistanceReport::from_path(&output.path().join("report.json")).unwrap();
        assert_eq!(report.datatype, "dna");
        assert_eq!(report.model, "p-distance");
        let summary = &report.summary;
        assert_eq!((summary.loci, summary.samples, summary.pairs), (2, 4, 9));
        assert_eq!(summary.groups, Some(2));
        assert_eq!(summary.unassigned, 0);
        assert_approx_eq!(summary.max.unwrap(), 0.75);
        assert_eq!(report.histogram.counts.iter().sum::<usize>(), 9);
        assert_eq!(report.histogram.counts[166], 3);
        assert_eq!(report.loci[0].name, "locus_1");

        let sp1_a = &report.samples[0];
        assert_eq!(sp1_a.name, "sp1_a");
        assert_eq!(sp1_a.group.as_deref(), Some("sp1"));
        assert_eq!((sp1_a.loci, sp1_a.stats.pairs), (2, 5));
        assert_eq!(sp1_a.nearest.as_deref(), Some("sp1_b"));
        assert_approx_eq!(sp1_a.nearest_distance.unwrap(), (1.0 / 6.0 + 0.25) / 2.0);
        assert_approx_eq!(sp1_a.max_within.unwrap(), (1.0 / 6.0 + 0.25) / 2.0);
        assert_approx_eq!(sp1_a.min_between.unwrap(), 1.0 / 3.0);
        let sp2_b = &report.samples[3];
        assert_eq!(sp2_b.loci, 1);
        assert_eq!(sp2_b.nearest.as_deref(), Some("sp2_a"));

        let matrix = report.matrix.unwrap();
        assert_eq!(matrix.names, ["sp1_a", "sp1_b", "sp2_a", "sp2_b"]);
        assert_eq!(matrix.mean[2][2], Some(0.0));
        assert_approx_eq!(matrix.mean[1][2].unwrap(), (1.0 / 3.0 + 0.75) / 2.0);
        assert_eq!(matrix.mean[1][2], matrix.mean[2][1]);

        let groups = report.groups.unwrap();
        assert_eq!(groups.groups[0].name, "sp1");
        assert_eq!(groups.groups[0].samples, 2);
        assert_eq!(groups.groups[0].within.pairs, 2);
        assert_eq!(groups.pairs.len(), 3);
        assert_eq!(groups.pairs[1].group_2, "sp2");
        assert_eq!(groups.pairs[1].stats.pairs, 6);
    }

    #[test]
    fn test_report_without_matrix() {
        let input = TempDir::with_prefix("temp").unwrap();
        let file = write_test_locus(input.path());
        let (matrix, _) = SeqParser::new(&file, &DataType::Dna).get_alignment(&InputFmt::Fasta);
        let handle = AlignmentDistance::new(
            &InputFmt::Fasta,
            &DataType::Dna,
            &DistanceModel::Uncorrected,
            Path::new("."),
        );
        let distances = handle.compute_distances(&matrix);
        let ids: Vec<String> = matrix.keys().cloned().collect();
        let mut accumulator = ReportAccumulator::new(2);
        accumulator.add(&ids, &distances);
        assert!(accumulator.has_no_matrix());
        let report =
            accumulator.into_report(&DataType::Dna, &DistanceModel::Uncorrected, &[], None);
        assert!(report.matrix.is_none());
        assert!(report.groups.is_none());
        assert_eq!(report.samples[0].nearest, None);
        assert_eq!(report.samples[0].stats.pairs, 2);
    }

    #[test]
    fn test_report_prefix() {
        let input = TempDir::with_prefix("temp").unwrap();
        let output = TempDir::with_prefix("temp").unwrap();
        let file = write_test_locus(input.path());
        let files = AlignmentDistance::new(
            &InputFmt::Fasta,
            &DataType::Dna,
            &DistanceModel::Uncorrected,
            output.path(),
        )
        .compute(&[file], Some("test"));
        assert_eq!(files.report, output.path().join("test_report.json"));
        assert!(files.report.is_file());
    }

    #[test]
    #[should_panic(expected = "not valid")]
    fn test_invalid_model() {
        let output = TempDir::with_prefix("temp").unwrap();
        AlignmentDistance::new(
            &InputFmt::Nexus,
            &DataType::Aa,
            &DistanceModel::Kimura2P,
            output.path(),
        )
        .compute(&[], None);
    }
}
