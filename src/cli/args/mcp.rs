use std::path::PathBuf;

use clap::{Args, Subcommand, builder, builder::TypedValueParser as _};
use segul_mcp::config::{ClientFormat, DisclosureScope, MaxDisclose, PrivacyLevel};
use segul_mcp::privacy::grants::DEFAULT_GRANT_TTL_MINS;

const MCP_AFTER_HELP: &str = "\
How it works:
  `segul mcp` runs a local stdio MCP server launched automatically by your AI client
  (Claude Desktop, Claude Code, OpenAI Codex, Cursor, VS Code, or Antigravity).
  You do not need to leave `segul mcp` running in a terminal.

Quick start:
  1. Verify mounts:
     segul mcp check --mount loci=~/alignments --mount-rw out=~/segul_out
  2. Generate client config:
     segul mcp config --client claude-desktop --mount loci=~/alignments --mount-rw out=~/segul_out
  3. Paste the snippet into your AI client config and restart the app.

Note: ChatGPT web/app Connectors only accept remote HTTPS MCP endpoints, not local stdio
servers. Use OpenAI Codex (~/.codex/config.toml) or a local stdio client instead.";

#[derive(Args)]
#[command(after_help = MCP_AFTER_HELP)]
pub(crate) struct McpArgs {
    #[command(subcommand)]
    pub(crate) action: Option<McpAction>,

    #[command(flatten)]
    pub(crate) server: McpServerOpts,
}

#[derive(Args, Clone)]
pub(crate) struct McpServerOpts {
    #[arg(
        long,
        default_value_t = PrivacyLevel::Blind,
        value_parser = builder::PossibleValuesParser::new([
            "strict",
            "blind",
            "aggregate",
            "pseudonymized",
            "standard",
        ])
        .map(|x| x.parse::<PrivacyLevel>().expect("Invalid privacy level")),
        help = "Privacy ceiling for MCP responses"
    )]
    pub(crate) privacy: PrivacyLevel,

    #[arg(
        long = "max-disclose",
        default_value_t = MaxDisclose::Methods,
        value_parser = builder::PossibleValuesParser::new([
            "none",
            "aggregate",
            "pseudonymized",
            "identifiers",
            "methods",
            "preview",
        ])
        .map(|x| x.parse::<MaxDisclose>().expect("Invalid max-disclose value")),
        help = "Maximum scope allowed via segul_disclose"
    )]
    pub(crate) max_disclose: MaxDisclose,

    #[arg(
        long = "mount",
        value_name = "ALIAS=DIR",
        help = "Mount a read-only workspace directory under an opaque alias (supports ~)"
    )]
    pub(crate) mounts: Vec<String>,

    #[arg(
        long = "mount-rw",
        value_name = "ALIAS=DIR",
        help = "Mount a read-write output directory under an opaque alias (supports ~)"
    )]
    pub(crate) mounts_rw: Vec<String>,

    #[arg(
        long = "state-dir",
        value_name = "DIR",
        help = "Directory for local CLI disclosure grants, worker scratch, and audit log"
    )]
    pub(crate) state_dir: Option<PathBuf>,

    #[arg(
        long = "audit-log",
        value_name = "FILE",
        help = "Path to append-only JSONL disclosure audit log"
    )]
    pub(crate) audit_log: Option<PathBuf>,

    #[arg(
        long = "allow-overwrite",
        help = "Allow transforms to write into non-empty output subdirectories"
    )]
    pub(crate) allow_overwrite: bool,

    #[arg(
        long = "timeout-secs",
        default_value_t = 1800,
        help = "Maximum execution time per worker job in seconds"
    )]
    pub(crate) timeout_secs: u64,
}

