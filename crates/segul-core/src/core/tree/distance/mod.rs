//! Pairwise phylogenetic tree distance computation.
//!
//! Supports Robinson-Foulds (`rf`), normalized Robinson-Foulds (`nrf`),
//! weighted Robinson-Foulds (`wrf`), and Kuhner-Felsenstein branch score (`kf`)
//! across all-vs-all, target-reference, and two-set comparisons.
//!
//! Identical-taxon collections pack splits into sorted CSR arrays for parallel
//! CPU (`rayon`) or optional GPU (`segul-gpu`) evaluation. Heterogeneous taxon
//! collections with `--allow-partial-taxa` project splits onto each pair's
//! shared taxa without reconstructing intermediate trees.

mod engine;
mod writer;

use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use colored::Colorize;
use rayon::prelude::*;

use crate::compute::{ComputeBackend, default_compute_backend};
use crate::core::tree::summary::{BurninSpec, RootedMode, TreeSubsample};
use crate::helper::progress::{self, ProgressReporter};
use crate::helper::utils;
use crate::parser::tree::{Tree, TreeFmt};
use crate::report::spec::{TaskKind, TreeDistanceParams, canonical};
use crate::report::stats::{TreeDistanceMetricSummary, TreeDistanceStats, ValueHistogram};
use crate::report::{DirSnapshot, ReportContext, RunReport, RunReportBuilder, report_path};
use crate::stats::distance::{DistanceSummary, MatrixTriangle};

const DEFAULT_PREFIX: &str = "tree_distance";
/// Most bars in each metric's distance histogram.
const METRIC_BINS: usize = 20;

/// Phylogenetic tree distance metric.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TreeDistanceMetric {
    /// Unweighted Robinson-Foulds symmetric difference.
    Rf,
    /// Normalized Robinson-Foulds distance in `[0.0, 1.0]`.
    NormalizedRf,
    /// Weighted Robinson-Foulds distance (L1 difference over split and tip lengths).
    WeightedRf,
    /// Kuhner-Felsenstein branch score distance (L2 difference over split and tip lengths).
    BranchScore,
}

impl TreeDistanceMetric {
    /// All supported metrics in canonical output order.
    pub const ALL: [Self; 4] = [
        Self::Rf,
        Self::NormalizedRf,
        Self::WeightedRf,
        Self::BranchScore,
    ];

    /// Canonical lowercase identifier used in CLI flags, CSVs, and `report.json`.
    pub fn canonical_str(self) -> &'static str {
        match self {
            Self::Rf => "rf",
            Self::NormalizedRf => "nrf",
            Self::WeightedRf => "wrf",
            Self::BranchScore => "kf",
        }
    }

    /// Concise display label for terminal logs and chart titles.
    pub fn label(self) -> &'static str {
        match self {
            Self::Rf => "RF",
            Self::NormalizedRf => "nRF",
            Self::WeightedRf => "wRF",
            Self::BranchScore => "KF",
        }
    }

    /// Whether computing this metric requires branch-length differences.
    pub fn requires_branch_lengths(self) -> bool {
        matches!(self, Self::WeightedRf | Self::BranchScore)
    }
}

impl fmt::Display for TreeDistanceMetric {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.canonical_str())
    }
}

impl FromStr for TreeDistanceMetric {
    type Err = String;

    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "rf" => Ok(Self::Rf),
            "nrf" | "normalized-rf" | "normalized_rf" => Ok(Self::NormalizedRf),
            "wrf" | "weighted-rf" | "weighted_rf" => Ok(Self::WeightedRf),
            "kf" | "branch-score" | "branch_score" => Ok(Self::BranchScore),
            _ => Err(format!(
                "'{}' is not a valid tree distance metric. Valid options: rf, nrf, wrf, kf",
                s
            )),
        }
    }
}

