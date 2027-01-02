//! Publication-ready Methods text and summary tables rendered from
//! `report.json`, chained `parent_reports`, or `segul-workflow.json`.

use std::fmt::Write;
use std::path::Path;
use std::str::FromStr;

use anyhow::Result;

use super::RunReport;
use super::spec::{
    AlignEditParams, AlignTrimCriterion, AlignTrimParams, DownloadParams, TaskParameters,
    TreeEditParams,
};
use super::workflow::{WorkflowRecipe, collect_chain_with_paths};

/// Accessions listed in the text. Reports hold all.
const MAX_ACCESSIONS: usize = 20;

/// Output format for generated Methods text.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum MethodsFormat {
    #[default]
    Markdown,
    PlainText,
}

impl std::fmt::Display for MethodsFormat {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Markdown => write!(f, "markdown"),
            Self::PlainText => write!(f, "text"),
        }
    }
}

impl FromStr for MethodsFormat {
    type Err = String;

    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "markdown" | "md" => Ok(Self::Markdown),
            "text" | "txt" | "plain" => Ok(Self::PlainText),
            _ => Err(format!(
                "'{}' is not a valid methods format. Valid options: markdown, text",
                s
            )),
        }
    }
}

/// Collect a leaf `report.json` and all ancestor reports in execution order.
pub fn collect_report_chain(leaf_report: &Path) -> Result<Vec<RunReport>> {
    Ok(collect_chain_with_paths(leaf_report)?
        .into_iter()
        .map(|(_, report)| report)
        .collect())
}

/// Render a publication-ready Methods section from a `report.json` (optionally
/// including its full `parent_reports` chain) or a `segul-workflow.json`.
pub fn render_methods_from_path(path: &Path, chain: bool, format: MethodsFormat) -> Result<String> {
    if let Ok(report) = RunReport::from_path(path) {
        let reports = if chain {
            collect_report_chain(path)?
        } else {
            vec![report]
        };
        return Ok(render_methods(&reports, format));
    }
    let workflow = WorkflowRecipe::from_path(path)?;
    Ok(render_workflow_methods(&workflow, format))
}

/// Render Methods prose and a summary parameter table from an ordered slice of
/// [`RunReport`]s.
pub fn render_methods(reports: &[RunReport], format: MethodsFormat) -> String {
    if reports.is_empty() {
        return String::new();
    }
    let mut out = String::new();
    let version = &reports
        .last()
        .map(|r| r.run.segul_core_version.as_str())
        .unwrap_or("unknown");

    let frontends: Vec<String> = {
        let mut names = Vec::new();
        for r in reports {
            let label = format!("{} v{}", r.run.frontend.name, r.run.frontend.version);
            if !names.contains(&label) {
                names.push(label);
            }
        }
        names
    };

    match format {
        MethodsFormat::Markdown => {
            let _ = writeln!(out, "## Methods\n");
            let _ = writeln!(
                out,
                "Analyses were performed using SEGUL core v{} (via {}).\n",
                version,
                frontends.join(", ")
            );
            for (idx, report) in reports.iter().enumerate() {
                let sentence = describe_report_step(report);
                let _ = writeln!(
                    out,
                    "{}. **{}**: {}",
                    idx + 1,
                    report.kind.label(),
                    sentence
                );
            }
            let _ = writeln!(out, "\n### Reproducibility Parameters\n");
            let _ = writeln!(
                out,
                "| Step | Task | Parameters | Inputs | Outputs | Checksums |"
            );
            let _ = writeln!(out, "| --- | --- | --- | --- | --- | --- |");
            for (idx, report) in reports.iter().enumerate() {
                let _ = writeln!(
                    out,
                    "| {} | `{}` | {} | {} | {} | {} |",
                    idx + 1,
                    report.kind,
                    summarize_params(report),
                    report.inputs.primary.len(),
                    report.outputs.files.len(),
                    report.run.checksum_label()
                );
            }
        }
        MethodsFormat::PlainText => {
            let _ = writeln!(out, "Methods");
            let _ = writeln!(
                out,
                "Analyses were performed using SEGUL core v{} (via {}).\n",
                version,
                frontends.join(", ")
            );
            for (idx, report) in reports.iter().enumerate() {
                let _ = writeln!(
                    out,
                    "{}. {}: {}",
                    idx + 1,
                    report.kind.label(),
                    describe_report_step(report)
                );
            }
            let _ = writeln!(out, "\nParameters Summary:");
            for (idx, report) in reports.iter().enumerate() {
                let _ = writeln!(
                    out,
                    "- Step {} [{}]: {} (inputs: {}, outputs: {}, checksums: {})",
                    idx + 1,
                    report.kind,
                    summarize_params(report),
                    report.inputs.primary.len(),
                    report.outputs.files.len(),
                    report.run.checksum_label()
                );
            }
        }
    }
    out
}

