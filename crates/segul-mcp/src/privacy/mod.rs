//! Allowlist-based privacy sanitization for SEGUL reports, statistics,
//! verification outputs, Methods text, bounded previews, and error messages.

pub mod audit;
pub mod grants;
pub mod vault;

use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::Path;

use anyhow::Result;
use segul_core::report::methods::{MethodsFormat, render_methods};
use segul_core::report::stats::{
    MafSummaryReport, ReportStatistics, TreeInferStats, TreeSummaryStats, TrimStats,
};
use segul_core::report::verify::VerifyReport;
use segul_core::report::{RunReport, TaskKind};
use segul_core::stats::align_report::AlignReport;
use segul_core::stats::contig_report::ContigReport;
use segul_core::stats::distance_report::DistanceReport;
use segul_core::stats::fastq::report::ReadReport;
use serde::Serialize;
use serde_json::{Value, json};

use crate::config::{DisclosureScope, PrivacyLevel};
use crate::mounts::MountTable;
use crate::privacy::vault::{EntityKind, PseudonymVault};
use crate::store::RunRecord;

/// Hard upper bounds for bounded file previews (`scope = "preview"`).
pub const MAX_PREVIEW_LINES: usize = 50;
pub const MAX_PREVIEW_BYTES: usize = 8 * 1024;

/// Allowlist-only receipt returned in `Blind` mode (and as the envelope for
/// higher privacy tiers). Contains zero biological data, zero entity names,
/// and zero real host paths.
#[derive(Debug, Clone, Serialize)]
pub struct BlindReceipt {
    pub run_id: String,
    pub task: String,
    pub status: &'static str,
    pub elapsed_ms: u64,
    pub primary_input_count: usize,
    pub output_file_count: usize,
    pub output_mount: String,
    pub output_subdir: String,
    pub privacy_level: String,
    pub local_view_hint: String,
}

/// Build the response payload for a completed task according to `privacy`.
pub fn build_task_response(
    record: &RunRecord,
    report: &RunReport,
    privacy: PrivacyLevel,
    mounts: &MountTable,
    vault: &mut PseudonymVault,
) -> Result<Value> {
    let receipt = BlindReceipt {
        run_id: record.run_id.clone(),
        task: report.kind.as_str().to_string(),
        status: "ok",
        elapsed_ms: report.run.elapsed_ms,
        primary_input_count: report.inputs.primary.len(),
        output_file_count: report.outputs.files.len(),
        output_mount: record.output_mount.clone(),
        output_subdir: record.output_rel_dir.clone(),
        privacy_level: privacy.as_str().to_string(),
        local_view_hint: local_view_hint(report.kind, &record.output_mount, &record.output_rel_dir),
    };

    let mut obj = serde_json::to_value(&receipt)?;
    let Some(map) = obj.as_object_mut() else {
        return Ok(obj);
    };

    match privacy {
        PrivacyLevel::Strict | PrivacyLevel::Blind => {
            map.insert(
                "disclosure_note".to_string(),
                json!(
                    "Running in blind mode: no dataset statistics or identifiers were shared. \
                     Use segul_disclose only if the user explicitly asks to inspect results."
                ),
            );
        }
        PrivacyLevel::Aggregate => {
            if let Some(stats) =
                sanitize_report_stats(report, DisclosureScope::Aggregate, mounts, vault)?
            {
                map.insert("statistics".to_string(), stats);
            }
        }
        PrivacyLevel::Pseudonymized => {
            if let Some(stats) =
                sanitize_report_stats(report, DisclosureScope::Pseudonymized, mounts, vault)?
            {
                map.insert("statistics".to_string(), stats);
            }
        }
        PrivacyLevel::Standard => {
            if let Some(stats) =
                sanitize_report_stats(report, DisclosureScope::Identifiers, mounts, vault)?
            {
                map.insert("statistics".to_string(), stats);
            }
        }
    }

    Ok(obj)
}

