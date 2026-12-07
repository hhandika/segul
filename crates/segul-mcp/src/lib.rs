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

use std::io::{self, BufReader, BufWriter};

use anyhow::Result;

use crate::config::McpConfig;
use crate::protocol::serve_stdio;
use crate::server::SegulMcpServer;

/// Start the SEGUL MCP server on `stdin`/`stdout`.
pub fn run_stdio_server(config: McpConfig) -> Result<()> {
    let mut server = SegulMcpServer::new(config)?;
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut reader = BufReader::new(stdin.lock());
    let mut writer = BufWriter::new(stdout.lock());
    serve_stdio(&mut reader, &mut writer, &mut server)
}
