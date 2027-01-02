//! Unified, reproducible `report.json` provenance, statistics, verification,
//! rerun, workflow lineage, and publication methods export.

pub mod batch;
pub mod checksum;
pub mod compat;
pub mod edit;
mod format;
pub mod history;
pub mod lineage;
pub mod methods;
pub mod paths;
pub mod rerun;
pub mod spec;
pub mod stats;
pub mod verify;
pub mod workflow;

use std::collections::{BTreeMap, HashMap};
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Context, Result};
use chrono::{SecondsFormat, Utc};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sysinfo::{CpuRefreshKind, System};

use crate::compute::ComputeDeviceInfo;
use crate::helper::utils;

use format::ReportFormatter;
use history::HistoryRecord;

pub use checksum::{Checksum, ChecksumAlgorithm, ChecksumMode};
pub use history::HistoryStore;
pub use lineage::ParentReportRef;
pub use spec::{TaskKind, TaskParameters};
pub use stats::ReportStatistics;

/// Current schema version for the unified `report.json` envelope.
pub const SCHEMA_VERSION: u32 = 3;

/// Default file name of the unified JSON report.
pub const DEFAULT_REPORT_NAME: &str = "report.json";

/// Build the report path inside `output_dir`, prepending `prefix` if present.
pub fn report_path(output_dir: &Path, prefix: Option<&str>) -> PathBuf {
    match prefix.filter(|p| !p.is_empty()) {
        Some(prefix) => output_dir.join(format!("{}_{}", prefix, DEFAULT_REPORT_NAME)),
        None => output_dir.join(DEFAULT_REPORT_NAME),
    }
}

/// Frontend application that invoked `segul-core`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrontendInfo {
    pub name: String,
    pub version: String,
}

impl FrontendInfo {
    pub fn cli(version: impl Into<String>) -> Self {
        Self {
            name: String::from("segul-cli"),
            version: version.into(),
        }
    }

    pub fn gui(version: impl Into<String>) -> Self {
        Self {
            name: String::from("segui"),
            version: version.into(),
        }
    }

    pub fn python(version: impl Into<String>) -> Self {
        Self {
            name: String::from("pysegul"),
            version: version.into(),
        }
    }

    pub fn mcp(version: impl Into<String>) -> Self {
        Self {
            name: String::from("segul-mcp"),
            version: version.into(),
        }
    }

    pub fn core() -> Self {
        Self {
            name: String::from("segul-core"),
            version: utils::get_crate_version(),
        }
    }
}

impl Default for FrontendInfo {
    fn default() -> Self {
        Self::core()
    }
}

/// Host platform summary recorded for reproducibility.
///
/// Hardware fields are optional: they are left out when the system does not
/// report them, such as in some mobile sandboxes, and in reports older than
/// schema v3.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlatformInfo {
    pub os: String,
    pub arch: String,
    /// Threads used by the run.
    pub threads: usize,
    /// Operating system name and version, such as `Linux (Ubuntu 26.04)`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub os_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kernel_version: Option<String>,
    /// Target triple of the SEGUL build, such as `x86_64-unknown-linux-gnu`.
    #[serde(default)]
    pub target: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_model: Option<String>,
    /// Physical CPU cores in the machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_cores: Option<usize>,
    /// Total memory in bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_bytes: Option<u64>,
    /// Whether the task ran its computation on a GPU.
    #[serde(default)]
    pub gpu_accelerated: bool,
    /// GPU runtime backend (`wgpu`, `cuda`, or `hip`) when GPU-accelerated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_backend: Option<String>,
    /// GPU name when GPU-accelerated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_model: Option<String>,
}

impl PlatformInfo {
    /// Platform of the running process, without GPU details.
    pub fn current() -> Self {
        let mut info = host_platform().clone();
        info.threads = rayon::current_num_threads();
        info
    }

    /// Record the compute device a task used.
    pub fn set_compute_device(&mut self, device: &ComputeDeviceInfo) {
        self.gpu_accelerated = device.is_gpu;
        if device.is_gpu {
            self.gpu_backend = Some(device.backend.clone());
            self.gpu_model = Some(device.name.clone());
        } else {
            self.gpu_backend = None;
            self.gpu_model = None;
        }
    }
}

/// Hardware details that do not change while the process runs, read once.
fn host_platform() -> &'static PlatformInfo {
    static HOST: OnceLock<PlatformInfo> = OnceLock::new();
    HOST.get_or_init(|| {
        let (cpu_model, memory_bytes) = match System::new() {
            Ok(mut sys) => {
                sys.refresh_cpu_list(CpuRefreshKind::nothing());
                sys.refresh_memory();
                let cpu_model = sys
                    .cpus()
                    .first()
                    .map(|cpu| cpu.brand().trim().to_string())
                    .filter(|brand| !brand.is_empty());
                let memory_bytes = Some(sys.total_memory()).filter(|bytes| *bytes > 0);
                (cpu_model, memory_bytes)
            }
            Err(_) => (None, None),
        };
        PlatformInfo {
            os: std::env::consts::OS.to_string(),
            arch: std::env::consts::ARCH.to_string(),
            threads: 0,
            os_version: System::long_os_version()
                .ok()
                .filter(|v| !v.trim().is_empty()),
            kernel_version: System::kernel_version()
                .ok()
                .filter(|v| !v.trim().is_empty()),
            target: env!("SEGUL_BUILD_TARGET").to_string(),
            cpu_model,
            cpu_cores: System::physical_core_count()
                .ok()
                .filter(|cores| *cores > 0),
            memory_bytes,
            gpu_accelerated: false,
            gpu_backend: None,
            gpu_model: None,
        }
    })
}

