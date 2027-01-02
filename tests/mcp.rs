#![cfg(feature = "mcp")]

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use serde_json::{Value, json};
use tempfile::TempDir;

struct McpTestClient {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_id: u64,
    raw_frames: Vec<String>,
}

impl McpTestClient {
    fn spawn(args: &[&str]) -> Self {
        let bin = env!("CARGO_BIN_EXE_segul");
        let mut child = Command::new(bin)
            .arg("mcp")
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("Failed spawning segul mcp");
        let stdin = child.stdin.take().expect("Missing child stdin");
        let stdout = BufReader::new(child.stdout.take().expect("Missing child stdout"));
        Self {
            child,
            stdin,
            stdout,
            next_id: 1,
            raw_frames: Vec::new(),
        }
    }

    fn send_raw(&mut self, msg: &Value) {
        let encoded = serde_json::to_string(msg).unwrap();
        writeln!(self.stdin, "{}", encoded).unwrap();
        self.stdin.flush().unwrap();
    }

    fn read_frame(&mut self) -> Value {
        let mut line = String::new();
        let n = self.stdout.read_line(&mut line).unwrap();
        assert!(n > 0, "Unexpected EOF from segul mcp stdout");
        let parsed: Value = serde_json::from_str(&line)
            .unwrap_or_else(|e| panic!("Non-JSON-RPC line on stdout: {:?} ({})", line, e));
        self.raw_frames.push(line);
        parsed
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        self.send_raw(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        }));
        let resp = self.read_frame();
        assert_eq!(resp["id"], json!(id));
        resp
    }

    fn initialize(&mut self, supports_elicitation: bool) -> Value {
        let caps = if supports_elicitation {
            json!({ "elicitation": {} })
        } else {
            json!({})
        };
        let resp = self.request(
            "initialize",
            json!({
                "protocolVersion": "2025-11-25",
                "capabilities": caps,
                "clientInfo": { "name": "segul-test-client", "version": "0.1.0" }
            }),
        );
        self.send_raw(&json!({
            "jsonrpc": "2.0",
            "method": "notifications/initialized",
            "params": {}
        }));
        resp
    }

    fn call_tool(&mut self, name: &str, arguments: Value) -> (bool, Value) {
        let resp = self.request(
            "tools/call",
            json!({
                "name": name,
                "arguments": arguments,
            }),
        );
        let result = &resp["result"];
        let is_error = result["isError"].as_bool().unwrap_or(false);
        let structured = result["structuredContent"].clone();
        (is_error, structured)
    }

    fn all_stdout_text(&self) -> String {
        self.raw_frames.join("\n")
    }
}