fn render_workflow_methods(workflow: &WorkflowRecipe, format: MethodsFormat) -> String {
    let mut out = String::new();
    match format {
        MethodsFormat::Markdown => {
            let _ = writeln!(out, "## Methods ({})\n", workflow.name);
            let _ = writeln!(
                out,
                "A {}-step reproducible SEGUL workflow (segul-core v{}) was configured:\n",
                workflow.steps.len(),
                workflow.segul_core_version
            );
            for (idx, step) in workflow.steps.iter().enumerate() {
                let desc = describe_value_params(step.kind, &step.parameters);
                let _ = writeln!(out, "{}. **{}** ({})", idx + 1, step.kind.label(), desc);
            }
        }
        MethodsFormat::PlainText => {
            let _ = writeln!(out, "Methods ({})", workflow.name);
            let _ = writeln!(
                out,
                "A {}-step SEGUL workflow (segul-core v{}):",
                workflow.steps.len(),
                workflow.segul_core_version
            );
            for (idx, step) in workflow.steps.iter().enumerate() {
                let desc = describe_value_params(step.kind, &step.parameters);
                let _ = writeln!(out, "{}. {} ({})", idx + 1, step.kind.label(), desc);
            }
        }
    }
    out
}

fn describe_report_step(report: &RunReport) -> String {
    let param_summary = summarize_params(report);
    if let Ok(TaskParameters::Download(params)) = report.typed_parameters() {
        return describe_download(report, &params);
    }
    format!(
        "Processed {} primary input file(s) producing {} output file(s) ({}; checksums: {}).",
        report.inputs.primary.len(),
        report.outputs.files.len(),
        param_summary,
        report.run.checksum_label()
    )
}

// Downloads have no input files, and name their source instead.
fn describe_download(report: &RunReport, params: &DownloadParams) -> String {
    let outputs = &report.outputs.files;
    let files = outputs.iter().filter(|f| f.role != "sources").count();
    let mut text = format!(
        "Downloaded {} record(s) as {} file(s) from {} on {} ({}; checksums: {}).",
        params.records.len(),
        files,
        databases(params).join(", "),
        report
            .run
            .timestamp_utc
            .split('T')
            .next()
            .unwrap_or_default(),
        describe_value_params(report.kind, &report.parameters),
        report.run.checksum_label()
    );
    let mut cited: Vec<String> = Vec::new();
    for record in &params.records {
        let doi = match &*record.doi {
            "" => String::new(),
            doi => format!(" https://doi.org/{doi}"),
        };
        let source = format!("{}{doi}", record.reference);
        if !source.is_empty() && !cited.contains(&source) {
            cited.push(source);
        }
    }
    if !cited.is_empty() {
        let _ = write!(text, " Data: {}", cited.join("; "));
    }
    text
}

fn databases(params: &DownloadParams) -> Vec<&str> {
    let mut names: Vec<&str> = Vec::new();
    for record in &params.records {
        let name = match &*record.database {
            "genbank" => "GenBank",
            "ena" => "ENA",
            "ucsc" => "UCSC",
            "zenodo" => "Zenodo",
            "figshare" => "Figshare",
            "opentree" => "Open Tree of Life",
            other => other,
        };
        if !names.contains(&name) {
            names.push(name);
        }
    }
    names
}

fn summarize_params(report: &RunReport) -> String {
    describe_value_params(report.kind, &report.parameters)
}

// Trimming settings in words, with the source of each borrowed method.
fn describe_trimming(params: &AlignTrimParams) -> String {
    let mut parts: Vec<String> = params
        .criteria
        .iter()
        .map(|criterion| match criterion {
            AlignTrimCriterion::MissingData { max_missing } => {
                format!("sites with at most {}% missing data", percent(*max_missing))
            }
            AlignTrimCriterion::ParsInf { min_pars_inf } => {
                format!("parsimony informative sites with at least {min_pars_inf} shared states")
            }
            AlignTrimCriterion::AutoGap => String::from(
                "sites under an automatic gap cutoff (after Capella-Gutiérrez et al. 2009)",
            ),
            AlignTrimCriterion::Singletons => String::from(
                "parsimony informative and constant sites (after Steenwyk et al. 2020)",
            ),
            AlignTrimCriterion::Entropy {
                max_entropy,
                window: 0,
            } => format!("sites with scaled Shannon entropy of at most {max_entropy}"),
            AlignTrimCriterion::Entropy {
                max_entropy,
                window,
            } => format!(
                "sites with scaled Shannon entropy of at most {max_entropy}, smoothed over \
                {window} sites on each side (after Criscuolo and Gribaldo 2010)"
            ),
        })
        .collect();
    if params.codon {
        parts.push(String::from("whole codons removed"));
    }
    if params.ends_only {
        parts.push(String::from("only alignment ends trimmed"));
    }
    if let Some(min_block) = params.min_block {
        parts.push(format!("blocks of at least {min_block} sites"));
    }
    format!("kept={}", parts.join("; "))
}

