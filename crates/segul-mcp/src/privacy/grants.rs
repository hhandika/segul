//! Local CLI grant store for MCP hosts that do not support interactive Elicitation.
//!
//! Users authorize a specific disclosure out-of-band via:
//! `segul mcp grant <run_id> --scope <scope>`
//!
//! Grants are persisted atomically to `<state_dir>/grants.json` and default to
//! single-use with a short TTL so an agent cannot silently reuse old consent.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::config::DisclosureScope;

/// Default lifetime for a local CLI disclosure grant (minutes).
pub const DEFAULT_GRANT_TTL_MINS: i64 = 15;

/// One human-issued disclosure grant stored on disk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DisclosureGrant {
    pub grant_id: String,
    /// Target `run_id` (e.g. `"run_001"`) or `"*"` if explicitly wildcarded.
    pub run_id: String,
    pub scope: DisclosureScope,
    pub created_utc: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_utc: Option<String>,
    pub single_use: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub used_utc: Option<String>,
}

impl DisclosureGrant {
    /// Whether this grant is currently active (unused and unexpired).
    pub fn is_active(&self, now: DateTime<Utc>) -> bool {
        if self.single_use && self.used_utc.is_some() {
            return false;
        }
        if let Some(exp) = &self.expires_utc
            && let Ok(parsed) = DateTime::parse_from_rfc3339(exp)
            && now > parsed.with_timezone(&Utc)
        {
            return false;
        }
        true
    }

    /// Whether this grant is active at the current UTC time.
    pub fn is_active_now(&self) -> bool {
        self.is_active(Utc::now())
    }

    /// Whether this grant authorizes `(run_id, requested_scope)`.
    pub fn matches(&self, run_id: &str, requested: DisclosureScope, now: DateTime<Utc>) -> bool {
        if !self.is_active(now) {
            return false;
        }
        let run_ok = self.run_id == "*" || self.run_id == run_id;
        // A grant for a higher scope does NOT automatically authorize Preview unless
        // Preview itself was explicitly granted.
        let scope_ok = if requested == DisclosureScope::Preview {
            self.scope == DisclosureScope::Preview
        } else {
            self.scope >= requested
        };
        run_ok && scope_ok
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct GrantFile {
    schema_version: u32,
    grants: Vec<DisclosureGrant>,
}

/// File-backed store for local CLI disclosure grants.
#[derive(Debug, Clone)]
pub struct GrantStore {
    path: PathBuf,
}

impl GrantStore {
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Issue and persist a new human-approved disclosure grant.
    pub fn issue(
        &self,
        run_id: &str,
        scope: DisclosureScope,
        ttl_mins: Option<i64>,
        single_use: bool,
    ) -> Result<DisclosureGrant> {
        let mut store = self.load_or_default()?;
        let now = Utc::now();
        let created_utc = now.to_rfc3339_opts(SecondsFormat::Secs, true);
        let expires_utc = ttl_mins
            .filter(|&m| m > 0)
            .map(|m| (now + Duration::minutes(m)).to_rfc3339_opts(SecondsFormat::Secs, true));
        let grant_id = make_grant_id(run_id, scope, &created_utc, store.grants.len());
        let grant = DisclosureGrant {
            grant_id,
            run_id: run_id.to_string(),
            scope,
            created_utc,
            expires_utc,
            single_use,
            used_utc: None,
        };
        store.grants.push(grant.clone());
        self.save(&store)?;
        Ok(grant)
    }

    /// List all stored grants (pruning expired entries only on write).
    pub fn list(&self) -> Result<Vec<DisclosureGrant>> {
        Ok(self.load_or_default()?.grants)
    }

    /// Consume the first active grant matching `(run_id, scope)`.
    /// Returns `Ok(Some(grant))` if authorized, `Ok(None)` otherwise.
    pub fn consume_matching(
        &self,
        run_id: &str,
        scope: DisclosureScope,
    ) -> Result<Option<DisclosureGrant>> {
        let mut store = self.load_or_default()?;
        let now = Utc::now();
        let Some(idx) = store
            .grants
            .iter()
            .position(|g| g.matches(run_id, scope, now))
        else {
            return Ok(None);
        };
        let mut matched = store.grants[idx].clone();
        if matched.single_use {
            let used_at = now.to_rfc3339_opts(SecondsFormat::Secs, true);
            store.grants[idx].used_utc = Some(used_at.clone());
            matched.used_utc = Some(used_at);
            self.save(&store)?;
        }
        Ok(Some(matched))
    }

    /// Revoke one grant by ID, or all grants if `grant_id` is `None`.
    pub fn revoke(&self, grant_id: Option<&str>) -> Result<usize> {
        let mut store = self.load_or_default()?;
        let before = store.grants.len();
        match grant_id {
            Some(id) => store.grants.retain(|g| g.grant_id != id),
            None => store.grants.clear(),
        }
        let removed = before.saturating_sub(store.grants.len());
        if removed > 0 || self.path.exists() {
            self.save(&store)?;
        }
        Ok(removed)
    }

    fn load_or_default(&self) -> Result<GrantFile> {
        if !self.path.exists() {
            return Ok(GrantFile {
                schema_version: 1,
                grants: Vec::new(),
            });
        }
        let raw = fs::read_to_string(&self.path)
            .with_context(|| format!("Failed reading grants file {}", self.path.display()))?;
        if raw.trim().is_empty() {
            return Ok(GrantFile {
                schema_version: 1,
                grants: Vec::new(),
            });
        }
        serde_json::from_str(&raw)
            .with_context(|| format!("Failed parsing grants file {}", self.path.display()))
    }

    fn save(&self, file: &GrantFile) -> Result<()> {
        if let Some(parent) = self.path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)
                .with_context(|| format!("Failed creating {}", parent.display()))?;
        }
        let json = serde_json::to_string_pretty(file)?;
        let tmp_name = format!(
            ".grants.{}.{}.tmp",
            std::process::id(),
            Utc::now().timestamp_nanos_opt().unwrap_or(0)
        );
        let tmp_path = self.path.with_file_name(tmp_name);
        fs::write(&tmp_path, json)
            .with_context(|| format!("Failed writing {}", tmp_path.display()))?;
        fs::rename(&tmp_path, &self.path)
            .with_context(|| format!("Failed updating {}", self.path.display()))?;
        Ok(())
    }
}