/// Build an explicitly disclosed payload for `run_id` at `scope`.
pub fn build_disclosed_payload(
    record: &RunRecord,
    report: &RunReport,
    scope: DisclosureScope,
    mounts: &MountTable,
    vault: &mut PseudonymVault,
    preview_file: Option<(usize, &str, &Path, usize)>,
) -> Result<Value> {
    match scope {
        DisclosureScope::Aggregate | DisclosureScope::Pseudonymized => {
            let stats = sanitize_report_stats(report, scope, mounts, vault)?;
            Ok(json!({
                "run_id": record.run_id,
                "task": report.kind.as_str(),
                "scope": scope.as_str(),
                "elapsed_ms": report.run.elapsed_ms,
                "primary_input_count": report.inputs.primary.len(),
                "output_file_count": report.outputs.files.len(),
                "statistics": stats,
            }))
        }
        DisclosureScope::Identifiers => {
            let stats = sanitize_report_stats(report, scope, mounts, vault)?;
            let output_files: Vec<Value> = report
                .outputs
                .files
                .iter()
                .enumerate()
                .map(|(idx, f)| {
                    json!({
                        "index": idx,
                        "role": f.role,
                        "path": f.path,
                        "size_bytes": f.size_bytes,
                    })
                })
                .collect();
            let input_files: Vec<Value> = report
                .inputs
                .primary
                .iter()
                .map(|f| {
                    json!({
                        "path": f.path,
                        "size_bytes": f.size_bytes,
                    })
                })
                .collect();
            Ok(json!({
                "run_id": record.run_id,
                "task": report.kind.as_str(),
                "scope": scope.as_str(),
                "output_mount": record.output_mount,
                "output_subdir": record.output_rel_dir,
                "inputs": input_files,
                "outputs": output_files,
                "statistics": stats,
            }))
        }
        DisclosureScope::Methods => {
            let rendered = render_methods(std::slice::from_ref(report), MethodsFormat::Markdown);
            let sanitized = mounts.redact_paths_in_text(&rendered);
            Ok(json!({
                "run_id": record.run_id,
                "task": report.kind.as_str(),
                "scope": scope.as_str(),
                "methods_markdown": sanitized,
            }))
        }
        DisclosureScope::Preview => {
            let (idx, role, path, max_lines) = preview_file
                .ok_or_else(|| anyhow::anyhow!("Missing preview target file for run"))?;
            let preview = read_bounded_preview(path, max_lines)?;
            Ok(json!({
                "run_id": record.run_id,
                "task": report.kind.as_str(),
                "scope": scope.as_str(),
                "file_index": idx,
                "role": role,
                "lines_returned": preview.lines_returned,
                "truncated": preview.truncated,
                "content": preview.text,
            }))
        }
    }
}

/// Sanitize a [`VerifyReport`] according to `privacy`.
pub fn sanitize_verify_report(run_id: &str, verify: &VerifyReport, privacy: PrivacyLevel) -> Value {
    let mut obj = json!({
        "run_id": run_id,
        "scope": verify.scope.to_string(),
        "passed": verify.passed,
        "checked": verify.checked,
        "ok": verify.ok,
        "mismatched": verify.mismatched,
        "missing": verify.missing,
        "unchecked": verify.unchecked,
        "privacy_level": privacy.as_str(),
    });
    if privacy == PrivacyLevel::Standard
        && let Some(map) = obj.as_object_mut()
    {
        let issues: Vec<Value> = verify
            .inputs
            .iter()
            .chain(verify.auxiliary.iter())
            .chain(verify.outputs.iter())
            .chain(verify.parents.iter())
            .filter(|e| !matches!(e.status, segul_core::report::verify::FileVerifyStatus::Ok))
            .map(|e| {
                json!({
                    "role": e.role,
                    "path": e.path,
                    "status": e.status,
                })
            })
            .collect();
        map.insert("issues".to_string(), json!(issues));
    }
    obj
}

