//! CSV writers for phylogenetic tree distance matrices, target tables, and summaries.

use std::io::{self, Write};
use std::path::Path;

use anyhow::Result;
use rayon::prelude::*;

use crate::report::stats::TreeDistanceStats;
use crate::stats::distance::MatrixTriangle;
use crate::writer::create_csv_writer;

use super::{TreeDistanceMetric, TreeEntryMeta, TreeMatrixDiagonal, TreePairDistance};

/// Matrix rows formatted in parallel before they are written.
const ROW_BATCH: usize = 64;

/// Format a distance value for CSV output.
fn write_metric_value(
    out: &mut impl Write,
    metric: TreeDistanceMetric,
    value: Option<f64>,
) -> io::Result<()> {
    let Some(v) = value else {
        return write!(out, "NA");
    };
    let clean = if v.abs() < 1e-12 { 0.0 } else { v };
    if metric == TreeDistanceMetric::Rf && (clean - clean.round()).abs() < 1e-9 {
        // RF distances are counts, and integers are faster to format.
        write!(out, "{}", clean.round() as i64)
    } else {
        write!(out, "{clean:.6}")
    }
}

fn fmt_metric_value(metric: TreeDistanceMetric, value: Option<f64>) -> String {
    let mut out = Vec::new();
    write_metric_value(&mut out, metric, value).expect("Failed formatting a distance");
    String::from_utf8(out).expect("Failed formatting a distance")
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

/// Row-major square matrix of the values of `metric`.
pub(crate) fn square_values(
    n: usize,
    pairs: &[TreePairDistance],
    metric: TreeDistanceMetric,
) -> Vec<Option<f64>> {
    let mut values = vec![None; n * n];
    for pair in pairs {
        let value = pair.value(metric);
        values[pair.index_a * n + pair.index_b] = value;
        values[pair.index_b * n + pair.index_a] = value;
    }
    values
}

/// Write a square symmetric matrix CSV for all-vs-all mode.
/// `value` returns the distance between two different trees.
pub(crate) fn write_square_matrix(
    path: &Path,
    labels: &[String],
    value: impl Fn(usize, usize) -> Option<f64> + Sync,
    metric: TreeDistanceMetric,
    triangle: MatrixTriangle,
    diagonal: TreeMatrixDiagonal,
) -> Result<()> {
    let n = labels.len();
    let mut writer = create_csv_writer(path)?;
    let mut header = vec![""];
    header.extend(labels.iter().map(String::as_str));
    writer.write_record(&header)?;
    let mut file = writer.into_inner()?;

    let diag_str = fmt_diagonal(metric, diagonal);
    let format_row = |i: usize| -> Result<Vec<u8>> {
        let mut row = quote_label(&labels[i])?;
        for j in 0..n {
            row.push(b',');
            if i == j {
                row.extend_from_slice(diag_str.as_bytes());
            } else if triangle.includes(i, j) {
                write_metric_value(&mut row, metric, value(i, j))?;
            }
        }
        row.push(b'\n');
        Ok(row)
    };
    for start in (0..n).step_by(ROW_BATCH) {
        let rows = (start..(start + ROW_BATCH).min(n))
            .into_par_iter()
            .map(format_row)
            .collect::<Result<Vec<_>>>()?;
        for row in rows {
            file.write_all(&row)?;
        }
    }
    Ok(())
}

/// Quote a row label as the CSV writer does.
fn quote_label(label: &str) -> Result<Vec<u8>> {
    let mut writer = csv::WriterBuilder::new()
        .terminator(csv::Terminator::Any(b'\n'))
        .from_writer(Vec::new());
    // The empty second field keeps an empty label unquoted, as in a full row.
    writer.write_record([label, ""])?;
    let mut row = writer.into_inner()?;
    row.truncate(row.len() - 2);
    Ok(row)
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

    let mut writer = create_csv_writer(path)?;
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
    let mut writer = create_csv_writer(path)?;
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
    let mut writer = create_csv_writer(path)?;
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
    let mut writer = create_csv_writer(path)?;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_quote_label_matches_full_rows() {
        for label in ["tree_1", "a,b", "say \"hi\"", "two\nlines", ""] {
            let mut writer = csv::Writer::from_writer(Vec::new());
            writer.write_record([label, "1"]).unwrap();
            let mut row = quote_label(label).unwrap();
            row.extend_from_slice(b",1\n");
            assert_eq!(row, writer.into_inner().unwrap(), "{label}");
        }
    }

    #[test]
    fn test_metric_value_format() {
        let rf = TreeDistanceMetric::Rf;
        let nrf = TreeDistanceMetric::NormalizedRf;
        assert_eq!(fmt_metric_value(rf, Some(12.0)), "12");
        assert_eq!(fmt_metric_value(rf, Some(-1e-15)), "0");
        assert_eq!(fmt_metric_value(rf, Some(1.5)), "1.500000");
        assert_eq!(fmt_metric_value(nrf, Some(0.25)), "0.250000");
        assert_eq!(fmt_metric_value(nrf, None), "NA");
    }
}
