//! Isolated worker subprocess runner spawned via `std::env::current_exe()`.
//!
//! Running SEGUL tasks in a child `segul __mcp-worker` process ensures that
//! legacy `println!`, `indicatif` progress bars, `log4rs`, `panic = "abort"`,
//! or OOM failures can never corrupt the MCP server's JSON-RPC `stdio` stream
//! or terminate the server's in-memory session and pseudonym vault.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use segul_core::core::align::distance::DistanceFiles;
use segul_core::core::align::summarize::AlignSummaryFiles;
use segul_core::core::read::summarize::ReadSummaryFiles;
use segul_core::core::tree::distance::TreeDistanceFiles;
use segul_core::helper::logger;
use segul_core::helper::types::SummaryMode;
use segul_core::plot::align::plot_alignment_summary;
use segul_core::plot::batch::PlotWriter;
use segul_core::plot::contig::plot_contig_summary;
use segul_core::plot::distance::plot_distance;
use segul_core::plot::fonts::PlotFonts;
use segul_core::plot::maf::plot_maf_summary;
use segul_core::plot::read::plot_read_summary;
use segul_core::plot::spec::{DEFAULT_DPI, PlotFormat, PlotStyle};
use segul_core::plot::tree::plot_tree_distance;
use segul_core::report::rerun::{RerunOptions, execute_task, rerun_workflow};
use segul_core::report::workflow::WorkflowRecipe;
use segul_core::report::{
    ChecksumAlgorithm, ChecksumMode, FrontendInfo, ReportContext, RunReport, SourceMode, TaskKind,
    TaskParameters, report_path,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Internal hidden CLI subcommand name invoked on `current_exe()`.
pub const WORKER_SUBCOMMAND: &str = "__mcp-worker";

/// Job specification serialized by the MCP server and read by the worker child.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "job", rename_all = "snake_case")]
pub enum WorkerJob {
    ExecuteTask {
        kind: TaskKind,
        parameters: Value,
        primary: Vec<PathBuf>,
        auxiliary: Vec<(String, PathBuf)>,
        output_dir: PathBuf,
        checksum_mode: ChecksumMode,
        #[serde(default)]
        checksum_algorithm: ChecksumAlgorithm,
        frontend_version: String,
        #[serde(default)]
        log_path: Option<PathBuf>,
    },
    RunWorkflow {
        recipe: WorkflowRecipe,
        input_base: Option<PathBuf>,
        output_dir: PathBuf,
        checksum_mode: ChecksumMode,
        #[serde(default)]
        checksum_algorithm: ChecksumAlgorithm,
        frontend_version: String,
        #[serde(default)]
        log_path: Option<PathBuf>,
    },
    PlotReport {
        report_path: PathBuf,
        output_dir: PathBuf,
        format: String,
        prefix: Option<String>,
        #[serde(default)]
        log_path: Option<PathBuf>,
    },
}

/// Structured result written by the worker child to `--result <path>`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum WorkerResponse {
    TaskOk {
        report_path: PathBuf,
        report: Box<RunReport>,
    },
    WorkflowOk {
        steps: Vec<WorkflowStepOutput>,
    },
    PlotOk {
        charts_written: usize,
        plot_dir: PathBuf,
    },
    Error {
        message: String,
    },
}

/// Output record for one executed workflow step.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkflowStepOutput {
    pub step_id: String,
    pub report_path: PathBuf,
    pub output_dir: PathBuf,
    pub report: RunReport,
}