fn make_grant_id(run_id: &str, scope: DisclosureScope, ts: &str, seq: usize) -> String {
    let mut hasher = Sha256::new();
    hasher.update(run_id.as_bytes());
    hasher.update(scope.as_str().as_bytes());
    hasher.update(ts.as_bytes());
    hasher.update(seq.to_le_bytes());
    let digest = hasher.finalize();
    let hex: String = digest
        .iter()
        .take(6)
        .map(|b| format!("{:02x}", b))
        .collect();
    format!("gnt_{}", hex)
}

#[cfg(test)]
mod test {
    use tempfile::TempDir;

    use super::*;

    #[test]
    fn test_single_use_grant_lifecycle() {
        let dir = TempDir::with_prefix("mcp-grants").unwrap();
        let store = GrantStore::new(dir.path().join("grants.json"));

        let issued = store
            .issue("run_001", DisclosureScope::Pseudonymized, Some(15), true)
            .unwrap();
        assert!(issued.grant_id.starts_with("gnt_"));

        // Higher scope (Identifiers) must not match a Pseudonymized grant.
        assert!(
            store
                .consume_matching("run_001", DisclosureScope::Identifiers)
                .unwrap()
                .is_none()
        );

        // Matching scope consumes the single-use grant.
        let consumed = store
            .consume_matching("run_001", DisclosureScope::Pseudonymized)
            .unwrap();
        assert!(consumed.is_some());

        // Second attempt must fail because it was single-use.
        assert!(
            store
                .consume_matching("run_001", DisclosureScope::Pseudonymized)
                .unwrap()
                .is_none()
        );
    }
}