impl Drop for McpTestClient {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn run_segul_cli(args: &[&str]) -> String {
    let bin = env!("CARGO_BIN_EXE_segul");
    let out = Command::new(bin)
        .args(args)
        .output()
        .expect("Failed running segul CLI");
    assert!(
        out.status.success(),
        "segul {:?} failed: {}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn write_canary_fixtures(root: &Path) -> (std::path::PathBuf, std::path::PathBuf) {
    let align_dir = root.join("CANARY_SECRET_DIR_441");
    fs::create_dir_all(&align_dir).unwrap();
    let fas = align_dir.join("CANARY_LOCUS_771.fas");
    fs::write(
        &fas,
        ">CANARY_PATIENT_ALPHA\nACGTACGTACGTACGTACGT\n\
         >CANARY_PATIENT_BETA\nACGTACGTACGTTTGTACGT\n\
         >CANARY_PATIENT_GAMMA\nNNNNNNNNNNNNACGTACGT\n",
    )
    .unwrap();

    let read_dir = root.join("CANARY_READS_DIR_552");
    fs::create_dir_all(&read_dir).unwrap();
    let fastq = read_dir.join("CANARY_SAMPLE_882.fastq");
    let mut fq = String::new();
    for i in 0..25 {
        fq.push_str(&format!(
            "@CANARY_INST_99:1:1101:1000:{}\n\
             TGCATGCATGCATGCATGCATGCATGCATGCA\n\
             +\n\
             IIIIIIIIIIIIIIIIIIIIIIIIIIIIIIII\n",
            2000 + i
        ));
    }
    fs::write(&fastq, fq).unwrap();

    (align_dir, read_dir)
}

#[test]
fn test_mcp_strict_mode_blocks_execution_and_plans_workflow() {
    let tmp = TempDir::with_prefix("segul-mcp-strict").unwrap();
    let state_dir = tmp.path().join("state");
    let state_str = state_dir.to_string_lossy().into_owned();

    let mut client = McpTestClient::spawn(&["--privacy", "strict", "--state-dir", &state_str]);
    let init = client.initialize(false);
    assert_eq!(init["result"]["serverInfo"]["name"], "segul-mcp");

    let list_resp = client.request("tools/list", json!({}));
    let tools = list_resp["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 9);

    let (is_err, tasks) = client.call_tool("segul_list_tasks", json!({}));
    assert!(!is_err);
    assert_eq!(tasks["count"], 27);
    assert_eq!(tasks["execution_enabled"], false);

    let (is_err, desc) =
        client.call_tool("segul_describe_task", json!({ "kind": "align.summary" }));
    assert!(!is_err);
    assert_eq!(desc["kind"], "align.summary");

    let (is_err, plan) = client.call_tool(
        "segul_plan_workflow",
        json!({
            "name": "qc_plan",
            "steps": [
                {
                    "id": "sum",
                    "kind": "align.summary",
                    "input_mount": "loci",
                    "parameters": desc["example_parameters"]
                }
            ]
        }),
    );
    assert!(!is_err);
    assert_eq!(plan["valid"], true);
    assert!(
        plan["cli_commands"][0]
            .as_str()
            .unwrap()
            .contains("segul align summary")
    );

    // Execution must be strictly blocked in strict mode.
    let (is_err, blocked) = client.call_tool(
        "segul_analyze",
        json!({
            "kind": "align.summary",
            "input_mount": "loci",
            "output_mount": "out",
            "parameters": desc["example_parameters"]
        }),
    );
    assert!(is_err);
    assert!(blocked["error"].as_str().unwrap().contains("strict"));
}

#[test]
fn test_mcp_blind_default_canary_zero_leak_cli_grant_and_pseudonym_roundtrip() {
    let tmp = TempDir::with_prefix("segul-mcp-blind").unwrap();
    let (align_dir, read_dir) = write_canary_fixtures(tmp.path());
    let out_dir = tmp.path().join("CANARY_OUT_DIR_993");
    let state_dir = tmp.path().join("state");
    let audit_log = state_dir.join("mcp-audit.jsonl");

    let mount_align = format!("loci={}", align_dir.display());
    let mount_reads = format!("reads={}", read_dir.display());
    let mount_out = format!("out={}", out_dir.display());
    let state_str = state_dir.to_string_lossy().into_owned();
    let audit_str = audit_log.to_string_lossy().into_owned();

    // Default privacy level is `blind` (no --privacy flag passed).
    let mut client = McpTestClient::spawn(&[
        "--mount",
        &mount_align,
        "--mount",
        &mount_reads,
        "--mount-rw",
        &mount_out,
        "--state-dir",
        &state_str,
        "--audit-log",
        &audit_str,
        "--threads",
        "2",
    ]);
    client.initialize(false);

    // 1. Mount listing must NOT reveal host paths in blind mode.
    let (is_err, mounts) = client.call_tool("segul_list_mounts", json!({}));
    assert!(!is_err);
    assert_eq!(mounts["privacy_level"], "blind");

    // 2. Run align.summary in default blind mode.
    let (is_err, align_res) = client.call_tool(
        "segul_analyze",
        json!({
            "kind": "align.summary",
            "input_mount": "loci",
            "output_mount": "out",
            "output_subdir": "align_sum",
            "parameters": {
                "input_format": "fasta",
                "datatype": "dna",
                "interval": 5,
                "per_locus": false,
                "prefix": null
            }
        }),
    );
    assert!(!is_err, "align.summary failed: {:?}", align_res);
    assert_eq!(align_res["run_id"], "run_001");
    assert_eq!(align_res["status"], "ok");
    assert!(align_res.get("statistics").is_none());

    // Verify report.json recorded segul-mcp provenance.
    let report_json = fs::read_to_string(out_dir.join("align_sum").join("report.json")).unwrap();
    assert!(report_json.contains("\"segul-mcp\""));
    // The worker keeps the thread limit of the server.
    let report: Value = serde_json::from_str(&report_json).unwrap();
    assert_eq!(report["run"]["platform"]["threads"], 2);

    // 3. Run read.summary in complete mode (triggers FASTQ header + overrepresented seqs).
    let (is_err, read_res) = client.call_tool(
        "segul_analyze",
        json!({
            "kind": "read.summary",
            "input_mount": "reads",
            "output_mount": "out",
            "output_subdir": "read_sum",
            "parameters": {
                "input_format": "fastq",
                "mode": "complete",
                "phred": "33",
                "dup_sketch_size": 1000,
                "qc_profile": "auto",
                "prefix": null
            }
        }),
    );
    assert!(!is_err, "read.summary failed: {:?}", read_res);
    assert_eq!(read_res["run_id"], "run_002");

    // 4. Attempting disclosure without consent must return consent_required.
    let (is_err, need_consent) = client.call_tool(
        "segul_disclose",
        json!({
            "run_id": "run_001",
            "scope": "pseudonymized",
            "reason": "Inspect per-taxon missing data"
        }),
    );
    assert!(!is_err);
    assert_eq!(need_consent["status"], "consent_required");
    assert!(
        need_consent["grant_command"]
            .as_str()
            .unwrap()
            .contains("segul mcp grant run_001 --scope pseudonymized")
    );

    // 5. Assert ZERO canary leakage across all stdout JSON-RPC frames so far!
    let stdout_so_far = client.all_stdout_text();
    for canary in [
        "CANARY_SECRET_DIR_441",
        "CANARY_READS_DIR_552",
        "CANARY_OUT_DIR_993",
        "CANARY_LOCUS_771",
        "CANARY_PATIENT_ALPHA",
        "CANARY_PATIENT_BETA",
        "CANARY_PATIENT_GAMMA",
        "CANARY_SAMPLE_882",
        "CANARY_INST_99",
        "ACGTACGTACGTACGTACGT",
        "TGCATGCATGCATGCATGCA",
    ] {
        assert!(
            !stdout_so_far.contains(canary),
            "Canary '{}' leaked in blind mode stdout!",
            canary
        );
    }

    // 6. Issue local CLI grant, verify `segul mcp grants`, and disclose pseudonymized stats.
    let grant_out = run_segul_cli(&[
        "mcp",
        "grant",
        "run_001",
        "--scope",
        "pseudonymized",
        "--state-dir",
        &state_str,
    ]);
    assert!(grant_out.contains("Granted gnt_"));

    let list_grants_out = run_segul_cli(&["mcp", "grants", "--state-dir", &state_str]);
    assert!(list_grants_out.contains("run=run_001"));
    assert!(list_grants_out.contains("state=active"));

    let (is_err, disclosed) = client.call_tool(
        "segul_disclose",
        json!({
            "run_id": "run_001",
            "scope": "pseudonymized"
        }),
    );
    assert!(!is_err, "disclose failed: {:?}", disclosed);
    assert_eq!(disclosed["status"], "disclosed");
    assert!(
        disclosed["approved_by"]
            .as_str()
            .unwrap()
            .starts_with("cli_grant:gnt_")
    );

    let taxa = disclosed["data"]["statistics"]["taxa"].as_array().unwrap();
    assert_eq!(taxa.len(), 3);
    // Find the taxon with high missingness (CANARY_PATIENT_GAMMA has 12/20 missing).
    let high_missing_token = taxa
        .iter()
        .max_by(|a, b| {
            a["prop_missing"]
                .as_f64()
                .unwrap()
                .partial_cmp(&b["prop_missing"].as_f64().unwrap())
                .unwrap()
        })
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(high_missing_token.starts_with("taxon_"));

    // Still zero real canary strings anywhere in stdout after pseudonymized disclosure!
    let stdout_after_pseudo = client.all_stdout_text();
    for canary in [
        "CANARY_SECRET_DIR_441",
        "CANARY_LOCUS_771",
        "CANARY_PATIENT_ALPHA",
        "CANARY_PATIENT_BETA",
        "CANARY_PATIENT_GAMMA",
    ] {
        assert!(
            !stdout_after_pseudo.contains(canary),
            "Canary '{}' leaked during pseudonymized disclosure!",
            canary
        );
    }

    // Single-use grant must be consumed now: retrying disclose requires consent again.
    let (is_err, retry_res) = client.call_tool(
        "segul_disclose",
        json!({ "run_id": "run_001", "scope": "pseudonymized" }),
    );
    assert!(!is_err);
    assert_eq!(retry_res["status"], "consent_required");

    // 7. Pseudonym round-trip: pass `high_missing_token` to `sequence.remove`!
    let (is_err, remove_res) = client.call_tool(
        "segul_transform",
        json!({
            "kind": "sequence.remove",
            "input_mount": "loci",
            "output_mount": "out",
            "output_subdir": "cleaned",
            "parameters": {
                "input_format": "fasta",
                "datatype": "dna",
                "output_format": "fasta",
                "mode": "id",
                "ids": [high_missing_token],
                "regex": null
            }
        }),
    );
    assert!(!is_err, "sequence.remove failed: {:?}", remove_res);
    let cleaned_fas = fs::read_to_string(out_dir.join("cleaned").join("CANARY_LOCUS_771.fas"))
        .expect("Expected cleaned FASTA output");
    assert!(cleaned_fas.contains("CANARY_PATIENT_ALPHA"));
    assert!(cleaned_fas.contains("CANARY_PATIENT_BETA"));
    assert!(
        !cleaned_fas.contains("CANARY_PATIENT_GAMMA"),
        "Pseudonym token did not resolve to real high-missing taxon!"
    );

    // 8. Even when disclosing `read.summary` at `identifiers` scope, FASTQ headers
    //    and overrepresented DNA sequences MUST remain redacted.
    run_segul_cli(&[
        "mcp",
        "grant",
        "run_002",
        "--scope",
        "identifiers",
        "--state-dir",
        &state_str,
    ]);
    let (is_err, read_disc) = client.call_tool(
        "segul_disclose",
        json!({ "run_id": "run_002", "scope": "identifiers" }),
    );
    assert!(!is_err);
    assert_eq!(read_disc["status"], "disclosed");
    let read_disc_str = serde_json::to_string(&read_disc).unwrap();
    assert!(!read_disc_str.contains("CANARY_INST_99"));
    assert!(!read_disc_str.contains("TGCATGCATGCATGCATGCA"));

    // 9. Verify audit log recorded decisions without leaking biological canaries.
    let audit_text = fs::read_to_string(&audit_log).unwrap();
    assert!(audit_text.contains("task_executed"));
    assert!(audit_text.contains("disclose_consent_required"));
    assert!(audit_text.contains("disclose_approved"));
    assert!(!audit_text.contains("CANARY_PATIENT_ALPHA"));

    // 10. Revoke works cleanly.
    let revoke_out = run_segul_cli(&["mcp", "revoke", "--all", "--state-dir", &state_str]);
    assert!(revoke_out.contains("Revoked"));
}

#[test]
fn test_mcp_interactive_elicitation_decline_and_downgrade() {
    let tmp = TempDir::with_prefix("segul-mcp-elicit").unwrap();
    let (align_dir, _) = write_canary_fixtures(tmp.path());
    let out_dir = tmp.path().join("out");
    let state_dir = tmp.path().join("state");

    let mount_align = format!("loci={}", align_dir.display());
    let mount_out = format!("out={}", out_dir.display());
    let state_str = state_dir.to_string_lossy().into_owned();

    let mut client = McpTestClient::spawn(&[
        "--mount",
        &mount_align,
        "--mount-rw",
        &mount_out,
        "--state-dir",
        &state_str,
    ]);
    client.initialize(true);

    let (is_err, _) = client.call_tool(
        "segul_analyze",
        json!({
            "kind": "align.summary",
            "input_mount": "loci",
            "output_mount": "out",
            "output_subdir": "sum1",
            "parameters": {
                "input_format": "fasta",
                "datatype": "dna",
                "interval": 5,
                "per_locus": false,
                "prefix": null
            }
        }),
    );
    assert!(!is_err);

    // 1. Send segul_disclose -> server sends elicitation/create -> user declines.
    let req_id_1 = client.next_id;
    client.next_id += 1;
    client.send_raw(&json!({
        "jsonrpc": "2.0",
        "id": req_id_1,
        "method": "tools/call",
        "params": {
            "name": "segul_disclose",
            "arguments": {
                "run_id": "run_001",
                "scope": "identifiers",
                "reason": "Inspect taxon names"
            }
        }
    }));
    let elicit_req = client.read_frame();
    assert_eq!(elicit_req["method"], "elicitation/create");
    let elicit_id = elicit_req["id"].clone();
    client.send_raw(&json!({
        "jsonrpc": "2.0",
        "id": elicit_id,
        "result": { "action": "decline" }
    }));
    let tool_resp = client.read_frame();
    assert_eq!(tool_resp["id"], json!(req_id_1));
    assert_eq!(tool_resp["result"]["structuredContent"]["status"], "denied");

    // 2. Send segul_disclose -> user accepts but downgrades scope to `aggregate`.
    let req_id_2 = client.next_id;
    client.next_id += 1;
    client.send_raw(&json!({
        "jsonrpc": "2.0",
        "id": req_id_2,
        "method": "tools/call",
        "params": {
            "name": "segul_disclose",
            "arguments": {
                "run_id": "run_001",
                "scope": "identifiers",
                "reason": "Inspect summary"
            }
        }
    }));
    let elicit_req_2 = client.read_frame();
    assert_eq!(elicit_req_2["method"], "elicitation/create");
    client.send_raw(&json!({
        "jsonrpc": "2.0",
        "id": elicit_req_2["id"],
        "result": {
            "action": "accept",
            "content": { "approve": true, "scope": "aggregate" }
        }
    }));
    let tool_resp_2 = client.read_frame();
    let structured = &tool_resp_2["result"]["structuredContent"];
    assert_eq!(structured["status"], "disclosed");
    assert_eq!(structured["approved_by"], "elicitation");
    assert_eq!(structured["data"]["scope"], "aggregate");
    assert!(structured["data"]["statistics"]["summary"]["taxa"] == 3);
    assert!(
        !client.all_stdout_text().contains("CANARY_PATIENT_ALPHA"),
        "Downgraded aggregate disclosure must not leak taxon names!"
    );
}

#[test]
fn test_mcp_plot_verify_and_security_guards() {
    let tmp = TempDir::with_prefix("segul-mcp-guard").unwrap();
    let (align_dir, _) = write_canary_fixtures(tmp.path());
    let out_dir = tmp.path().join("out");
    let state_dir = tmp.path().join("state");

    let mount_align = format!("loci={}", align_dir.display());
    let mount_out = format!("out={}", out_dir.display());
    let state_str = state_dir.to_string_lossy().into_owned();

    let mut client = McpTestClient::spawn(&[
        "--mount",
        &mount_align,
        "--mount-rw",
        &mount_out,
        "--state-dir",
        &state_str,
    ]);
    client.initialize(false);

    // Path traversal must fail and never leak host paths.
    let (is_err, trav) = client.call_tool(
        "segul_analyze",
        json!({
            "kind": "align.summary",
            "input_mount": "loci",
            "input_subpath": "../outside",
            "output_mount": "out",
            "output_subdir": "bad",
            "parameters": {
                "input_format": "fasta",
                "datatype": "dna",
                "interval": 5,
                "per_locus": false,
                "prefix": null
            }
        }),
    );
    assert!(is_err);
    assert!(
        !trav["error"]
            .as_str()
            .unwrap()
            .contains("CANARY_SECRET_DIR_441")
    );

    // Writing to read-only mount must fail.
    let (is_err, ro_err) = client.call_tool(
        "segul_analyze",
        json!({
            "kind": "align.summary",
            "input_mount": "loci",
            "output_mount": "loci",
            "output_subdir": "bad",
            "parameters": {
                "input_format": "fasta",
                "datatype": "dna",
                "interval": 5,
                "per_locus": false,
                "prefix": null
            }
        }),
    );
    assert!(is_err);
    assert!(ro_err["error"].as_str().unwrap().contains("read-only"));

    // Valid run -> plot SVG locally -> verify checksums -> overwrite blocked.
    let (is_err, run_res) = client.call_tool(
        "segul_analyze",
        json!({
            "kind": "align.summary",
            "input_mount": "loci",
            "output_mount": "out",
            "output_subdir": "run_plot",
            "parameters": {
                "input_format": "fasta",
                "datatype": "dna",
                "interval": 5,
                "per_locus": false,
                "prefix": null
            }
        }),
    );
    assert!(!is_err, "{:?}", run_res);

    let (is_err, plot_res) = client.call_tool(
        "segul_plot",
        json!({ "run_id": "run_001", "format": "svg" }),
    );
    assert!(!is_err, "plot failed: {:?}", plot_res);
    assert!(plot_res["charts_written"].as_u64().unwrap() > 0);
    assert!(!client.all_stdout_text().contains("<svg"));

    let (is_err, ver_res) = client.call_tool(
        "segul_analyze",
        json!({ "verify_run_id": "run_001", "verify_scope": "outputs" }),
    );
    assert!(!is_err, "verify failed: {:?}", ver_res);
    assert_eq!(ver_res["passed"], true);

    // Re-using the same non-empty output_subdir without --allow-overwrite must fail.
    let (is_err, ow_err) = client.call_tool(
        "segul_analyze",
        json!({
            "kind": "align.summary",
            "input_mount": "loci",
            "output_mount": "out",
            "output_subdir": "run_plot",
            "parameters": {
                "input_format": "fasta",
                "datatype": "dna",
                "interval": 5,
                "per_locus": false,
                "prefix": null
            }
        }),
    );
    assert!(is_err);
    assert!(
        ow_err["error"]
            .as_str()
            .unwrap()
            .contains("already contains files")
    );
}

#[test]
fn test_mcp_check_and_config_subcommands() {
    let work = TempDir::with_prefix("segul-mcp-helpers").unwrap();
    let loci_dir = work.path().join("loci");
    fs::create_dir_all(&loci_dir).unwrap();
    fs::write(loci_dir.join("gene1.fas"), ">a\nACGT\n").unwrap();
    let out_dir = work.path().join("out_new");

    let mount_ro = format!("loci={}", loci_dir.display());
    let mount_rw = format!("out={}", out_dir.display());
    let bin = env!("CARGO_BIN_EXE_segul");

    // `segul mcp check` validates RO mount and reports pending RW mount without creating it.
    let check_out = Command::new(bin)
        .args([
            "mcp",
            "check",
            "--mount",
            &mount_ro,
            "--mount-rw",
            &mount_rw,
        ])
        .output()
        .expect("Failed running segul mcp check");
    assert!(
        check_out.status.success(),
        "check failed: {}",
        String::from_utf8_lossy(&check_out.stderr)
    );
    let check_stdout = String::from_utf8_lossy(&check_out.stdout);
    assert!(check_stdout.contains("SEGUL MCP configuration check passed."));
    assert!(check_stdout.contains("1 entry"));
    assert!(check_stdout.contains("will be created on start"));
    assert!(!out_dir.exists());

    // `segul mcp config --client claude-desktop` emits valid JSON with absolute paths.
    let cfg_claude = Command::new(bin)
        .args([
            "mcp",
            "config",
            "--client",
            "claude-desktop",
            "--mount",
            &mount_ro,
            "--mount-rw",
            &mount_rw,
        ])
        .output()
        .expect("Failed running segul mcp config");
    assert!(
        cfg_claude.status.success(),
        "config failed: {}",
        String::from_utf8_lossy(&cfg_claude.stderr)
    );
    let parsed: Value = serde_json::from_slice(&cfg_claude.stdout)
        .expect("segul mcp config stdout must be valid JSON");
    assert!(parsed["mcpServers"]["segul"]["command"].is_string());
    let args = parsed["mcpServers"]["segul"]["args"].as_array().unwrap();
    assert_eq!(args[0], "mcp");
    assert!(args.iter().any(|v| v == "--mount"));
    assert!(args.iter().any(|v| v == "--mount-rw"));

    // `segul mcp config --client vscode` uses top-level "servers" with type "stdio".
    let cfg_vscode = Command::new(bin)
        .args(["mcp", "config", "--client", "vscode", "--privacy", "strict"])
        .output()
        .expect("Failed running segul mcp config --client vscode");
    assert!(cfg_vscode.status.success());
    let parsed_vs: Value = serde_json::from_slice(&cfg_vscode.stdout).unwrap();
    assert_eq!(parsed_vs["servers"]["segul"]["type"], "stdio");

    // `segul mcp config --client codex` emits TOML table.
    let cfg_codex = Command::new(bin)
        .args(["mcp", "config", "--client", "codex", "--mount", &mount_ro])
        .output()
        .expect("Failed running segul mcp config --client codex");
    assert!(cfg_codex.status.success());
    let codex_stdout = String::from_utf8_lossy(&cfg_codex.stdout);
    assert!(codex_stdout.contains("[mcp_servers.segul]"));
    assert!(codex_stdout.contains("command = "));
}

#[cfg(unix)]
#[test]
fn test_mcp_mount_tilde_expansion() {
    let fake_home = TempDir::with_prefix("segul-mcp-home").unwrap();
    let loci_dir = fake_home.path().join("datasets").join("alignments");
    fs::create_dir_all(&loci_dir).unwrap();
    fs::write(loci_dir.join("gene1.fas"), ">a\nACGT\n").unwrap();

    let bin = env!("CARGO_BIN_EXE_segul");
    let out = Command::new(bin)
        .env("HOME", fake_home.path())
        .args(["mcp", "check", "--mount", "loci=~/datasets/alignments"])
        .output()
        .expect("Failed running segul mcp check with tilde mount");
    assert!(
        out.status.success(),
        "tilde expansion failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    let canonical = fs::canonicalize(&loci_dir).unwrap();
    assert!(stdout.contains(&canonical.to_string_lossy().into_owned()));
    assert!(stdout.contains("Protocol"));
}

#[test]
fn test_mcp_codex_2025_03_26_handshake_and_tool_schemas() {
    let mut client = McpTestClient::spawn(&["--privacy", "strict"]);
    let init = client.request(
        "initialize",
        json!({
            "protocolVersion": "2025-03-26",
            "capabilities": {},
            "clientInfo": { "name": "codex-mcp-client", "version": "0.1.0" }
        }),
    );
    assert_eq!(init["result"]["protocolVersion"], "2025-03-26");
    client.send_raw(&json!({
        "jsonrpc": "2.0",
        "method": "notifications/initialized"
    }));

    let resources = client.request("resources/list", json!({}));
    assert_eq!(resources["result"]["resources"], json!([]));

    let templates = client.request("resources/templates/list", json!({}));
    assert_eq!(templates["result"]["resourceTemplates"], json!([]));

    let prompts = client.request("prompts/list", json!({}));
    assert_eq!(prompts["result"]["prompts"], json!([]));

    let tools_resp = client.request("tools/list", json!({}));
    let tools = tools_resp["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 9);
    // Verify segul_run_workflow's nested auxiliary array defines an explicit items schema.
    let workflow_tool = tools
        .iter()
        .find(|t| t["name"] == "segul_run_workflow")
        .unwrap();
    let aux_schema =
        &workflow_tool["inputSchema"]["properties"]["steps"]["items"]["properties"]["auxiliary"];
    assert_eq!(aux_schema["type"], "array");
    assert!(aux_schema["items"].is_object());
}