/// Parse a metric selector string (`"rf"`, `"nrf"`, `"wrf"`, `"kf"`, `"all"`,
/// or comma-separated combinations), deduplicating while preserving order.
pub fn parse_metric_selection(s: &str) -> Result<Vec<TreeDistanceMetric>> {
    let mut metrics = Vec::new();
    for raw in s.split(',') {
        let token = raw.trim().to_ascii_lowercase();
        if token.is_empty() {
            continue;
        }
        if token == "all" {
            for m in TreeDistanceMetric::ALL {
                if !metrics.contains(&m) {
                    metrics.push(m);
                }
            }
        } else {
            let m: TreeDistanceMetric = token.parse().map_err(anyhow::Error::msg)?;
            if !metrics.contains(&m) {
                metrics.push(m);
            }
        }
    }
    if metrics.is_empty() {
        bail!("At least one tree distance metric must be specified");
    }
    Ok(metrics)
}

/// Comparison mode for tree distance computation.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum TreeDistanceMode {
    /// Pairwise distances among all retained input trees.
    #[default]
    AllVsAll,
    /// Distance of every retained input tree against one reference target tree.
    Target,
    /// Pairwise distances between set A (primary inputs) and set B (`--against`).
    TwoSet,
}

impl TreeDistanceMode {
    /// Canonical identifier recorded in `report.json` and `summary.csv`.
    pub fn canonical_str(self) -> &'static str {
        match self {
            Self::AllVsAll => "all-vs-all",
            Self::Target => "target",
            Self::TwoSet => "two-set",
        }
    }
}

impl fmt::Display for TreeDistanceMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.canonical_str())
    }
}

/// Diagonal cell representation for square all-vs-all distance matrices.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum TreeMatrixDiagonal {
    /// Write `0` (or `0.000000`).
    #[default]
    Zero,
    /// Leave diagonal cells empty.
    Blank,
    /// Write `NA`.
    Na,
}

impl TreeMatrixDiagonal {
    /// Canonical lowercase identifier recorded in `report.json`.
    pub fn canonical_str(self) -> &'static str {
        match self {
            Self::Zero => "zero",
            Self::Blank => "blank",
            Self::Na => "na",
        }
    }
}

impl fmt::Display for TreeMatrixDiagonal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.canonical_str())
    }
}

impl FromStr for TreeMatrixDiagonal {
    type Err = String;

    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "zero" => Ok(Self::Zero),
            "blank" => Ok(Self::Blank),
            "na" => Ok(Self::Na),
            _ => Err(format!(
                "'{}' is not a valid matrix diagonal. Valid options: zero, blank, na",
                s
            )),
        }
    }
}

/// Configuration options for [`TreeDistance`] and in-memory tree distance calls.
#[derive(Debug, Clone)]
pub struct TreeDistanceOptions {
    pub metrics: Vec<TreeDistanceMetric>,
    pub target_tree: Option<PathBuf>,
    pub against_paths: Vec<PathBuf>,
    pub burnin: BurninSpec,
    /// Per-file subsampling after burn-in (tree files only).
    pub subsample: TreeSubsample,
    pub rooted_mode: RootedMode,
    pub allow_partial_taxa: bool,
    pub triangle: MatrixTriangle,
    pub diagonal: TreeMatrixDiagonal,
    pub long_format: bool,
}

impl Default for TreeDistanceOptions {
    fn default() -> Self {
        Self {
            metrics: vec![TreeDistanceMetric::Rf],
            target_tree: None,
            against_paths: Vec::new(),
            burnin: BurninSpec::Count(0),
            subsample: TreeSubsample::None,
            rooted_mode: RootedMode::Auto,
            allow_partial_taxa: false,
            triangle: MatrixTriangle::Full,
            diagonal: TreeMatrixDiagonal::Zero,
            long_format: false,
        }
    }
}

/// Metadata identifying one retained tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeEntryMeta {
    pub label: String,
    pub source_file: Option<String>,
    pub tree_index: usize,
}