/// Spawn `segul __mcp-worker` in an isolated child process with stdout/stderr
/// suppressed from MCP `stdio` and an enforced wall-clock timeout.
pub fn spawn_worker(
    worker_bin: Option<&Path>,
    job: &WorkerJob,
    timeout_secs: u64,
    scratch_root: &Path,
) -> Result<WorkerResponse> {
    let exe = match worker_bin {
        Some(path) => path.to_path_buf(),
        None => std::env::current_exe().context("Failed locating current segul executable")?,
    };
    fs::create_dir_all(scratch_root)
        .with_context(|| format!("Failed creating {}", scratch_root.display()))?;
    let job_dir = make_temp_job_dir(scratch_root)?;
    let job_file = job_dir.join("job.json");
    let result_file = job_dir.join("result.json");
    fs::write(&job_file, serde_json::to_string(job)?)
        .with_context(|| format!("Failed writing worker job file {}", job_file.display()))?;

    let mut child = Command::new(&exe)
        .arg(WORKER_SUBCOMMAND)
        .arg("--job")
        .arg(&job_file)
        .arg("--result")
        .arg(&result_file)
        // Keep the thread limit of the server.
        .env(
            "RAYON_NUM_THREADS",
            rayon::current_num_threads().to_string(),
        )
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("Failed spawning SEGUL worker '{}'", exe.display()))?;

    let deadline = Instant::now() + Duration::from_secs(timeout_secs.max(1));
    let status = loop {
        if let Some(exit) = child.try_wait()? {
            break exit;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            let _ = fs::remove_dir_all(&job_dir);
            bail!("SEGUL worker exceeded timeout of {} seconds", timeout_secs);
        }
        std::thread::sleep(Duration::from_millis(25));
    };

    let response = if result_file.is_file() {
        let text = fs::read_to_string(&result_file)
            .with_context(|| format!("Failed reading worker result {}", result_file.display()))?;
        serde_json::from_str::<WorkerResponse>(&text)
            .context("Failed parsing worker result JSON")?
    } else {
        let output = child.wait_with_output().ok();
        let stderr_tail = output
            .map(|o| String::from_utf8_lossy(&o.stderr).trim().to_string())
            .filter(|s| !s.is_empty());
        let detail = match stderr_tail {
            Some(msg) => format!(
                "SEGUL worker exited with status {} ({})",
                status,
                msg.lines().next().unwrap_or("worker failed")
            ),
            None => format!("SEGUL worker exited unexpectedly with status {}", status),
        };
        WorkerResponse::Error { message: detail }
    };

    let _ = fs::remove_dir_all(&job_dir);
    Ok(response)
}

/// Entry point executed inside the isolated `segul __mcp-worker` subprocess.
pub fn run_worker_main(job_path: &Path, result_path: &Path) -> Result<()> {
    let raw = fs::read_to_string(job_path)
        .with_context(|| format!("Failed reading {}", job_path.display()))?;
    let job: WorkerJob = serde_json::from_str(&raw)
        .with_context(|| format!("Failed parsing {}", job_path.display()))?;

    if let Some(log_path) = job_log_path(&job) {
        let _ = logger::init_file_logger(log_path);
    }

    let response = match execute_worker_job(job) {
        Ok(resp) => resp,
        Err(err) => WorkerResponse::Error {
            message: format!("{:#}", err),
        },
    };

    if let Some(parent) = result_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    fs::write(result_path, serde_json::to_string(&response)?)?;
    Ok(())
}

fn job_log_path(job: &WorkerJob) -> Option<&Path> {
    match job {
        WorkerJob::ExecuteTask { log_path, .. }
        | WorkerJob::RunWorkflow { log_path, .. }
        | WorkerJob::PlotReport { log_path, .. } => log_path.as_deref(),
    }
}