// What was changed by hand in an alignment.
fn describe_align_edit(params: &AlignEditParams) -> String {
    let kept: usize = params
        .kept_sites
        .iter()
        .map(|&(first, last)| (last + 1).saturating_sub(first))
        .sum();
    let taxa = params.taxa.as_deref().unwrap_or_default();
    let renamed = taxa.iter().filter(|t| t.new_name.is_some()).count();
    let removed = match params.taxa {
        Some(_) => params.source_taxa.saturating_sub(taxa.len()),
        None => 0,
    };
    let trimming: Vec<String> = params
        .trimming
        .iter()
        .map(|t| {
            let trimming = AlignTrimParams {
                input_format: params.input_format.clone(),
                datatype: params.datatype.clone(),
                output_format: params.output_format.clone(),
                criteria: t.criteria.clone(),
                codon: t.codon,
                ends_only: t.ends_only,
                min_block: t.min_block,
                save_removed: false,
            };
            describe_trimming(&trimming)
        })
        .collect();
    let mut text = format!(
        "in={}, out={}, taxa_removed={removed}, taxa_renamed={renamed}, taxa_moved={}, \
        sites_removed={}",
        params.input_format,
        params.output_format,
        !taxa.is_sorted_by_key(|t| t.row),
        params.source_sites.saturating_sub(kept),
    );
    for trimming in trimming {
        let _ = write!(text, ", {trimming}");
    }
    text
}

// What was changed by hand in a tree.
fn describe_tree_edit(params: &TreeEditParams) -> String {
    let mut text = format!(
        "out={}, tree={}, rooting={}, tips_renamed={}",
        params.output_format,
        params.tree_index + 1,
        params.view["rooting"]["kind"].as_str().unwrap_or("file"),
        params.tip_names.len()
    );
    if let Some(cutoff) = params.view["collapse"]["cutoff"].as_f64() {
        let _ = write!(text, ", collapsed_below={cutoff}");
    }
    text
}

fn percent(share: f64) -> f64 {
    (share * 1e4).round() / 100.0
}

