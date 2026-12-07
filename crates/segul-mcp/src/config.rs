//! Configuration types for the privacy-first SEGUL MCP server.

use std::fmt;
use std::path::PathBuf;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

/// Launch-time privacy ceiling enforced by `segul-mcp`.
///
/// The AI agent cannot unilaterally raise this ceiling; escalation beyond the
/// configured default requires explicit user consent via MCP Elicitation or a
/// local CLI grant (`segul mcp grant`).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrivacyLevel {
    /// No file access or execution; schema discovery, validation, and CLI/workflow
    /// planning only.
    Strict,
    /// Execute tasks locally; return only opaque run IDs, status, timing, file
    /// counts, and local viewer hints. Zero biological data, names, or paths.
    #[default]
    Blind,
    /// Include dataset-level aggregate counts and summary metrics only (no per-entity
    /// names, file paths, FASTQ headers, or raw sequences).
    Aggregate,
    /// Include aggregate and per-entity statistics with deterministic local tokens
    /// (`taxon_001`, `sample_001`, `locus_001`, `file_001`).
    Pseudonymized,
    /// Include full summary statistics with mount-relative paths. Raw sequences and
    /// overrepresented read prefixes remain excluded unless explicitly previewed.
    Standard,
}

impl PrivacyLevel {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Strict => "strict",
            Self::Blind => "blind",
            Self::Aggregate => "aggregate",
            Self::Pseudonymized => "pseudonymized",
            Self::Standard => "standard",
        }
    }

    /// Whether tasks may read mounted inputs and execute locally.
    pub fn allows_execution(self) -> bool {
        self != Self::Strict
    }

    /// Whether a disclosure scope is already covered by this launch-time level
    /// without needing an extra per-request consent prompt.
    pub fn inherently_allows(self, scope: DisclosureScope) -> bool {
        match scope {
            DisclosureScope::Aggregate => self >= Self::Aggregate,
            DisclosureScope::Pseudonymized => self >= Self::Pseudonymized,
            DisclosureScope::Identifiers | DisclosureScope::Methods => self >= Self::Standard,
            DisclosureScope::Preview => false,
        }
    }
}

impl fmt::Display for PrivacyLevel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for PrivacyLevel {
    type Err = String;

    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "strict" => Ok(Self::Strict),
            "blind" => Ok(Self::Blind),
            "aggregate" => Ok(Self::Aggregate),
            "pseudonymized" => Ok(Self::Pseudonymized),
            "standard" => Ok(Self::Standard),
            _ => Err(format!(
                "Invalid privacy level '{}'. Valid options: strict, blind, aggregate, \
                 pseudonymized, standard",
                s
            )),
        }
    }
}

/// Explicit disclosure scopes that may be requested through `segul_disclose`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DisclosureScope {
    /// Dataset-level aggregate counts and distributions only.
    Aggregate,
    /// Per-entity metrics with local reversible pseudonyms (`taxon_001`, ...).
    Pseudonymized,
    /// Real taxon/sample/locus identifiers and mount-relative paths from reports.
    Identifiers,
    /// Publication-ready Methods text generated from `report.json`.
    Methods,
    /// Bounded text preview of a specific output file (line- and byte-capped).
    Preview,
}

impl DisclosureScope {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Aggregate => "aggregate",
            Self::Pseudonymized => "pseudonymized",
            Self::Identifiers => "identifiers",
            Self::Methods => "methods",
            Self::Preview => "preview",
        }
    }

    /// Short human-readable description shown in Elicitation prompts and CLI output.
    pub fn human_summary(self) -> &'static str {
        match self {
            Self::Aggregate => {
                "Dataset-level aggregate metrics only (zero names, zero paths, zero sequences)"
            }
            Self::Pseudonymized => {
                "Per-entity metrics with local pseudonyms (taxon_001, sample_001; no real names)"
            }
            Self::Identifiers => {
                "Real taxon, sample, and locus identifiers plus mount-relative filenames from report"
            }
            Self::Methods => "Publication-ready Methods summary text derived from report metadata",
            Self::Preview => "Bounded plain-text excerpt of an output file (may contain raw data)",
        }
    }
}

impl fmt::Display for DisclosureScope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for DisclosureScope {
    type Err = String;

    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "aggregate" => Ok(Self::Aggregate),
            "pseudonymized" => Ok(Self::Pseudonymized),
            "identifiers" => Ok(Self::Identifiers),
            "methods" => Ok(Self::Methods),
            "preview" => Ok(Self::Preview),
            _ => Err(format!(
                "Invalid disclosure scope '{}'. Valid options: aggregate, pseudonymized, \
                 identifiers, methods, preview",
                s
            )),
        }
    }
}