/// How primary inputs were supplied by the user.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SourceMode {
    #[default]
    Files,
    Dir,
}

/// Context passed by CLI, SEGUI, or PySEGUL into `segul-core` tasks.
#[derive(Debug, Clone)]
pub struct ReportContext {
    pub frontend: FrontendInfo,
    pub checksum_mode: ChecksumMode,
    pub checksum_algorithm: ChecksumAlgorithm,
    pub source_mode: SourceMode,
    pub input_dir: Option<PathBuf>,
    /// Where completed runs are recorded. `None` records nothing.
    pub history: Option<HistoryStore>,
}

impl Default for ReportContext {
    fn default() -> Self {
        Self {
            frontend: FrontendInfo::core(),
            checksum_mode: ChecksumMode::from_env(),
            checksum_algorithm: ChecksumAlgorithm::from_env(),
            source_mode: SourceMode::Files,
            input_dir: None,
            history: None,
        }
    }
}

impl ReportContext {
    /// Uses the default [`ChecksumAlgorithm`].
    pub fn new(frontend: FrontendInfo, checksum_mode: ChecksumMode) -> Self {
        Self {
            frontend,
            checksum_mode,
            checksum_algorithm: ChecksumAlgorithm::from_env(),
            source_mode: SourceMode::Files,
            input_dir: None,
            history: None,
        }
    }

    pub fn with_checksum_algorithm(mut self, algorithm: ChecksumAlgorithm) -> Self {
        self.checksum_algorithm = algorithm;
        self
    }

    pub fn with_input_dir(mut self, dir: Option<PathBuf>) -> Self {
        if let Some(d) = dir {
            self.source_mode = SourceMode::Dir;
            self.input_dir = Some(d);
        }
        self
    }

    /// Record completed runs in `history`.
    pub fn with_history(mut self, history: Option<HistoryStore>) -> Self {
        self.history = history;
        self
    }
}

/// Metadata for a primary input file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileRecord {
    pub path: String,
    pub size_bytes: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blake3: Option<String>,
}

/// Metadata for a secondary input file (BED, partition, group map, ID list, etc.).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuxFileRecord {
    pub role: String,
    pub path: String,
    pub size_bytes: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blake3: Option<String>,
}

/// Metadata for a written output file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutputFileRecord {
    pub role: String,
    pub path: String,
    pub size_bytes: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blake3: Option<String>,
}

macro_rules! impl_checksum {
    ($($record:ty),+) => {$(
        impl $record {
            /// The recorded checksum, if any.
            pub fn checksum(&self) -> Option<Checksum> {
                Checksum::from_fields(&self.sha256, &self.blake3)
            }
        }
    )+};
}

impl_checksum!(
    FileRecord,
    AuxFileRecord,
    OutputFileRecord,
    spec::EditedSource
);

/// Input manifest inside `report.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InputManifest {
    pub source_mode: SourceMode,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_dir: Option<String>,
    pub base_dir: String,
    pub primary: Vec<FileRecord>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub auxiliary: Vec<AuxFileRecord>,
}

/// Output manifest inside `report.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutputManifest {
    pub output_dir: String,
    pub files: Vec<OutputFileRecord>,
}

/// Provenance and execution metadata inside `report.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunMetadata {
    pub segul_core_version: String,
    pub frontend: FrontendInfo,
    pub timestamp_utc: String,
    pub elapsed_ms: u64,
    pub platform: PlatformInfo,
    pub checksum_mode: ChecksumMode,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checksum_algorithm: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parent_reports: Vec<ParentReportRef>,
}

impl RunMetadata {
    /// Algorithm of the recorded checksums, or `None` when they were off.
    pub fn checksum_algorithm(&self) -> Option<ChecksumAlgorithm> {
        if self.checksum_mode == ChecksumMode::None {
            return None;
        }
        // Names from newer versions are unknown.
        self.checksum_algorithm.as_deref()?.parse().ok()
    }

    /// Checksum mode and algorithm for display, such as `all (SHA-256)`.
    pub fn checksum_label(&self) -> String {
        match self.checksum_algorithm() {
            Some(algorithm) => format!("{} ({})", self.checksum_mode, algorithm.label()),
            None => self.checksum_mode.to_string(),
        }
    }
}

/// A `report.json` written to disk, with its path and contents.
#[derive(Debug, Clone, PartialEq)]
pub struct WrittenReport {
    /// Where the report was written.
    pub path: PathBuf,
    /// The report as written.
    pub report: RunReport,
}

impl From<(PathBuf, RunReport)> for WrittenReport {
    fn from((path, report): (PathBuf, RunReport)) -> Self {
        Self { path, report }
    }
}

