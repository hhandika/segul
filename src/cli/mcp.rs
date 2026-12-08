//! CLI entry points for `segul mcp` (stdio server, setup helpers, and local
//! CLI grants) and the hidden `segul __mcp-worker` subprocess.

use std::path::PathBuf;

use clap::crate_version;
use segul_mcp::config::{
    MaxDisclose, McpConfig, MountMode, MountSpec, PrivacyLevel, expand_tilde, render_client_config,
};
use segul_mcp::mounts::MountTable;
use segul_mcp::privacy::grants::GrantStore;
use segul_mcp::worker::run_worker_main;

use crate::cli::args::mcp::{
    McpAction, McpArgs, McpCheckArgs, McpConfigArgs, McpGrantArgs, McpGrantsArgs, McpRevokeArgs,
    McpServerOpts, McpWorkerArgs,
};

pub(in crate::cli) struct McpCliParser;

impl McpCliParser {
    pub(in crate::cli) fn run(args: &McpArgs) {
        match &args.action {
            Some(McpAction::Check(check_args)) => Self::check(&args.server, check_args),
            Some(McpAction::Config(config_args)) => Self::config(&args.server, config_args),
            Some(McpAction::Grant(grant_args)) => Self::grant(grant_args),
            Some(McpAction::Grants(list_args)) => Self::list_grants(list_args),
            Some(McpAction::Revoke(revoke_args)) => Self::revoke(revoke_args),
            None => Self::serve(&args.server),
        }
    }

    pub(in crate::cli) fn run_worker(args: &McpWorkerArgs) {
        if let Err(err) = run_worker_main(&args.job, &args.result) {
            eprintln!("{err:#}");
            std::process::exit(1);
        }
    }

    fn serve(opts: &McpServerOpts) {
        let mounts = Self::parse_mounts(opts);
        let state_dir = Self::resolve_state_dir(opts.state_dir.as_ref());
        let audit_log = Self::resolve_audit_log(opts.audit_log.as_ref(), &state_dir);

        let config = McpConfig {
            privacy: opts.privacy,
            max_disclose: opts.max_disclose,
            mounts,
            state_dir,
            audit_log,
            allow_overwrite: opts.allow_overwrite,
            timeout_secs: opts.timeout_secs,
            segul_version: crate_version!().to_string(),
            worker_binary: None,
        };

        if let Err(err) = segul_mcp::run_stdio_server(config) {
            eprintln!("segul mcp error: {err:#}");
            std::process::exit(1);
        }
    }

    fn check(parent: &McpServerOpts, args: &McpCheckArgs) {
        let opts = Self::merge_mount_opts(parent, &args.server);
        let mounts = Self::parse_mounts(&opts);
        let checks = match MountTable::check_specs(&mounts) {
            Ok(c) => c,
            Err(err) => {
                eprintln!("segul mcp check failed: {err:#}");
                std::process::exit(1);
            }
        };

        let tool_count = match segul_mcp::verify_protocol_handshake(crate_version!()) {
            Ok(n) => n,
            Err(err) => {
                eprintln!("segul mcp check failed: {err:#}");
                std::process::exit(1);
            }
        };

        let binary = Self::resolved_binary_path(None);
        let state_dir = Self::resolve_state_dir(opts.state_dir.as_ref());
        let audit_log = Self::resolve_audit_log(opts.audit_log.as_ref(), &state_dir);

        println!("SEGUL MCP configuration check passed.");
        println!("{:18}: {}", "Binary", binary);
        println!(
            "{:18}: ok ({tool_count} tools, MCP 2024-11-05..2026-07-28)",
            "Protocol"
        );
        println!("{:18}: {}", "Privacy", opts.privacy);
        println!("{:18}: {}", "Max disclose", opts.max_disclose);
        println!("{:18}: {}", "State directory", state_dir.display());
        println!("{:18}: {}", "Audit log", audit_log.display());
        if checks.is_empty() {
            println!("{:18}: none configured", "Mounts");
            if opts.privacy != PrivacyLevel::Strict {
                println!(
                    "Note: pass --mount ALIAS=DIR and --mount-rw ALIAS=DIR to let the agent \
                     run local tasks, or use --privacy strict for planning only."
                );
            }
        } else {
            println!("{:18}: {}", "Mounts", checks.len());
            for item in &checks {
                let mode = match item.mode {
                    MountMode::ReadOnly => "read-only",
                    MountMode::ReadWrite => "read-write",
                };
                let status = match (item.exists, item.entry_count) {
                    (true, Some(0)) => "empty directory".to_string(),
                    (true, Some(1)) => "1 entry".to_string(),
                    (true, Some(n)) => format!("{n} entries"),
                    (true, None) => "exists".to_string(),
                    (false, _) => "will be created on start".to_string(),
                };
                println!(
                    "  - {:12} [{}] {} ({})",
                    item.alias,
                    mode,
                    item.resolved_path.display(),
                    status
                );
            }
        }
    }

