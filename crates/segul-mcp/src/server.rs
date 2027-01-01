//! Core SEGUL MCP tool router and privacy-enforcing handlers.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use segul_core::report::verify::{VerifyScope, verify_report};
use segul_core::report::workflow::{
    WORKFLOW_SCHEMA_VERSION, WorkflowAuxInput, WorkflowInputSource, WorkflowRecipe, WorkflowStep,
};
use segul_core::report::{ChecksumAlgorithm, ChecksumMode, TaskKind, TaskParameters};
use serde_json::{Value, json};

use crate::catalog::{self, TaskCategory};
use crate::config::{DisclosureScope, McpConfig, PrivacyLevel};
use crate::mounts::MountTable;
use crate::privacy::audit::{AuditLogger, DisclosureAudit};
use crate::privacy::grants::GrantStore;
use crate::privacy::vault::PseudonymVault;
use crate::privacy::{
    MAX_PREVIEW_LINES, build_disclosed_payload, build_task_response, sanitize_error,
    sanitize_verify_report,
};
use crate::protocol::{
    ElicitationChannel, ElicitationOutcome, McpHandler, ToolAnnotations, ToolCallOutcome,
    ToolDefinition,
};
use crate::store::RunStore;
use crate::worker::{WorkerJob, WorkerResponse, spawn_worker};

/// Stateful privacy-first SEGUL MCP server instance.
pub struct SegulMcpServer {
    config: McpConfig,
    mounts: MountTable,
    runs: RunStore,
    vault: PseudonymVault,
    grants: GrantStore,
    audit: AuditLogger,
}

impl SegulMcpServer {
    pub fn new(config: McpConfig) -> Result<Self> {
        let mounts = MountTable::from_specs(&config.mounts)?;
        let grants = GrantStore::new(config.grants_path());
        let audit = AuditLogger::new(config.audit_log.clone());
        Ok(Self {
            config,
            mounts,
            runs: RunStore::new(),
            vault: PseudonymVault::new(),
            grants,
            audit,
        })
    }

    fn handle_list_tasks(&self, args: &Value) -> Result<Value> {
        let filter = match args.get("category").and_then(Value::as_str) {
            Some("analyze") => Some(TaskCategory::Analyze),
            Some("transform") => Some(TaskCategory::Transform),
            Some(other) => bail!(
                "Invalid category '{}'. Expected 'analyze' or 'transform'",
                other
            ),
            None => None,
        };
        let tasks = catalog::list_tasks(filter);
        Ok(json!({
            "privacy_level": self.config.privacy.as_str(),
            "execution_enabled": self.config.privacy.allows_execution(),
            "count": tasks.len(),
            "tasks": tasks,
        }))
    }

    fn handle_describe_task(&self, args: &Value) -> Result<Value> {
        let kind_str = required_str(args, "kind")?;
        let kind: TaskKind = kind_str.parse().map_err(anyhow::Error::msg)?;
        let desc = catalog::describe_task(kind);
        Ok(serde_json::to_value(desc)?)
    }

    fn handle_list_mounts(&self) -> Value {
        let include_paths = self.config.privacy == PrivacyLevel::Standard;
        let mounts = self.mounts.list(include_paths);
        json!({
            "privacy_level": self.config.privacy.as_str(),
            "max_disclose": self.config.effective_max_disclose().as_str(),
            "mounts": mounts,
        })
    }

    fn handle_plan_workflow(&self, args: &Value) -> Result<Value> {
        let name = args
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("segul-workflow");
        let steps_val = args
            .get("steps")
            .and_then(Value::as_array)
            .context("Missing 'steps' array")?;
        if steps_val.is_empty() {
            bail!("Workflow plan must contain at least one step");
        }

        let mut planned_steps = Vec::with_capacity(steps_val.len());
        let mut cli_commands = Vec::with_capacity(steps_val.len());

        for (idx, step) in steps_val.iter().enumerate() {
            let kind_str = required_str(step, "kind")?;
            let kind: TaskKind = kind_str.parse().map_err(anyhow::Error::msg)?;
            let params_val = step
                .get("parameters")
                .cloned()
                .unwrap_or_else(|| catalog::example_of(kind));
            // Validate strictly against segul-core's typed TaskParameters!
            let typed = TaskParameters::from_json_value(kind, &params_val)?;
            let canonical_params = typed.to_json_value()?;
            let step_id = step
                .get("id")
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| format!("step_{:02}", idx + 1));
            let input_hint = step
                .get("input_mount")
                .and_then(Value::as_str)
                .unwrap_or("<INPUT_DIR>");
            let output_subdir = step
                .get("output_subdir")
                .and_then(Value::as_str)
                .unwrap_or(&step_id);

            cli_commands.push(catalog::cli_preview(
                kind,
                input_hint,
                output_subdir,
                &canonical_params,
            ));
            planned_steps.push(json!({
                "id": step_id,
                "kind": kind.as_str(),
                "category": catalog::category_of(kind),
                "output_subdir": output_subdir,
                "parameters": canonical_params,
            }));
        }

