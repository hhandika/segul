//! CLI entry points for `segul mcp` (stdio server + local CLI grants) and the
//! hidden `segul __mcp-worker` subprocess.

use clap::crate_version;
use segul_mcp::config::{McpConfig, MountMode, MountSpec};
use segul_mcp::privacy::grants::GrantStore;
use segul_mcp::worker::run_worker_main;

use crate::cli::args::mcp::{
    McpAction, McpArgs, McpGrantArgs, McpGrantsArgs, McpRevokeArgs, McpWorkerArgs,
};

pub(in crate::cli) struct McpCliParser;

impl McpCliParser {
    pub(in crate::cli) fn run(args: &McpArgs) {
        match &args.action {
            Some(McpAction::Grant(grant_args)) => Self::grant(grant_args),
            Some(McpAction::Grants(list_args)) => Self::list_grants(list_args),
            Some(McpAction::Revoke(revoke_args)) => Self::revoke(revoke_args),
            None => Self::serve(args),
        }
    }

    pub(in crate::cli) fn run_worker(args: &McpWorkerArgs) {
        if let Err(err) = run_worker_main(&args.job, &args.result) {
            eprintln!("{err:#}");
            std::process::exit(1);
        }
    }

    fn serve(args: &McpArgs) {
        let mut mounts = Vec::with_capacity(args.mounts.len() + args.mounts_rw.len());
        for raw in &args.mounts {
            match MountSpec::parse(raw, MountMode::ReadOnly) {
                Ok(spec) => mounts.push(spec),
                Err(err) => {
                    eprintln!("{err}");
                    std::process::exit(1);
                }
            }
        }
        for raw in &args.mounts_rw {
            match MountSpec::parse(raw, MountMode::ReadWrite) {
                Ok(spec) => mounts.push(spec),
                Err(err) => {
                    eprintln!("{err}");
                    std::process::exit(1);
                }
            }
        }

        let state_dir = args
            .state_dir
            .clone()
            .unwrap_or_else(McpConfig::default_state_dir);
        let audit_log = args
            .audit_log
            .clone()
            .unwrap_or_else(|| state_dir.join("mcp-audit.jsonl"));

        let config = McpConfig {
            privacy: args.privacy,
            max_disclose: args.max_disclose,
            mounts,
            state_dir,
            audit_log,
            allow_overwrite: args.allow_overwrite,
            timeout_secs: args.timeout_secs,
            segul_version: crate_version!().to_string(),
            worker_binary: None,
        };

        if let Err(err) = segul_mcp::run_stdio_server(config) {
            eprintln!("segul mcp error: {err:#}");
            std::process::exit(1);
        }
    }

    fn grant(args: &McpGrantArgs) {
        let state_dir = args
            .state_dir
            .clone()
            .unwrap_or_else(McpConfig::default_state_dir);
        let store = GrantStore::new(state_dir.join("grants.json"));
        let ttl = if args.ttl_mins > 0 {
            Some(args.ttl_mins)
        } else {
            None
        };
        match store.issue(&args.run_id, args.scope, ttl, !args.reusable) {
            Ok(grant) => {
                println!(
                    "Granted {} for run '{}' (scope: {}, single_use: {}, expires: {})",
                    grant.grant_id,
                    grant.run_id,
                    grant.scope,
                    grant.single_use,
                    grant.expires_utc.as_deref().unwrap_or("never")
                );
            }
            Err(err) => {
                eprintln!("{err:#}");
                std::process::exit(1);
            }
        }
    }

    fn list_grants(args: &McpGrantsArgs) {
        let state_dir = args
            .state_dir
            .clone()
            .unwrap_or_else(McpConfig::default_state_dir);
        let store = GrantStore::new(state_dir.join("grants.json"));
        match store.list() {
            Ok(grants) if grants.is_empty() => {
                println!("No MCP disclosure grants found.");
            }
            Ok(grants) => {
                for g in grants {
                    let state = if g.is_active_now() {
                        "active"
                    } else if g.used_utc.is_some() {
                        "used"
                    } else {
                        "expired"
                    };
                    println!(
                        "{}  run={}  scope={}  state={}  single_use={}  expires={}",
                        g.grant_id,
                        g.run_id,
                        g.scope,
                        state,
                        g.single_use,
                        g.expires_utc.as_deref().unwrap_or("never")
                    );
                }
            }
            Err(err) => {
                eprintln!("{err:#}");
                std::process::exit(1);
            }
        }
    }

    fn revoke(args: &McpRevokeArgs) {
        let state_dir = args
            .state_dir
            .clone()
            .unwrap_or_else(McpConfig::default_state_dir);
        let store = GrantStore::new(state_dir.join("grants.json"));
        let target = if args.all {
            None
        } else {
            args.grant_id.as_deref()
        };
        match store.revoke(target) {
            Ok(removed) => println!("Revoked {} grant(s).", removed),
            Err(err) => {
                eprintln!("{err:#}");
                std::process::exit(1);
            }
        }
    }
}