/// Unified Schema v3 JSON report emitted by every SEGUL operation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunReport {
    pub schema_version: u32,
    pub kind: TaskKind,
    pub run: RunMetadata,
    pub inputs: InputManifest,
    pub parameters: Value,
    pub outputs: OutputManifest,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub statistics: Option<Value>,
}

impl RunReport {
    /// Load a `RunReport` (schema v2 or later) from disk.
    pub fn from_path(path: &Path) -> Result<Self> {
        let text = fs::read_to_string(path)
            .with_context(|| format!("Failed reading {}", path.display()))?;
        Self::from_json(&text).with_context(|| format!("Failed parsing {}", path.display()))
    }

    /// Parse a `RunReport` (schema v2 or later) from a JSON string.
    pub fn from_json(json: &str) -> Result<Self> {
        let report: Self = serde_json::from_str(json)?;
        if report.schema_version < 2 {
            anyhow::bail!(
                "Unsupported report schema version {}",
                report.schema_version
            );
        }
        Ok(report)
    }

    pub fn to_json(&self) -> Result<String> {
        Ok(serde_json::to_string(self)?)
    }

    /// The JSON written to `report.json`: indented, with each list entry on
    /// one line.
    pub fn to_json_pretty(&self) -> Result<String> {
        let mut json = Vec::new();
        self.write_json(&mut json)?;
        Ok(String::from_utf8(json)?)
    }

    /// Write formatted JSON to `path`, creating parent directories if needed.
    pub fn write(&self, path: &Path) -> Result<()> {
        self.content(self.statistics.as_ref()).write(path)
    }

    fn write_json<W: Write>(&self, writer: W) -> Result<()> {
        self.content(self.statistics.as_ref()).write_json(writer)
    }

    /// The report with `statistics` in place of its own.
    fn content<'a, S: Serialize>(&'a self, statistics: Option<&'a S>) -> ReportContent<'a, S> {
        ReportContent {
            schema_version: self.schema_version,
            kind: self.kind,
            run: &self.run,
            inputs: &self.inputs,
            parameters: &self.parameters,
            outputs: &self.outputs,
            statistics,
        }
    }

    /// Parse `parameters` into a strongly typed [`TaskParameters`] variant.
    pub fn typed_parameters(&self) -> Result<TaskParameters> {
        TaskParameters::from_json_value(self.kind, &self.parameters)
    }

    /// Parse `statistics` into a strongly typed [`ReportStatistics`] variant.
    pub fn typed_statistics(&self) -> Result<Option<ReportStatistics>> {
        match &self.statistics {
            Some(val) if !val.is_null() => {
                ReportStatistics::from_json_value(self.kind, val).map(Some)
            }
            _ => Ok(None),
        }
    }

    /// Append additional output files (such as CLI/PySEGUL `--plot` charts) and
    /// preserve deterministic ordering.
    pub fn append_outputs(&mut self, extra: &[(&str, PathBuf)], output_dir: &Path) -> Result<()> {
        if extra.is_empty() {
            return Ok(());
        }
        let algorithm = self.run.checksum_mode.includes_outputs().then(|| {
            self.run
                .checksum_algorithm()
                .unwrap_or_else(ChecksumAlgorithm::from_env)
        });
        let records = build_output_records(extra, output_dir, algorithm)?;
        for rec in records {
            if !self
                .outputs
                .files
                .iter()
                .any(|existing| existing.path == rec.path && existing.role == rec.role)
            {
                self.outputs.files.push(rec);
            }
        }
        self.outputs
            .files
            .sort_by(|a, b| alphanumeric_sort::compare_str(&a.path, &b.path));
        Ok(())
    }

    /// Names of output files in `output_dir` that differ from those of `other`.
    pub(crate) fn changed_outputs(&self, other: &Self, output_dir: &Path) -> Vec<String> {
        let before: HashMap<&str, &OutputFileRecord> = other
            .outputs
            .files
            .iter()
            .map(|file| (file.path.as_str(), file))
            .collect();
        self.outputs
            .files
            .iter()
            .filter(|file| {
                before.get(file.path.as_str()).is_none_or(|old| {
                    match (file.checksum(), old.checksum()) {
                        (Some(new), Some(old)) => {
                            !old.is_of(&paths::resolve_portable_path(output_dir, &file.path), &new)
                        }
                        _ => file.size_bytes != old.size_bytes,
                    }
                })
            })
            .map(|file| file.path.clone())
            .collect()
    }

    /// Check whether `path` is a `RunReport` JSON file (schema v2 or later).
    pub fn is_run_report_file(path: &Path) -> bool {
        Self::from_path(path).is_ok()
    }
}

/// The fields of a [`RunReport`], with statistics of any type. Large ones are
/// written from here, without a copy as a JSON [`Value`].
#[derive(Serialize)]
struct ReportContent<'a, S: Serialize> {
    schema_version: u32,
    kind: TaskKind,
    run: &'a RunMetadata,
    inputs: &'a InputManifest,
    parameters: &'a Value,
    outputs: &'a OutputManifest,
    #[serde(skip_serializing_if = "Option::is_none")]
    statistics: Option<&'a S>,
}