        Ok(json!({
            "valid": true,
            "name": name,
            "schema_version": WORKFLOW_SCHEMA_VERSION,
            "privacy_level": self.config.privacy.as_str(),
            "steps": planned_steps,
            "cli_commands": cli_commands,
        }))
    }

    fn handle_execute_task(
        &mut self,
        args: &Value,
        expected_category: TaskCategory,
    ) -> Result<Value> {
        if !self.config.privacy.allows_execution() {
            bail!(
                "Execution is disabled in 'strict' privacy mode. Use segul_plan_workflow to \
                 generate CLI commands for the user to run locally."
            );
        }

        // Support verification shortcut inside segul_analyze.
        if expected_category == TaskCategory::Analyze
            && let Some(verify_run_id) = args.get("verify_run_id").and_then(Value::as_str)
        {
            let scope = match args.get("verify_scope").and_then(Value::as_str) {
                Some(s) => s.parse::<VerifyScope>().map_err(anyhow::Error::msg)?,
                None => VerifyScope::All,
            };
            let rec = self.runs.get(verify_run_id)?;
            let res = verify_report(&rec.report_path, None, Some(&rec.output_dir), scope)?;
            return Ok(sanitize_verify_report(
                verify_run_id,
                &res,
                self.config.privacy,
            ));
        }

        let kind_str = required_str(args, "kind")?;
        let kind: TaskKind = kind_str.parse().map_err(anyhow::Error::msg)?;
        let actual_category = catalog::category_of(kind);
        if actual_category != expected_category {
            let expected_tool = match actual_category {
                TaskCategory::Analyze => "segul_analyze",
                TaskCategory::Transform => "segul_transform",
            };
            bail!(
                "Task '{}' belongs to '{}', not this tool",
                kind,
                expected_tool
            );
        }

        let raw_params = args
            .get("parameters")
            .cloned()
            .context("Missing 'parameters' object (call segul_describe_task to see schema)")?;
        // Resolve any local pseudonym tokens (e.g. taxon_001 -> real ID) before validation.
        let resolved_params = self.vault.resolve_params_json(&raw_params);
        let typed = TaskParameters::from_json_value(kind, &resolved_params)?;
        let validated_params = typed.to_json_value()?;

        let primary = self.resolve_primary_inputs(args)?;
        let auxiliary = self.resolve_auxiliary_inputs(args)?;
        let (output_mount, output_subdir, output_dir) = self.resolve_output_target(args, kind)?;

        if !self.config.allow_overwrite && dir_has_entries(&output_dir) {
            bail!(
                "Output directory already contains files; choose a new output_subdir or start \
                 segul mcp with --allow-overwrite"
            );
        }

        let checksum_mode = match args.get("checksum").and_then(Value::as_str) {
            Some(s) => s.parse::<ChecksumMode>().map_err(anyhow::Error::msg)?,
            None => ChecksumMode::Outputs,
        };
        let checksum_algorithm = args
            .get("checksum_algorithm")
            .and_then(Value::as_str)
            .map(|s| s.parse::<ChecksumAlgorithm>().map_err(anyhow::Error::msg))
            .transpose()?;

        let job = WorkerJob::ExecuteTask {
            kind,
            parameters: validated_params,
            primary,
            auxiliary,
            output_dir: output_dir.clone(),
            checksum_mode,
            checksum_algorithm: ChecksumAlgorithm::resolve(checksum_algorithm),
            frontend_version: self.config.segul_version.clone(),
            log_path: Some(self.config.worker_log_path()),
        };

        let resp = spawn_worker(
            self.config.worker_binary.as_deref(),
            &job,
            self.config.timeout_secs,
            &self.config.state_dir.join("jobs"),
        )?;

        match resp {
            WorkerResponse::TaskOk {
                report_path,
                report,
            } => {
                let record =
                    self.runs
                        .insert(kind, report_path, output_dir, output_mount, output_subdir);
                let payload = build_task_response(
                    &record,
                    &report,
                    self.config.privacy,
                    &self.mounts,
                    &mut self.vault,
                )?;
                let bytes = serde_json::to_string(&payload)
                    .map(|s| s.len())
                    .unwrap_or(0);
                self.audit
                    .record_task(self.config.privacy, &record.run_id, kind.as_str(), bytes);
                Ok(payload)
            }
            WorkerResponse::Error { message } => bail!("{}", message),
            _ => bail!("Unexpected worker response for task execution"),
        }
    }

    fn handle_run_workflow(&mut self, args: &Value) -> Result<Value> {
        if !self.config.privacy.allows_execution() {
            bail!("Workflow execution is disabled in 'strict' privacy mode");
        }
        let name = args
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("segul-workflow")
            .to_string();
        let output_mount = required_str(args, "output_mount")?.to_string();
        let output_subdir = args
            .get("output_subdir")
            .and_then(Value::as_str)
            .unwrap_or(&name)
            .to_string();
        let root_out = self
            .mounts
            .resolve_write_dir(&output_mount, Some(&output_subdir))?;
        if !self.config.allow_overwrite && dir_has_entries(&root_out) {
            bail!(
                "Workflow output directory already contains files; choose a fresh output_subdir \
                 or enable --allow-overwrite"
            );
        }

        let steps_val = args
            .get("steps")
            .and_then(Value::as_array)
            .context("Missing 'steps' array")?;
        if steps_val.is_empty() {
            bail!("Workflow must contain at least one step");
        }

        let mut steps = Vec::with_capacity(steps_val.len());
        for (idx, step) in steps_val.iter().enumerate() {
            let kind_str = required_str(step, "kind")?;
            let kind: TaskKind = kind_str.parse().map_err(anyhow::Error::msg)?;
            let step_id = step
                .get("id")
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| format!("step_{:02}", idx + 1));
            let step_subdir = step
                .get("output_subdir")
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| step_id.clone());
            let raw_params = step
                .get("parameters")
                .cloned()
                .context("Missing 'parameters' in workflow step")?;
            let resolved_params = self.vault.resolve_params_json(&raw_params);
            let typed = TaskParameters::from_json_value(kind, &resolved_params)?;

            let inputs = if let Some(prev_step) = step.get("from_step").and_then(Value::as_str) {
                let roles = string_array_opt(step, "from_roles");
                WorkflowInputSource::FromStep {
                    step_id: prev_step.to_string(),
                    roles,
                }
            } else {
                let files = self.resolve_primary_inputs(step)?;
                let base = segul_core::report::paths::common_base_dir(&files);
                let rel_files: Vec<String> = files
                    .iter()
                    .map(|p| segul_core::report::paths::relative_posix(p, &base))
                    .collect();
                WorkflowInputSource::Files {
                    base_dir: segul_core::report::paths::to_posix_string(&base),
                    files: rel_files,
                }
            };

            let aux_pairs = self.resolve_auxiliary_inputs(step)?;
            let auxiliary: Vec<WorkflowAuxInput> = aux_pairs
                .into_iter()
                .map(|(role, path)| {
                    let parent = path.parent().unwrap_or(Path::new("."));
                    WorkflowAuxInput {
                        role,
                        base_dir: segul_core::report::paths::to_posix_string(parent),
                        path: path
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_default(),
                    }
                })
                .collect();

            steps.push(WorkflowStep {
                id: step_id,
                kind,
                inputs,
                auxiliary,
                parameters: typed.to_json_value()?,
                output_subdir: step_subdir,
            });
        }

        let recipe = WorkflowRecipe {
            schema_version: WORKFLOW_SCHEMA_VERSION,
            name: name.clone(),
            created_utc: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
            segul_core_version: segul_core::helper::utils::get_crate_version(),
            steps,
        };

        let job = WorkerJob::RunWorkflow {
            recipe,
            input_base: None,
            output_dir: root_out,
            checksum_mode: ChecksumMode::Outputs,
            checksum_algorithm: ChecksumAlgorithm::from_env(),
            frontend_version: self.config.segul_version.clone(),
            log_path: Some(self.config.worker_log_path()),
        };

        let resp = spawn_worker(
            self.config.worker_binary.as_deref(),
            &job,
            self.config.timeout_secs,
            &self.config.state_dir.join("jobs"),
        )?;

        match resp {
            WorkerResponse::WorkflowOk { steps } => {
                let mut results = Vec::with_capacity(steps.len());
                for step_out in steps {
                    let step_rel = format!("{}/{}", output_subdir, step_out.step_id);
                    let record = self.runs.insert(
                        step_out.report.kind,
                        step_out.report_path,
                        step_out.output_dir,
                        output_mount.clone(),
                        step_rel,
                    );
                    let payload = build_task_response(
                        &record,
                        &step_out.report,
                        self.config.privacy,
                        &self.mounts,
                        &mut self.vault,
                    )?;
                    let bytes = serde_json::to_string(&payload)
                        .map(|s| s.len())
                        .unwrap_or(0);
                    self.audit.record_task(
                        self.config.privacy,
                        &record.run_id,
                        step_out.report.kind.as_str(),
                        bytes,
                    );
                    results.push(json!({
                        "step_id": step_out.step_id,
                        "result": payload,
                    }));
                }
                Ok(json!({
                    "workflow": name,
                    "status": "ok",
                    "steps_executed": results.len(),
                    "steps": results,
                }))
            }
            WorkerResponse::Error { message } => bail!("{}", message),
            _ => bail!("Unexpected worker response for workflow execution"),
        }
    }

    fn handle_plot(&mut self, args: &Value) -> Result<Value> {
        if !self.config.privacy.allows_execution() {
            bail!("Plotting is disabled in 'strict' privacy mode");
        }
        let run_id = required_str(args, "run_id")?;
        let format = args
            .get("format")
            .and_then(Value::as_str)
            .unwrap_or("svg")
            .to_string();
        let prefix = args
            .get("prefix")
            .and_then(Value::as_str)
            .map(str::to_string);
        let rec = self.runs.get(run_id)?.clone();

        let job = WorkerJob::PlotReport {
            report_path: rec.report_path.clone(),
            output_dir: rec.output_dir.clone(),
            format: format.clone(),
            prefix,
            log_path: Some(self.config.worker_log_path()),
        };

        let resp = spawn_worker(
            self.config.worker_binary.as_deref(),
            &job,
            self.config.timeout_secs,
            &self.config.state_dir.join("jobs"),
        )?;

        match resp {
            WorkerResponse::PlotOk { charts_written, .. } => Ok(json!({
                "run_id": run_id,
                "status": "ok",
                "format": format,
                "charts_written": charts_written,
                "output_mount": rec.output_mount,
                "output_subdir": format!("{}/plots", rec.output_rel_dir),
                "note": "Charts were written locally only; image bytes are never sent to the LLM.",
            })),
            WorkerResponse::Error { message } => bail!("{}", message),
            _ => bail!("Unexpected worker response for plot generation"),
        }
    }

    fn handle_disclose(
        &mut self,
        args: &Value,
        elicit: &mut dyn ElicitationChannel,
    ) -> Result<Value> {
        let run_id = required_str(args, "run_id")?;
        let scope_str = required_str(args, "scope")?;
        let requested_scope: DisclosureScope = scope_str.parse().map_err(anyhow::Error::msg)?;
        let reason_for_user = args
            .get("reason")
            .and_then(Value::as_str)
            .unwrap_or("Agent requested inspection of run output");

        // 1. Check hard launch-time ceiling.
        let max_disclose = self.config.effective_max_disclose();
        if !max_disclose.permits(requested_scope) {
            self.audit.record_disclosure(DisclosureAudit {
                event: "disclose_blocked",
                privacy_level: self.config.privacy,
                run_id,
                scope: requested_scope,
                approved_by: None,
                bytes_disclosed: None,
                reason: Some("Blocked by launch-time max-disclose policy"),
            });
            return Ok(json!({
                "status": "blocked",
                "run_id": run_id,
                "scope": requested_scope.as_str(),
                "max_disclose": max_disclose.as_str(),
                "reason": format!(
                    "Disclosure scope '{}' exceeds launch-time ceiling '{}' (privacy: '{}').",
                    requested_scope, max_disclose, self.config.privacy
                ),
            }));
        }

        // Verify run exists before prompting user.
        let (rec_ref, report) = self.runs.load_report(run_id)?;
        let rec = rec_ref.clone();

        // 2. Determine consent: inherent launch policy -> interactive Elicitation -> local CLI grant.
        let mut effective_scope = requested_scope;
        let approved_by = if self.config.privacy.inherently_allows(requested_scope) {
            format!("launch_policy:{}", self.config.privacy)
        } else if elicit.supports_elicitation() {
            let prompt_msg = format!(
                "SEGUL privacy gate: share '{}' data for {} ({})?\nScope: {}\nReason: {}",
                requested_scope,
                run_id,
                report.kind,
                requested_scope.human_summary(),
                reason_for_user
            );
            let schema = json!({
                "type": "object",
                "properties": {
                    "approve": {
                        "type": "boolean",
                        "title": "Approve disclosure to AI agent",
                        "default": false
                    },
                    "scope": {
                        "type": "string",
                        "title": "Optional scope override (e.g. downgrade to aggregate or pseudonymized)",
                        "enum": ["aggregate", "pseudonymized", "identifiers", "methods", "preview"],
                        "default": requested_scope.as_str()
                    }
                },
                "required": ["approve"]
            });
            match elicit.elicit_form(&prompt_msg, schema)? {
                ElicitationOutcome::Accepted(content) => {
                    let approved = content
                        .get("approve")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    if !approved {
                        self.audit.record_disclosure(DisclosureAudit {
                            event: "disclose_denied",
                            privacy_level: self.config.privacy,
                            run_id,
                            scope: requested_scope,
                            approved_by: Some("elicitation"),
                            bytes_disclosed: None,
                            reason: Some("User unchecked approve in elicitation form"),
                        });
                        return Ok(json!({
                            "status": "denied",
                            "run_id": run_id,
                            "scope": requested_scope.as_str(),
                            "reason": "User declined disclosure request.",
                        }));
                    }
                    if let Some(override_str) = content.get("scope").and_then(Value::as_str)
                        && let Ok(parsed) = override_str.parse::<DisclosureScope>()
                        && parsed <= requested_scope
                        && max_disclose.permits(parsed)
                    {
                        effective_scope = parsed;
                    }
                    String::from("elicitation")
                }
                ElicitationOutcome::Declined | ElicitationOutcome::Cancelled => {
                    self.audit.record_disclosure(DisclosureAudit {
                        event: "disclose_denied",
                        privacy_level: self.config.privacy,
                        run_id,
                        scope: requested_scope,
                        approved_by: Some("elicitation"),
                        bytes_disclosed: None,
                        reason: Some("User declined or cancelled elicitation"),
                    });
                    return Ok(json!({
                        "status": "denied",
                        "run_id": run_id,
                        "scope": requested_scope.as_str(),
                        "reason": "User declined or cancelled interactive disclosure prompt.",
                    }));
                }
                ElicitationOutcome::Unsupported => {
                    return self.require_cli_grant(run_id, requested_scope);
                }
            }
        } else {
            match self.grants.consume_matching(run_id, requested_scope)? {
                Some(grant) => format!("cli_grant:{}", grant.grant_id),
                None => return self.require_cli_grant(run_id, requested_scope),
            }
        };

        // 3. Build bounded preview target if scope == Preview.
        let preview_target = if effective_scope == DisclosureScope::Preview {
            let file_index = args.get("file_index").and_then(Value::as_u64).unwrap_or(0) as usize;
            let max_lines = args
                .get("max_lines")
                .and_then(Value::as_u64)
                .unwrap_or(20)
                .min(MAX_PREVIEW_LINES as u64) as usize;
            let (role, path) = self.runs.output_file_by_index(run_id, file_index)?;
            Some((file_index, role, path, max_lines))
        } else {
            None
        };

        let preview_ref = preview_target
            .as_ref()
            .map(|(idx, role, path, max_lines)| (*idx, role.as_str(), path.as_path(), *max_lines));

        let payload = build_disclosed_payload(
            &rec,
            &report,
            effective_scope,
            &self.mounts,
            &mut self.vault,
            preview_ref,
        )?;
        let bytes = serde_json::to_string(&payload)
            .map(|s| s.len())
            .unwrap_or(0);
        self.audit.record_disclosure(DisclosureAudit {
            event: "disclose_approved",
            privacy_level: self.config.privacy,
            run_id,
            scope: effective_scope,
            approved_by: Some(&approved_by),
            bytes_disclosed: Some(bytes),
            reason: None,
        });

        Ok(json!({
            "status": "disclosed",
            "approved_by": approved_by,
            "data": payload,
        }))
    }

    fn require_cli_grant(&self, run_id: &str, scope: DisclosureScope) -> Result<Value> {
        self.audit.record_disclosure(DisclosureAudit {
            event: "disclose_consent_required",
            privacy_level: self.config.privacy,
            run_id,
            scope,
            approved_by: None,
            bytes_disclosed: None,
            reason: Some("No interactive elicitation support and no active local CLI grant"),
        });
        let default_state = McpConfig::default_state_dir();
        let grant_cmd = if self.config.state_dir == default_state {
            format!("segul mcp grant {} --scope {}", run_id, scope)
        } else {
            format!(
                "segul mcp grant {} --scope {} --state-dir {}",
                run_id,
                scope,
                self.config.state_dir.display()
            )
        };
        Ok(json!({
            "status": "consent_required",
            "run_id": run_id,
            "scope": scope.as_str(),
            "scope_summary": scope.human_summary(),
            "reason": "Explicit user consent is required before disclosing dataset information. \
                       This MCP host does not support interactive Elicitation, and no matching \
                       local CLI grant was found.",
            "user_action": format!("Ask the user to authorize locally by running: {}", grant_cmd),
            "grant_command": grant_cmd,
        }))
    }

    fn resolve_primary_inputs(&self, args: &Value) -> Result<Vec<PathBuf>> {
        if let Some(from_run) = args.get("from_run").and_then(Value::as_str) {
            let roles = string_array_opt(args, "from_roles");
            return self.runs.resolve_outputs(from_run, &roles);
        }
        let mount = required_str(args, "input_mount")?;
        if let Some(files) = args.get("input_files").and_then(Value::as_array) {
            let mut resolved = Vec::with_capacity(files.len());
            for item in files {
                let rel = item
                    .as_str()
                    .context("Each entry in 'input_files' must be a relative path string")?;
                resolved.push(self.mounts.resolve_read(mount, Some(rel))?);
            }
            if resolved.is_empty() {
                bail!("'input_files' cannot be empty");
            }
            return Ok(resolved);
        }
        let subpath = args.get("input_subpath").and_then(Value::as_str);
        self.mounts.collect_files(mount, subpath)
    }

    fn resolve_auxiliary_inputs(&self, args: &Value) -> Result<Vec<(String, PathBuf)>> {
        let Some(aux) = args.get("auxiliary").and_then(Value::as_array) else {
            return Ok(Vec::new());
        };
        let mut resolved = Vec::with_capacity(aux.len());
        for entry in aux {
            let role = required_str(entry, "role")?.to_string();
            let mount = required_str(entry, "mount")?;
            let path = required_str(entry, "path")?;
            let full = self.mounts.resolve_read(mount, Some(path))?;
            resolved.push((role, full));
        }
        Ok(resolved)
    }

    fn resolve_output_target(
        &self,
        args: &Value,
        kind: TaskKind,
    ) -> Result<(String, String, PathBuf)> {
        let output_mount = required_str(args, "output_mount")?.to_string();
        let default_sub = format!(
            "{}_{}",
            kind.as_str().replace('.', "_"),
            chrono::Utc::now().format("%Y%m%d_%H%M%S")
        );
        let output_subdir = args
            .get("output_subdir")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or(default_sub);
        let output_dir = self
            .mounts
            .resolve_write_dir(&output_mount, Some(&output_subdir))?;
        Ok((output_mount, output_subdir, output_dir))
    }
}

