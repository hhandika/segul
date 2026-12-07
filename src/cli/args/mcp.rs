use std::path::PathBuf;

use clap::{Args, Subcommand, builder, builder::TypedValueParser as _};
use segul_mcp::config::{DisclosureScope, MaxDisclose, PrivacyLevel};
use segul_mcp::privacy::grants::DEFAULT_GRANT_TTL_MINS;

#[derive(Args)]
pub(crate) struct McpArgs {
    #[command(subcommand)]
    pub(crate) action: Option<McpAction>,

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
        help = "Privacy ceiling for MCP responses [default: blind]"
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
        help = "Maximum scope allowed via segul_disclose [default: methods]"
    )]
    pub(crate) max_disclose: MaxDisclose,

    #[arg(
        long = "mount",
        value_name = "ALIAS=DIR",
        help = "Mount a read-only workspace directory under an opaque alias"
    )]
    pub(crate) mounts: Vec<String>,

    #[arg(
        long = "mount-rw",
        value_name = "ALIAS=DIR",
        help = "Mount a read-write output directory under an opaque alias"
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
    #[command(about = "Issue a local consent grant for segul_disclose (non-elicitation hosts)")]
    Grant(McpGrantArgs),
    #[command(about = "List local MCP disclosure grants")]
    Grants(McpGrantsArgs),
    #[command(about = "Revoke one or all local MCP disclosure grants")]
    Revoke(McpRevokeArgs),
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