/// Sanitize an error message before returning it over MCP JSON-RPC.
///
/// Always redacts host mount roots, home/temp directories, and any known
/// pseudonymized entity identifiers. In `Strict` and `Blind` modes, also avoids
/// leaking raw inner parser snippets that might echo sequence/taxon strings.
pub fn sanitize_error(
    err: &anyhow::Error,
    mounts: &MountTable,
    vault: &PseudonymVault,
    privacy: PrivacyLevel,
) -> String {
    let raw = format!("{:#}", err);
    let redacted = vault.redact_text(&mounts.redact_paths_in_text(&raw));
    match privacy {
        PrivacyLevel::Strict | PrivacyLevel::Blind => {
            // Keep only the top-level sanitized message to prevent low-level
            // parsers from echoing raw sequence lines or taxon identifiers.
            let first_line = redacted.lines().next().unwrap_or("SEGUL operation failed");
            truncate_chars(first_line, 240)
        }
        PrivacyLevel::Aggregate | PrivacyLevel::Pseudonymized | PrivacyLevel::Standard => {
            truncate_chars(&redacted, 600)
        }
    }
}

/// Allowlist-based sanitizer for `RunReport::statistics`.
pub fn sanitize_report_stats(
    report: &RunReport,
    scope: DisclosureScope,
    mounts: &MountTable,
    vault: &mut PseudonymVault,
) -> Result<Option<Value>> {
    let Some(typed) = report.typed_statistics()? else {
        return Ok(None);
    };
    let val = match typed {
        ReportStatistics::Align(r) => sanitize_align(&r, scope, vault),
        ReportStatistics::Distance(r) => sanitize_distance(&r, scope, vault),
        ReportStatistics::Contig(r) => sanitize_contig(&r, scope, vault),
        ReportStatistics::Read(r) => sanitize_read(&r, scope, vault),
        ReportStatistics::MafSummary(r) => sanitize_maf_summary(&r, scope, vault),
        ReportStatistics::MafConvert(r) => serde_json::to_value(&r)?,
        ReportStatistics::Concat(r) => serde_json::to_value(&r)?,
        ReportStatistics::Filter(r) => serde_json::to_value(&r)?,
        ReportStatistics::Trim(r) => sanitize_trim(&r, scope, vault),
        ReportStatistics::AlignEdit(r) => serde_json::to_value(&r)?,
        ReportStatistics::TreeEdit(r) => serde_json::to_value(&r)?,
        ReportStatistics::TreeInfer(r) => sanitize_tree_infer(&r, scope, vault),
        ReportStatistics::TreeSummary(r) => sanitize_tree_summary(&r, scope, vault),
        ReportStatistics::TreeDistance(r) => serde_json::to_value(&r)?,
        // Accessions, file names, and reasons can name unpublished samples.
        ReportStatistics::Download(r) => json!({
            "records": r.records,
            "records_saved": r.records_saved,
            "files": r.files,
            "size_bytes": r.size_bytes,
            "failures": r.failures.len(),
            "files_without_md5": r.files_without_md5.len(),
            "changed_files": r.changed_files.len(),
        }),
        ReportStatistics::Counts(r) => serde_json::to_value(&r)?,
        ReportStatistics::Raw(v) => match scope {
            DisclosureScope::Identifiers | DisclosureScope::Methods => {
                let text = serde_json::to_string(&v)?;
                let clean = mounts.redact_paths_in_text(&text);
                serde_json::from_str(&clean).unwrap_or(Value::Null)
            }
            _ => json!({ "redacted": true }),
        },
    };
    Ok(Some(val))
}

