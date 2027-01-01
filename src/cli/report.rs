//! CLI handlers for `segul run` and `segul report`.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use colored::Colorize;
use segul_core::report::batch::{collect_step_files, discover_samples, rerun_recipe_batch};
use segul_core::report::edit::OriginalFileNeeded;
use segul_core::report::methods::render_methods_from_path;
use segul_core::report::rerun::{RerunOptions, rerun_recipe, rerun_report, workflow_output_dir};
use segul_core::report::verify::{FileVerifyStatus, verify_report};
use segul_core::report::workflow::{WorkflowInputSource, WorkflowRecipe};
use segul_core::report::{FrontendInfo, ReportContext, RunReport};

use crate::cli::OutputCli;
use crate::cli::args::{ReportMethodsArgs, ReportVerifyArgs, ReportWorkflowArgs, RunArgs};

pub(in crate::cli) struct RunCliParser<'a> {
    args: &'a RunArgs,
}

impl OutputCli for RunCliParser<'_> {}

impl<'a> RunCliParser<'a> {
    pub(in crate::cli) fn new(args: &'a RunArgs) -> Self {
        Self { args }
    }

    pub(in crate::cli) fn run(&self, ctx: &ReportContext) {
        if let Some(output) = &self.args.output {
            self.check_output_dir_exist(output, self.args.force);
        }
        let mut opts = RerunOptions {
            input_base: self.args.input_dir.clone(),
            output_dir: self.args.output.clone(),
            verify_inputs: self.args.verify_inputs,
            checksum_mode: Some(ctx.checksum_mode),
            checksum_algorithm: Some(ctx.checksum_algorithm),
            frontend: FrontendInfo::cli(clap::crate_version!()),
            history: ctx.history.clone(),
            ..Default::default()
        };
        let is_report = RunReport::is_run_report_file(&self.args.file);
        let result = if is_report {
            self.run_report(&opts)
        } else {
            WorkflowRecipe::from_path(&self.args.file).and_then(|recipe| {
                opts.input_overrides = self.parse_inputs(&recipe)?;
                match &self.args.batch {
                    Some(dir) => self.run_batch(&recipe, dir, &opts),
                    None => self.run_workflow(&recipe, &opts),
                }
            })
        };
        if let Err(err) = result {
            log::error!("{:#}", err);
            std::process::exit(1);
        }
    }

    fn run_report(&self, opts: &RerunOptions) -> Result<()> {
        if self.args.batch.is_some() {
            bail!("--batch needs a workflow file");
        }
        let input_file = match self.args.inputs.as_slice() {
            [] => None,
            [file] => Some(PathBuf::from(file)),
            _ => bail!("A report uses one --input"),
        };
        let opts = RerunOptions {
            input_file,
            ..opts.clone()
        };
        let report = rerun_report(&self.args.file, &opts).map_err(|err| {
            if err.is::<OriginalFileNeeded>() {
                err.context("The original file was replaced or moved. Select it with --input")
            } else {
                err
            }
        })?;
        log::info!("{}", "Rerun Complete".yellow());
        log::info!("{:18}: {}", "Task", report.kind);
        log::info!("{:18}: {}", "Output dir", report.outputs.output_dir);
        Ok(())
    }

    fn run_workflow(&self, recipe: &WorkflowRecipe, opts: &RerunOptions) -> Result<()> {
        let root_out = workflow_output_dir(recipe, opts);
        let reports = rerun_recipe(recipe, &root_out, opts)?;
        log::info!("{}", "Workflow Complete".yellow());
        log::info!("{:18}: {}", "Steps executed", reports.len());
        if let Some(last) = reports.last() {
            log::info!("{:18}: {}", "Final output", last.outputs.output_dir);
        }
        Ok(())
    }

    fn run_batch(&self, recipe: &WorkflowRecipe, dir: &Path, opts: &RerunOptions) -> Result<()> {
        let samples = discover_samples(recipe, dir, self.args.batch_by)?;
        log::info!("{:18}: {}", "Samples", samples.len());
        let result = rerun_recipe_batch(recipe, &samples, opts)?;
        log::info!("{}", "Batch Complete".yellow());
        log::info!(
            "{:18}: {}",
            "Succeeded",
            result.samples.len() - result.failed()
        );
        for sample in result.samples.iter().filter(|s| !s.succeeded()) {
            log::warn!(
                "{:18}: {}",
                sample.name,
                sample.error.as_deref().unwrap_or("Failed")
            );
        }
        log::info!("{:18}: {}", "Summary", result.summary.display());
        if result.failed() > 0 {
            bail!(
                "{} of {} samples failed",
                result.failed(),
                result.samples.len()
            );
        }
        Ok(())
    }

