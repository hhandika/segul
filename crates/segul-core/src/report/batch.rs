//! Batch runs of a `segul-workflow.json` over many samples, each into its own
//! output folder, plus a `batch-summary.csv` comparing them.

use std::collections::HashMap;
use std::fmt;
use std::fs;
use std::panic::{self, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::str::FromStr;

use anyhow::{Context, Result, anyhow, bail};
use serde_json::Value;

use super::RunReport;
use super::paths::{resolve_base_dir, resolve_portable_path};
use super::rerun::{RerunOptions, find_step_report, rerun_recipe, workflow_output_dir};
use super::workflow::{WorkflowInputSource, WorkflowRecipe, WorkflowStep};

/// Default file name of the batch comparison table.
pub const BATCH_SUMMARY_NAME: &str = "batch-summary.csv";

/// How samples are laid out inside a batch input folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SampleLayout {
    /// Each subfolder holds one sample's files.
    #[default]
    Folder,
    /// Each file is one sample.
    File,
}

impl FromStr for SampleLayout {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_ascii_lowercase().as_str() {
            "folder" => Ok(Self::Folder),
            "file" => Ok(Self::File),
            other => Err(format!("Unknown sample layout '{other}'")),
        }
    }
}

impl fmt::Display for SampleLayout {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Folder => write!(f, "folder"),
            Self::File => write!(f, "file"),
        }
    }
}

/// One sample of a batch run: a name and the inputs it swaps in.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct WorkflowSample {
    /// Sample name, also the name of its output folder.
    pub name: String,
    /// Primary files per step id, as in [`RerunOptions::input_overrides`].
    pub input_overrides: HashMap<String, Vec<PathBuf>>,
    /// Auxiliary files per step id and role.
    pub aux_overrides: HashMap<String, HashMap<String, PathBuf>>,
}

/// Result of running a workflow on one sample.
#[derive(Debug, Clone)]
pub struct SampleOutcome {
    pub name: String,
    pub output_dir: PathBuf,
    /// Reports of the steps that finished, in order.
    pub reports: Vec<RunReport>,
    /// Number of steps in the workflow.
    pub total_steps: usize,
    pub error: Option<String>,
}

impl SampleOutcome {
    /// Rebuild an outcome from the step reports left in `output_dir`, for
    /// frontends that run samples one step at a time.
    pub fn from_dir(recipe: &WorkflowRecipe, name: &str, output_dir: &Path) -> Self {
        let mut reports = Vec::new();
        for step in &recipe.steps {
            match find_step_report(&output_dir.join(&step.output_subdir)) {
                Ok(report) => reports.push(report),
                Err(_) => break,
            }
        }
        let error = (reports.len() < recipe.steps.len()).then(|| String::from("Incomplete"));
        Self {
            name: name.to_string(),
            output_dir: output_dir.to_path_buf(),
            reports,
            total_steps: recipe.steps.len(),
            error,
        }
    }

    pub fn succeeded(&self) -> bool {
        self.error.is_none() && self.reports.len() == self.total_steps
    }
}

/// Outcomes of a batch run and the path of its summary table.
#[derive(Debug, Clone)]
pub struct BatchResult {
    pub samples: Vec<SampleOutcome>,
    pub summary: PathBuf,
}

impl BatchResult {
    pub fn failed(&self) -> usize {
        self.samples.iter().filter(|s| !s.succeeded()).count()
    }
}

/// Run a workflow once per sample into `<output dir>/<sample name>/`.
///
/// A failing sample is recorded and the batch moves on to the next one.
pub fn rerun_workflow_batch(
    workflow_path: &Path,
    samples: &[WorkflowSample],
    opts: &RerunOptions,
) -> Result<BatchResult> {
    let recipe = WorkflowRecipe::from_path(workflow_path)?;
    rerun_recipe_batch(&recipe, samples, opts)
}

/// Run an in-memory [`WorkflowRecipe`] once per sample.
pub fn rerun_recipe_batch(
    recipe: &WorkflowRecipe,
    samples: &[WorkflowSample],
    opts: &RerunOptions,
) -> Result<BatchResult> {
    if samples.is_empty() {
        bail!("No samples to run");
    }
    if let Some(step) = recipe.steps.iter().find(|s| s.kind.is_edit()) {
        bail!(
            "Step '{}' repeats edits of one file, so it cannot run on samples",
            step.id
        );
    }
    for sample in samples {
        check_sample_name(&sample.name)?;
    }
    let root_out = workflow_output_dir(recipe, opts);
    fs::create_dir_all(&root_out)
        .with_context(|| format!("Failed creating {}", root_out.display()))?;

    let outcomes: Vec<SampleOutcome> = samples
        .iter()
        .map(|sample| {
            let output_dir = root_out.join(&sample.name);
            let sample_opts = sample_options(opts, sample);
            // Parsers may panic on malformed files; keep the batch going.
            let run = panic::catch_unwind(AssertUnwindSafe(|| {
                rerun_recipe(recipe, &output_dir, &sample_opts)
            }))
            .unwrap_or_else(|payload| Err(anyhow!(panic_message(payload.as_ref()))));
            match run {
                Ok(reports) => SampleOutcome {
                    name: sample.name.clone(),
                    output_dir,
                    reports,
                    total_steps: recipe.steps.len(),
                    error: None,
                },
                Err(err) => {
                    let mut outcome = SampleOutcome::from_dir(recipe, &sample.name, &output_dir);
                    outcome.error = Some(format!("{err:#}"));
                    outcome
                }
            }
        })
        .collect();
    let summary = write_batch_summary(&root_out, &outcomes)?;
    Ok(BatchResult {
        samples: outcomes,
        summary,
    })
}