fn sanitize_align(r: &AlignReport, scope: DisclosureScope, vault: &mut PseudonymVault) -> Value {
    match scope {
        DisclosureScope::Aggregate => json!({
            "datatype": r.datatype,
            "summary": r.summary,
            "completeness": r.completeness,
            "chars": r.chars,
        }),
        DisclosureScope::Pseudonymized => {
            let loci: Vec<Value> = r
                .loci
                .iter()
                .map(|l| {
                    json!({
                        "id": vault.tokenize(EntityKind::Locus, &l.name),
                        "ntax": l.ntax,
                        "chars": l.chars,
                        "sites": l.sites,
                        "conserved": l.conserved,
                        "variable": l.variable,
                        "informative": l.informative,
                        "missing": l.missing,
                        "prop_missing": l.prop_missing,
                        "gc": l.gc,
                        "at": l.at,
                    })
                })
                .collect();
            let taxa: Vec<Value> = r
                .taxa
                .iter()
                .map(|t| {
                    json!({
                        "id": vault.tokenize(EntityKind::Taxon, &t.name),
                        "loci": t.loci,
                        "chars": t.chars,
                        "missing": t.missing,
                        "prop_missing": t.prop_missing,
                        "gc": t.gc,
                        "at": t.at,
                    })
                })
                .collect();
            json!({
                "datatype": r.datatype,
                "summary": r.summary,
                "completeness": r.completeness,
                "chars": r.chars,
                "loci": loci,
                "taxa": taxa,
            })
        }
        DisclosureScope::Identifiers | DisclosureScope::Methods | DisclosureScope::Preview => {
            let loci: Vec<Value> = r
                .loci
                .iter()
                .map(|l| {
                    json!({
                        "name": l.name,
                        "ntax": l.ntax,
                        "chars": l.chars,
                        "sites": l.sites,
                        "conserved": l.conserved,
                        "variable": l.variable,
                        "informative": l.informative,
                        "missing": l.missing,
                        "prop_missing": l.prop_missing,
                        "gc": l.gc,
                        "at": l.at,
                    })
                })
                .collect();
            json!({
                "datatype": r.datatype,
                "summary": r.summary,
                "completeness": r.completeness,
                "chars": r.chars,
                "loci": loci,
                "taxa": r.taxa,
            })
        }
    }
}

fn sanitize_distance(
    r: &DistanceReport,
    scope: DisclosureScope,
    vault: &mut PseudonymVault,
) -> Value {
    match scope {
        DisclosureScope::Aggregate => json!({
            "datatype": r.datatype,
            "model": r.model,
            "summary": r.summary,
            "histogram": r.histogram,
        }),
        DisclosureScope::Pseudonymized => {
            let loci: Vec<Value> = r
                .loci
                .iter()
                .map(|l| {
                    json!({
                        "id": vault.tokenize(EntityKind::Locus, &l.name),
                        "ntax": l.ntax,
                        "nchar": l.nchar,
                        "pairs": l.pairs,
                        "undefined_pairs": l.undefined_pairs,
                        "min": l.min,
                        "max": l.max,
                        "mean": l.mean,
                        "median": l.median,
                        "sd": l.sd,
                        "mean_compared_sites": l.mean_compared_sites,
                    })
                })
                .collect();
            let samples: Vec<Value> = r
                .samples
                .iter()
                .map(|s| {
                    json!({
                        "id": vault.tokenize(EntityKind::Sample, &s.name),
                        "group": s.group.as_deref().map(|g| vault.tokenize(EntityKind::Group, g)),
                        "loci": s.loci,
                        "stats": s.stats,
                        "nearest": s.nearest.as_deref().map(|n| vault.tokenize(EntityKind::Sample, n)),
                        "nearest_distance": s.nearest_distance,
                        "max_within": s.max_within,
                        "min_between": s.min_between,
                    })
                })
                .collect();
            let groups = r.groups.as_ref().map(|g| {
                let gs: Vec<Value> = g
                    .groups
                    .iter()
                    .map(|gr| {
                        json!({
                            "id": vault.tokenize(EntityKind::Group, &gr.name),
                            "samples": gr.samples,
                            "within": gr.within,
                        })
                    })
                    .collect();
                let pairs: Vec<Value> = g
                    .pairs
                    .iter()
                    .map(|p| {
                        json!({
                            "group_1": vault.tokenize(EntityKind::Group, &p.group_1),
                            "group_2": vault.tokenize(EntityKind::Group, &p.group_2),
                            "stats": p.stats,
                        })
                    })
                    .collect();
                json!({ "groups": gs, "pairs": pairs })
            });
            json!({
                "datatype": r.datatype,
                "model": r.model,
                "summary": r.summary,
                "histogram": r.histogram,
                "loci": loci,
                "samples": samples,
                "groups": groups,
            })
        }
        DisclosureScope::Identifiers | DisclosureScope::Methods | DisclosureScope::Preview => {
            let loci: Vec<Value> = r
                .loci
                .iter()
                .map(|l| {
                    json!({
                        "name": l.name,
                        "ntax": l.ntax,
                        "nchar": l.nchar,
                        "pairs": l.pairs,
                        "undefined_pairs": l.undefined_pairs,
                        "min": l.min,
                        "max": l.max,
                        "mean": l.mean,
                        "median": l.median,
                        "sd": l.sd,
                        "mean_compared_sites": l.mean_compared_sites,
                    })
                })
                .collect();
            json!({
                "datatype": r.datatype,
                "model": r.model,
                "summary": r.summary,
                "histogram": r.histogram,
                "loci": loci,
                "samples": r.samples,
                "groups": r.groups,
            })
        }
    }
}

