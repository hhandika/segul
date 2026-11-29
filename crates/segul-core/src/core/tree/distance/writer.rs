//! CSV writers for phylogenetic tree distance matrices, target tables, and summaries.

use std::path::Path;

use anyhow::{Context, Result};
use csv::Writer;

use crate::report::stats::TreeDistanceStats;
use crate::stats::distance::MatrixTriangle;

use super::{TreeDistanceMetric, TreeEntryMeta, TreeMatrixDiagonal, TreePairDistance};

/// Format a distance value for CSV output.
fn fmt_metric_value(metric: TreeDistanceMetric, value: Option<f64>) -> String {
    match value {
        None => String::from("NA"),
        Some(v) => {
            let clean = if v.abs() < 1e-12 { 0.0 } else { v };
            match metric {
                TreeDistanceMetric::Rf => {
                    if (clean - clean.round()).abs() < 1e-9 {
                        format!("{:.0}", clean.round())
                    } else {
                        format!("{:.6}", clean)
                    }
                }
                TreeDistanceMetric::NormalizedRf
                | TreeDistanceMetric::WeightedRf
                | TreeDistanceMetric::BranchScore => format!("{:.6}", clean),
            }
        }
    }
}

fn fmt_opt_f64(value: Option<f64>) -> String {
    match value {
        Some(v) => format!("{:.6}", if v.abs() < 1e-12 { 0.0 } else { v }),
        None => String::from("NA"),
    }
}

fn fmt_diagonal(metric: TreeDistanceMetric, diagonal: TreeMatrixDiagonal) -> String {
    match diagonal {
        TreeMatrixDiagonal::Zero => fmt_metric_value(metric, Some(0.0)),
        TreeMatrixDiagonal::Blank => String::new(),
        TreeMatrixDiagonal::Na => String::from("NA"),
    }
}

/// Write a square symmetric matrix CSV for all-vs-all mode.
pub(crate) fn write_square_matrix(
    path: &Path,
    labels: &[String],
    pairs: &[TreePairDistance],
    metric: TreeDistanceMetric,
    triangle: MatrixTriangle,
    diagonal: TreeMatrixDiagonal,
) -> Result<()> {
    let n = labels.len();
    let mut lookup: Vec<Option<f64>> = vec![None; n * n];
    for pair in pairs {
        let val = pair.value(metric);
        lookup[pair.index_a * n + pair.index_b] = val;
        lookup[pair.index_b * n + pair.index_a] = val;
    }

    let mut writer =
        Writer::from_path(path).with_context(|| format!("Failed creating {}", path.display()))?;
    let mut header = vec![""];
    header.extend(labels.iter().map(String::as_str));
    writer.write_record(&header)?;

    let diag_str = fmt_diagonal(metric, diagonal);
    for (i, label) in labels.iter().enumerate() {
        let mut row = Vec::with_capacity(n + 1);
        row.push(label.clone());
        for j in 0..n {
            if i == j {
                row.push(diag_str.clone());
            } else if triangle.includes(i, j) {
                row.push(fmt_metric_value(metric, lookup[i * n + j]));
            } else {
                row.push(String::new());
            }
        }
        writer.write_record(&row)?;
    }
    writer.flush()?;
    Ok(())
}

/// Write a rectangular matrix CSV (`rows = labels_a`, `cols = labels_b`) for two-set mode.
pub(crate) fn write_rectangular_matrix(
    path: &Path,
    labels_a: &[String],
    labels_b: &[String],
    pairs: &[TreePairDistance],
    metric: TreeDistanceMetric,
) -> Result<()> {
    let na = labels_a.len();
    let nb = labels_b.len();
    let mut lookup: Vec<Option<f64>> = vec![None; na * nb];
    for pair in pairs {
        lookup[pair.index_a * nb + pair.index_b] = pair.value(metric);
    }

    let mut writer =
        Writer::from_path(path).with_context(|| format!("Failed creating {}", path.display()))?;
    let mut header = vec![""];
    header.extend(labels_b.iter().map(String::as_str));
    writer.write_record(&header)?;

    for (i, label) in labels_a.iter().enumerate() {
        let mut row = Vec::with_capacity(nb + 1);
        row.push(label.clone());
        for j in 0..nb {
            row.push(fmt_metric_value(metric, lookup[i * nb + j]));
        }
        writer.write_record(&row)?;
    }
    writer.flush()?;
    Ok(())
}

