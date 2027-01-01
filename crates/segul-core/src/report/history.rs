//! History of completed runs, kept as one JSON record per line.
//!
//! Records point to `report.json` files and hold the few numbers needed to
//! estimate run times. They never copy the contents of a report.

use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use chrono::{DateTime, Local, TimeDelta, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::{ChecksumAlgorithm, ChecksumMode, FrontendInfo, RunReport, TaskKind};

/// Current version of [`HistoryRecord`].
pub const HISTORY_VERSION: u32 = 1;

/// Default file name of the run history.
pub const HISTORY_FILE_NAME: &str = "history.jsonl";

/// Most runs kept in the history.
pub const MAX_HISTORY_RUNS: usize = 1000;

/// The history is trimmed once it grows past this size, so most runs only
/// append to it.
const TRIM_BYTES: u64 = 1024 * 1024;

/// Longest wait for another process that is updating the history.
const LOCK_TIMEOUT: Duration = Duration::from_secs(1);
const LOCK_RETRY: Duration = Duration::from_millis(5);

/// Fewest comparable runs needed to estimate a run time.
const MIN_ESTIMATE_RUNS: usize = 3;
/// Most comparable runs used, newest first.
const MAX_ESTIMATE_RUNS: usize = 20;
/// Largest difference in input size between comparable runs.
const MAX_SIZE_RATIO: f64 = 4.0;

/// A completed run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryRecord {
    pub version: u32,
    /// When the run finished.
    pub timestamp_utc: String,
    pub kind: TaskKind,
    pub frontend: FrontendInfo,
    pub segul_version: String,
    /// Absolute path of the `report.json` of the run.
    pub report_path: PathBuf,
    /// Time of the analysis, as `elapsed_ms` in the report.
    pub task_ms: u64,
    /// Time of the run, with checksums and report writing.
    pub total_ms: u64,
    /// Number and total size of primary and auxiliary inputs.
    pub input_files: usize,
    pub input_bytes: u64,
    pub threads: usize,
    pub checksum_mode: ChecksumMode,
    /// `None` when checksums were off, and in records of earlier versions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checksum_algorithm: Option<ChecksumAlgorithm>,
    pub gpu: bool,
    /// See [`settings_hash`].
    pub settings_hash: String,
}

impl HistoryRecord {
    /// Describe a run by its `report`, saved at `report_path`.
    pub fn from_report(report: &RunReport, report_path: &Path, total: Duration) -> Result<Self> {
        let inputs = &report.inputs;
        let sizes = inputs.primary.iter().map(|f| f.size_bytes);
        let aux_sizes = inputs.auxiliary.iter().map(|f| f.size_bytes);
        Ok(Self {
            version: HISTORY_VERSION,
            timestamp_utc: report.run.timestamp_utc.clone(),
            kind: report.kind,
            frontend: report.run.frontend.clone(),
            segul_version: report.run.segul_core_version.clone(),
            report_path: std::path::absolute(report_path)
                .with_context(|| format!("Failed resolving {}", report_path.display()))?,
            task_ms: report.run.elapsed_ms,
            total_ms: total.as_millis() as u64,
            input_files: inputs.primary.len() + inputs.auxiliary.len(),
            input_bytes: sizes.chain(aux_sizes).sum(),
            threads: report.run.platform.threads,
            checksum_mode: report.run.checksum_mode,
            checksum_algorithm: report.run.checksum_algorithm(),
            gpu: report.run.platform.gpu_accelerated,
            settings_hash: settings_hash(&report.parameters),
        })
    }

    /// Algorithm of the checksums. Earlier versions only had SHA-256.
    fn recorded_algorithm(&self) -> ChecksumAlgorithm {
        self.checksum_algorithm.unwrap_or(ChecksumAlgorithm::Sha256)
    }

    /// When the run finished, in local time.
    pub fn local_time(&self) -> String {
        match DateTime::parse_from_rfc3339(&self.timestamp_utc) {
            Ok(time) => time
                .with_timezone(&Local)
                .format("%Y-%m-%d %H:%M")
                .to_string(),
            Err(_) => self.timestamp_utc.clone(),
        }
    }
}