impl<S: Serialize> ReportContent<'_, S> {
    fn write(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)
                .with_context(|| format!("Failed creating {}", parent.display()))?;
        }
        self.write_file(path)
            .with_context(|| format!("Failed writing {}", path.display()))
    }

    fn write_file(&self, path: &Path) -> Result<()> {
        let mut file = BufWriter::new(File::create(path)?);
        self.write_json(&mut file)?;
        file.flush()?;
        Ok(())
    }

    fn write_json<W: Write>(&self, writer: W) -> Result<()> {
        let mut serializer =
            serde_json::Serializer::with_formatter(writer, ReportFormatter::default());
        self.serialize(&mut serializer)?;
        Ok(())
    }
}

/// Builder that collects inputs, parameters, outputs, checksums, lineage, and
/// statistics to write a [`RunReport`].
pub struct RunReportBuilder {
    kind: TaskKind,
    ctx: ReportContext,
    started_at: Instant,
    primary: Vec<PathBuf>,
    auxiliary: Vec<(String, PathBuf)>,
    parameters: Value,
    output_dir: PathBuf,
    outputs: Vec<(String, PathBuf)>,
    statistics: Option<Value>,
    compute_device: Option<ComputeDeviceInfo>,
    links_same_folder: bool,
}

impl RunReportBuilder {
    pub fn new(kind: TaskKind, ctx: &ReportContext) -> Self {
        Self {
            kind,
            ctx: ctx.clone(),
            started_at: Instant::now(),
            primary: Vec::new(),
            auxiliary: Vec::new(),
            parameters: Value::Object(Default::default()),
            output_dir: PathBuf::from("."),
            outputs: Vec::new(),
            statistics: None,
            compute_device: None,
            links_same_folder: false,
        }
    }

    pub fn primary_inputs(mut self, files: &[PathBuf]) -> Self {
        self.primary = files.to_vec();
        alphanumeric_sort::sort_path_slice(&mut self.primary);
        self
    }

    pub fn auxiliary_inputs<I, S>(mut self, aux: I) -> Self
    where
        I: IntoIterator<Item = (S, PathBuf)>,
        S: Into<String>,
    {
        self.auxiliary = aux.into_iter().map(|(r, p)| (r.into(), p)).collect();
        self.auxiliary.sort_by(|a, b| {
            a.0.cmp(&b.0)
                .then_with(|| alphanumeric_sort::compare_path(&a.1, &b.1))
        });
        self
    }

    pub fn parameters<T: Serialize>(mut self, params: &T) -> Result<Self> {
        self.parameters = serde_json::to_value(params).context("Failed serializing parameters")?;
        Ok(self)
    }

    pub fn outputs<I, S>(mut self, output_dir: &Path, files: I) -> Self
    where
        I: IntoIterator<Item = (S, PathBuf)>,
        S: Into<String>,
    {
        self.output_dir = output_dir.to_path_buf();
        self.outputs = files.into_iter().map(|(r, p)| (r.into(), p)).collect();
        self
    }

    pub fn statistics<T: Serialize>(mut self, stats: &T) -> Result<Self> {
        self.statistics = Some(serde_json::to_value(stats).context("Failed serializing stats")?);
        Ok(self)
    }

    pub fn statistics_value(mut self, stats: Value) -> Self {
        self.statistics = Some(stats);
        self
    }

    /// Record the compute device the task used, so the report shows whether
    /// it ran on a GPU.
    pub fn compute_device(mut self, device: &ComputeDeviceInfo) -> Self {
        self.compute_device = Some(device.clone());
        self
    }

    /// Build the [`RunReport`], computing any requested checksums and
    /// parent lineage links.
    pub fn build(self) -> Result<RunReport> {
        let elapsed_ms = self.started_at.elapsed().as_millis() as u64;
        let timestamp_utc = Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true);
        let base_dir = paths::common_base_dir(&self.primary);
        let hash_inputs = self.ctx.checksum_mode.includes_inputs();
        let algorithm = self.ctx.checksum_algorithm;

        let primary_hashes = if hash_inputs {
            Some(checksum::hash_files(&self.primary, algorithm)?)
        } else {
            None
        };
        let mut input_hash_map: HashMap<PathBuf, Checksum> = HashMap::new();
        if let Some(hashes) = &primary_hashes {
            input_hash_map.extend(hashes_by_path(&self.primary, hashes));
        }
        let primary_records: Vec<FileRecord> = self
            .primary
            .par_iter()
            .enumerate()
            .map(|(idx, path)| {
                let (sha256, blake3) = checksum_fields(&primary_hashes, idx);
                FileRecord {
                    path: paths::relative_posix(path, &base_dir),
                    size_bytes: file_size(path),
                    sha256,
                    blake3,
                }
            })
            .collect();

        let aux_paths: Vec<PathBuf> = self.auxiliary.iter().map(|(_, p)| p.clone()).collect();
        let aux_hashes = if hash_inputs {
            Some(checksum::hash_files(&aux_paths, algorithm)?)
        } else {
            None
        };
        if let Some(hashes) = &aux_hashes {
            input_hash_map.extend(hashes_by_path(&aux_paths, hashes));
        }
        let aux_records: Vec<AuxFileRecord> = self
            .auxiliary
            .par_iter()
            .enumerate()
            .map(|(idx, (role, path))| {
                let (sha256, blake3) = checksum_fields(&aux_hashes, idx);
                AuxFileRecord {
                    role: role.clone(),
                    path: paths::relative_posix(path, &base_dir),
                    size_bytes: file_size(path),
                    sha256,
                    blake3,
                }
            })
            .collect();