    fn parse_inputs(&self, recipe: &WorkflowRecipe) -> Result<HashMap<String, Vec<PathBuf>>> {
        let mut overrides: HashMap<String, Vec<PathBuf>> = HashMap::new();
        for value in &self.args.inputs {
            let (step_id, path) = value
                .split_once('=')
                .with_context(|| format!("Expected STEP=PATH, got '{value}'"))?;
            let step = recipe
                .steps
                .iter()
                .find(|s| s.id == step_id && matches!(s.inputs, WorkflowInputSource::Files { .. }))
                .with_context(|| format!("No step '{step_id}' that reads input files"))?;
            let files = collect_step_files(step, Path::new(path))?;
            overrides.entry(step.id.clone()).or_default().extend(files);
        }
        Ok(overrides)
    }
}

pub(in crate::cli) struct ReportCliParser;

impl ReportCliParser {
    pub(in crate::cli) fn verify(args: &ReportVerifyArgs) {
        let result = match verify_report(
            &args.report,
            args.input_dir.as_deref(),
            args.output_dir.as_deref(),
            args.scope,
        ) {
            Ok(res) => res,
            Err(err) => {
                eprintln!("{err:#}");
                std::process::exit(1);
            }
        };

        if args.json {
            match result.to_json_pretty() {
                Ok(text) => println!("{text}"),
                Err(err) => {
                    eprintln!("Failed serializing verification result: {err}");
                    std::process::exit(1);
                }
            }
        } else {
            let status_label = if result.passed {
                "PASSED".green()
            } else {
                "FAILED".red()
            };
            println!(
                "Verification {} ({}: checked {}, ok {}, mismatched {}, missing {}, unchecked {})",
                status_label,
                result.scope,
                result.checked,
                result.ok,
                result.mismatched,
                result.missing,
                result.unchecked
            );
            for (group, entries) in [
                ("input", &result.inputs),
                ("auxiliary", &result.auxiliary),
                ("output", &result.outputs),
                ("parent", &result.parents),
            ] {
                for entry in entries {
                    match &entry.status {
                        FileVerifyStatus::Ok | FileVerifyStatus::Unchecked => {}
                        FileVerifyStatus::Missing => {
                            eprintln!(
                                "  [MISSING] {group}: {} ({})",
                                entry.path, entry.resolved_path
                            );
                        }
                        FileVerifyStatus::Mismatch { expected, actual } => {
                            eprintln!(
                                "  [MISMATCH] {group}: {} (expected {expected}, got {actual})",
                                entry.path
                            );
                        }
                        FileVerifyStatus::SizeMismatch { expected, actual } => {
                            eprintln!(
                                "  [SIZE MISMATCH] {group}: {} (expected {expected} bytes, got {actual})",
                                entry.path
                            );
                        }
                    }
                }
            }
        }

        if !result.passed {
            std::process::exit(1);
        }
    }

    pub(in crate::cli) fn methods(args: &ReportMethodsArgs) {
        let text = match render_methods_from_path(&args.report, !args.no_chain, args.format) {
            Ok(rendered) => rendered,
            Err(err) => {
                eprintln!("{err:#}");
                std::process::exit(1);
            }
        };
        if let Some(out_path) = &args.output {
            if let Err(err) = write_text_file(out_path, &text) {
                eprintln!("{err:#}");
                std::process::exit(1);
            }
        } else {
            print!("{text}");
        }
    }

    pub(in crate::cli) fn workflow(args: &ReportWorkflowArgs) {
        let recipe = if args.reports.len() == 1 {
            WorkflowRecipe::from_report_chain(&args.reports[0], args.name.as_deref())
        } else {
            WorkflowRecipe::from_report_paths(&args.reports, args.name.as_deref())
        };
        let recipe = match recipe {
            Ok(r) => r,
            Err(err) => {
                log::error!("{:#}", err);
                std::process::exit(1);
            }
        };
        if let Err(err) = recipe.write(&args.output) {
            log::error!("{:#}", err);
            std::process::exit(1);
        }
        log::info!("{}", "Workflow Recipe".yellow());
        log::info!("{:18}: {}", "Steps", recipe.steps.len());
        log::info!("{:18}: {}", "Output path", args.output.display());
    }
}

fn write_text_file(path: &Path, text: &str) -> anyhow::Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, text)?;
    Ok(())
}
