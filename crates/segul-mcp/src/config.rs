//! Configuration types for the privacy-first SEGUL MCP server.

use std::fmt;
use std::path::{Path, PathBuf};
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

/// Expand a leading `~`, `~/`, or `~\` against the current user's home directory.
///
/// Shells do not expand `~` after `=` in `--mount alias=~/dir`, and MCP clients
/// spawn binaries directly without a shell, so `segul-mcp` expands it explicitly.
pub fn expand_tilde(path: &Path) -> PathBuf {
    expand_tilde_with_home(path, dirs::home_dir())
}

fn expand_tilde_with_home(path: &Path, home: Option<PathBuf>) -> PathBuf {
    let Some(raw) = path.to_str() else {
        return path.to_path_buf();
    };
    let Some(home) = home else {
        return path.to_path_buf();
    };
    if raw == "~" {
        return home;
    }
    if let Some(rest) = raw.strip_prefix("~/").or_else(|| raw.strip_prefix("~\\")) {
        let trimmed = rest.trim_start_matches(['/', '\\']);
        return if trimmed.is_empty() {
            home
        } else {
            home.join(trimmed)
        };
    }
    path.to_path_buf()
}

impl MountSpec {
    /// Parse a CLI `ALIAS=PATH` mount specification.
    pub fn parse(raw: &str, mode: MountMode) -> Result<Self, String> {
        let (alias, path) = raw.split_once('=').ok_or_else(|| {
            format!(
                "Mount '{}' must use ALIAS=PATH format (for example: --mount loci=/path/to/alignments)",
                raw
            )
        })?;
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
            path: expand_tilde(Path::new(path)),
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

/// Target MCP client format supported by `segul mcp config`.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum ClientFormat {
    #[default]
    ClaudeDesktop,
    ClaudeCode,
    Codex,
    Cursor,
    VsCode,
    Antigravity,
}

impl ClientFormat {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ClaudeDesktop => "claude-desktop",
            Self::ClaudeCode => "claude-code",
            Self::Codex => "codex",
            Self::Cursor => "cursor",
            Self::VsCode => "vscode",
            Self::Antigravity => "antigravity",
        }
    }

    /// Human-readable hint showing where the generated snippet belongs.
    pub fn config_location_hint(self) -> &'static str {
        match self {
            Self::ClaudeDesktop => {
                "Claude Desktop config file:\n  \
                 macOS:   ~/Library/Application Support/Claude/claude_desktop_config.json\n  \
                 Windows: %APPDATA%\\Claude\\claude_desktop_config.json\n  \
                 Linux:   ~/.config/Claude/claude_desktop_config.json\n\
                 (Or open Claude Desktop -> Settings -> Developer -> Edit Config)"
            }
            Self::ClaudeCode => "Claude Code project config: .mcp.json (in your workspace root)",
            Self::Codex => {
                "OpenAI Codex config: ~/.codex/config.toml (global) or .codex/config.toml (project)"
            }
            Self::Cursor => "Cursor MCP config: .cursor/mcp.json (project) or ~/.cursor/mcp.json",
            Self::VsCode => "VS Code MCP config: .vscode/mcp.json (in your workspace root)",
            Self::Antigravity => "Antigravity MCP config: add under your MCP servers JSON config",
        }
    }
}

impl fmt::Display for ClientFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ClientFormat {
    type Err = String;

    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "claude" | "claude-desktop" => Ok(Self::ClaudeDesktop),
            "claude-code" => Ok(Self::ClaudeCode),
            "codex" => Ok(Self::Codex),
            "cursor" => Ok(Self::Cursor),
            "vscode" | "vs-code" => Ok(Self::VsCode),
            "antigravity" => Ok(Self::Antigravity),
            _ => Err(format!(
                "Invalid client '{}'. Valid options: claude-desktop, claude-code, codex, \
                 cursor, vscode, antigravity",
                s
            )),
        }
    }
}