/// Computed distances for a single pair of trees.
#[derive(Debug, Clone, PartialEq)]
pub struct TreePairDistance {
    pub index_a: usize,
    pub index_b: usize,
    pub shared_taxa: usize,
    pub splits_a: usize,
    pub splits_b: usize,
    pub shared_splits: usize,
    pub rf: Option<f64>,
    pub nrf: Option<f64>,
    pub wrf: Option<f64>,
    pub kf: Option<f64>,
}

impl TreePairDistance {
    /// Return the computed value for `metric`, if requested and defined.
    pub fn value(&self, metric: TreeDistanceMetric) -> Option<f64> {
        match metric {
            TreeDistanceMetric::Rf => self.rf,
            TreeDistanceMetric::NormalizedRf => self.nrf,
            TreeDistanceMetric::WeightedRf => self.wrf,
            TreeDistanceMetric::BranchScore => self.kf,
        }
    }
}

/// Complete in-memory tree distance result.
#[derive(Debug, Clone)]
pub struct TreeDistanceResult {
    pub mode: TreeDistanceMode,
    pub rooted: bool,
    pub labels_a: Vec<String>,
    pub labels_b: Vec<String>,
    pub entries_a: Vec<TreeEntryMeta>,
    pub pairs: Vec<TreePairDistance>,
    pub stats: TreeDistanceStats,
}

/// Output files written by [`TreeDistance::compute`].
#[derive(Debug, Clone)]
pub struct TreeDistanceFiles {
    /// Summary statistics across all computed metrics (`<prefix>_summary.csv`).
    pub summary: PathBuf,
    /// Per-metric distance matrix CSVs (all-vs-all and two-set modes).
    pub matrices: Vec<(TreeDistanceMetric, PathBuf)>,
    /// Per-tree target distances CSV (target mode).
    pub target_table: Option<PathBuf>,
    /// Long-format pairwise table CSV when `long_format` is enabled.
    pub pairwise_long: Option<PathBuf>,
    /// Unified `report.json` path, if written.
    pub report: Option<PathBuf>,
}

/// Compute all-vs-all distances on an in-memory slice of [`Tree`]s using CPU.
pub fn compute_tree_distances(
    trees: &[Tree],
    options: &TreeDistanceOptions,
) -> Result<TreeDistanceResult> {
    compute_tree_distances_with_compute(trees, options, default_compute_backend())
}

/// Compute all-vs-all distances on an in-memory slice of [`Tree`]s using `compute`.
pub fn compute_tree_distances_with_compute(
    trees: &[Tree],
    options: &TreeDistanceOptions,
    compute: Arc<dyn ComputeBackend>,
) -> Result<TreeDistanceResult> {
    validate_options(options, true)?;
    engine::compute_in_memory_all_vs_all(trees, options, compute)
}

/// Compute distances from each tree in `trees` against a single `target` tree.
pub fn compute_target_distances(
    trees: &[Tree],
    target: &Tree,
    options: &TreeDistanceOptions,
    compute: Arc<dyn ComputeBackend>,
) -> Result<TreeDistanceResult> {
    validate_options(options, true)?;
    engine::compute_in_memory_target(trees, target, options, compute)
}

/// Compute pairwise distances between `trees_a` and `trees_b`.
pub fn compute_two_set_distances(
    trees_a: &[Tree],
    trees_b: &[Tree],
    options: &TreeDistanceOptions,
    compute: Arc<dyn ComputeBackend>,
) -> Result<TreeDistanceResult> {
    validate_options(options, true)?;
    engine::compute_in_memory_two_set(trees_a, trees_b, options, compute)
}

/// Batch phylogenetic tree distance task across one or more tree files.
pub struct TreeDistance<'a> {
    input_fmt: &'a TreeFmt,
    options: TreeDistanceOptions,
    compute: Arc<dyn ComputeBackend>,
    report_context: ReportContext,
    progress: Option<&'a dyn ProgressReporter>,
}

