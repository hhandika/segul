//! MCP JSON-RPC 2.0 `stdio` transport with structured tool outputs, tool
//! annotations, and bidirectional interactive Elicitation (Form Mode).

use std::collections::VecDeque;
use std::io::{BufRead, Write};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Latest MCP protocol version supported natively, plus backward compatibility.
pub const DEFAULT_PROTOCOL_VERSION: &str = "2025-11-25";

const SUPPORTED_VERSIONS: &[&str] = &[
    "2026-07-28",
    "2025-11-25",
    "2025-06-18",
    "2025-03-26",
    "2024-11-05",
];

/// Negotiate the MCP protocol version against a client's requested version.
///
/// Matches exact supported revisions (including `2025-03-26` used by `rmcp`/Codex)
/// and never replies with a version newer than an ISO-dated client request.
pub fn negotiate_protocol_version(requested: &str) -> &'static str {
    let trimmed = requested.trim();
    if let Some(&exact) = SUPPORTED_VERSIONS.iter().find(|&&v| v == trimmed) {
        return exact;
    }
    if is_iso_date(trimmed) {
        return SUPPORTED_VERSIONS
            .iter()
            .copied()
            .find(|&v| v <= trimmed)
            .unwrap_or(SUPPORTED_VERSIONS[SUPPORTED_VERSIONS.len() - 1]);
    }
    DEFAULT_PROTOCOL_VERSION
}

fn is_iso_date(s: &str) -> bool {
    let bytes = s.as_bytes();
    bytes.len() == 10
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && bytes
            .iter()
            .enumerate()
            .all(|(i, b)| i == 4 || i == 7 || b.is_ascii_digit())
}

/// MCP tool annotations guiding host approval UIs.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolAnnotations {
    pub read_only_hint: bool,
    pub destructive_hint: bool,
    pub idempotent_hint: bool,
    pub open_world_hint: bool,
}

/// Tool definition returned by `tools/list`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolDefinition {
    pub name: &'static str,
    pub description: &'static str,
    pub input_schema: Value,
    pub annotations: ToolAnnotations,
}

/// Outcome of a tool invocation returned in `tools/call`.
#[derive(Debug, Clone)]
pub struct ToolCallOutcome {
    pub payload: Value,
    pub is_error: bool,
}

impl ToolCallOutcome {
    pub fn ok(payload: Value) -> Self {
        Self {
            payload,
            is_error: false,
        }
    }

    pub fn err(message: impl Into<String>) -> Self {
        Self {
            payload: json!({ "error": message.into() }),
            is_error: true,
        }
    }
}

/// Result of an interactive MCP `elicitation/create` Form Mode request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ElicitationOutcome {
    Accepted(Value),
    Declined,
    Cancelled,
    Unsupported,
}

/// Server-to-client elicitation channel passed into tool handlers.
pub trait ElicitationChannel {
    fn supports_elicitation(&self) -> bool;

    fn elicit_form(&mut self, message: &str, schema: Value) -> Result<ElicitationOutcome>;
}

/// Handler trait implemented by [`crate::server::SegulMcpServer`].
pub trait McpHandler {
    fn server_name(&self) -> &str;
    fn server_version(&self) -> &str;
    fn instructions(&self) -> String;
    fn list_tools(&self) -> Vec<ToolDefinition>;
    fn call_tool(
        &mut self,
        name: &str,
        arguments: Value,
        elicit: &mut dyn ElicitationChannel,
    ) -> ToolCallOutcome;
}

#[derive(Debug, Deserialize)]
struct JsonRpcIncoming {
    #[serde(default)]
    id: Option<Value>,
    #[serde(default)]
    method: Option<String>,
    #[serde(default)]
    params: Value,
}

