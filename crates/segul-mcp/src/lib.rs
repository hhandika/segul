//! Privacy-first Model Context Protocol (MCP) server for SEGUL.
//!
//! Designed to be wired directly into the `segul` CLI binary (`segul mcp`),
//! defaulting to `blind` privacy mode so AI agents never see user biological
//! data, taxon/sample identifiers, or host filesystem paths unless the user
//! explicitly grants disclosure via MCP Elicitation or `segul mcp grant`.

pub mod catalog;
pub mod config;
pub mod mounts;
pub mod privacy;
pub mod protocol;
pub mod server;
pub mod store;
pub mod worker;

use std::io::{self, BufReader, BufWriter, Cursor, IsTerminal};

use anyhow::{Context, Result, bail};
use serde_json::Value;

use crate::config::{MaxDisclose, McpConfig, PrivacyLevel};
use crate::protocol::{McpHandler, serve_stdio};
use crate::server::{SegulMcpServer, validate_tool_schemas};

/// Start the SEGUL MCP server on `stdin`/`stdout`.
pub fn run_stdio_server(config: McpConfig) -> Result<()> {
    let mut server = SegulMcpServer::new(config)?;
    let stdin = io::stdin();
    if stdin.is_terminal() {
        eprintln!(
            "segul mcp is a stdio MCP server (waiting for JSON-RPC messages on stdin; press Ctrl+C to exit).\n\
             You do not normally run this in a terminal—register it in your AI client so the client launches it automatically.\n\
             Tip: run `segul mcp check ...` to test mounts or `segul mcp config --client <client> ...` to generate client config."
        );
    }
    let stdout = io::stdout();
    let mut reader = BufReader::new(stdin.lock());
    let mut writer = BufWriter::new(stdout.lock());
    serve_stdio(&mut reader, &mut writer, &mut server)
}

/// Run a fast in-process MCP handshake and tool-schema self-test without touching user mounts.
///
/// Returns the number of advertised tools on success.
pub fn verify_protocol_handshake(segul_version: &str) -> Result<usize> {
    let state_dir = McpConfig::default_state_dir();
    let config = McpConfig {
        privacy: PrivacyLevel::Strict,
        max_disclose: MaxDisclose::None,
        mounts: Vec::new(),
        audit_log: state_dir.join("mcp-audit.jsonl"),
        state_dir,
        allow_overwrite: false,
        timeout_secs: 60,
        segul_version: segul_version.to_string(),
        worker_binary: None,
    };
    let mut server = SegulMcpServer::new(config)?;
    let tools = server.list_tools();
    validate_tool_schemas(&tools)?;

    for version in ["2025-03-26", "2025-11-25"] {
        let input = format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":0,\"method\":\"initialize\",\"params\":{{\"protocolVersion\":\"{version}\",\"capabilities\":{{}},\"clientInfo\":{{\"name\":\"segul-check\",\"version\":\"0.1.0\"}}}}}}\n\
             {{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}}\n\
             {{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/list\"}}\n"
        );
        let mut reader = Cursor::new(input.as_bytes());
        let mut out = Vec::new();
        serve_stdio(&mut reader, &mut out, &mut server)?;
        let text = String::from_utf8(out).context("Non-UTF-8 MCP stdout during self-test")?;
        let frames: Vec<Value> = text
            .lines()
            .map(serde_json::from_str)
            .collect::<std::result::Result<_, _>>()
            .context("Invalid JSON-RPC frame during self-test")?;
        if frames.len() != 2 {
            bail!(
                "Expected 2 JSON-RPC responses during handshake check, got {}",
                frames.len()
            );
        }
        let negotiated = frames[0]["result"]["protocolVersion"]
            .as_str()
            .unwrap_or("");
        if negotiated != version {
            bail!(
                "Protocol negotiation mismatch: requested '{}', got '{}'",
                version,
                negotiated
            );
        }
        let listed = frames[1]["result"]["tools"]
            .as_array()
            .map(Vec::len)
            .unwrap_or(0);
        if listed != tools.len() {
            bail!(
                "Expected {} tools from tools/list, got {}",
                tools.len(),
                listed
            );
        }
    }

    Ok(tools.len())
}