impl<'a> TreeDistance<'a> {
    /// Create a new batch tree distance computation task.
    pub fn new(input_fmt: &'a TreeFmt, options: TreeDistanceOptions) -> Self {
        Self {
            input_fmt,
            options,
            compute: default_compute_backend(),
            report_context: ReportContext::default(),
            progress: None,
        }
    }

    /// Attach a compute backend (for example `segul-gpu`) to accelerate identical-taxa split pairs.
    pub fn with_compute(mut self, compute: Arc<dyn ComputeBackend>) -> Self {
        self.compute = compute;
        self
    }

    /// Attach frontend provenance and SHA-256 checksum settings for `report.json`.
    pub fn with_report_context(mut self, context: ReportContext) -> Self {
        self.report_context = context;
        self
    }

    /// Attach a [`ProgressReporter`] for per-file progress updates and cancellation.
    pub fn with_progress(mut self, reporter: &'a dyn ProgressReporter) -> Self {
        self.progress = Some(reporter);
        self
    }

    /// Compute tree distances for `files` and write outputs into `output` without `report.json`.
    ///
    /// Example:
    /// ```rust
    /// use std::path::PathBuf;
    /// use segul_core::core::tree::distance::{TreeDistance, TreeDistanceOptions};
    /// use segul_core::parser::tree::TreeFmt;
    /// use tempfile::TempDir;
    ///
    /// let files = vec![PathBuf::from("../../tests/files/trees/bootstrap_unrooted.nwk")];
    /// let output = TempDir::with_prefix("tree_dist_doc").unwrap();
    /// let written = TreeDistance::new(&TreeFmt::Auto, TreeDistanceOptions::default())
    ///     .compute(&files, output.path(), None)
    ///     .unwrap();
    /// assert!(written.summary.exists());
    /// assert_eq!(written.matrices.len(), 1);
    /// ```
    pub fn compute(
        &self,
        files: &[PathBuf],
        output: &Path,
        prefix: Option<&str>,
    ) -> Result<TreeDistanceFiles> {
        let (files_out, _) = self.run_inner(files, output, prefix, false)?;
        Ok(files_out)
    }

    /// Compute tree distances for `files`, write outputs, and emit a unified `report.json`.
    pub fn compute_with_report(
        &self,
        files: &[PathBuf],
        output: &Path,
        prefix: Option<&str>,
    ) -> Result<(TreeDistanceFiles, RunReport)> {
        let (files_out, report) = self.run_inner(files, output, prefix, true)?;
        Ok((files_out, report.expect("report requested")))
    }