/// Write per-tree target distances CSV for `--target` mode.
pub(crate) fn write_target_table(
    path: &Path,
    entries_a: &[TreeEntryMeta],
    pairs: &[TreePairDistance],
    metrics: &[TreeDistanceMetric],
) -> Result<()> {
    let mut writer =
        Writer::from_path(path).with_context(|| format!("Failed creating {}", path.display()))?;
    let mut header: Vec<String> = vec![
        "tree".to_string(),
        "source_file".to_string(),
        "tree_index".to_string(),
        "shared_taxa".to_string(),
        "splits_tree".to_string(),
        "splits_target".to_string(),
        "shared_splits".to_string(),
    ];
    for &m in metrics {
        header.push(m.canonical_str().to_string());
    }
    writer.write_record(&header)?;

    for pair in pairs {
        let entry = &entries_a[pair.index_a];
        let mut row: Vec<String> = vec![
            entry.label.clone(),
            entry.source_file.clone().unwrap_or_default(),
            entry.tree_index.to_string(),
            pair.shared_taxa.to_string(),
            pair.splits_a.to_string(),
            pair.splits_b.to_string(),
            pair.shared_splits.to_string(),
        ];
        for &m in metrics {
            row.push(fmt_metric_value(m, pair.value(m)));
        }
        writer.write_record(&row)?;
    }
    writer.flush()?;
    Ok(())
}

/// Write long-format pairwise distances CSV.
pub(crate) fn write_pairwise_long(
    path: &Path,
    labels_a: &[String],
    labels_b: &[String],
    pairs: &[TreePairDistance],
    metrics: &[TreeDistanceMetric],
) -> Result<()> {
    let mut writer =
        Writer::from_path(path).with_context(|| format!("Failed creating {}", path.display()))?;
    let mut header: Vec<String> = vec![
        "tree_1".to_string(),
        "tree_2".to_string(),
        "shared_taxa".to_string(),
    ];
    for &m in metrics {
        header.push(m.canonical_str().to_string());
    }
    writer.write_record(&header)?;

    for pair in pairs {
        let mut row: Vec<String> = vec![
            labels_a[pair.index_a].clone(),
            labels_b[pair.index_b].clone(),
            pair.shared_taxa.to_string(),
        ];
        for &m in metrics {
            row.push(fmt_metric_value(m, pair.value(m)));
        }
        writer.write_record(&row)?;
    }
    writer.flush()?;
    Ok(())
}

/// Write metric summary statistics CSV.
pub(crate) fn write_summary_csv(path: &Path, stats: &TreeDistanceStats) -> Result<()> {
    let mut writer =
        Writer::from_path(path).with_context(|| format!("Failed creating {}", path.display()))?;
    writer.write_record([
        "metric",
        "mode",
        "trees_a",
        "trees_b",
        "pairs",
        "undefined_pairs",
        "min",
        "max",
        "mean",
        "median",
        "sd",
        "mean_shared_taxa",
    ])?;

    let mean_shared = fmt_opt_f64(stats.mean_shared_taxa);
    for m in &stats.metrics {
        writer.write_record([
            m.metric.clone(),
            stats.mode.clone(),
            stats.trees_a.to_string(),
            stats.trees_b.to_string(),
            m.pairs.to_string(),
            m.undefined_pairs.to_string(),
            fmt_opt_f64(m.min),
            fmt_opt_f64(m.max),
            fmt_opt_f64(m.mean),
            fmt_opt_f64(m.median),
            fmt_opt_f64(m.sd),
            mean_shared.clone(),
        ])?;
    }
    writer.flush()?;
    Ok(())
}