/// Short hash of task parameters, to find runs with the same settings. Output
/// prefixes are left out, because they do not affect run times.
pub fn settings_hash(parameters: &Value) -> String {
    let mut settings = parameters.clone();
    if let Value::Object(fields) = &mut settings {
        fields.remove("prefix");
    }
    let digest = Sha256::digest(settings.to_string().as_bytes());
    digest[..8].iter().map(|b| format!("{b:02x}")).collect()
}

/// A run to estimate the time of.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimeQuery {
    pub kind: TaskKind,
    pub input_bytes: u64,
    /// Settings to prefer, from [`settings_hash`].
    pub settings_hash: Option<String>,
    pub threads: usize,
    pub checksum_mode: ChecksumMode,
    pub checksum_algorithm: ChecksumAlgorithm,
    pub gpu: bool,
}

impl TimeQuery {
    /// Estimate the run time from `records`, sorted newest first.
    ///
    /// Returns `None` with fewer than three comparable runs. Times are scaled
    /// by input size, so they are approximate for tasks such as tree inference.
    pub fn estimate(&self, records: &[HistoryRecord]) -> Option<TimeEstimate> {
        let comparable: Vec<&HistoryRecord> =
            records.iter().filter(|r| self.is_comparable(r)).collect();
        let same_settings: Vec<&HistoryRecord> = comparable
            .iter()
            .copied()
            .filter(|r| Some(&r.settings_hash) == self.settings_hash.as_ref())
            .collect();
        let has_same_settings = same_settings.len() >= MIN_ESTIMATE_RUNS;
        let runs = if has_same_settings {
            same_settings
        } else {
            comparable
        };
        if runs.len() < MIN_ESTIMATE_RUNS {
            return None;
        }
        let mut times: Vec<f64> = runs
            .iter()
            .take(MAX_ESTIMATE_RUNS)
            .map(|r| r.total_ms as f64 * self.input_bytes as f64 / r.input_bytes as f64)
            .collect();
        times.sort_by(f64::total_cmp);
        let middle = times.len() / 2;
        let typical = if times.len().is_multiple_of(2) {
            (times[middle - 1] + times[middle]) / 2.0
        } else {
            times[middle]
        };
        Some(TimeEstimate {
            typical_ms: typical.round() as u64,
            low_ms: times[0].round() as u64,
            high_ms: times[times.len() - 1].round() as u64,
            runs: times.len(),
            same_settings: has_same_settings,
        })
    }

    fn is_comparable(&self, record: &HistoryRecord) -> bool {
        if self.input_bytes == 0 || record.input_bytes == 0 {
            return false;
        }
        let ratio = record.input_bytes as f64 / self.input_bytes as f64;
        record.kind == self.kind
            && record.threads == self.threads
            && record.checksum_mode == self.checksum_mode
            && (self.checksum_mode == ChecksumMode::None
                || record.recorded_algorithm() == self.checksum_algorithm)
            && record.gpu == self.gpu
            && (1.0 / MAX_SIZE_RATIO..=MAX_SIZE_RATIO).contains(&ratio)
    }
}

/// Approximate time of a run, from comparable runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimeEstimate {
    pub typical_ms: u64,
    pub low_ms: u64,
    pub high_ms: u64,
    /// Number of runs used.
    pub runs: usize,
    /// Whether the runs used the same settings.
    pub same_settings: bool,
}

/// Run history stored in a file that several processes can share.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryStore {
    path: PathBuf,
}