    fn run_inner(
        &self,
        files: &[PathBuf],
        output: &Path,
        prefix: Option<&str>,
        write_report: bool,
    ) -> Result<(TreeDistanceFiles, Option<RunReport>)> {
        if files.is_empty() {
            bail!("No tree files provided for tree distance");
        }
        validate_options(&self.options, false)?;

        let mut sorted = files.to_vec();
        alphanumeric_sort::sort_path_slice(&mut sorted);
        for f in &sorted {
            if !f.is_file() {
                bail!("Input tree file not found: {}", f.display());
            }
        }

        let mut sorted_against = self.options.against_paths.clone();
        alphanumeric_sort::sort_path_slice(&mut sorted_against);
        for f in &sorted_against {
            if !f.is_file() {
                bail!("Comparison tree file not found: {}", f.display());
            }
        }
        if let Some(ref target_path) = self.options.target_tree
            && !target_path.is_file()
        {
            bail!("Target tree file not found: {}", target_path.display());
        }

        let mode = if self.options.target_tree.is_some() {
            TreeDistanceMode::Target
        } else if !sorted_against.is_empty() {
            TreeDistanceMode::TwoSet
        } else {
            TreeDistanceMode::AllVsAll
        };

        fs::create_dir_all(output)
            .with_context(|| format!("Failed creating output directory {}", output.display()))?;
        let snapshot = DirSnapshot::capture(output);

        let clean_prefix = prefix.filter(|p| !p.is_empty());
        let out_prefix = clean_prefix.unwrap_or(DEFAULT_PREFIX);
        let params = TreeDistanceParams {
            input_format: canonical::tree_fmt(self.input_fmt).to_string(),
            mode: mode.canonical_str().to_string(),
            metrics: self
                .options
                .metrics
                .iter()
                .map(|m| m.canonical_str().to_string())
                .collect(),
            burnin: self.options.burnin.to_string(),
            subsample: self.options.subsample.canonical_string(),
            rooted_mode: self.options.rooted_mode.canonical_str().to_string(),
            allow_partial_taxa: self.options.allow_partial_taxa,
            triangle: canonical::matrix_triangle(self.options.triangle).to_string(),
            diagonal: self.options.diagonal.canonical_str().to_string(),
            long_format: self.options.long_format,
            prefix: clean_prefix.map(str::to_string),
        };

        self.compute.reset_gpu_dispatches();
        let report_builder = if write_report {
            let mut b = RunReportBuilder::new(TaskKind::TreeDistance, &self.report_context)
                .primary_inputs(&sorted);
            if let Some(ref target_path) = self.options.target_tree {
                b = b.auxiliary_inputs([("target", target_path.clone())]);
            } else if !sorted_against.is_empty() {
                b = b.auxiliary_inputs(
                    sorted_against
                        .iter()
                        .map(|p| ("against", p.clone()))
                        .collect::<Vec<_>>(),
                );
            }
            Some(b.parameters(&params)?)
        } else {
            None
        };

        let spin = utils::set_spinner();
        spin.set_message("Computing phylogenetic tree distances...");

        let total_files = sorted.len() + sorted_against.len();
        progress::report_start(self.progress, total_files);
        progress::check_cancelled(self.progress)?;

        let (mut result, packed_trees) = engine::compute_from_files(
            &sorted,
            &sorted_against,
            *self.input_fmt,
            &self.options,
            Arc::clone(&self.compute),
            self.progress,
        )?;

        progress::report_stage(self.progress, "Writing tree distance outputs");
        let mut matrices = Vec::new();
        let mut target_table = None;
        match (result.mode, packed_trees) {
            (_, Some(trees)) => {
                let n = result.labels_a.len();
                for &metric in &self.options.metrics {
                    let path = output.join(format!("{out_prefix}_{}.csv", metric.canonical_str()));
                    let values = trees.all_vs_all(metric);
                    writer::write_square_matrix(
                        &path,
                        &result.labels_a,
                        |i, j| Some(values[engine::condensed_index(n, i.min(j), i.max(j))]),
                        metric,
                        self.options.triangle,
                        self.options.diagonal,
                    )?;
                    let pairs = values.len();
                    result
                        .stats
                        .metrics
                        .push(summarize_metric(metric, pairs, values));
                    matrices.push((metric, path));
                }
            }
            (TreeDistanceMode::AllVsAll, None) => {
                for &metric in &self.options.metrics {
                    let path = output.join(format!("{out_prefix}_{}.csv", metric.canonical_str()));
                    let n = result.labels_a.len();
                    let values = writer::square_values(n, &result.pairs, metric);
                    writer::write_square_matrix(
                        &path,
                        &result.labels_a,
                        |i, j| values[i * n + j],
                        metric,
                        self.options.triangle,
                        self.options.diagonal,
                    )?;
                    matrices.push((metric, path));
                }
            }
            (TreeDistanceMode::TwoSet, None) => {
                for &metric in &self.options.metrics {
                    let path = output.join(format!("{out_prefix}_{}.csv", metric.canonical_str()));
                    writer::write_rectangular_matrix(
                        &path,
                        &result.labels_a,
                        &result.labels_b,
                        &result.pairs,
                        metric,
                    )?;
                    matrices.push((metric, path));
                }
            }
            (TreeDistanceMode::Target, None) => {
                let path = output.join(format!("{out_prefix}_target.csv"));
                writer::write_target_table(
                    &path,
                    &result.entries_a,
                    &result.pairs,
                    &self.options.metrics,
                )?;
                target_table = Some(path);
            }
        }
        let summary_path = output.join(format!("{out_prefix}_summary.csv"));
        writer::write_summary_csv(&summary_path, &result.stats)?;

        let pairwise_long = if self.options.long_format {
            let path = output.join(format!("{out_prefix}_pairwise_long.csv"));
            writer::write_pairwise_long(
                &path,
                &result.labels_a,
                &result.labels_b,
                &result.pairs,
                &self.options.metrics,
            )?;
            Some(path)
        } else {
            None
        };

        spin.finish_with_message("Finished computing phylogenetic tree distances!\n");
        let files_out = TreeDistanceFiles {
            summary: summary_path,
            matrices,
            target_table,
            pairwise_long,
            report: None,
        };
        self.print_output_info(output, &result.stats, &files_out);

        let report_out = if let Some(builder) = report_builder {
            let written = snapshot.written_files(output);
            let rpath = report_path(output, clean_prefix);
            let report = builder
                .compute_device(&self.compute.used_device_info())
                .outputs(
                    output,
                    written.into_iter().map(|p| {
                        let role = classify_output_role(&p, &files_out);
                        (role, p)
                    }),
                )
                .statistics(&result.stats)?
                .write_to(&rpath)?;
            Some((rpath, report))
        } else {
            None
        };

        let (report_file, report_obj) = match report_out {
            Some((p, r)) => (Some(p), Some(r)),
            None => (None, None),
        };

        Ok((
            TreeDistanceFiles {
                report: report_file,
                ..files_out
            },
            report_obj,
        ))
    }