/// Launch-time ceiling for `segul_disclose`.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MaxDisclose {
    /// Disable `segul_disclose` completely.
    None,
    Aggregate,
    Pseudonymized,
    Identifiers,
    /// Allow up to publication Methods text (raw file previews stay disabled).
    #[default]
    Methods,
    /// Allow all disclosure scopes including bounded file previews (still consent-gated).
    Preview,
}

impl MaxDisclose {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Aggregate => "aggregate",
            Self::Pseudonymized => "pseudonymized",
            Self::Identifiers => "identifiers",
            Self::Methods => "methods",
            Self::Preview => "preview",
        }
    }

    pub fn permits(self, scope: DisclosureScope) -> bool {
        let Some(limit) = self.as_scope() else {
            return false;
        };
        scope <= limit
    }

    pub fn as_scope(self) -> Option<DisclosureScope> {
        match self {
            Self::None => None,
            Self::Aggregate => Some(DisclosureScope::Aggregate),
            Self::Pseudonymized => Some(DisclosureScope::Pseudonymized),
            Self::Identifiers => Some(DisclosureScope::Identifiers),
            Self::Methods => Some(DisclosureScope::Methods),
            Self::Preview => Some(DisclosureScope::Preview),
        }
    }
}

impl fmt::Display for MaxDisclose {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for MaxDisclose {
    type Err = String;

    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "none" => Ok(Self::None),
            "aggregate" => Ok(Self::Aggregate),
            "pseudonymized" => Ok(Self::Pseudonymized),
            "identifiers" => Ok(Self::Identifiers),
            "methods" => Ok(Self::Methods),
            "preview" => Ok(Self::Preview),
            _ => Err(format!(
                "Invalid max-disclose ceiling '{}'. Valid options: none, aggregate, \
                 pseudonymized, identifiers, methods, preview",
                s
            )),
        }
    }
}

/// Access mode for a user-configured workspace mount.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MountMode {
    ReadOnly,
    ReadWrite,
}

/// Single mount specification supplied at server launch (`alias=path`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MountSpec {
    pub alias: String,
    pub path: PathBuf,
    pub mode: MountMode,
}

impl MountSpec {
    /// Parse a CLI `ALIAS=PATH` mount specification.
    pub fn parse(raw: &str, mode: MountMode) -> Result<Self, String> {
        let (alias, path) = raw
            .split_once('=')
            .ok_or_else(|| format!("Mount '{}' must use ALIAS=PATH format", raw))?;
        let alias = alias.trim();
        let path = path.trim();
        if alias.is_empty() || path.is_empty() {
            return Err(format!(
                "Mount '{}' must have non-empty alias and path",
                raw
            ));
        }
        if !alias
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        {
            return Err(format!(
                "Mount alias '{}' may only contain ASCII letters, digits, '-' or '_'",
                alias
            ));
        }
        Ok(Self {
            alias: alias.to_string(),
            path: PathBuf::from(path),
            mode,
        })
    }
}

/// Runtime configuration for the SEGUL MCP server.
#[derive(Debug, Clone)]
pub struct McpConfig {
    pub privacy: PrivacyLevel,
    pub max_disclose: MaxDisclose,
    pub mounts: Vec<MountSpec>,
    pub state_dir: PathBuf,
    pub audit_log: PathBuf,
    pub allow_overwrite: bool,
    pub timeout_secs: u64,
    pub segul_version: String,
    /// Optional explicit worker binary path (defaults to `std::env::current_exe()`).
    pub worker_binary: Option<PathBuf>,
}

impl McpConfig {
    /// Default directory for local grants, logs, and audit trails.
    pub fn default_state_dir() -> PathBuf {
        dirs::data_local_dir()
            .unwrap_or_else(std::env::temp_dir)
            .join("segul")
            .join("mcp")
    }

    pub fn grants_path(&self) -> PathBuf {
        self.state_dir.join("grants.json")
    }

    pub fn worker_log_path(&self) -> PathBuf {
        self.state_dir.join("segul-mcp-worker.log")
    }

    /// Effective disclosure ceiling (`None` in `Strict` mode).
    pub fn effective_max_disclose(&self) -> MaxDisclose {
        if self.privacy == PrivacyLevel::Strict {
            MaxDisclose::None
        } else {
            self.max_disclose
        }
    }
}