impl McpHandler for SegulMcpServer {
    fn server_name(&self) -> &str {
        "segul-mcp"
    }

    fn server_version(&self) -> &str {
        &self.config.segul_version
    }

    fn instructions(&self) -> String {
        format!(
            "SEGUL privacy-first genomics MCP server (privacy={}, max_disclose={}). \
             Use segul_list_tasks and segul_describe_task to discover all 27 tasks and their \
             parameter schemas. Reference data exclusively by mount aliases from \
             segul_list_mounts or chain runs via from_run. In blind mode, execution returns only \
             opaque run_id receipts; call segul_disclose ONLY when the user explicitly asks you \
             to inspect dataset statistics or outputs.",
            self.config.privacy,
            self.config.effective_max_disclose()
        )
    }

    fn list_tools(&self) -> Vec<ToolDefinition> {
        vec![
            ToolDefinition {
                name: "segul_list_tasks",
                description: "List all 27 SEGUL tasks grouped by category (analyze vs transform). Zero user data.",
                input_schema: json!({
                    "type": "object",
                    "properties": {
                        "category": {
                            "type": "string",
                            "enum": ["analyze", "transform"],
                            "description": "Optional filter by task category"
                        }
                    }
                }),
                annotations: ToolAnnotations {
                    read_only_hint: true,
                    destructive_hint: false,
                    idempotent_hint: true,
                    open_world_hint: false,
                },
            },
            ToolDefinition {
                name: "segul_describe_task",
                description: "Get the JSON parameter schema, valid enum values, and example parameters for a SEGUL task kind.",
                input_schema: json!({
                    "type": "object",
                    "required": ["kind"],
                    "properties": {
                        "kind": {
                            "type": "string",
                            "description": "Canonical SEGUL TaskKind (e.g. 'align.summary', 'read.summary', 'align.filter')"
                        }
                    }
                }),
                annotations: ToolAnnotations {
                    read_only_hint: true,
                    destructive_hint: false,
                    idempotent_hint: true,
                    open_world_hint: false,
                },
            },
            ToolDefinition {
                name: "segul_list_mounts",
                description: "List user-configured workspace mount aliases and active privacy policy.",
                input_schema: json!({ "type": "object", "properties": {} }),
                annotations: ToolAnnotations {
                    read_only_hint: true,
                    destructive_hint: false,
                    idempotent_hint: true,
                    open_world_hint: false,
                },
            },
            ToolDefinition {
                name: "segul_plan_workflow",
                description: "Validate SEGUL task parameters and generate CLI command previews without reading or executing user data. Works in strict mode.",
                input_schema: json!({
                    "type": "object",
                    "required": ["steps"],
                    "properties": {
                        "name": { "type": "string" },
                        "steps": {
                            "type": "array",
                            "items": {
                                "type": "object",
                                "required": ["kind"],
                                "properties": {
                                    "id": { "type": "string" },
                                    "kind": { "type": "string" },
                                    "input_mount": { "type": "string" },
                                    "output_subdir": { "type": "string" },
                                    "parameters": { "type": "object" }
                                }
                            }
                        }
                    }
                }),
                annotations: ToolAnnotations {
                    read_only_hint: true,
                    destructive_hint: false,
                    idempotent_hint: true,
                    open_world_hint: false,
                },
            },
            ToolDefinition {
                name: "segul_analyze",
                description: "Run a read-only SEGUL analysis task (align.summary, align.distance, contig.summary, read.summary, maf.summary, sequence.id, tree.summary, tree.distance) or verify a run's checksums. Returns a privacy-filtered receipt.",
                input_schema: execution_input_schema(true),
                annotations: ToolAnnotations {
                    read_only_hint: false,
                    destructive_hint: false,
                    idempotent_hint: false,
                    open_world_hint: false,
                },
            },
            ToolDefinition {
                name: "segul_transform",
                description: "Run a file-producing SEGUL transform or inference task (concat, convert, filter, split, trim, unalign, sequence.*, tree.*). Supports pseudonym tokens and from_run chaining.",
                input_schema: execution_input_schema(false),
                annotations: ToolAnnotations {
                    read_only_hint: false,
                    destructive_hint: true,
                    idempotent_hint: false,
                    open_world_hint: false,
                },
            },
            ToolDefinition {
                name: "segul_run_workflow",
                description: "Execute a validated multi-step SEGUL workflow locally inside mounted directories, returning privacy-filtered receipts for each step.",
                input_schema: json!({
                    "type": "object",
                    "required": ["output_mount", "steps"],
                    "properties": {
                        "name": { "type": "string" },
                        "output_mount": { "type": "string" },
                        "output_subdir": { "type": "string" },
                        "steps": {
                            "type": "array",
                            "items": {
                                "type": "object",
                                "required": ["kind", "parameters"],
                                "properties": {
                                    "id": { "type": "string" },
                                    "kind": { "type": "string" },
                                    "input_mount": { "type": "string" },
                                    "input_subpath": { "type": "string" },
                                    "from_step": { "type": "string" },
                                    "from_roles": { "type": "array", "items": { "type": "string" } },
                                    "auxiliary": auxiliary_array_schema(),
                                    "output_subdir": { "type": "string" },
                                    "parameters": { "type": "object" }
                                }
                            }
                        }
                    }
                }),
                annotations: ToolAnnotations {
                    read_only_hint: false,
                    destructive_hint: true,
                    idempotent_hint: false,
                    open_world_hint: false,
                },
            },
            ToolDefinition {
                name: "segul_plot",
                description: "Render summary charts (SVG, PNG, PDF, or Typst source) locally into a run's output mount. Image bytes are never returned to the agent.",
                input_schema: json!({
                    "type": "object",
                    "required": ["run_id"],
                    "properties": {
                        "run_id": { "type": "string" },
                        "format": { "type": "string", "enum": ["svg", "png", "pdf", "typst"], "default": "svg" },
                        "prefix": { "type": "string" }
                    }
                }),
                annotations: ToolAnnotations {
                    read_only_hint: false,
                    destructive_hint: false,
                    idempotent_hint: false,
                    open_world_hint: false,
                },
            },
            ToolDefinition {
                name: "segul_disclose",
                description: "Request user-approved disclosure of statistics, pseudonymized entity tables, identifiers, Methods text, or a bounded preview for a completed run_id. Call ONLY when the user explicitly asks to inspect data.",
                input_schema: json!({
                    "type": "object",
                    "required": ["run_id", "scope"],
                    "properties": {
                        "run_id": { "type": "string" },
                        "scope": {
                            "type": "string",
                            "enum": ["aggregate", "pseudonymized", "identifiers", "methods", "preview"]
                        },
                        "reason": {
                            "type": "string",
                            "description": "Concise explanation shown to the user for consent"
                        },
                        "file_index": {
                            "type": "integer",
                            "minimum": 0,
                            "description": "Output file index (for preview scope only)"
                        },
                        "max_lines": {
                            "type": "integer",
                            "minimum": 1,
                            "maximum": 50,
                            "description": "Maximum lines to preview (for preview scope only)"
                        }
                    }
                }),
                annotations: ToolAnnotations {
                    read_only_hint: true,
                    destructive_hint: false,
                    idempotent_hint: false,
                    open_world_hint: false,
                },
            },
        ]
    }