    fn print_output_info(
        &self,
        output: &Path,
        stats: &TreeDistanceStats,
        files_out: &TreeDistanceFiles,
    ) {
        log::info!("{}", "Output".yellow());
        log::info!("{:18}: {}", "Comparison mode", stats.mode);
        let metric_list: Vec<&str> = self.options.metrics.iter().map(|m| m.label()).collect();
        log::info!("{:18}: {}", "Metrics", metric_list.join(", "));
        let device_info = self.compute.used_device_info();
        if device_info.is_gpu {
            log::info!("{:18}: {}", "Compute device", device_info);
        }
        log::info!("{:18}: {}", "Trees (A)", utils::fmt_num(&stats.trees_a));
        if stats.trees_b > 0 {
            log::info!("{:18}: {}", "Trees (B)", utils::fmt_num(&stats.trees_b));
        }
        if stats.trees_thinned > 0 {
            log::info!(
                "{:18}: {}",
                "Trees thinned",
                utils::fmt_num(&stats.trees_thinned)
            );
        }
        log::info!("{:18}: {}", "Rooted", stats.rooted);
        log::info!("{:18}: {}", "Output dir", output.display());
        log::info!("{:18}: {}", "Summary", files_out.summary.display());
        for (metric, path) in &files_out.matrices {
            log::info!(
                "{:18}: {}",
                format!("{} matrix", metric.label()),
                path.display()
            );
        }
        if let Some(ref target) = files_out.target_table {
            log::info!("{:18}: {}", "Target table", target.display());
        }
        if let Some(ref long) = files_out.pairwise_long {
            log::info!("{:18}: {}", "Pairwise long", long.display());
        }
        print_metric_summaries(&stats.metrics);
        log::info!("");
    }
}

