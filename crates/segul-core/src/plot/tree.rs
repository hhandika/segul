//! Phylogenetic tree distance plots.
//!
//! Builds charts from the outputs of `segul tree distance`:
//! - Square or rectangular distance matrices (`<prefix>_<metric>.csv`)
//! - Target-tree comparison tables (`<prefix>_target.csv`)
use std::path::{Path, PathBuf};

use anyhow::{Result, bail};

use super::batch::PlotWriter;
use super::preset::{bar_spec, histogram_spec, plot_presets};
use super::spec::{ChartKind, HeatmapData, PlotSpec, PlotStyle, Series};
use crate::core::tree::distance::{TreeDistanceFiles, TreeDistanceMetric};
use crate::parser::summary_csv::SummaryCsv;

const MAX_HEATMAP_TREES: usize = 200;
const MAX_TARGET_BAR_TREES: usize = 100;

plot_presets! {
    /// Charts available for phylogenetic tree distances.
    TreeDistancePlot {
        Matrix => ("matrix", "Heatmap of a tree distance matrix (<prefix>_<metric>.csv)"),
        DistanceHistogram => ("dist-hist", "Histogram of tree distances (<prefix>_<metric>.csv or target.csv)"),
        TargetDistance => ("target-dist", "Tree distances to target tree (<prefix>_target.csv)"),
    }
}

/// Write every chart that applies to `files`. Returns the written paths.
pub fn plot_tree_distance(files: &TreeDistanceFiles, writer: &PlotWriter) -> Vec<PathBuf> {
    let style = writer.style();
    let mut written = Vec::new();

    for &(metric, ref matrix_path) in &files.matrices {
        let plotter = TreeDistancePlotter::new(matrix_path, style).with_metric(metric);
        let hist_name = format!("dist-hist_{}", metric.canonical_str());
        written.extend(writer.write(
            &hist_name,
            plotter.build(&TreeDistancePlot::DistanceHistogram),
        ));

        if let Ok(csv) = SummaryCsv::from_path(matrix_path) {
            let n_rows = csv.len();
            let n_cols = csv.headers().len().saturating_sub(1);
            let square = csv.column_at(0) == csv.headers()[1..];
            let too_small = square && (n_rows < 2 || n_cols < 2);
            if too_small {
                continue;
            }
            if n_rows > MAX_HEATMAP_TREES || n_cols > MAX_HEATMAP_TREES {
                log::info!(
                    "Skipped {} heatmap ({} x {} exceeds {} tree limit)",
                    metric.label(),
                    n_rows,
                    n_cols,
                    MAX_HEATMAP_TREES
                );
                continue;
            }
            let mat_name = format!("matrix_{}", metric.canonical_str());
            written.extend(writer.write(&mat_name, plotter.build(&TreeDistancePlot::Matrix)));
        }
    }

    if let Some(ref target_path) = files.target_table
        && let Ok(csv) = SummaryCsv::from_path(target_path)
    {
        for &metric in &TreeDistanceMetric::ALL {
            let col = metric.canonical_str();
            if !csv.has_column(col) {
                continue;
            }
            let plotter = TreeDistancePlotter::new(target_path, style).with_metric(metric);
            written.extend(writer.write(
                &format!("dist-hist_{}", col),
                plotter.build(&TreeDistancePlot::DistanceHistogram),
            ));
            written.extend(writer.write(
                &format!("target-dist_{}", col),
                plotter.build(&TreeDistancePlot::TargetDistance),
            ));
        }
    }

    written
}

/// Builds phylogenetic tree distance charts from matrix or target CSV outputs.
pub struct TreeDistancePlotter<'a> {
    input: &'a Path,
    style: &'a PlotStyle,
    metric: Option<TreeDistanceMetric>,
}

impl<'a> TreeDistancePlotter<'a> {
    pub fn new(input: &'a Path, style: &'a PlotStyle) -> Self {
        Self {
            input,
            style,
            metric: None,
        }
    }

    /// Select the metric label/column to read when building a chart.
    pub fn with_metric(mut self, metric: TreeDistanceMetric) -> Self {
        self.metric = Some(metric);
        self
    }

    pub fn build(&self, preset: &TreeDistancePlot) -> Result<PlotSpec> {
        let csv = SummaryCsv::from_path(self.input)?;
        if csv.is_empty() {
            bail!("No rows in {}", self.input.display());
        }
        match preset {
            TreeDistancePlot::Matrix => self.matrix(&csv),
            TreeDistancePlot::DistanceHistogram => self.histogram(&csv),
            TreeDistancePlot::TargetDistance => self.target_distance(&csv),
        }
    }