    fn call_tool(
        &mut self,
        name: &str,
        arguments: Value,
        elicit: &mut dyn ElicitationChannel,
    ) -> ToolCallOutcome {
        let res = match name {
            "segul_list_tasks" => self.handle_list_tasks(&arguments),
            "segul_describe_task" => self.handle_describe_task(&arguments),
            "segul_list_mounts" => Ok(self.handle_list_mounts()),
            "segul_plan_workflow" => self.handle_plan_workflow(&arguments),
            "segul_analyze" => self.handle_execute_task(&arguments, TaskCategory::Analyze),
            "segul_transform" => self.handle_execute_task(&arguments, TaskCategory::Transform),
            "segul_run_workflow" => self.handle_run_workflow(&arguments),
            "segul_plot" => self.handle_plot(&arguments),
            "segul_disclose" => self.handle_disclose(&arguments, elicit),
            other => Err(anyhow::anyhow!("Unknown tool '{}'", other)),
        };

        match res {
            Ok(payload) => ToolCallOutcome::ok(payload),
            Err(err) => {
                let safe = sanitize_error(&err, &self.mounts, &self.vault, self.config.privacy);
                ToolCallOutcome::err(safe)
            }
        }
    }
}

fn auxiliary_array_schema() -> Value {
    json!({
        "type": "array",
        "items": {
            "type": "object",
            "required": ["role", "mount", "path"],
            "properties": {
                "role": { "type": "string" },
                "mount": { "type": "string" },
                "path": { "type": "string" }
            }
        }
    })
}