/// Run the newline-delimited JSON-RPC 2.0 loop over `(reader, writer)`.
pub fn serve_stdio<R, W, H>(reader: &mut R, writer: &mut W, handler: &mut H) -> Result<()>
where
    R: BufRead,
    W: Write,
    H: McpHandler,
{
    let mut session = TransportSession {
        reader,
        writer,
        pending_lines: VecDeque::new(),
        client_supports_elicitation: false,
        next_server_req_id: 1,
    };

    while let Some(line) = session.next_message_line()? {
        if line.trim().is_empty() {
            continue;
        }
        let msg: JsonRpcIncoming = match serde_json::from_str(&line) {
            Ok(parsed) => parsed,
            Err(err) => {
                session.write_error(Value::Null, -32700, &format!("Parse error: {}", err))?;
                continue;
            }
        };

        let Some(method) = msg.method.as_deref() else {
            // Stray response outside an active server->client request; ignore.
            continue;
        };

        match method {
            "initialize" => {
                let id = msg.id.unwrap_or(Value::Null);
                let requested = msg
                    .params
                    .get("protocolVersion")
                    .and_then(Value::as_str)
                    .unwrap_or(DEFAULT_PROTOCOL_VERSION);
                let negotiated = negotiate_protocol_version(requested);
                session.client_supports_elicitation = msg
                    .params
                    .get("capabilities")
                    .and_then(|c| c.get("elicitation"))
                    .is_some();

                let result = json!({
                    "protocolVersion": negotiated,
                    "capabilities": {
                        "tools": { "listChanged": false }
                    },
                    "serverInfo": {
                        "name": handler.server_name(),
                        "version": handler.server_version(),
                    },
                    "instructions": handler.instructions(),
                });
                session.write_result(id, result)?;
            }
            "notifications/initialized" | "notifications/cancelled" => {
                // Notifications have no response.
            }
            "ping" => {
                if let Some(id) = msg.id {
                    session.write_result(id, json!({}))?;
                }
            }
            "tools/list" => {
                let id = msg.id.unwrap_or(Value::Null);
                let tools = handler.list_tools();
                session.write_result(id, json!({ "tools": tools }))?;
            }
            "resources/list" => {
                let id = msg.id.unwrap_or(Value::Null);
                session.write_result(id, json!({ "resources": [] }))?;
            }
            "resources/templates/list" => {
                let id = msg.id.unwrap_or(Value::Null);
                session.write_result(id, json!({ "resourceTemplates": [] }))?;
            }
            "prompts/list" => {
                let id = msg.id.unwrap_or(Value::Null);
                session.write_result(id, json!({ "prompts": [] }))?;
            }
            "tools/call" => {
                let id = msg.id.unwrap_or(Value::Null);
                let name = msg
                    .params
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if name.is_empty() {
                    session.write_error(id, -32602, "Missing tool name in tools/call")?;
                    continue;
                }
                let arguments = msg
                    .params
                    .get("arguments")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                let outcome = handler.call_tool(name, arguments, &mut session);
                let text = serde_json::to_string_pretty(&outcome.payload)
                    .unwrap_or_else(|_| outcome.payload.to_string());
                let result = json!({
                    "content": [
                        { "type": "text", "text": text }
                    ],
                    "structuredContent": outcome.payload,
                    "isError": outcome.is_error,
                });
                session.write_result(id, result)?;
            }
            other => {
                if let Some(id) = msg.id {
                    session.write_error(id, -32601, &format!("Method not found: {}", other))?;
                }
            }
        }
    }

    Ok(())
}

struct TransportSession<'a, R, W> {
    reader: &'a mut R,
    writer: &'a mut W,
    pending_lines: VecDeque<String>,
    client_supports_elicitation: bool,
    next_server_req_id: u64,
}

impl<R: BufRead, W: Write> TransportSession<'_, R, W> {
    fn next_message_line(&mut self) -> Result<Option<String>> {
        if let Some(buffered) = self.pending_lines.pop_front() {
            return Ok(Some(buffered));
        }
        self.read_raw_line()
    }

    fn read_raw_line(&mut self) -> Result<Option<String>> {
        let mut line = String::new();
        let n = self
            .reader
            .read_line(&mut line)
            .context("Failed reading MCP stdio message")?;
        if n == 0 {
            return Ok(None);
        }
        Ok(Some(line))
    }

    fn write_frame(&mut self, value: &Value) -> Result<()> {
        let encoded = serde_json::to_string(value)?;
        writeln!(self.writer, "{}", encoded).context("Failed writing MCP stdio frame")?;
        self.writer.flush().context("Failed flushing MCP stdio")?;
        Ok(())
    }

    fn write_result(&mut self, id: Value, result: Value) -> Result<()> {
        self.write_frame(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": result,
        }))
    }

    fn write_error(&mut self, id: Value, code: i32, message: &str) -> Result<()> {
        self.write_frame(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": {
                "code": code,
                "message": message,
            }
        }))
    }
}