    fn matrix(&self, csv: &SummaryCsv) -> Result<PlotSpec> {
        let cols: Vec<String> = csv.headers().iter().skip(1).cloned().collect();
        if cols.is_empty() {
            bail!("{} is not a distance matrix", self.input.display());
        }
        let rows = csv.column_at(0);
        let values: Vec<Vec<f64>> = (1..=cols.len())
            .map(|i| {
                csv.column_at(i)
                    .iter()
                    .map(|c| c.parse::<f64>().unwrap_or(f64::NAN))
                    .collect()
            })
            .collect();
        let cells: Vec<f64> = (0..rows.len())
            .flat_map(|r| values.iter().map(move |col| col[r]))
            .collect();
        let title = format!("Tree distance ({})", self.metric_label());
        let mut spec = PlotSpec::new(&title, ChartKind::Heatmap, "", "");
        spec.heatmap = Some(HeatmapData::new(rows, cols, cells)?);
        spec.style = self.style.clone();
        Ok(spec)
    }

    fn histogram(&self, csv: &SummaryCsv) -> Result<PlotSpec> {
        let values = if is_target_table(csv)
            && let Some(col_name) = self.find_metric_column(csv)
        {
            csv.column_f64(col_name)?
                .into_iter()
                .filter(|v| v.is_finite())
                .collect::<Vec<_>>()
        } else {
            self.extract_matrix_values(csv)?
        };
        if values.is_empty() {
            bail!("No finite distance values in {}", self.input.display());
        }
        let label = self.metric_label();
        let title = format!("Tree distance distribution ({})", label);
        Ok(histogram_spec(&title, &label, &values, self.style))
    }

    fn target_distance(&self, csv: &SummaryCsv) -> Result<PlotSpec> {
        let col_name = self
            .find_metric_column(csv)
            .ok_or_else(|| anyhow::anyhow!("No metric column found in {}", self.input.display()))?;
        let values = csv.column_f64(col_name)?;
        let trees = csv.column_str("tree")?;
        let label = self
            .metric
            .map(|m| m.label().to_string())
            .unwrap_or_else(|| col_name.to_ascii_uppercase());
        let title = format!("Distance to target tree ({})", label);

        if trees.len() <= MAX_TARGET_BAR_TREES {
            Ok(bar_spec(
                &title,
                ("Tree", &label),
                trees,
                vec![Series::categorical(&label, values)],
                self.style,
            ))
        } else {
            let x: Vec<f64> = (1..=trees.len()).map(|i| i as f64).collect();
            let mut spec = PlotSpec::new(&title, ChartKind::Line, "Tree index", &label);
            spec.series.push(Series::xy(&label, x, values));
            spec.style = self.style.clone();
            Ok(spec)
        }
    }

    fn extract_matrix_values(&self, csv: &SummaryCsv) -> Result<Vec<f64>> {
        let cols: Vec<String> = csv.headers().iter().skip(1).cloned().collect();
        if cols.is_empty() {
            bail!("{} is not a distance matrix", self.input.display());
        }
        let rows = csv.column_at(0);
        let square = rows == cols;
        let mut out = Vec::new();
        for c_idx in 0..cols.len() {
            let raw = csv.column_at(c_idx + 1);
            for (r, cell) in raw.iter().enumerate().take(rows.len()) {
                if square && c_idx <= r {
                    continue;
                }
                if let Ok(val) = cell.parse::<f64>()
                    && val.is_finite()
                {
                    out.push(val);
                }
            }
        }
        // If matrix was upper/lower only on one side (e.g. lower triangle), fall back to off-diagonal
        if out.is_empty() && square {
            for c_idx in 0..cols.len() {
                let raw = csv.column_at(c_idx + 1);
                for (r, cell) in raw.iter().enumerate().take(rows.len()) {
                    if r == c_idx {
                        continue;
                    }
                    if let Ok(val) = cell.parse::<f64>()
                        && val.is_finite()
                    {
                        out.push(val);
                    }
                }
            }
        }
        Ok(out)
    }