    fn config(parent: &McpServerOpts, args: &McpConfigArgs) {
        let opts = Self::merge_mount_opts(parent, &args.server);
        let mounts = Self::parse_mounts(&opts);
        let checks = match MountTable::check_specs(&mounts) {
            Ok(c) => c,
            Err(err) => {
                eprintln!("segul mcp config failed: {err:#}");
                std::process::exit(1);
            }
        };

        let command = Self::resolved_binary_path(args.command.as_ref());
        let mut mcp_args = vec!["mcp".to_string()];
        if opts.privacy != PrivacyLevel::Blind {
            mcp_args.push("--privacy".to_string());
            mcp_args.push(opts.privacy.as_str().to_string());
        }
        if opts.max_disclose != MaxDisclose::Methods {
            mcp_args.push("--max-disclose".to_string());
            mcp_args.push(opts.max_disclose.as_str().to_string());
        }
        for item in &checks {
            let flag = match item.mode {
                MountMode::ReadOnly => "--mount",
                MountMode::ReadWrite => "--mount-rw",
            };
            mcp_args.push(flag.to_string());
            mcp_args.push(format!("{}={}", item.alias, item.resolved_path.display()));
        }
        if let Some(dir) = &opts.state_dir {
            mcp_args.push("--state-dir".to_string());
            mcp_args.push(expand_tilde(dir).to_string_lossy().into_owned());
        }
        if let Some(log) = &opts.audit_log {
            mcp_args.push("--audit-log".to_string());
            mcp_args.push(expand_tilde(log).to_string_lossy().into_owned());
        }
        if opts.allow_overwrite {
            mcp_args.push("--allow-overwrite".to_string());
        }
        if opts.timeout_secs != 1800 {
            mcp_args.push("--timeout-secs".to_string());
            mcp_args.push(opts.timeout_secs.to_string());
        }

        let rendered = render_client_config(args.client, &args.name, &command, &mcp_args);
        println!("{rendered}");
        eprintln!(
            "\n{}\nRestart or reload your AI client after saving—do not run `segul mcp` manually in a terminal.",
            args.client.config_location_hint()
        );
    }

    fn grant(args: &McpGrantArgs) {
        let state_dir = Self::resolve_state_dir(args.state_dir.as_ref());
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
        let state_dir = Self::resolve_state_dir(args.state_dir.as_ref());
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
        let state_dir = Self::resolve_state_dir(args.state_dir.as_ref());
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

    fn parse_mounts(opts: &McpServerOpts) -> Vec<MountSpec> {
        let mut mounts = Vec::with_capacity(opts.mounts.len() + opts.mounts_rw.len());
        for raw in &opts.mounts {
            match MountSpec::parse(raw, MountMode::ReadOnly) {
                Ok(spec) => mounts.push(spec),
                Err(err) => {
                    eprintln!("{err}");
                    std::process::exit(1);
                }
            }
        }
        for raw in &opts.mounts_rw {
            match MountSpec::parse(raw, MountMode::ReadWrite) {
                Ok(spec) => mounts.push(spec),
                Err(err) => {
                    eprintln!("{err}");
                    std::process::exit(1);
                }
            }
        }
        mounts
    }

    fn merge_mount_opts(parent: &McpServerOpts, sub: &McpServerOpts) -> McpServerOpts {
        let mut merged = sub.clone();
        if !parent.mounts.is_empty() {
            let mut combined = parent.mounts.clone();
            combined.extend(merged.mounts);
            merged.mounts = combined;
        }
        if !parent.mounts_rw.is_empty() {
            let mut combined = parent.mounts_rw.clone();
            combined.extend(merged.mounts_rw);
            merged.mounts_rw = combined;
        }
        if merged.privacy == PrivacyLevel::Blind && parent.privacy != PrivacyLevel::Blind {
            merged.privacy = parent.privacy;
        }
        if merged.max_disclose == MaxDisclose::Methods
            && parent.max_disclose != MaxDisclose::Methods
        {
            merged.max_disclose = parent.max_disclose;
        }
        if merged.state_dir.is_none() {
            merged.state_dir = parent.state_dir.clone();
        }
        if merged.audit_log.is_none() {
            merged.audit_log = parent.audit_log.clone();
        }
        if !merged.allow_overwrite {
            merged.allow_overwrite = parent.allow_overwrite;
        }
        if merged.timeout_secs == 1800 && parent.timeout_secs != 1800 {
            merged.timeout_secs = parent.timeout_secs;
        }
        merged
    }

    fn resolve_state_dir(raw: Option<&PathBuf>) -> PathBuf {
        raw.map(|p| expand_tilde(p))
            .unwrap_or_else(McpConfig::default_state_dir)
    }

    fn resolve_audit_log(raw: Option<&PathBuf>, state_dir: &std::path::Path) -> PathBuf {
        raw.map(|p| expand_tilde(p))
            .unwrap_or_else(|| state_dir.join("mcp-audit.jsonl"))
    }

    fn resolved_binary_path(explicit: Option<&PathBuf>) -> String {
        if let Some(cmd) = explicit {
            return expand_tilde(cmd).to_string_lossy().into_owned();
        }
        std::env::current_exe()
            .ok()
            .map(|p| std::fs::canonicalize(&p).unwrap_or(p))
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|| "segul".to_string())
    }
}