fn execution_input_schema(include_verify: bool) -> Value {
    let mut props = json!({
        "kind": { "type": "string", "description": "Canonical SEGUL TaskKind (see segul_list_tasks)" },
        "input_mount": { "type": "string", "description": "Mount alias containing input files" },
        "input_subpath": { "type": "string", "description": "Optional relative subdirectory or file inside input_mount" },
        "input_files": { "type": "array", "items": { "type": "string" }, "description": "Optional explicit relative file list inside input_mount" },
        "from_run": { "type": "string", "description": "Chain outputs from an earlier run_id instead of input_mount" },
        "from_roles": { "type": "array", "items": { "type": "string" }, "description": "Optional output roles to select from from_run" },
        "auxiliary": auxiliary_array_schema(),
        "output_mount": { "type": "string", "description": "Read-write mount alias for outputs" },
        "output_subdir": { "type": "string", "description": "Relative output subdirectory inside output_mount" },
        "checksum": { "type": "string", "enum": ["none", "outputs", "inputs", "all"] },
        "checksum_algorithm": { "type": "string", "enum": ["sha256", "blake3"] },
        "parameters": { "type": "object", "description": "Task-specific parameters (call segul_describe_task)" }
    });
    if include_verify && let Some(map) = props.as_object_mut() {
        map.insert(
            "verify_run_id".to_string(),
            json!({ "type": "string", "description": "Verify checksums of a completed run_id instead of running a new task" }),
        );
        map.insert(
            "verify_scope".to_string(),
            json!({ "type": "string", "enum": ["all", "inputs", "outputs"] }),
        );
    }
    json!({
        "type": "object",
        "properties": props
    })
}