impl HistoryStore {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Add a run, dropping the oldest runs once the file grows large.
    pub fn append(&self, record: &HistoryRecord) -> Result<()> {
        let mut line = serde_json::to_string(record)?;
        line.push('\n');
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("Failed creating {}", parent.display()))?;
        }
        let _lock = self.lock()?;
        let size = self
            .append_line(&line)
            .with_context(|| format!("Failed writing {}", self.path.display()))?;
        if size > TRIM_BYTES {
            self.trim()?;
        }
        Ok(())
    }

    /// Runs in the history, newest first. Skips lines that cannot be read.
    pub fn list(&self) -> Result<Vec<HistoryRecord>> {
        Ok(self
            .read()?
            .lines()
            .rev()
            .filter_map(|line| serde_json::from_str(line).ok())
            .take(MAX_HISTORY_RUNS)
            .collect())
    }

    /// Remove all runs and return how many there were. Reports are kept.
    pub fn clear(&self) -> Result<usize> {
        self.retain(|_| false)
    }

    /// Remove runs that finished before `date` and return how many there
    /// were. Reports are kept.
    pub fn clear_before(&self, date: DateTime<Utc>) -> Result<usize> {
        self.retain(|line| {
            serde_json::from_str::<RecordTime>(line)
                .ok()
                .and_then(|r| DateTime::parse_from_rfc3339(&r.timestamp_utc).ok())
                .is_some_and(|time| time >= date)
        })
    }

    /// Remove runs older than `days` and return how many there were.
    pub fn clear_older_than(&self, days: u32) -> Result<usize> {
        let date = Utc::now()
            .checked_sub_signed(TimeDelta::days(i64::from(days)))
            .context("Failed finding the date to clear before")?;
        self.clear_before(date)
    }

    /// Estimate a run time from the history. See [`TimeQuery::estimate`].
    pub fn estimate(&self, query: &TimeQuery) -> Result<Option<TimeEstimate>> {
        Ok(query.estimate(&self.list()?))
    }

    /// Append `line` and return the new file size.
    fn append_line(&self, line: &str) -> std::io::Result<u64> {
        let mut file = OpenOptions::new()
            .read(true)
            .append(true)
            .create(true)
            .open(&self.path)?;
        let size = file.seek(SeekFrom::End(0))?;
        let mut text = String::with_capacity(line.len() + 1);
        // Keep a line cut short by a crash apart from the new one.
        if size > 0 {
            let mut last = [0];
            file.seek(SeekFrom::End(-1))?;
            file.read_exact(&mut last)?;
            if last[0] != b'\n' {
                text.push('\n');
            }
        }
        text.push_str(line);
        file.write_all(text.as_bytes())?;
        Ok(size + text.len() as u64)
    }

    fn read(&self) -> Result<String> {
        match fs::read(&self.path) {
            Ok(bytes) => Ok(String::from_utf8_lossy(&bytes).into_owned()),
            Err(err) if err.kind() == ErrorKind::NotFound => Ok(String::new()),
            Err(err) => Err(err).with_context(|| format!("Failed reading {}", self.path.display())),
        }
    }

    fn retain(&self, keep: impl Fn(&str) -> bool) -> Result<usize> {
        if !self.path.exists() {
            return Ok(0);
        }
        let _lock = self.lock()?;
        let text = self.read()?;
        let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
        let kept: Vec<&str> = lines.iter().copied().filter(|l| keep(l)).collect();
        let removed = lines.len() - kept.len();
        if removed > 0 {
            self.replace(&kept)?;
        }
        Ok(removed)
    }

    fn trim(&self) -> Result<()> {
        let text = self.read()?;
        let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
        if lines.len() > MAX_HISTORY_RUNS {
            self.replace(&lines[lines.len() - MAX_HISTORY_RUNS..])?;
        }
        Ok(())
    }

    /// Replace the history in one step, so readers never see part of it.
    fn replace(&self, lines: &[&str]) -> Result<()> {
        let temp = self.path.with_extension("tmp");
        let mut text = lines.join("\n");
        if !text.is_empty() {
            text.push('\n');
        }
        fs::write(&temp, text)
            .and_then(|_| fs::rename(&temp, &self.path))
            .with_context(|| format!("Failed updating {}", self.path.display()))
    }

    /// Lock the history until the returned file is dropped. The lock is a
    /// separate file, because trimming replaces the history.
    fn lock(&self) -> Result<File> {
        let path = self.path.with_extension("lock");
        let file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .with_context(|| format!("Failed opening {}", path.display()))?;
        let started_at = Instant::now();
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(file),
                Err(TryLockError::WouldBlock) if started_at.elapsed() < LOCK_TIMEOUT => {
                    thread::sleep(LOCK_RETRY);
                }
                Err(TryLockError::WouldBlock) => bail!("Run history is in use"),
                // Some network drives have no locks. Appends are still short.
                Err(TryLockError::Error(_)) => return Ok(file),
            }
        }
    }
}

/// The time of a record, readable in any record version.
#[derive(Deserialize)]
struct RecordTime {
    timestamp_utc: String,
}

#[cfg(test)]
mod test {
    use tempfile::TempDir;

    use super::*;
    use crate::report::{ReportContext, RunReportBuilder};