impl<R: BufRead, W: Write> ElicitationChannel for TransportSession<'_, R, W> {
    fn supports_elicitation(&self) -> bool {
        self.client_supports_elicitation
    }

    fn elicit_form(&mut self, message: &str, schema: Value) -> Result<ElicitationOutcome> {
        if !self.client_supports_elicitation {
            return Ok(ElicitationOutcome::Unsupported);
        }
        let req_id = format!("segul-elicit-{}", self.next_server_req_id);
        self.next_server_req_id += 1;

        self.write_frame(&json!({
            "jsonrpc": "2.0",
            "id": req_id,
            "method": "elicitation/create",
            "params": {
                "message": message,
                "requestedSchema": schema,
            }
        }))?;

        while let Some(line) = self.read_raw_line()? {
            if line.trim().is_empty() {
                continue;
            }
            let parsed: Value = match serde_json::from_str(&line) {
                Ok(v) => v,
                Err(_) => continue,
            };
            let matches_id = parsed
                .get("id")
                .and_then(Value::as_str)
                .is_some_and(|id| id == req_id);
            if matches_id && parsed.get("method").is_none() {
                if parsed.get("error").is_some() {
                    return Ok(ElicitationOutcome::Cancelled);
                }
                let result = parsed.get("result").cloned().unwrap_or(Value::Null);
                let action = result
                    .get("action")
                    .and_then(Value::as_str)
                    .unwrap_or("cancel");
                return Ok(match action {
                    "accept" => ElicitationOutcome::Accepted(
                        result.get("content").cloned().unwrap_or(Value::Null),
                    ),
                    "decline" => ElicitationOutcome::Declined,
                    _ => ElicitationOutcome::Cancelled,
                });
            }
            // Buffer any interleaved client requests/notifications for the main loop.
            self.pending_lines.push_back(line);
        }

        Ok(ElicitationOutcome::Cancelled)
    }
}

#[cfg(test)]
mod test {
    use std::io::Cursor;

    use super::*;

    struct DummyHandler;

    impl McpHandler for DummyHandler {
        fn server_name(&self) -> &str {
            "dummy"
        }

        fn server_version(&self) -> &str {
            "0.1.0"
        }

        fn instructions(&self) -> String {
            "ok".to_string()
        }

        fn list_tools(&self) -> Vec<ToolDefinition> {
            Vec::new()
        }

        fn call_tool(
            &mut self,
            _name: &str,
            _arguments: Value,
            _elicit: &mut dyn ElicitationChannel,
        ) -> ToolCallOutcome {
            ToolCallOutcome::ok(json!({}))
        }
    }

    #[test]
    fn test_negotiate_protocol_version() {
        assert_eq!(negotiate_protocol_version("2025-03-26"), "2025-03-26");
        assert_eq!(negotiate_protocol_version("2025-06-18"), "2025-06-18");
        assert_eq!(negotiate_protocol_version("2025-11-25"), "2025-11-25");
        assert_eq!(negotiate_protocol_version("2024-11-05"), "2024-11-05");
        assert_eq!(negotiate_protocol_version("2025-05-01"), "2025-03-26");
        assert_eq!(negotiate_protocol_version("2027-01-01"), "2026-07-28");
        assert_eq!(negotiate_protocol_version("2024-01-01"), "2024-11-05");
        assert_eq!(negotiate_protocol_version(""), DEFAULT_PROTOCOL_VERSION);
    }

    #[test]
    fn test_serve_stdio_handles_2025_03_26_and_empty_probes() {
        let input = concat!(
            r#"{"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"codex","version":"0.1"}}}"#,
            "\n",
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            "\n",
            r#"{"jsonrpc":"2.0","id":1,"method":"resources/list"}"#,
            "\n",
            r#"{"jsonrpc":"2.0","id":2,"method":"resources/templates/list"}"#,
            "\n",
            r#"{"jsonrpc":"2.0","id":3,"method":"prompts/list"}"#,
            "\n"
        );
        let mut reader = Cursor::new(input.as_bytes());
        let mut out = Vec::new();
        let mut handler = DummyHandler;
        serve_stdio(&mut reader, &mut out, &mut handler).unwrap();

        let text = String::from_utf8(out).unwrap();
        let frames: Vec<Value> = text
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(frames.len(), 4);
        assert_eq!(frames[0]["result"]["protocolVersion"], "2025-03-26");
        assert_eq!(frames[1]["result"]["resources"], json!([]));
        assert_eq!(frames[2]["result"]["resourceTemplates"], json!([]));
        assert_eq!(frames[3]["result"]["prompts"], json!([]));
    }
}
