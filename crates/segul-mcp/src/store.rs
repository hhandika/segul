//! Session-local run store mapping opaque `run_id` handles to on-disk reports.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use chrono::{SecondsFormat, Utc};
use segul_core::report::{RunReport, TaskKind};

/// Metadata tracked in-memory for a completed run in the current MCP session.
#[derive(Debug, Clone)]
pub struct RunRecord {
    pub run_id: String,
    pub kind: TaskKind,
    pub report_path: PathBuf,
    pub output_dir: PathBuf,
    pub output_mount: String,
    pub output_rel_dir: String,
    pub created_utc: String,
}

/// Maps opaque handles (`run_001`, `run_002`, ...) to local `RunReport` files.
#[derive(Debug, Default)]
pub struct RunStore {
    next_id: usize,
    records: BTreeMap<String, RunRecord>,
}

impl RunStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// Record a completed run and return its opaque `run_id`.
    pub fn insert(
        &mut self,
        kind: TaskKind,
        report_path: PathBuf,
        output_dir: PathBuf,
        output_mount: String,
        output_rel_dir: String,
    ) -> RunRecord {
        self.next_id += 1;
        let run_id = format!("run_{:03}", self.next_id);
        let record = RunRecord {
            run_id: run_id.clone(),
            kind,
            report_path,
            output_dir,
            output_mount,
            output_rel_dir,
            created_utc: Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true),
        };
        self.records.insert(run_id, record.clone());
        record
    }

    pub fn get(&self, run_id: &str) -> Result<&RunRecord> {
        self.records
            .get(run_id)
            .with_context(|| format!("Unknown run_id '{}'", run_id))
    }

    /// Load the on-disk [`RunReport`] for `run_id`.
    pub fn load_report(&self, run_id: &str) -> Result<(&RunRecord, RunReport)> {
        let rec = self.get(run_id)?;
        let report = RunReport::from_path(&rec.report_path)
            .with_context(|| format!("Failed loading report for '{}'", run_id))?;
        Ok((rec, report))
    }

    /// Resolve output files produced by `run_id` for chaining into a downstream task.
    pub fn resolve_outputs(&self, run_id: &str, roles: &[String]) -> Result<Vec<PathBuf>> {
        let (rec, report) = self.load_report(run_id)?;
        let mut selected: Vec<PathBuf> = report
            .outputs
            .files
            .iter()
            .filter(|o| roles.is_empty() || roles.iter().any(|r| r == &o.role))
            .map(|o| rec.output_dir.join(&o.path))
            .filter(|p| p.is_file())
            .collect();
        alphanumeric_sort::sort_path_slice(&mut selected);
        if selected.is_empty() {
            bail!(
                "Run '{}' produced no matching output files for chaining",
                run_id
            );
        }
        Ok(selected)
    }

    /// Resolve a specific output file by index inside `run_id` for bounded preview.
    pub fn output_file_by_index(&self, run_id: &str, index: usize) -> Result<(String, PathBuf)> {
        let (rec, report) = self.load_report(run_id)?;
        let entry = report.outputs.files.get(index).with_context(|| {
            format!("Output file index {} out of range for '{}'", index, run_id)
        })?;
        let full = resolve_contained(&rec.output_dir, &entry.path)?;
        Ok((entry.role.clone(), full))
    }
}

fn resolve_contained(base_dir: &Path, rel: &str) -> Result<PathBuf> {
    let base = std::fs::canonicalize(base_dir)?;
    let full = std::fs::canonicalize(base.join(rel))?;
    if !full.starts_with(&base) {
        bail!("Output file escapes run output directory");
    }
    Ok(full)
}