fn execute_worker_job(job: WorkerJob) -> Result<WorkerResponse> {
    match job {
        WorkerJob::ExecuteTask {
            kind,
            parameters,
            primary,
            auxiliary,
            output_dir,
            checksum_mode,
            checksum_algorithm,
            frontend_version,
            ..
        } => {
            fs::create_dir_all(&output_dir)
                .with_context(|| format!("Failed creating {}", output_dir.display()))?;
            let params = TaskParameters::from_json_value(kind, &parameters)?;
            let prefix = extract_prefix(&parameters);
            let ctx = ReportContext {
                frontend: FrontendInfo::mcp(frontend_version),
                checksum_mode,
                checksum_algorithm,
                source_mode: SourceMode::Files,
                input_dir: None,
                history: None,
            };
            refuse_download(kind)?;
            let report = execute_task(kind, &params, &primary, &auxiliary, &output_dir, &ctx)?;
            let rpath = find_written_report_path(&output_dir, prefix.as_deref());
            Ok(WorkerResponse::TaskOk {
                report_path: rpath,
                report: Box::new(report),
            })
        }
        WorkerJob::RunWorkflow {
            recipe,
            input_base,
            output_dir,
            checksum_mode,
            checksum_algorithm,
            frontend_version,
            ..
        } => {
            for step in &recipe.steps {
                refuse_download(step.kind)?;
            }
            fs::create_dir_all(&output_dir)?;
            let recipe_file = output_dir.join("segul-workflow.json");
            recipe.write(&recipe_file)?;
            let opts = RerunOptions {
                input_base,
                output_dir: Some(output_dir.clone()),
                verify_inputs: false,
                checksum_mode: Some(checksum_mode),
                checksum_algorithm: Some(checksum_algorithm),
                frontend: FrontendInfo::mcp(frontend_version),
                ..Default::default()
            };
            let reports = rerun_workflow(&recipe_file, &opts)?;
            let mut steps = Vec::with_capacity(reports.len());
            for (step, report) in recipe.steps.iter().zip(reports) {
                let step_dir = output_dir.join(&step.output_subdir);
                let prefix = extract_prefix(&step.parameters);
                let rpath = find_written_report_path(&step_dir, prefix.as_deref());
                steps.push(WorkflowStepOutput {
                    step_id: step.id.clone(),
                    report_path: rpath,
                    output_dir: step_dir,
                    report,
                });
            }
            Ok(WorkerResponse::WorkflowOk { steps })
        }
        WorkerJob::PlotReport {
            report_path: rpath,
            output_dir,
            format,
            prefix,
            ..
        } => {
            let mut report = RunReport::from_path(&rpath)?;
            let plot_fmt = parse_plot_format(&format)?;
            let fonts = if plot_fmt == PlotFormat::Typst {
                PlotFonts::new()
            } else {
                let sys = PlotFonts::system();
                if sys.is_empty() {
                    bail!("No system fonts available for charts; use format 'typst'");
                }
                sys
            };
            let plot_dir = output_dir.join("plots");
            let style = PlotStyle::default().with_dpi(DEFAULT_DPI);
            let writer = PlotWriter::new(&plot_dir, prefix.as_deref(), &plot_fmt, &style, &fonts);
            let written = render_plots_for_report(&report, &output_dir, &rpath, &writer)?;
            if !written.is_empty() {
                let extra: Vec<(&str, PathBuf)> =
                    written.iter().map(|p| ("plot", p.clone())).collect();
                report.append_outputs(&extra, &output_dir)?;
                report.write(&rpath)?;
            }
            Ok(WorkerResponse::PlotOk {
                charts_written: written.len(),
                plot_dir,
            })
        }
    }
}

/// Assistants cannot start downloads, and reports can name any file.
fn refuse_download(kind: TaskKind) -> Result<()> {
    if kind == TaskKind::Download {
        bail!("Downloads cannot be repeated here. Use SEGUI or `segul run`");
    }
    Ok(())
}

fn parse_plot_format(raw: &str) -> Result<PlotFormat> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "svg" => Ok(PlotFormat::Svg),
        "png" => Ok(PlotFormat::Png),
        "pdf" => Ok(PlotFormat::Pdf),
        "typst" => Ok(PlotFormat::Typst),
        _ => bail!(
            "Unsupported plot format '{}'. Valid options: svg, png, pdf, typst",
            raw
        ),
    }
}