        let output_pairs: Vec<(&str, PathBuf)> = self
            .outputs
            .iter()
            .filter(|(_, p)| !lineage::is_report_filename(p))
            .map(|(r, p)| (r.as_str(), p.clone()))
            .collect();
        let output_algorithm = self
            .ctx
            .checksum_mode
            .includes_outputs()
            .then_some(algorithm);
        let mut output_records =
            build_output_records(&output_pairs, &self.output_dir, output_algorithm)?;
        output_records.sort_by(|a, b| alphanumeric_sort::compare_str(&a.path, &b.path));

        let parent_reports = lineage::find_parent_reports(
            &self.primary,
            &aux_paths,
            &self.output_dir,
            &base_dir,
            &input_hash_map,
            self.links_same_folder,
        );

        let inputs = InputManifest {
            source_mode: self.ctx.source_mode,
            input_dir: self.ctx.input_dir.as_deref().map(paths::to_posix_string),
            base_dir: paths::to_posix_string(&base_dir),
            primary: primary_records,
            auxiliary: aux_records,
        };
        let outputs = OutputManifest {
            output_dir: paths::to_posix_string(&self.output_dir),
            files: output_records,
        };
        let mut platform = PlatformInfo::current();
        if let Some(device) = &self.compute_device {
            platform.set_compute_device(device);
        }
        let run = RunMetadata {
            segul_core_version: utils::get_crate_version(),
            frontend: self.ctx.frontend,
            timestamp_utc,
            elapsed_ms,
            platform,
            checksum_mode: self.ctx.checksum_mode,
            checksum_algorithm: (self.ctx.checksum_mode != ChecksumMode::None)
                .then(|| algorithm.to_string()),
            parent_reports,
        };

        Ok(RunReport {
            schema_version: SCHEMA_VERSION,
            kind: self.kind,
            run,
            inputs,
            parameters: self.parameters,
            outputs,
            statistics: self.statistics,
        })
    }

    /// Build the report and write it to `report_path`.
    pub fn write_to(self, report_path: &Path) -> Result<RunReport> {
        let history = self.ctx.history.clone();
        let started_at = self.started_at;
        let report = self.build()?;
        report.write(report_path)?;
        record_history(history, &report, report_path, started_at.elapsed());
        Ok(report)
    }

    /// Build the report and write it to `report_path` with `statistics`.
    ///
    /// Uses less memory than [`Self::statistics`] with [`Self::write_to`] for
    /// large statistics, but does not return the report.
    pub fn write_with_statistics<T: Serialize>(
        self,
        report_path: &Path,
        statistics: &T,
    ) -> Result<()> {
        let history = self.ctx.history.clone();
        let started_at = self.started_at;
        let report = self.build()?;
        report.content(Some(statistics)).write(report_path)?;
        record_history(history, &report, report_path, started_at.elapsed());
        Ok(())
    }

    /// Build the report, write it to `report_path`, and return both.
    pub fn write_report(self, report_path: &Path) -> Result<WrittenReport> {
        let report = self.write_to(report_path)?;
        Ok(WrittenReport {
            path: report_path.to_path_buf(),
            report,
        })
    }
}

/// A report whose inputs were read, and its outputs not yet written, for
/// tasks that replace their input.
#[cfg(any(feature = "align", feature = "tree"))]
pub(crate) struct PendingReport {
    report: RunReport,
    output_dir: PathBuf,
    history: Option<HistoryStore>,
    started_at: Instant,
}

#[cfg(any(feature = "align", feature = "tree"))]
impl RunReportBuilder {
    /// Links earlier reports in the output folder too, for tasks that save
    /// beside their input.
    pub(crate) fn link_same_folder(mut self) -> Self {
        self.links_same_folder = true;
        self
    }

    /// Reads the inputs now. The outputs go in `output_dir`.
    pub(crate) fn read_inputs(mut self, output_dir: &Path) -> Result<PendingReport> {
        self.output_dir = output_dir.to_path_buf();
        let history = self.ctx.history.clone();
        let started_at = self.started_at;
        Ok(PendingReport {
            report: self.build()?,
            output_dir: output_dir.to_path_buf(),
            history,
            started_at,
        })
    }
}

#[cfg(any(feature = "align", feature = "tree"))]
impl PendingReport {
    /// The first input as the source of edits.
    pub(crate) fn source(&self, is_replaced: bool) -> spec::EditedSource {
        let file = self.report.inputs.primary.first();
        spec::EditedSource {
            sha256: file.and_then(|f| f.sha256.clone()),
            blake3: file.and_then(|f| f.blake3.clone()),
            size_bytes: file.map_or(0, |f| f.size_bytes),
            is_replaced,
        }
    }