    fn find_metric_column<'b>(&self, csv: &'b SummaryCsv) -> Option<&'b str> {
        if let Some(metric) = self.metric {
            let target = metric.canonical_str();
            return csv
                .headers()
                .iter()
                .find(|h| h.as_str() == target)
                .map(String::as_str);
        }
        for m in TreeDistanceMetric::ALL {
            if let Some(h) = csv
                .headers()
                .iter()
                .find(|h| h.as_str() == m.canonical_str())
            {
                return Some(h.as_str());
            }
        }
        None
    }

    fn metric_label(&self) -> String {
        if let Some(m) = self.metric {
            return m.label().to_string();
        }
        self.input
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("distance")
            .to_string()
    }
}

fn is_target_table(csv: &SummaryCsv) -> bool {
    csv.has_column("tree") && csv.has_column("splits_target")
}

#[cfg(test)]
mod test {
    use std::fs;

    use super::*;
    use crate::plot::fonts::PlotFonts;
    use crate::plot::spec::PlotFormat;

    #[test]
    fn test_plot_tree_distance_matrix_and_target() {
        let dir = tempfile::TempDir::with_prefix("plot_tree_dist").unwrap();
        let rf_csv = dir.path().join("tree_distance_rf.csv");
        fs::write(&rf_csv, ",t1,t2,t3\nt1,0,2,4\nt2,2,0,2\nt3,4,2,0\n").unwrap();
        let target_csv = dir.path().join("tree_distance_target.csv");
        fs::write(
            &target_csv,
            "tree,source_file,tree_index,shared_taxa,splits_tree,splits_target,shared_splits,rf,nrf\n\
             t1,a.nwk,1,5,2,2,2,0,0.000000\n\
             t2,a.nwk,2,5,2,2,1,2,0.500000\n",
        )
        .unwrap();

        let plots_dir = dir.path().join("plots");
        let style = PlotStyle::default();
        let fonts = PlotFonts::new();
        let writer = PlotWriter::new(&plots_dir, None, &PlotFormat::Typst, &style, &fonts);

        let mat_files = TreeDistanceFiles {
            summary: dir.path().join("tree_distance_summary.csv"),
            matrices: vec![(TreeDistanceMetric::Rf, rf_csv)],
            target_table: None,
            pairwise_long: None,
            report: None,
        };
        let written_mat = plot_tree_distance(&mat_files, &writer);
        assert_eq!(written_mat.len(), 2);
        assert!(plots_dir.join("dist-hist_rf.typ").is_file());
        assert!(plots_dir.join("matrix_rf.typ").is_file());

        let tgt_files = TreeDistanceFiles {
            summary: dir.path().join("tree_distance_summary.csv"),
            matrices: Vec::new(),
            target_table: Some(target_csv),
            pairwise_long: None,
            report: None,
        };
        let written_tgt = plot_tree_distance(&tgt_files, &writer);
        assert_eq!(written_tgt.len(), 4);
        assert!(plots_dir.join("target-dist_rf.typ").is_file());
        assert!(plots_dir.join("target-dist_nrf.typ").is_file());
    }

    #[test]
    fn test_histogram_matrix_with_metric_named_tree_and_lower_triangle() {
        let dir = tempfile::TempDir::with_prefix("plot_tree_hist").unwrap();
        let style = PlotStyle::default();

        // Matrix where one tree is literally named "rf"
        let named_rf = dir.path().join("named_rf.csv");
        fs::write(&named_rf, ",rf,t2,t3\nrf,0,2,4\nt2,2,0,6\nt3,4,6,0\n").unwrap();
        let csv_named = SummaryCsv::from_path(&named_rf).unwrap();
        let plotter_named = TreeDistancePlotter::new(&named_rf, &style);
        assert_eq!(
            plotter_named.extract_matrix_values(&csv_named).unwrap(),
            vec![2.0, 4.0, 6.0]
        );
        let hist_spec = plotter_named
            .with_metric(TreeDistanceMetric::Rf)
            .build(&TreeDistancePlot::DistanceHistogram)
            .unwrap();
        assert!(!hist_spec.series.is_empty());

        // Lower-triangle square matrix (upper triangle blank)
        let lower = dir.path().join("lower_rf.csv");
        fs::write(&lower, ",t1,t2,t3\nt1,NA,,\nt2,2,NA,\nt3,4,6,NA\n").unwrap();
        let csv_lower = SummaryCsv::from_path(&lower).unwrap();
        assert_eq!(
            TreeDistancePlotter::new(&lower, &style)
                .extract_matrix_values(&csv_lower)
                .unwrap(),
            vec![2.0, 4.0, 6.0]
        );
    }
}