fn sanitize_contig(r: &ContigReport, scope: DisclosureScope, vault: &mut PseudonymVault) -> Value {
    match scope {
        DisclosureScope::Aggregate => json!({
            "summary": r.summary,
            "length_bins": r.length_bins,
        }),
        DisclosureScope::Pseudonymized => {
            let samples: Vec<Value> = r
                .samples
                .iter()
                .map(|s| {
                    json!({
                        "id": vault.tokenize(EntityKind::Sample, &s.name),
                        "contigs": s.contigs,
                        "bases": s.bases,
                        "nucleotides": s.nucleotides,
                        "gc": s.gc,
                        "at": s.at,
                        "prop_n": s.prop_n,
                        "n_per_100kb": s.n_per_100kb,
                        "excluded": s.excluded,
                        "min": s.min,
                        "max": s.max,
                        "mean": s.mean,
                        "median": s.median,
                        "q1": s.q1,
                        "q3": s.q3,
                        "sd": s.sd,
                        "n50": s.n50,
                        "n75": s.n75,
                        "n90": s.n90,
                        "l50": s.l50,
                        "l90": s.l90,
                        "aun": s.aun,
                        "long_contigs": s.long_contigs,
                        "length_distribution": s.length_distribution,
                    })
                })
                .collect();
            json!({
                "summary": r.summary,
                "length_bins": r.length_bins,
                "samples": samples,
            })
        }
        DisclosureScope::Identifiers | DisclosureScope::Methods | DisclosureScope::Preview => {
            let samples: Vec<Value> = r
                .samples
                .iter()
                .map(|s| {
                    json!({
                        "name": s.name,
                        "contigs": s.contigs,
                        "bases": s.bases,
                        "nucleotides": s.nucleotides,
                        "gc": s.gc,
                        "at": s.at,
                        "prop_n": s.prop_n,
                        "n_per_100kb": s.n_per_100kb,
                        "excluded": s.excluded,
                        "min": s.min,
                        "max": s.max,
                        "mean": s.mean,
                        "median": s.median,
                        "q1": s.q1,
                        "q3": s.q3,
                        "sd": s.sd,
                        "n50": s.n50,
                        "n75": s.n75,
                        "n90": s.n90,
                        "l50": s.l50,
                        "l90": s.l90,
                        "aun": s.aun,
                        "long_contigs": s.long_contigs,
                        "length_distribution": s.length_distribution,
                    })
                })
                .collect();
            json!({
                "summary": r.summary,
                "length_bins": r.length_bins,
                "samples": samples,
            })
        }
    }
}