/// Render a ready-to-paste MCP client configuration snippet (JSON or TOML).
pub fn render_client_config(
    client: ClientFormat,
    server_name: &str,
    command: &str,
    args: &[String],
) -> String {
    match client {
        ClientFormat::Codex => render_codex_toml(server_name, command, args),
        ClientFormat::VsCode => {
            let value = serde_json::json!({
                "servers": {
                    server_name: {
                        "type": "stdio",
                        "command": command,
                        "args": args,
                    }
                }
            });
            serde_json::to_string_pretty(&value).expect("Failed serializing VS Code MCP config")
        }
        ClientFormat::ClaudeDesktop
        | ClientFormat::ClaudeCode
        | ClientFormat::Cursor
        | ClientFormat::Antigravity => {
            let value = serde_json::json!({
                "mcpServers": {
                    server_name: {
                        "command": command,
                        "args": args,
                    }
                }
            });
            serde_json::to_string_pretty(&value).expect("Failed serializing MCP JSON config")
        }
    }
}

fn render_codex_toml(server_name: &str, command: &str, args: &[String]) -> String {
    let bare_key = !server_name.is_empty()
        && server_name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    let header_key = if bare_key {
        server_name.to_string()
    } else {
        toml_quote(server_name)
    };
    let mut out = format!("[mcp_servers.{}]\n", header_key);
    out.push_str(&format!("command = {}\n", toml_quote(command)));
    if args.len() <= 3 {
        let joined: Vec<String> = args.iter().map(|a| toml_quote(a)).collect();
        out.push_str(&format!("args = [{}]", joined.join(", ")));
    } else {
        out.push_str("args = [\n");
        for arg in args {
            out.push_str(&format!("  {},\n", toml_quote(arg)));
        }
        out.push(']');
    }
    out
}

fn toml_quote(s: &str) -> String {
    serde_json::to_string(s).expect("Failed quoting TOML string")
}

#[cfg(test)]
mod test {
    use super::*;

    #[test]
    fn test_expand_tilde_with_home() {
        let home = PathBuf::from("fake_home");
        assert_eq!(
            expand_tilde_with_home(Path::new("~"), Some(home.clone())),
            home
        );
        assert_eq!(
            expand_tilde_with_home(Path::new("~/alignments"), Some(home.clone())),
            home.join("alignments")
        );
        assert_eq!(
            expand_tilde_with_home(Path::new("~//nested/dir"), Some(home.clone())),
            home.join("nested/dir")
        );
        assert_eq!(
            expand_tilde_with_home(Path::new("~\\windows\\dir"), Some(home.clone())),
            home.join("windows\\dir")
        );
        assert_eq!(
            expand_tilde_with_home(Path::new("~other/dir"), Some(home.clone())),
            PathBuf::from("~other/dir")
        );
        assert_eq!(
            expand_tilde_with_home(Path::new("relative/dir"), Some(home)),
            PathBuf::from("relative/dir")
        );
    }

    #[test]
    fn test_render_client_config_formats() {
        let args = vec![
            "mcp".to_string(),
            "--mount".to_string(),
            "loci=/data/loci".to_string(),
        ];

        let claude =
            render_client_config(ClientFormat::ClaudeDesktop, "segul", "/bin/segul", &args);
        let parsed: serde_json::Value = serde_json::from_str(&claude).unwrap();
        assert_eq!(parsed["mcpServers"]["segul"]["command"], "/bin/segul");
        assert_eq!(parsed["mcpServers"]["segul"]["args"][0], "mcp");

        let vscode = render_client_config(ClientFormat::VsCode, "segul", "/bin/segul", &args);
        let parsed_vs: serde_json::Value = serde_json::from_str(&vscode).unwrap();
        assert_eq!(parsed_vs["servers"]["segul"]["type"], "stdio");
        assert_eq!(parsed_vs["servers"]["segul"]["command"], "/bin/segul");

        let codex = render_client_config(ClientFormat::Codex, "segul", "/bin/segul", &args);
        assert!(codex.contains("[mcp_servers.segul]"));
        assert!(codex.contains("command = \"/bin/segul\""));
        assert!(codex.contains("\"loci=/data/loci\""));
    }
}