#[derive(Subcommand)]
pub(crate) enum McpAction {
    #[command(
        about = "Verify binary path, mounts, and privacy settings without starting the server"
    )]
    Check(McpCheckArgs),
    #[command(about = "Print a ready-to-paste MCP client configuration snippet (JSON or TOML)")]
    Config(McpConfigArgs),
    #[command(about = "Issue a local consent grant for segul_disclose (non-elicitation hosts)")]
    Grant(McpGrantArgs),
    #[command(about = "List local MCP disclosure grants")]
    Grants(McpGrantsArgs),
    #[command(about = "Revoke one or all local MCP disclosure grants")]
    Revoke(McpRevokeArgs),
}

#[derive(Args)]
pub(crate) struct McpCheckArgs {
    #[command(flatten)]
    pub(crate) server: McpServerOpts,
}

#[derive(Args)]
pub(crate) struct McpConfigArgs {
    #[arg(
        long,
        default_value_t = ClientFormat::ClaudeDesktop,
        value_parser = builder::PossibleValuesParser::new([
            "claude-desktop",
            "claude",
            "claude-code",
            "codex",
            "cursor",
            "vscode",
            "antigravity",
        ])
        .map(|x| x.parse::<ClientFormat>().expect("Invalid client format")),
        help = "Target AI client format"
    )]
    pub(crate) client: ClientFormat,

    #[arg(
        long,
        value_name = "PATH",
        help = "Override binary command written into config (defaults to current executable path)"
    )]
    pub(crate) command: Option<PathBuf>,

    #[arg(
        long,
        default_value = "segul",
        value_name = "NAME",
        help = "MCP server key name in the client configuration"
    )]
    pub(crate) name: String,

    #[command(flatten)]
    pub(crate) server: McpServerOpts,
}

#[derive(Args)]
pub(crate) struct McpGrantArgs {
    #[arg(
        value_name = "RUN_ID",
        help = "Target run_id (e.g. run_001) or '*' for any run"
    )]
    pub(crate) run_id: String,

    #[arg(
        long,
        value_parser = builder::PossibleValuesParser::new([
            "aggregate",
            "pseudonymized",
            "identifiers",
            "methods",
            "preview",
        ])
        .map(|x| x.parse::<DisclosureScope>().expect("Invalid disclosure scope")),
        help = "Maximum disclosure scope authorized by this grant"
    )]
    pub(crate) scope: DisclosureScope,

    #[arg(
        long = "ttl-mins",
        default_value_t = DEFAULT_GRANT_TTL_MINS,
        help = "Grant lifetime in minutes (0 for no expiry)"
    )]
    pub(crate) ttl_mins: i64,

    #[arg(
        long,
        help = "Allow grant to be used more than once before expiry (default: single-use)"
    )]
    pub(crate) reusable: bool,

    #[arg(
        long = "state-dir",
        value_name = "DIR",
        help = "State directory shared with the running segul mcp server"
    )]
    pub(crate) state_dir: Option<PathBuf>,
}

#[derive(Args)]
pub(crate) struct McpGrantsArgs {
    #[arg(
        long = "state-dir",
        value_name = "DIR",
        help = "State directory containing grants.json"
    )]
    pub(crate) state_dir: Option<PathBuf>,
}

#[derive(Args)]
pub(crate) struct McpRevokeArgs {
    #[arg(
        value_name = "GRANT_ID",
        required_unless_present = "all",
        conflicts_with = "all",
        help = "Grant ID to revoke"
    )]
    pub(crate) grant_id: Option<String>,

    #[arg(long, help = "Revoke all stored grants")]
    pub(crate) all: bool,

    #[arg(
        long = "state-dir",
        value_name = "DIR",
        help = "State directory containing grants.json"
    )]
    pub(crate) state_dir: Option<PathBuf>,
}

#[derive(Args)]
pub(crate) struct McpWorkerArgs {
    #[arg(long, value_name = "FILE", help = "Path to serialized WorkerJob JSON")]
    pub(crate) job: PathBuf,
    #[arg(
        long,
        value_name = "FILE",
        help = "Path to write serialized WorkerResponse JSON"
    )]
    pub(crate) result: PathBuf,
}