fn sanitize_read(r: &ReadReport, scope: DisclosureScope, vault: &mut PseudonymVault) -> Value {
    // Crucially: NEVER emit `SampleReadReport.header` (instrument/flowcell IDs)
    // or `SampleReadReport.overrepresented` (raw DNA sequences) in any summary tier.
    match scope {
        DisclosureScope::Aggregate => {
            let cohort = r.cohort.as_ref().map(|c| {
                json!({
                    "sample_count": c.sample_count,
                    "empty_sample_count": c.empty_sample_count,
                    "total_reads": c.total_reads,
                    "total_bases": c.total_bases,
                    "median_reads": c.median_reads,
                    "p10_reads": c.p10_reads,
                    "p90_reads": c.p90_reads,
                    "depth_p90_p10_ratio": c.depth_p90_p10_ratio,
                    "depth_cv": c.depth_cv,
                    "depth_gini": c.depth_gini,
                    "low_yield_sample_count": c.low_yield_samples.len(),
                    "outlier_count": c.outliers.len(),
                })
            });
            json!({
                "qc_profile": r.qc_profile,
                "sample_count": r.samples.len(),
                "pair_count": r.pairs.len(),
                "cohort": cohort,
            })
        }
        DisclosureScope::Pseudonymized => {
            let samples: Vec<Value> = r
                .samples
                .iter()
                .map(|s| {
                    json!({
                        "id": vault.tokenize(EntityKind::Sample, &s.sample),
                        "metrics": s.metrics,
                        "overrepresented_sequence_count": s.overrepresented.len(),
                        "duplication": s.duplication,
                        "homopolymers": s.homopolymers,
                    })
                })
                .collect();
            let pairs: Vec<Value> = r
                .pairs
                .iter()
                .map(|p| {
                    json!({
                        "pair_id": vault.tokenize(EntityKind::Group, &p.pair_name),
                        "r1_id": vault.tokenize(EntityKind::Sample, &p.r1_sample),
                        "r2_id": vault.tokenize(EntityKind::Sample, &p.r2_sample),
                        "r1_reads": p.r1_reads,
                        "r2_reads": p.r2_reads,
                        "read_count_diff": p.read_count_diff,
                        "in_sync": p.in_sync,
                        "q30_drop_pct": p.q30_drop_pct,
                        "effective_q_drop": p.effective_q_drop,
                        "mean_length_diff": p.mean_length_diff,
                        "gc_diff_pct": p.gc_diff_pct,
                    })
                })
                .collect();
            let cohort = r.cohort.as_ref().map(|c| {
                let low_yield: Vec<String> = c
                    .low_yield_samples
                    .iter()
                    .map(|s| vault.tokenize(EntityKind::Sample, s))
                    .collect();
                let outliers: Vec<Value> = c
                    .outliers
                    .iter()
                    .map(|o| {
                        json!({
                            "sample": vault.tokenize(EntityKind::Sample, &o.sample),
                            "metric": o.metric,
                            "value": o.value,
                            "cohort_median": o.cohort_median,
                            "modified_z": o.modified_z,
                        })
                    })
                    .collect();
                json!({
                    "sample_count": c.sample_count,
                    "empty_sample_count": c.empty_sample_count,
                    "total_reads": c.total_reads,
                    "total_bases": c.total_bases,
                    "median_reads": c.median_reads,
                    "p10_reads": c.p10_reads,
                    "p90_reads": c.p90_reads,
                    "depth_p90_p10_ratio": c.depth_p90_p10_ratio,
                    "depth_cv": c.depth_cv,
                    "depth_gini": c.depth_gini,
                    "low_yield_samples": low_yield,
                    "outliers": outliers,
                })
            });
            json!({
                "qc_profile": r.qc_profile,
                "samples": samples,
                "pairs": pairs,
                "cohort": cohort,
            })
        }
        DisclosureScope::Identifiers | DisclosureScope::Methods | DisclosureScope::Preview => {
            let samples: Vec<Value> = r
                .samples
                .iter()
                .map(|s| {
                    json!({
                        "sample": s.sample,
                        "file_name": s.file_name,
                        "metrics": s.metrics,
                        "overrepresented_sequence_count": s.overrepresented.len(),
                        "duplication": s.duplication,
                        "homopolymers": s.homopolymers,
                    })
                })
                .collect();
            json!({
                "qc_profile": r.qc_profile,
                "samples": samples,
                "pairs": r.pairs,
                "cohort": r.cohort,
            })
        }
    }
}