/// Find samples in `dir` for the workflow's first file-reading step.
///
/// Files are matched by the extensions of the files the step recorded, so a
/// folder may hold unrelated files.
pub fn discover_samples(
    recipe: &WorkflowRecipe,
    dir: &Path,
    layout: SampleLayout,
) -> Result<Vec<WorkflowSample>> {
    let step = recipe
        .first_file_step()
        .context("Workflow has no step that reads input files")?;
    let suffixes = recorded_suffixes(step);
    let mut samples = Vec::new();
    for path in sorted_entries(dir)? {
        let (name, files) = match layout {
            SampleLayout::Folder if path.is_dir() => {
                let files: Vec<PathBuf> = sorted_entries(&path)?
                    .into_iter()
                    .filter(|f| f.is_file() && matches_suffix(f, &suffixes))
                    .collect();
                (file_name(&path), files)
            }
            SampleLayout::File if path.is_file() && matches_suffix(&path, &suffixes) => {
                (file_stem(&path, &suffixes), vec![path.clone()])
            }
            _ => continue,
        };
        if files.is_empty() {
            continue;
        }
        samples.push(WorkflowSample {
            name,
            input_overrides: HashMap::from([(step.id.clone(), files)]),
            aux_overrides: HashMap::new(),
        });
    }
    if samples.is_empty() {
        bail!("No samples found in {}", dir.display());
    }
    Ok(samples)
}

/// Input files for `step` from `path`: the file itself, or the files in a
/// folder whose extensions match the files the step recorded.
pub fn collect_step_files(step: &WorkflowStep, path: &Path) -> Result<Vec<PathBuf>> {
    if path.is_file() {
        return Ok(vec![path.to_path_buf()]);
    }
    let suffixes = recorded_suffixes(step);
    let files: Vec<PathBuf> = sorted_entries(path)?
        .into_iter()
        .filter(|f| f.is_file() && matches_suffix(f, &suffixes))
        .collect();
    if files.is_empty() {
        bail!("No matching input files in {}", path.display());
    }
    Ok(files)
}

/// Write a CSV with one row per sample: status, steps done, and the
/// statistics of the last finished step.
pub fn write_batch_summary(root_out: &Path, outcomes: &[SampleOutcome]) -> Result<PathBuf> {
    let rows: Vec<Vec<(String, String)>> = outcomes
        .iter()
        .map(|outcome| {
            outcome
                .reports
                .last()
                .and_then(|r| r.statistics.as_ref())
                .map(flatten_statistics)
                .unwrap_or_default()
        })
        .collect();
    let mut stat_columns: Vec<String> = Vec::new();
    for row in &rows {
        for (key, _) in row {
            if !stat_columns.contains(key) {
                stat_columns.push(key.clone());
            }
        }
    }

    let path = root_out.join(BATCH_SUMMARY_NAME);
    let mut writer = crate::writer::create_csv_writer(&path)?;
    let mut header = vec![
        String::from("sample"),
        String::from("status"),
        String::from("steps_done"),
        String::from("last_step"),
        String::from("error"),
    ];
    header.extend(stat_columns.iter().cloned());
    writer.write_record(&header)?;
    for (outcome, stats) in outcomes.iter().zip(&rows) {
        let status = if outcome.succeeded() {
            "done"
        } else {
            "failed"
        };
        let last_step = outcome
            .reports
            .last()
            .map(|r| r.kind.as_str().to_string())
            .unwrap_or_default();
        let mut record = vec![
            outcome.name.clone(),
            status.to_string(),
            format!("{}/{}", outcome.reports.len(), outcome.total_steps),
            last_step,
            outcome.error.clone().unwrap_or_default(),
        ];
        for column in &stat_columns {
            let value = stats
                .iter()
                .find(|(key, _)| key == column)
                .map(|(_, v)| v.clone())
                .unwrap_or_default();
            record.push(value);
        }
        writer.write_record(&record)?;
    }
    writer.flush()?;
    Ok(path)
}

fn sample_options(opts: &RerunOptions, sample: &WorkflowSample) -> RerunOptions {
    let mut sample_opts = opts.clone();
    sample_opts.output_dir = None;
    for (step, files) in &sample.input_overrides {
        sample_opts
            .input_overrides
            .insert(step.clone(), files.clone());
    }
    for (step, roles) in &sample.aux_overrides {
        sample_opts
            .aux_overrides
            .entry(step.clone())
            .or_default()
            .extend(roles.clone());
    }
    sample_opts
}

fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    payload
        .downcast_ref::<String>()
        .cloned()
        .or_else(|| payload.downcast_ref::<&str>().map(|s| s.to_string()))
        .unwrap_or_else(|| String::from("Task stopped unexpectedly"))
}

fn check_sample_name(name: &str) -> Result<()> {
    let is_plain = Path::new(name)
        .file_name()
        .is_some_and(|n| n.to_str() == Some(name));
    if name.is_empty() || !is_plain {
        bail!("Invalid sample name '{name}'");
    }
    Ok(())
}

/// Flatten top-level and one-level nested scalar statistics into columns.
fn flatten_statistics(stats: &Value) -> Vec<(String, String)> {
    let mut columns = Vec::new();
    let Value::Object(map) = stats else {
        return columns;
    };
    for (key, value) in map {
        match value {
            Value::Object(inner) => {
                for (sub, v) in inner {
                    if let Some(text) = scalar_text(v) {
                        columns.push((format!("{key}.{sub}"), text));
                    }
                }
            }
            v => {
                if let Some(text) = scalar_text(v) {
                    columns.push((key.clone(), text));
                }
            }
        }
    }
    columns
}

fn scalar_text(value: &Value) -> Option<String> {
    match value {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

/// File name endings of the files a step recorded, such as `.nex` or
/// `.fq.gz`, lowercased.
fn recorded_suffixes(step: &WorkflowStep) -> Vec<String> {
    let WorkflowInputSource::Files { base_dir, files } = &step.inputs else {
        return Vec::new();
    };
    let base = resolve_base_dir(base_dir, None);
    let mut suffixes: Vec<String> = files
        .iter()
        .filter_map(|f| file_suffix(&resolve_portable_path(&base, f)))
        .collect();
    suffixes.sort();
    suffixes.dedup();
    suffixes
}

fn file_suffix(path: &Path) -> Option<String> {
    let name = path.file_name()?.to_str()?.to_ascii_lowercase();
    let parts: Vec<&str> = name.split('.').collect();
    match parts.as_slice() {
        [.., ext, "gz"] if parts.len() > 2 => Some(format!(".{ext}.gz")),
        [_, .., ext] => Some(format!(".{ext}")),
        _ => None,
    }
}

fn matches_suffix(path: &Path, suffixes: &[String]) -> bool {
    if suffixes.is_empty() {
        return true;
    }
    path.file_name()
        .and_then(|n| n.to_str())
        .map(|n| n.to_ascii_lowercase())
        .is_some_and(|n| suffixes.iter().any(|s| n.ends_with(s.as_str())))
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn file_stem(path: &Path, suffixes: &[String]) -> String {
    let name = file_name(path);
    let lower = name.to_ascii_lowercase();
    suffixes
        .iter()
        .filter(|s| lower.ends_with(s.as_str()))
        .max_by_key(|s| s.len())
        .map(|s| name[..name.len() - s.len()].to_string())
        .unwrap_or(name)
}

fn sorted_entries(dir: &Path) -> Result<Vec<PathBuf>> {
    let mut entries: Vec<PathBuf> = fs::read_dir(dir)
        .with_context(|| format!("Failed reading {}", dir.display()))?
        .filter_map(|entry| entry.ok().map(|e| e.path()))
        .filter(|path| {
            path.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| !n.starts_with('.'))
        })
        .collect();
    alphanumeric_sort::sort_path_slice(&mut entries);
    Ok(entries)
}

#[cfg(test)]
mod test {
    use super::*;

    #[test]
    fn test_file_suffix() {
        assert_eq!(file_suffix(Path::new("a.nex")).as_deref(), Some(".nex"));
        assert_eq!(
            file_suffix(Path::new("s1.R1.fq.gz")).as_deref(),
            Some(".fq.gz")
        );
        assert_eq!(file_suffix(Path::new("README")), None);
    }

    #[test]
    fn test_file_stem_uses_longest_suffix() {
        let suffixes = vec![String::from(".gz"), String::from(".fq.gz")];
        assert_eq!(file_stem(Path::new("s1.fq.gz"), &suffixes), "s1");
    }

    #[test]
    fn test_check_sample_name() {
        assert!(check_sample_name("sample_1").is_ok());
        assert!(check_sample_name("").is_err());
        assert!(check_sample_name("..").is_err());
        let nested = Path::new("a").join("b");
        assert!(check_sample_name(nested.to_str().unwrap()).is_err());
    }

    #[test]
    fn test_flatten_statistics() {
        let stats = serde_json::json!({
            "loci": 3,
            "taxa": {"count": 5, "names": ["a"]},
            "list": [1, 2],
        });
        let flat = flatten_statistics(&stats);
        assert!(flat.contains(&(String::from("loci"), String::from("3"))));
        assert!(flat.contains(&(String::from("taxa.count"), String::from("5"))));
        assert_eq!(flat.len(), 2);
    }
}