    fn record(total_ms: u64, input_bytes: u64) -> HistoryRecord {
        HistoryRecord {
            version: HISTORY_VERSION,
            timestamp_utc: String::from("2026-12-01T10:00:00Z"),
            kind: TaskKind::AlignSummary,
            frontend: FrontendInfo::core(),
            segul_version: String::from("1.0.0"),
            report_path: PathBuf::from("report.json"),
            task_ms: total_ms,
            total_ms,
            input_files: 1,
            input_bytes,
            threads: 8,
            checksum_mode: ChecksumMode::All,
            checksum_algorithm: None,
            gpu: false,
            settings_hash: String::from("a"),
        }
    }

    fn query(input_bytes: u64) -> TimeQuery {
        TimeQuery {
            kind: TaskKind::AlignSummary,
            input_bytes,
            settings_hash: Some(String::from("a")),
            threads: 8,
            checksum_mode: ChecksumMode::All,
            checksum_algorithm: ChecksumAlgorithm::Sha256,
            gpu: false,
        }
    }

    fn store(dir: &TempDir) -> HistoryStore {
        HistoryStore::new(dir.path().join("data").join(HISTORY_FILE_NAME))
    }

    #[test]
    fn test_list_newest_first() {
        let dir = TempDir::new().unwrap();
        let store = store(&dir);
        assert!(store.list().unwrap().is_empty());
        assert_eq!(store.clear().unwrap(), 0);
        for time in 1..=3 {
            store.append(&record(time, 10)).unwrap();
        }
        let times: Vec<u64> = store.list().unwrap().iter().map(|r| r.total_ms).collect();
        assert_eq!(times, [3, 2, 1]);
        assert_eq!(store.clear().unwrap(), 3);
        assert!(store.list().unwrap().is_empty());
    }

    #[test]
    fn test_damaged_line_loses_one_run() {
        let dir = TempDir::new().unwrap();
        let store = store(&dir);
        store.append(&record(1, 10)).unwrap();
        let mut text = fs::read_to_string(store.path()).unwrap();
        text.push_str("{\"version\":1,\"timest");
        fs::write(store.path(), text).unwrap();
        store.append(&record(2, 10)).unwrap();
        let times: Vec<u64> = store.list().unwrap().iter().map(|r| r.total_ms).collect();
        assert_eq!(times, [2, 1]);
    }

    #[test]
    fn test_trim_keeps_newest_runs() {
        let dir = TempDir::new().unwrap();
        let store = store(&dir);
        store.append(&record(0, 10)).unwrap();
        let line = fs::read_to_string(store.path()).unwrap();
        let count = TRIM_BYTES as usize / line.len() + 1;
        assert!(count > MAX_HISTORY_RUNS);
        fs::write(store.path(), line.repeat(count)).unwrap();
        store.append(&record(7, 10)).unwrap();
        let text = fs::read_to_string(store.path()).unwrap();
        assert_eq!(text.lines().count(), MAX_HISTORY_RUNS);
        assert_eq!(store.list().unwrap()[0].total_ms, 7);
    }

    #[test]
    fn test_clear_before_date() {
        let dir = TempDir::new().unwrap();
        let store = store(&dir);
        store.append(&record(1, 10)).unwrap();
        let mut recent = record(2, 10);
        recent.timestamp_utc = Utc::now().to_rfc3339();
        store.append(&recent).unwrap();
        let date = "2026-12-01T10:00:00Z".parse().unwrap();
        assert_eq!(store.clear_before(date).unwrap(), 0);
        let date = "2026-12-01T10:00:01Z".parse().unwrap();
        assert_eq!(store.clear_before(date).unwrap(), 1);
        assert_eq!(store.list().unwrap(), [recent]);
        assert_eq!(store.clear_older_than(1).unwrap(), 0);
    }