fn sanitize_maf_summary(
    r: &MafSummaryReport,
    scope: DisclosureScope,
    vault: &mut PseudonymVault,
) -> Value {
    match scope {
        DisclosureScope::Aggregate => {
            let total_blocks: usize = r.files.iter().map(|f| f.blocks).sum();
            let total_columns: usize = r.files.iter().map(|f| f.aligned_columns).sum();
            json!({
                "file_count": r.files.len(),
                "species_count": r.species.len(),
                "total_blocks": total_blocks,
                "total_aligned_columns": total_columns,
            })
        }
        DisclosureScope::Pseudonymized => {
            let files: Vec<Value> = r
                .files
                .iter()
                .map(|f| {
                    json!({
                        "file_id": vault.tokenize(EntityKind::File, &f.path),
                        "blocks": f.blocks,
                        "blocks_no_ref": f.blocks_no_ref,
                        "species": f.species,
                        "ref_chromosomes": f.ref_chromosomes,
                        "ref_bases": f.ref_bases,
                        "ref_genome_coverage": f.ref_genome_coverage,
                        "aligned_columns": f.aligned_columns,
                        "mean_block_columns": f.mean_block_columns,
                        "gap_proportion": f.gap_proportion,
                    })
                })
                .collect();
            let species: Vec<Value> = r
                .species
                .iter()
                .map(|s| {
                    json!({
                        "species_id": vault.tokenize(EntityKind::Species, &s.name),
                        "blocks_present": s.blocks_present,
                        "block_proportion": s.block_proportion,
                        "aligned_columns": s.aligned_columns,
                        "bases": s.bases,
                        "gaps": s.gaps,
                        "gap_proportion": s.gap_proportion,
                        "n_count": s.n_count,
                        "ref_coverage": s.ref_coverage,
                    })
                })
                .collect();
            json!({
                "ref_species": vault.tokenize(EntityKind::Species, &r.ref_species),
                "files": files,
                "species": species,
            })
        }
        DisclosureScope::Identifiers | DisclosureScope::Methods | DisclosureScope::Preview => {
            serde_json::to_value(r).unwrap_or(Value::Null)
        }
    }
}

fn sanitize_trim(r: &TrimStats, scope: DisclosureScope, vault: &mut PseudonymVault) -> Value {
    let total_initial: usize = r.entries.iter().map(|e| e.initial_sites).sum();
    let total_final: usize = r.entries.iter().map(|e| e.final_sites).sum();
    let total_removed: usize = r.entries.iter().map(|e| e.removed_sites).sum();
    match scope {
        DisclosureScope::Aggregate => json!({
            "files": r.files,
            "total_initial_sites": total_initial,
            "total_final_sites": total_final,
            "total_removed_sites": total_removed,
        }),
        DisclosureScope::Pseudonymized => {
            let entries: Vec<Value> = r
                .entries
                .iter()
                .map(|e| {
                    json!({
                        "file_id": vault.tokenize(EntityKind::File, &e.path),
                        "initial_sites": e.initial_sites,
                        "final_sites": e.final_sites,
                        "removed_sites": e.removed_sites,
                    })
                })
                .collect();
            json!({
                "files": r.files,
                "entries": entries,
            })
        }
        DisclosureScope::Identifiers | DisclosureScope::Methods | DisclosureScope::Preview => {
            serde_json::to_value(r).unwrap_or(Value::Null)
        }
    }
}

fn sanitize_tree_infer(
    r: &TreeInferStats,
    scope: DisclosureScope,
    vault: &mut PseudonymVault,
) -> Value {
    match scope {
        DisclosureScope::Aggregate => json!({
            "files": r.files,
            "trees_written": r.trees_written,
            "method": r.method,
        }),
        DisclosureScope::Pseudonymized => {
            let entries: Vec<Value> = r
                .entries
                .iter()
                .map(|e| {
                    json!({
                        "locus_id": vault.tokenize(EntityKind::Locus, &e.locus),
                        "ntax": e.ntax,
                        "nchar": e.nchar,
                        "parsimony_score": e.parsimony_score,
                        "ci": e.ci,
                        "ri": e.ri,
                        "tree_length": e.tree_length,
                        "bootstrap_replicates": e.bootstrap_replicates,
                        "rooted": e.rooted,
                        "undefined_pairs": e.undefined_pairs,
                    })
                })
                .collect();
            json!({
                "files": r.files,
                "trees_written": r.trees_written,
                "method": r.method,
                "entries": entries,
            })
        }
        DisclosureScope::Identifiers | DisclosureScope::Methods | DisclosureScope::Preview => {
            serde_json::to_value(r).unwrap_or(Value::Null)
        }
    }
}

