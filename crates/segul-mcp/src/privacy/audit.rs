//! Append-only local audit log (`mcp-audit.jsonl`) recording every execution
//! and disclosure decision without logging raw biological data.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use chrono::{SecondsFormat, Utc};
use serde::{Deserialize, Serialize};

use crate::config::{DisclosureScope, PrivacyLevel};

/// One audit record appended as a JSON line to `mcp-audit.jsonl`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditEntry {
    pub timestamp_utc: String,
    pub event: String,
    pub privacy_level: PrivacyLevel,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub task: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scope: Option<DisclosureScope>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub approved_by: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bytes_disclosed: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Details for recording a disclosure audit decision.
#[derive(Debug, Clone, Copy)]
pub struct DisclosureAudit<'a> {
    pub event: &'a str,
    pub privacy_level: PrivacyLevel,
    pub run_id: &'a str,
    pub scope: DisclosureScope,
    pub approved_by: Option<&'a str>,
    pub bytes_disclosed: Option<usize>,
    pub reason: Option<&'a str>,
}

/// Append-only JSONL audit trail writer.
#[derive(Debug, Clone)]
pub struct AuditLogger {
    path: PathBuf,
}

impl AuditLogger {
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn record_task(
        &self,
        privacy_level: PrivacyLevel,
        run_id: &str,
        task: &str,
        bytes_returned: usize,
    ) {
        let entry = AuditEntry {
            timestamp_utc: Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true),
            event: String::from("task_executed"),
            privacy_level,
            run_id: Some(run_id.to_string()),
            task: Some(task.to_string()),
            scope: None,
            approved_by: None,
            bytes_disclosed: Some(bytes_returned),
            reason: None,
        };
        let _ = self.append(&entry);
    }

    pub fn record_disclosure(&self, info: DisclosureAudit<'_>) {
        let entry = AuditEntry {
            timestamp_utc: Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true),
            event: info.event.to_string(),
            privacy_level: info.privacy_level,
            run_id: Some(info.run_id.to_string()),
            task: None,
            scope: Some(info.scope),
            approved_by: info.approved_by.map(str::to_string),
            bytes_disclosed: info.bytes_disclosed,
            reason: info.reason.map(str::to_string),
        };
        let _ = self.append(&entry);
    }

    pub fn append(&self, entry: &AuditEntry) -> Result<()> {
        if let Some(parent) = self.path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)
                .with_context(|| format!("Failed creating {}", parent.display()))?;
        }
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
            .with_context(|| format!("Failed opening audit log {}", self.path.display()))?;
        let line = serde_json::to_string(entry)?;
        writeln!(file, "{}", line)
            .with_context(|| format!("Failed writing audit log {}", self.path.display()))?;
        Ok(())
    }
}