fn describe_value_params(kind: super::spec::TaskKind, val: &serde_json::Value) -> String {
    let Ok(parsed) = TaskParameters::from_json_value(kind, val) else {
        return val.to_string();
    };
    match parsed {
        TaskParameters::AlignSummary(p) => format!(
            "format={}, datatype={}, interval={}%, per_locus={}",
            p.input_format, p.datatype, p.interval, p.per_locus
        ),
        TaskParameters::AlignDistance(p) => format!(
            "format={}, datatype={}, model={}, triangle={}, long={}",
            p.input_format, p.datatype, p.model, p.triangle, p.long_format
        ),
        TaskParameters::AlignConcat(p) => format!(
            "in={}, out={}, partition={}, datatype={}, sort={}",
            p.input_format, p.output_format, p.partition_format, p.datatype, p.sort
        ),
        TaskParameters::AlignConvert(p) => format!(
            "in={}, out={}, datatype={}, sort={}",
            p.input_format, p.output_format, p.datatype, p.sort
        ),
        TaskParameters::AlignFilter(p) => format!(
            "in={}, datatype={}, criterion={:?}, concat={}",
            p.input_format, p.datatype, p.criterion, p.concat
        ),
        TaskParameters::AlignSplit(p) => format!(
            "in={}, out={}, partition={}, datatype={}",
            p.input_format, p.output_format, p.partition_format, p.datatype
        ),
        TaskParameters::AlignTrim(p) => format!(
            "in={}, out={}, datatype={}, {}",
            p.input_format,
            p.output_format,
            p.datatype,
            describe_trimming(&p)
        ),
        TaskParameters::AlignEdit(p) => describe_align_edit(&p),
        TaskParameters::TreeEdit(p) => describe_tree_edit(&p),
        TaskParameters::AlignUnalign(p) => format!(
            "in={}, out={}, datatype={}",
            p.input_format, p.output_format, p.datatype
        ),
        TaskParameters::PartitionConvert(p) => format!(
            "in={}, out={}, datatype={}",
            p.input_partition_format, p.output_partition_format, p.datatype
        ),
        TaskParameters::ContigSummary(p) => {
            format!("format={}, min_length={}", p.input_format, p.min_length)
        }
        TaskParameters::ReadSummary(p) => format!(
            "format={}, mode={}, phred={}, qc_profile={}, dup_sketch_size={}",
            p.input_format, p.mode, p.phred, p.qc_profile, p.dup_sketch_size
        ),
        TaskParameters::FigureCompose(p) => format!(
            "pages={}, panels={}, file={}",
            p.figure.pages.len(),
            p.figure
                .pages
                .iter()
                .map(|page| page.panels.len())
                .sum::<usize>(),
            p.file_name
        ),
        TaskParameters::Download(p) => {
            let mut accessions: Vec<&str> = p.records.iter().map(|r| &*r.accession).collect();
            let rest = accessions.len().saturating_sub(MAX_ACCESSIONS);
            accessions.truncate(MAX_ACCESSIONS);
            let mut text = format!("records={}", accessions.join(", "));
            if rest > 0 {
                let _ = write!(text, ", and {rest} more");
            }
            if !p.gene.is_empty() {
                let _ = write!(text, "; gene={}", p.gene);
            }
            text
        }
        TaskParameters::MafSummary(p) => format!(
            "naming={}, ref_species={}",
            p.naming,
            p.resolved_ref_species
                .as_deref()
                .or(p.ref_species.as_deref())
                .unwrap_or("auto")
        ),
        TaskParameters::MafConvert(p) => format!(
            "out={}, group_by={}, clip={}, strand_aware={}, ref_species={}",
            p.output_format,
            p.group_by,
            p.clip,
            p.strand_aware,
            p.resolved_ref_species
                .as_deref()
                .or(p.ref_species.as_deref())
                .unwrap_or("auto")
        ),
        TaskParameters::SequenceAdd(p) => format!(
            "in={}, dest={}, out={}, added_only={}, single_file={}",
            p.input_format, p.dest_format, p.output_format, p.added_only, p.single_file
        ),
        TaskParameters::SequenceExtract(p) => format!(
            "in={}, out={}, datatype={}, mode={}",
            p.input_format, p.output_format, p.datatype, p.mode
        ),
        TaskParameters::SequenceFilter(p) => format!(
            "in={}, out={}, datatype={}, criterion={:?}",
            p.input_format, p.output_format, p.datatype, p.criterion
        ),
        TaskParameters::SequenceId(p) => {
            format!(
                "in={}, datatype={}, map={}",
                p.input_format, p.datatype, p.map_id
            )
        }
        TaskParameters::SequenceRemove(p) => format!(
            "in={}, out={}, datatype={}, mode={}",
            p.input_format, p.output_format, p.datatype, p.mode
        ),
        TaskParameters::SequenceRename(p) => format!(
            "in={}, out={}, mode={}, dry_run={}",
            p.input_format, p.output_format, p.mode, p.dry_run
        ),
        TaskParameters::SequenceTranslate(p) => format!(
            "in={}, out={}, table={}, frame={}, auto={}",
            p.input_format, p.output_format, p.table, p.reading_frame, p.auto_frame
        ),
        TaskParameters::SequenceTranspose(p) => {
            format!(
                "in={}, out={}, datatype={}",
                p.input_format, p.output_format, p.datatype
            )
        }
        TaskParameters::TreeCollapse(p) => format!(
            "in={}, out={}, cutoff={}, value={}",
            p.input_format,
            p.output_format,
            p.cutoff,
            p.support_value.as_deref().unwrap_or("default")
        ),
        TaskParameters::TreeConvert(p) => format!(
            "in={}, out={}, translate={}, strip_annotations={}, gzip={}",
            p.input_format, p.output_format, p.translate, p.strip_annotations, p.gzip
        ),
        TaskParameters::TreeRename(p) => format!(
            "in={}, out={}, mode={}, dry_run={}",
            p.input_format, p.output_format, p.mode, p.dry_run
        ),
        TaskParameters::TreeInfer(p) => format!(
            "in={}, datatype={}, method={}, model={}, bootstrap={}, seed={}, rooting={}, out={}, single_file={}",
            p.input_format,
            p.datatype,
            p.method,
            p.model.as_deref().unwrap_or("none"),
            p.bootstrap,
            p.seed,
            p.rooting,
            p.output_format,
            p.single_file
        ),
        TaskParameters::TreeSummary(p) => format!(
            "in={}, method={}, burnin={}, branch_lengths={}, hpd={}, partial_taxa={}, rooting={}, out={}",
            p.input_format,
            p.method,
            p.burnin,
            p.branch_lengths,
            p.hpd_level,
            p.allow_partial_taxa,
            p.rooting,
            p.output_format
        ),
        TaskParameters::TreeDistance(p) => format!(
            "in={}, mode={}, metrics={}, burnin={}, rooted={}, partial_taxa={}, triangle={}, diagonal={}, long={}",
            p.input_format,
            p.mode,
            p.metrics.join("+"),
            p.burnin,
            p.rooted_mode,
            p.allow_partial_taxa,
            p.triangle,
            p.diagonal,
            p.long_format
        ),
    }
}