fn sanitize_tree_summary(
    r: &TreeSummaryStats,
    scope: DisclosureScope,
    vault: &mut PseudonymVault,
) -> Value {
    match scope {
        DisclosureScope::Aggregate => json!({
            "files": r.files,
            "trees_read": r.trees_read,
            "trees_burned_in": r.trees_burned_in,
            "trees_summarized": r.trees_summarized,
            "unique_topologies": r.unique_topologies,
            "credible_set_95_topologies": r.credible_set_95_topologies,
            "map_topology_frequency": r.map_topology_frequency,
            "ntax": r.ntax,
            "union_ntax": r.union_ntax,
            "rooted": r.rooted,
            "method": r.method,
            "summary_internal_nodes": r.summary_internal_nodes,
            "mean_support": r.mean_support,
            "median_support": r.median_support,
            "tree_length": r.tree_length,
            "tree_height": r.tree_height,
            "mcc_log_score": r.mcc_log_score,
            "support_histogram": r.support_histogram,
            "top_topologies": r.top_topologies,
        }),
        DisclosureScope::Pseudonymized => {
            let per_file: Vec<Value> = r
                .per_file
                .iter()
                .map(|f| {
                    json!({
                        "file_id": vault.tokenize(EntityKind::File, &f.path),
                        "trees_read": f.trees_read,
                        "trees_burned_in": f.trees_burned_in,
                        "trees_retained": f.trees_retained,
                    })
                })
                .collect();
            json!({
                "files": r.files,
                "trees_read": r.trees_read,
                "trees_burned_in": r.trees_burned_in,
                "trees_summarized": r.trees_summarized,
                "unique_topologies": r.unique_topologies,
                "credible_set_95_topologies": r.credible_set_95_topologies,
                "map_topology_frequency": r.map_topology_frequency,
                "ntax": r.ntax,
                "union_ntax": r.union_ntax,
                "rooted": r.rooted,
                "method": r.method,
                "summary_internal_nodes": r.summary_internal_nodes,
                "mean_support": r.mean_support,
                "median_support": r.median_support,
                "tree_length": r.tree_length,
                "tree_height": r.tree_height,
                "mcc_log_score": r.mcc_log_score,
                "per_file": per_file,
                "support_histogram": r.support_histogram,
                "top_topologies": r.top_topologies,
            })
        }
        DisclosureScope::Identifiers | DisclosureScope::Methods | DisclosureScope::Preview => {
            serde_json::to_value(r).unwrap_or(Value::Null)
        }
    }
}

struct BoundedPreview {
    text: String,
    lines_returned: usize,
    truncated: bool,
}

fn read_bounded_preview(path: &Path, requested_lines: usize) -> Result<BoundedPreview> {
    let max_lines = requested_lines.clamp(1, MAX_PREVIEW_LINES);
    let file = File::open(path)?;
    let reader = BufReader::new(file);
    let mut out = String::new();
    let mut lines_returned = 0;
    let mut truncated = false;

    for line_res in reader.lines() {
        let line = line_res?;
        if lines_returned >= max_lines {
            truncated = true;
            break;
        }
        if out.len() + line.len() + 1 > MAX_PREVIEW_BYTES {
            truncated = true;
            break;
        }
        out.push_str(&line);
        out.push('\n');
        lines_returned += 1;
    }

    Ok(BoundedPreview {
        text: out,
        lines_returned,
        truncated,
    })
}

fn local_view_hint(kind: TaskKind, output_mount: &str, output_subdir: &str) -> String {
    let target = if output_subdir.is_empty() {
        format!("mount://{}/report.json", output_mount)
    } else {
        format!("mount://{}/{}/report.json", output_mount, output_subdir)
    };
    if kind.has_interactive_viewer() {
        format!(
            "Inspect locally with `segul view summary <path-to-report>` or open {} in SEGUI",
            target
        )
    } else {
        format!("Inspect locally at {} or open in SEGUI", target)
    }
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        text.to_string()
    } else {
        let mut s: String = text.chars().take(max_chars).collect();
        s.push_str("...");
        s
    }
}