    /// Adds the outputs and writes the report to `report_path`.
    pub(crate) fn finish<P: Serialize, S: Serialize>(
        mut self,
        params: &P,
        stats: &S,
        outputs: &[(&str, PathBuf)],
        report_path: &Path,
    ) -> Result<WrittenReport> {
        self.report.parameters =
            serde_json::to_value(params).context("Failed serializing parameters")?;
        self.report.statistics =
            Some(serde_json::to_value(stats).context("Failed serializing stats")?);
        self.report.append_outputs(outputs, &self.output_dir)?;
        self.report.run.elapsed_ms = self.started_at.elapsed().as_millis() as u64;
        self.report.write(report_path)?;
        let total = self.started_at.elapsed();
        record_history(self.history, &self.report, report_path, total);
        Ok(WrittenReport {
            path: report_path.to_path_buf(),
            report: self.report,
        })
    }
}

/// Add a run to `history`, if any. The run is done, so a failure only warns.
pub(crate) fn record_history(
    history: Option<HistoryStore>,
    report: &RunReport,
    report_path: &Path,
    total: Duration,
) {
    let Some(history) = history else { return };
    if let Err(err) = HistoryRecord::from_report(report, report_path, total)
        .and_then(|record| history.append(&record))
    {
        log::warn!("Failed saving run history: {err:#}");
    }
}

/// Size and modification time of a file.
type FileState = (u64, Option<SystemTime>);

/// Snapshot of files inside an output directory before running a transform task,
/// so only files created or modified by the run are recorded in `outputs.files`.
#[derive(Debug, Default)]
pub struct DirSnapshot {
    entries: BTreeMap<PathBuf, FileState>,
}

impl DirSnapshot {
    /// Capture existing files in `dir` (empty snapshot if `dir` does not exist yet).
    pub fn capture(dir: &Path) -> Self {
        if !dir.is_dir() {
            return Self::default();
        }
        let entries = walk_files(dir)
            .into_par_iter()
            .filter_map(|path| file_state(&path).map(|state| (path, state)))
            .collect();
        Self { entries }
    }

    /// Return sorted files in `dir` that were created or modified since `capture`,
    /// ignoring any report JSON files.
    pub fn written_files(&self, dir: &Path) -> Vec<PathBuf> {
        if !dir.is_dir() {
            return Vec::new();
        }
        let mut written: Vec<PathBuf> = walk_files(dir)
            .into_par_iter()
            .filter(|path| !lineage::is_report_filename(path))
            .filter(|path| match self.entries.get(path) {
                None => true,
                Some(prev) => file_state(path).is_some_and(|current| current != *prev),
            })
            .collect();
        alphanumeric_sort::sort_path_slice(&mut written);
        written
    }
}

/// Convenience helper for transform/utility tasks to write `report.json`
/// after capturing outputs via [`DirSnapshot`] or explicit file lists.
#[allow(clippy::too_many_arguments)]
pub fn write_task_report<P: Serialize, S: Serialize>(
    ctx: &ReportContext,
    kind: TaskKind,
    primary_inputs: &[PathBuf],
    auxiliary_inputs: Vec<(&str, PathBuf)>,
    params: &P,
    output_dir: &Path,
    output_files: Vec<(&str, PathBuf)>,
    stats: Option<&S>,
    prefix: Option<&str>,
) -> Result<(PathBuf, RunReport)> {
    let mut builder = RunReportBuilder::new(kind, ctx)
        .primary_inputs(primary_inputs)
        .auxiliary_inputs(auxiliary_inputs)
        .parameters(params)?
        .outputs(output_dir, output_files);
    if let Some(stats) = stats {
        builder = builder.statistics(stats)?;
    }
    let path = report_path(output_dir, prefix);
    let report = builder.write_to(&path)?;
    Ok((path, report))
}

fn build_output_records(
    files: &[(&str, PathBuf)],
    output_dir: &Path,
    algorithm: Option<ChecksumAlgorithm>,
) -> Result<Vec<OutputFileRecord>> {
    let paths: Vec<PathBuf> = files.iter().map(|(_, p)| p.clone()).collect();
    let hashes = algorithm
        .map(|algorithm| checksum::hash_files(&paths, algorithm))
        .transpose()?;
    let records = files
        .par_iter()
        .enumerate()
        .map(|(idx, (role, path))| {
            let (sha256, blake3) = checksum_fields(&hashes, idx);
            OutputFileRecord {
                role: (*role).to_string(),
                path: paths::relative_posix(path, output_dir),
                size_bytes: file_size(path),
                sha256,
                blake3,
            }
        })
        .collect();
    Ok(records)
}

/// The `sha256` and `blake3` fields of file `idx`.
fn checksum_fields(
    hashes: &Option<Vec<Option<Checksum>>>,
    idx: usize,
) -> (Option<String>, Option<String>) {
    let Some(checksum) = hashes.as_ref().and_then(|h| h[idx].as_ref()) else {
        return (None, None);
    };
    (
        checksum.digest_of(ChecksumAlgorithm::Sha256),
        checksum.digest_of(ChecksumAlgorithm::Blake3),
    )
}

/// Pair each hash with the canonical path of its file.
fn hashes_by_path(files: &[PathBuf], hashes: &[Option<Checksum>]) -> Vec<(PathBuf, Checksum)> {
    files
        .par_iter()
        .zip(hashes)
        .filter_map(|(path, hash)| Some((lineage::canonical_or_normalized(path), hash.clone()?)))
        .collect()
}

fn file_state(path: &Path) -> Option<FileState> {
    let meta = fs::metadata(path).ok()?;
    Some((meta.len(), meta.modified().ok()))
}