    #[test]
    fn test_parallel_appends_keep_every_run() {
        let dir = TempDir::new().unwrap();
        let store = store(&dir);
        thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    for time in 0..20 {
                        store.append(&record(time, 10)).unwrap();
                    }
                });
            }
        });
        assert_eq!(store.list().unwrap().len(), 160);
    }

    #[test]
    fn test_busy_history_is_skipped() {
        let dir = TempDir::new().unwrap();
        let store = store(&dir);
        store.append(&record(1, 10)).unwrap();
        let lock = store.lock().unwrap();
        assert!(store.append(&record(2, 10)).is_err());
        drop(lock);
        store.append(&record(3, 10)).unwrap();
        assert_eq!(store.list().unwrap().len(), 2);
    }

    #[test]
    fn test_estimate_scales_by_size() {
        let records = [record(100, 100), record(200, 100), record(900, 300)];
        assert!(query(100).estimate(&records[..2]).is_none());
        let estimate = query(200).estimate(&records).unwrap();
        assert_eq!(estimate.typical_ms, 400);
        assert_eq!(estimate.low_ms, 200);
        assert_eq!(estimate.high_ms, 600);
        assert_eq!(estimate.runs, 3);
        assert!(estimate.same_settings);
    }

    #[test]
    fn test_estimate_needs_comparable_runs() {
        let records = [record(100, 100), record(100, 100), record(100, 100)];
        assert!(query(400).estimate(&records).is_some());
        assert!(query(401).estimate(&records).is_none());
        assert!(query(25).estimate(&records).is_some());
        assert!(query(24).estimate(&records).is_none());
        assert!(query(0).estimate(&records).is_none());
        let mut other = query(100);
        other.threads = 4;
        assert!(other.estimate(&records).is_none());
        let mut other = query(100);
        other.checksum_mode = ChecksumMode::None;
        assert!(other.estimate(&records).is_none());
        let mut other = query(100);
        other.checksum_algorithm = ChecksumAlgorithm::Blake3;
        assert!(other.estimate(&records).is_none());
    }

    #[test]
    fn test_estimate_prefers_same_settings() {
        let mut slow = record(1000, 100);
        slow.settings_hash = String::from("b");
        let mut records = vec![slow.clone(), slow.clone(), record(100, 100)];
        let mixed = query(100).estimate(&records).unwrap();
        assert!(!mixed.same_settings);
        assert_eq!(mixed.typical_ms, 1000);
        records.extend([record(100, 100), record(100, 100)]);
        let same = query(100).estimate(&records).unwrap();
        assert!(same.same_settings);
        assert_eq!((same.typical_ms, same.runs), (100, 3));
    }

    #[test]
    fn test_settings_hash_ignores_prefix() {
        let hash = |json: &str| settings_hash(&serde_json::from_str(json).unwrap());
        assert_eq!(
            hash(r#"{"a": 1, "prefix": "x"}"#),
            hash(r#"{"prefix": "y", "a": 1}"#)
        );
        assert_ne!(hash(r#"{"a": 1}"#), hash(r#"{"a": 2}"#));
        assert_eq!(hash("{}").len(), 16);
    }

    #[test]
    fn test_reports_are_recorded_only_with_a_store() {
        let dir = TempDir::new().unwrap();
        let store = store(&dir);
        let input = dir.path().join("input.txt");
        fs::write(&input, "12345").unwrap();
        let plain = ReportContext::default();
        let recorded = plain.clone().with_history(Some(store.clone()));
        let builder = |ctx: &ReportContext| {
            RunReportBuilder::new(TaskKind::AlignSummary, ctx)
                .primary_inputs(std::slice::from_ref(&input))
        };
        let path = dir.path().join("report.json");
        builder(&plain).write_to(&path).unwrap();
        assert!(!store.path().exists());

        builder(&recorded).write_to(&path).unwrap();
        builder(&recorded)
            .write_with_statistics(&path, &[1, 2])
            .unwrap();
        let runs = store.list().unwrap();
        assert_eq!(runs.len(), 2);
        for run in runs {
            assert_eq!(run.report_path, path);
            assert_eq!((run.input_files, run.input_bytes), (1, 5));
            assert!(run.total_ms >= run.task_ms);
        }
    }

    #[test]
    fn test_history_failure_keeps_report() {
        let dir = TempDir::new().unwrap();
        let blocker = dir.path().join("file");
        fs::write(&blocker, "").unwrap();
        let store = HistoryStore::new(blocker.join(HISTORY_FILE_NAME));
        let ctx = ReportContext::default().with_history(Some(store));
        let path = dir.path().join("report.json");
        RunReportBuilder::new(TaskKind::AlignSummary, &ctx)
            .write_to(&path)
            .unwrap();
        assert!(path.is_file());
    }
}
