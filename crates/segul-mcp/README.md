# segul-mcp

Privacy-first Model Context Protocol (MCP) server for [SEGUL](https://www.segul.app/). Compiled directly into the `segul` CLI binary as `segul mcp` (enabled by default; disable with `--no-default-features`).

## How it works

`segul mcp` uses the local **`stdio`** MCP transport. **You do not start `segul mcp` manually in a terminal**—register it once in your AI client (Claude Desktop, Claude Code, OpenAI Codex, Cursor, VS Code, or Antigravity), and the client spawns `segul mcp` automatically when needed.

- **Private by default (`blind`):** Tasks run locally inside mounted directories; normal tool calls return opaque `run_id` receipts, status, timing, file counts, and local viewer hints—no sequences, taxon/sample names, or host paths.
- **Explicit disclosure (`segul_disclose`):** Revealing summary metrics, pseudonymized tables, Methods text, or bounded previews requires your consent via MCP Elicitation or `segul mcp grant`.

## Quick start

1. **Verify your binary and mounted folders** (supports `~` in paths; does not hang or create output folders):

   ```bash
   segul mcp check --mount loci=~/alignments --mount-rw out=~/segul_out
   ```

2. **Generate a ready-to-paste client configuration** (automatically resolves your current executable path—including custom names like `segul-dev`—and expands mount paths):

   ```bash
   segul mcp config --client claude-desktop \
     --mount loci=~/alignments \
     --mount-rw out=~/segul_out
   ```

   Supported `--client` targets: `claude-desktop`, `claude-code`, `codex`, `cursor`, `vscode`, `antigravity`.

3. **Save the snippet in your AI client config and restart the app.** Then ask your agent: *"List my configured SEGUL mounts and available tasks."*

## Client compatibility (Codex vs. ChatGPT)

- **Native local `stdio` clients:** Claude Desktop, Claude Code, **OpenAI Codex** (app/CLI/IDE via `~/.codex/config.toml`), Cursor, VS Code, and Antigravity work directly with `segul mcp`.
- **ChatGPT web / app Connectors (Developer Mode):** ChatGPT Connectors only accept remote HTTPS MCP endpoints (Streamable HTTP / SSE) and cannot directly launch a local `stdio` binary. For private local datasets, use OpenAI Codex or another local `stdio` client.

## Troubleshooting (`Startup failed after 0ms`)

If Codex or a desktop app reports an immediate startup failure:

1. **Use an absolute path in `command`** (never a bare name like `segul-dev` or `~/...`), and keep `mcp` and `--mount` flags in `args`—never inside `command`.
2. **Verify mounts and protocol handshake** with the exact binary referenced in your config:
   ```bash
   /full/path/to/segul mcp check --mount loci=~/alignments --mount-rw out=~/segul_out
   ```
3. **Rebuild custom binaries** after updating SEGUL so your binary includes MCP `2025-03-26` handshake support and `~` mount expansion, then fully restart the AI client (or check `codex mcp list`).

## Documentation

See the full guide at [segul.app/docs/agent-usage/intro](https://www.segul.app/docs/agent-usage/intro/).

## License

MIT