fn file_size(path: &Path) -> u64 {
    fs::metadata(path).map(|m| m.len()).unwrap_or(0)
}

fn walk_files(dir: &Path) -> Vec<PathBuf> {
    walkdir::WalkDir::new(dir)
        .into_iter()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_file())
        .map(|e| e.into_path())
        .collect()
}

#[cfg(test)]
mod test {
    use super::*;

    fn report_json(version: u32, platform: &str) -> String {
        format!(
            r#"{{
                "schema_version": {version},
                "kind": "align.summary",
                "run": {{
                    "segul_core_version": "0.25.0",
                    "frontend": {{ "name": "segul-cli", "version": "0.25.0" }},
                    "timestamp_utc": "2026-12-09T18:00:00Z",
                    "elapsed_ms": 10,
                    "platform": {platform},
                    "checksum_mode": "none"
                }},
                "inputs": {{ "source_mode": "files", "base_dir": ".", "primary": [] }},
                "parameters": {{}},
                "outputs": {{ "output_dir": "out", "files": [] }},
                "statistics": {{ "total": 1 }}
            }}"#
        )
    }

    #[test]
    fn test_current_platform_records_host() {
        let info = PlatformInfo::current();
        assert!(!info.target.is_empty());
        assert!(info.threads >= 1);
        assert!(!info.gpu_accelerated);
        assert!(info.gpu_model.is_none());
        if cfg!(any(target_os = "linux", target_os = "macos")) {
            assert!(info.memory_bytes.is_some_and(|bytes| bytes > 0));
            assert!(info.cpu_cores.is_some_and(|cores| cores >= 1));
        }
    }

    #[test]
    fn test_v2_report_without_hardware_reads() {
        let platform = r#"{ "os": "linux", "arch": "x86_64", "threads": 8 }"#;
        let json = report_json(2, platform);
        let report = RunReport::from_json(&json).unwrap();
        assert_eq!(report.schema_version, 2);
        let info = &report.run.platform;
        assert_eq!(info.threads, 8);
        assert!(info.target.is_empty());
        assert!(info.cpu_model.is_none());
        assert!(info.memory_bytes.is_none());
        assert!(!info.gpu_accelerated);
        let stats: Value = compat::parse_report_payload(&json).unwrap();
        assert_eq!(stats["total"], 1);
    }

    #[test]
    fn test_compute_device_sets_gpu_fields() {
        let mut info = PlatformInfo::current();
        info.set_compute_device(&ComputeDeviceInfo {
            backend: String::from("wgpu"),
            name: String::from("Test GPU"),
            is_gpu: true,
        });
        assert!(info.gpu_accelerated);
        assert_eq!(info.gpu_backend.as_deref(), Some("wgpu"));
        assert_eq!(info.gpu_model.as_deref(), Some("Test GPU"));

        info.set_compute_device(&ComputeDeviceInfo {
            backend: String::from("cpu"),
            name: String::from("CPU (rayon)"),
            is_gpu: false,
        });
        assert!(!info.gpu_accelerated);
        assert!(info.gpu_backend.is_none());
        assert!(info.gpu_model.is_none());
        let json = serde_json::to_value(&info).unwrap();
        assert!(json.get("gpu_model").is_none());
        assert_eq!(json["gpu_accelerated"], false);
    }

    #[test]
    fn test_new_report_uses_current_schema() {
        let dir = std::env::temp_dir().join("segul-report-schema-test");
        let report = RunReportBuilder::new(TaskKind::AlignSummary, &ReportContext::default())
            .outputs(&dir, Vec::<(String, PathBuf)>::new())
            .compute_device(&ComputeDeviceInfo {
                backend: String::from("cuda"),
                name: String::from("Test GPU"),
                is_gpu: true,
            })
            .build()
            .unwrap();
        assert_eq!(report.schema_version, SCHEMA_VERSION);
        assert_eq!(SCHEMA_VERSION, 3);
        assert_eq!(report.run.platform.gpu_backend.as_deref(), Some("cuda"));
    }

    #[test]
    fn test_write_with_statistics_matches_copy() {
        #[derive(Serialize)]
        struct Locus {
            name: &'static str,
            chars: BTreeMap<char, usize>,
            gc: Option<f64>,
        }
        let locus = |name, gc| Locus {
            name,
            chars: BTreeMap::from([('T', 2), ('A', 1)]),
            gc,
        };
        // JSON has no NaN, so both ways should write null.
        let statistics = [
            locus("b", Some(0.1)),
            locus("a", None),
            locus("c", Some(f64::NAN)),
        ];
        let dir = tempfile::TempDir::new().unwrap();
        let direct_path = dir.path().join("new").join("direct.json");
        let copied_path = dir.path().join("copied.json");
        let builder = || RunReportBuilder::new(TaskKind::AlignSummary, &ReportContext::default());
        builder()
            .write_with_statistics(&direct_path, &statistics)
            .unwrap();
        let returned = builder()
            .statistics(&statistics)
            .unwrap()
            .write_to(&copied_path)
            .unwrap();

        let direct = RunReport::from_path(&direct_path).unwrap();
        let copied = RunReport::from_path(&copied_path).unwrap();
        assert_eq!(copied, returned);
        assert_eq!(direct.statistics, copied.statistics);
        assert_eq!(direct.kind, copied.kind);
        assert_eq!(direct.outputs, copied.outputs);
        assert_eq!(direct.schema_version, SCHEMA_VERSION);
    }

    #[test]
    fn test_written_fields_match_run_report() {
        // `ReportContent` repeats the fields of `RunReport`.
        for stats in [None, Some(serde_json::json!({ "loci": [1, 2] }))] {
            let mut report = RunReportBuilder::new(TaskKind::TreeInfer, &ReportContext::default())
                .build()
                .unwrap();
            report.statistics = stats;
            let pretty: Value = serde_json::from_str(&report.to_json_pretty().unwrap()).unwrap();
            assert_eq!(pretty, serde_json::to_value(&report).unwrap());
        }
    }

    #[test]
    fn test_snapshot_finds_new_and_modified_files() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = |name: &str| dir.path().join(name);
        fs::create_dir(path("sub")).unwrap();
        for name in ["kept.txt", "edited.txt", "removed.txt"] {
            fs::write(path(name), "old").unwrap();
        }
        let snapshot = DirSnapshot::capture(dir.path());
        fs::write(path("edited.txt"), "longer").unwrap();
        fs::remove_file(path("removed.txt")).unwrap();
        fs::write(path("locus_10.txt"), "new").unwrap();
        fs::write(path("locus_2.txt"), "new").unwrap();
        fs::write(path("sub").join("nested.txt"), "new").unwrap();
        fs::write(path(DEFAULT_REPORT_NAME), "{}").unwrap();

        let written = snapshot.written_files(dir.path());
        let expected = [
            path("edited.txt"),
            path("locus_2.txt"),
            path("locus_10.txt"),
            path("sub").join("nested.txt"),
        ];
        assert_eq!(written, expected);
    }

    #[test]
    fn test_snapshot_of_missing_dir_is_empty() {
        let dir = tempfile::TempDir::new().unwrap();
        let missing = dir.path().join("missing");
        let snapshot = DirSnapshot::capture(&missing);
        assert!(snapshot.entries.is_empty());
        assert!(snapshot.written_files(&missing).is_empty());
    }

    #[test]
    fn test_changed_outputs_across_algorithms() {
        let dir = tempfile::TempDir::new().unwrap();
        let files = ["a.txt", "b.txt"].map(|name| dir.path().join(name));
        let build = |algorithm| {
            let ctx = ReportContext::new(FrontendInfo::core(), ChecksumMode::All)
                .with_checksum_algorithm(algorithm);
            RunReportBuilder::new(TaskKind::AlignConvert, &ctx)
                .outputs(dir.path(), files.iter().map(|p| ("text", p.clone())))
                .build()
                .unwrap()
        };
        files.iter().for_each(|f| fs::write(f, "old").unwrap());
        let before = build(ChecksumAlgorithm::Sha256);
        assert!(before.outputs.files.iter().all(|f| f.blake3.is_none()));
        // Same size, so only the checksum tells it apart.
        fs::write(&files[1], "new").unwrap();
        for algorithm in [ChecksumAlgorithm::Sha256, ChecksumAlgorithm::Blake3] {
            let after = build(algorithm);
            assert_eq!(after.changed_outputs(&before, dir.path()), ["b.txt"]);
        }
    }

    #[test]
    fn test_records_keep_order_size_and_hash() {
        let dir = tempfile::TempDir::new().unwrap();
        let input_dir = dir.path().join("in");
        fs::create_dir(&input_dir).unwrap();
        let files: Vec<PathBuf> = (1..=200)
            .map(|i| {
                let path = input_dir.join(format!("locus_{i}.txt"));
                fs::write(&path, "a".repeat(i)).unwrap();
                path
            })
            .collect();
        let ctx = ReportContext::new(FrontendInfo::core(), ChecksumMode::All);
        let report = RunReportBuilder::new(TaskKind::AlignConvert, &ctx)
            .primary_inputs(&files)
            .auxiliary_inputs([("ids", files[4].clone())])
            .outputs(dir.path(), files.iter().map(|p| ("alignment", p.clone())))
            .build()
            .unwrap();

        assert_eq!(report.inputs.primary.len(), files.len());
        assert_eq!(report.outputs.files.len(), files.len());
        for (i, file) in files.iter().enumerate() {
            let hash = Checksum::of_file(file, ChecksumAlgorithm::default()).unwrap();
            let name = format!("locus_{}.txt", i + 1);
            let input = &report.inputs.primary[i];
            assert_eq!(input.path, name);
            assert_eq!(input.size_bytes, i as u64 + 1);
            assert_eq!(input.checksum().as_ref(), Some(&hash));
            let output = &report.outputs.files[i];
            assert_eq!(output.path, format!("in/{name}"));
            assert_eq!(output.size_bytes, i as u64 + 1);
            assert_eq!(output.checksum().as_ref(), Some(&hash));
        }
        let aux = &report.inputs.auxiliary[0];
        assert_eq!((aux.path.as_str(), aux.size_bytes), ("locus_5.txt", 5));
        assert_eq!(aux.checksum(), report.inputs.primary[4].checksum());
    }
}