fn required_str<'a>(obj: &'a Value, key: &str) -> Result<&'a str> {
    obj.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .with_context(|| format!("Missing required string parameter '{}'", key))
}

fn string_array_opt(obj: &Value, key: &str) -> Vec<String> {
    obj.get(key)
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn dir_has_entries(path: &Path) -> bool {
    path.is_dir()
        && fs::read_dir(path)
            .ok()
            .and_then(|mut it| it.next())
            .is_some()
}

/// Validate that every tool schema conforms to strict MCP / OpenAI tool schema rules
/// (non-empty metadata, object root schema, and explicit `items` on every array).
pub fn validate_tool_schemas(tools: &[ToolDefinition]) -> Result<()> {
    for tool in tools {
        if tool.name.trim().is_empty() {
            bail!("Tool has an empty name");
        }
        if tool.description.trim().is_empty() {
            bail!("Tool '{}' has an empty description", tool.name);
        }
        if tool.input_schema.get("type").and_then(Value::as_str) != Some("object") {
            bail!(
                "Tool '{}' root inputSchema must have type 'object'",
                tool.name
            );
        }
        validate_schema_node(tool.name, "inputSchema", &tool.input_schema)?;
    }
    Ok(())
}

fn validate_schema_node(tool_name: &str, path: &str, node: &Value) -> Result<()> {
    let Some(obj) = node.as_object() else {
        return Ok(());
    };
    if obj.get("type").and_then(Value::as_str) == Some("array") {
        let Some(items) = obj.get("items") else {
            bail!(
                "Tool '{}' schema at '{}' has type 'array' without 'items'",
                tool_name,
                path
            );
        };
        if !items.is_object() {
            bail!(
                "Tool '{}' schema at '{}.items' must be an object",
                tool_name,
                path
            );
        }
        validate_schema_node(tool_name, &format!("{path}.items"), items)?;
    }
    if let Some(props) = obj.get("properties").and_then(Value::as_object) {
        for (key, val) in props {
            validate_schema_node(tool_name, &format!("{path}.properties.{key}"), val)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod test {
    use super::*;

    #[test]
    fn test_all_tool_schemas_are_strictly_valid() {
        let state_dir = std::env::temp_dir().join("segul-mcp-schema-test");
        let cfg = McpConfig {
            privacy: PrivacyLevel::Strict,
            max_disclose: crate::config::MaxDisclose::None,
            mounts: Vec::new(),
            state_dir: state_dir.clone(),
            audit_log: state_dir.join("mcp-audit.jsonl"),
            allow_overwrite: false,
            timeout_secs: 60,
            segul_version: "0.25.0".to_string(),
            worker_binary: None,
        };
        let server = SegulMcpServer::new(cfg).unwrap();
        let tools = server.list_tools();
        assert_eq!(tools.len(), 9);
        validate_tool_schemas(&tools).unwrap();
    }

    #[test]
    fn test_validate_tool_schemas_rejects_array_without_items() {
        let bad = vec![ToolDefinition {
            name: "bad_tool",
            description: "missing array items",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "list": { "type": "array" }
                }
            }),
            annotations: ToolAnnotations {
                read_only_hint: true,
                destructive_hint: false,
                idempotent_hint: true,
                open_world_hint: false,
            },
        }];
        assert!(validate_tool_schemas(&bad).is_err());
    }
}