fn classify_output_role(path: &Path, files: &TreeDistanceFiles) -> &'static str {
    if path == files.summary {
        return "summary";
    }
    if files.target_table.as_deref() == Some(path) {
        return "target_table";
    }
    if files.pairwise_long.as_deref() == Some(path) {
        return "pairwise_long";
    }
    if let Some((metric, _)) = files.matrices.iter().find(|(_, p)| p == path) {
        return match metric {
            TreeDistanceMetric::Rf => "matrix_rf",
            TreeDistanceMetric::NormalizedRf => "matrix_nrf",
            TreeDistanceMetric::WeightedRf => "matrix_wrf",
            TreeDistanceMetric::BranchScore => "matrix_kf",
        };
    }
    "output"
}

fn print_metric_summaries(summaries: &[TreeDistanceMetricSummary]) {
    for s in summaries {
        if let (Some(mean), Some(min), Some(max)) = (s.mean, s.min, s.max) {
            log::info!(
                "{:18}: mean={:.4}, min={:.4}, max={:.4} ({} pairs)",
                s.metric.to_ascii_uppercase(),
                mean,
                min,
                max,
                utils::fmt_num(&s.pairs)
            );
        }
    }
}

fn validate_options(options: &TreeDistanceOptions, in_memory: bool) -> Result<()> {
    if options.metrics.is_empty() {
        bail!("At least one tree distance metric must be selected");
    }
    options.subsample.validate()?;
    if !in_memory && options.target_tree.is_some() && !options.against_paths.is_empty() {
        bail!("--target and --against cannot be used together");
    }
    Ok(())
}

/// Context fields summarized into [`TreeDistanceStats`].
pub(crate) struct StatsContext {
    pub(crate) mode: TreeDistanceMode,
    pub(crate) files_a: usize,
    pub(crate) files_b: usize,
    pub(crate) trees_a: usize,
    pub(crate) trees_b: usize,
    pub(crate) trees_burned_in: usize,
    pub(crate) trees_thinned: usize,
    pub(crate) ntax: usize,
    pub(crate) union_ntax: usize,
    pub(crate) rooted: bool,
    pub(crate) allow_partial_taxa: bool,
}

/// Summarize the defined `values` of `pairs` tree pairs, sorting them in place.
fn summarize_metric(
    metric: TreeDistanceMetric,
    pairs: usize,
    mut values: Vec<f64>,
) -> TreeDistanceMetricSummary {
    values.par_sort_unstable_by(f64::total_cmp);
    let summary = DistanceSummary::from_sorted(&values);
    TreeDistanceMetricSummary {
        metric: metric.canonical_str().to_string(),
        pairs,
        undefined_pairs: pairs - values.len(),
        min: summary.min,
        max: summary.max,
        mean: summary.mean,
        median: summary.median,
        sd: summary.sd,
        histogram: ValueHistogram::of(&values, METRIC_BINS),
    }
}

/// Build [`TreeDistanceStats`] from computed pairs.
pub(crate) fn build_stats(
    ctx: StatsContext,
    metrics: &[TreeDistanceMetric],
    pairs: &[TreePairDistance],
) -> TreeDistanceStats {
    let mean_shared_taxa = if pairs.is_empty() {
        None
    } else {
        let total: usize = pairs.iter().map(|p| p.shared_taxa).sum();
        Some(total as f64 / pairs.len() as f64)
    };

    let metric_summaries = metrics
        .iter()
        .map(|&metric| {
            let values: Vec<f64> = pairs.iter().filter_map(|p| p.value(metric)).collect();
            summarize_metric(metric, pairs.len(), values)
        })
        .collect();

    TreeDistanceStats {
        mode: ctx.mode.canonical_str().to_string(),
        files_a: ctx.files_a,
        files_b: ctx.files_b,
        trees_a: ctx.trees_a,
        trees_b: ctx.trees_b,
        trees_burned_in: ctx.trees_burned_in,
        trees_thinned: ctx.trees_thinned,
        ntax: ctx.ntax,
        union_ntax: ctx.union_ntax,
        rooted: ctx.rooted,
        allow_partial_taxa: ctx.allow_partial_taxa,
        mean_shared_taxa,
        metrics: metric_summaries,
    }
}