fn render_plots_for_report(
    report: &RunReport,
    output_dir: &Path,
    rpath: &Path,
    writer: &PlotWriter,
) -> Result<Vec<PathBuf>> {
    let find_role = |role: &str| -> Option<PathBuf> {
        report
            .outputs
            .files
            .iter()
            .find(|f| f.role == role)
            .map(|f| output_dir.join(&f.path))
    };

    let written = match report.kind {
        TaskKind::AlignSummary => {
            let locus = find_role("locus_summary")
                .or_else(|| find_role("locus"))
                .context("Alignment report has no locus summary CSV to plot")?;
            let taxon = find_role("taxon_summary")
                .or_else(|| find_role("taxon"))
                .context("Alignment report has no taxon summary CSV to plot")?;
            let text = find_role("text_summary")
                .or_else(|| find_role("summary"))
                .unwrap_or_else(|| output_dir.join("summary.txt"));
            let per_locus_dir = find_role("per_locus_summary")
                .and_then(|path| path.parent().map(Path::to_path_buf));
            let files = AlignSummaryFiles {
                locus,
                taxon,
                text,
                report: rpath.to_path_buf(),
                per_locus_dir,
            };
            plot_alignment_summary(&files, writer)
        }
        TaskKind::AlignDistance => {
            let summary = find_role("summary")
                .or_else(|| find_role("locus_summary"))
                .context("Distance report has no summary CSV to plot")?;
            let files = DistanceFiles {
                summary,
                per_locus_dir: output_dir.join("per_locus"),
                group_mean: find_role("group_mean").or_else(|| find_role("group_summary")),
                pairwise_long: find_role("pairwise_long").or_else(|| find_role("long")),
                report: rpath.to_path_buf(),
            };
            plot_distance(&files, writer)
        }
        TaskKind::ContigSummary => {
            let summary = find_role("summary")
                .or_else(|| find_role("contig_summary"))
                .context("Contig report has no summary CSV to plot")?;
            plot_contig_summary(&summary, writer)
        }
        TaskKind::ReadSummary => {
            let summary = find_role("summary")
                .or_else(|| find_role("read_summary"))
                .context("Read report has no summary CSV to plot")?;
            let mode = report
                .parameters
                .get("mode")
                .and_then(Value::as_str)
                .and_then(|s| s.parse::<SummaryMode>().ok())
                .unwrap_or(SummaryMode::Basic);
            let files = ReadSummaryFiles {
                summary,
                mode,
                positions: find_role("positions").or_else(|| find_role("position_summary")),
                distributions: find_role("distributions"),
                report: Some(rpath.to_path_buf()),
            };
            plot_read_summary(&files, writer)
        }
        TaskKind::MafSummary => {
            let per_file = find_role("file_summary")
                .or_else(|| find_role("summary"))
                .context("MAF report has no file summary CSV to plot")?;
            let per_species = find_role("species_summary")
                .context("MAF report has no species summary CSV to plot")?;
            plot_maf_summary(&per_file, &per_species, writer)
        }
        TaskKind::TreeDistance => {
            let summary =
                find_role("summary").context("Tree distance report has no summary CSV to plot")?;
            let files = TreeDistanceFiles {
                summary,
                matrices: Vec::new(),
                target_table: find_role("target_table"),
                pairwise_long: find_role("pairwise_long").or_else(|| find_role("long")),
                report: Some(rpath.to_path_buf()),
            };
            plot_tree_distance(&files, writer)
        }
        other => bail!("Task '{}' does not have built-in summary plots", other),
    };
    Ok(written)
}

fn extract_prefix(params: &Value) -> Option<String> {
    params
        .get("prefix")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn find_written_report_path(output_dir: &Path, prefix: Option<&str>) -> PathBuf {
    let preferred = report_path(output_dir, prefix);
    if preferred.is_file() {
        return preferred;
    }
    let fallback = report_path(output_dir, None);
    if fallback.is_file() {
        return fallback;
    }
    preferred
}

fn make_temp_job_dir(scratch_root: &Path) -> Result<PathBuf> {
    let stamp = chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0);
    let dir = scratch_root.join(format!("job-{}-{}", std::process::id(), stamp));
    fs::create_dir_all(&dir)?;
    Ok(dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_downloads_are_refused() {
        let err = refuse_download(TaskKind::Download).unwrap_err();
        assert!(err.to_string().contains("cannot be repeated"));
        assert!(refuse_download(TaskKind::TreeInfer).is_ok());
    }
}
