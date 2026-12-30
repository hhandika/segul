//! Raw read summary plots.
//!
//! Sample charts read `read-summary.csv`. Per-position charts read
//! `read-pos-summary.zip` (or one CSV extracted from it). Distribution charts
//! read `read-report.json`. The last two are written in Complete mode.
use std::path::{Path, PathBuf};

use anyhow::{Result, bail};

use super::PlotPreset;
use super::batch::PlotWriter;
use super::preset::{bar_spec, plot_presets, scatter_spec};
use super::spec::{BoxStats, ChartKind, PlotSpec, PlotStyle, Series};
use crate::core::read::summarize::ReadSummaryFiles;
use crate::helper::types::SummaryMode;
use crate::parser::summary_csv::SummaryCsv;
use crate::stats::fastq::report::{ReadReport, SampleReadReport};

const BASES: [&str; 5] = ["G", "C", "A", "T", "N"];
const POSITION_BASES: [&str; 4] = ["G", "C", "A", "T"];
// Above this many samples, an all-sample quality chart is too crowded to read.
const MAX_OVERVIEW_SAMPLES: usize = 8;
// Box plots with more positions than this show every n-th position.
const MAX_POSITION_BOXES: usize = 75;

plot_presets! {
    /// Charts available for raw read summaries.
    ReadPlot {
        ReadCount => ("read-count", "Number of reads per sample (read-summary.csv)"),
        MeanLength => ("mean-length", "Mean read length per sample (read-summary.csv)"),
        MeanQuality => ("mean-qscore", "Mean quality score per sample (read-summary.csv)"),
        GcContent => ("gc-content", "GC content per sample (read-summary.csv)"),
        BaseComposition => ("base-composition", "Base composition per sample (read-summary.csv)"),
        GcVsReads => ("gc-vs-reads", "GC content vs number of reads (read-summary.csv)"),
        PositionQuality => ("pos-qscore", "Quality score by read position (read-pos-summary.zip)"),
        PositionComposition => ("pos-composition", "Base composition by read position for one sample (read-pos-summary.zip)"),
        Q30Percent => ("q30-pct", "Bases with quality 30 or higher per sample (read-summary.csv)"),
        PositionQualityBox => ("pos-qscore-box", "Quality score distribution by read position for one sample (read-report.json)"),
        RelativePositionQuality => ("rel-pos-qscore", "Effective quality score across relative read position (read-report.json)"),
        LengthDistribution => ("length-dist", "Read length distribution (read-report.json)"),
        LengthQuality => ("length-qscore", "Effective quality score by read length bin for one sample (read-report.json)"),
        ReadQualityDistribution => ("read-qscore-dist", "Mean quality score per read distribution (read-report.json)"),
        ExpectedErrors => ("expected-errors", "Expected sequencing errors per read for one sample (read-report.json)"),
        Complexity => ("complexity-dist", "Sequence complexity distribution (read-report.json)"),
        GcDistribution => ("gc-dist", "GC content per read with the theoretical distribution for one sample (read-report.json)"),
        PositionNContent => ("pos-n-content", "N content by read position (read-report.json)"),
        AdapterContent => ("adapter-content", "Cumulative adapter content by read position for one sample (read-report.json)"),
        Duplication => ("duplication", "Sequence duplication levels for one sample (read-report.json)"),
        PairedQuality => ("pair-q30", "R1 vs R2 Q30 bases per read pair (read-report.json)"),
    }
}

/// Summary file read by a raw read chart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadSource {
    /// Per-sample summary (`read-summary.csv`).
    Sample,
    /// Per-position archive (`read-pos-summary.zip`).
    Position,
    /// Complete statistics (`read-report.json`).
    Report,
}

impl ReadPlot {
    /// Whether the chart shows one sample at a time.
    pub fn is_per_sample(&self) -> bool {
        matches!(
            self,
            Self::PositionComposition
                | Self::PositionQualityBox
                | Self::LengthQuality
                | Self::ExpectedErrors
                | Self::GcDistribution
                | Self::AdapterContent
                | Self::Duplication
        )
    }

    pub fn source(&self) -> ReadSource {
        match self {
            Self::PositionQuality | Self::PositionComposition => ReadSource::Position,
            Self::PositionQualityBox
            | Self::RelativePositionQuality
            | Self::LengthDistribution
            | Self::LengthQuality
            | Self::ReadQualityDistribution
            | Self::ExpectedErrors
            | Self::Complexity
            | Self::GcDistribution
            | Self::PositionNContent
            | Self::AdapterContent
            | Self::Duplication
            | Self::PairedQuality => ReadSource::Report,
            _ => ReadSource::Sample,
        }
    }
}

/// Write every chart that applies to a read summary. Returns the written files.
///
/// Minimal summaries only have read counts. Complete summaries also get
/// quality and base composition by position for each sample, named
/// `pos-qscore_<sample>` and `pos-composition_<sample>`, plus an
/// all-sample `pos-qscore` chart when there are few samples. When the run
/// wrote `read-report.json`, distribution charts are added the same way.
pub fn plot_read_summary(files: &ReadSummaryFiles, writer: &PlotWriter) -> Vec<PathBuf> {
    let presets: Vec<ReadPlot> = match files.mode {
        SummaryMode::Minimal => vec![ReadPlot::ReadCount],
        _ => ReadPlot::all()
            .iter()
            .filter(|p| p.source() == ReadSource::Sample)
            .copied()
            .collect(),
    };
    let plotter = ReadPlotter::new(&files.summary, None, writer.style());
    let mut written: Vec<PathBuf> = presets
        .iter()
        .filter_map(|preset| writer.write(preset.name(), plotter.build(preset)))
        .collect();
    if let Some(positions) = &files.positions {
        written.extend(plot_positions(positions, writer));
    }
    if let Some(report) = &files.report {
        written.extend(plot_report(report, writer));
    }
    written
}

fn plot_report(path: &Path, writer: &PlotWriter) -> Vec<PathBuf> {
    let samples: Vec<String> = match ReadReport::from_path(path) {
        Ok(report) => report
            .samples
            .into_iter()
            .filter(|s| s.metrics.read_count > 0)
            .map(|s| s.sample)
            .collect(),
        Err(error) => {
            log::warn!("Skipped read distribution charts: {:#}", error);
            return Vec::new();
        }
    };
    let presets: Vec<ReadPlot> = ReadPlot::all()
        .iter()
        .filter(|p| p.source() == ReadSource::Report)
        .copied()
        .collect();
    let mut written = Vec::new();
    if !samples.is_empty() && samples.len() <= MAX_OVERVIEW_SAMPLES {
        let plotter = ReadPlotter::new(path, None, writer.style());
        for preset in presets.iter().filter(|p| !p.is_per_sample()) {
            written.extend(writer.write(preset.name(), plotter.build(preset)));
        }
    }
    for sample in &samples {
        let plotter = ReadPlotter::new(path, Some(sample), writer.style());
        for preset in presets.iter().filter(|p| p.is_per_sample()) {
            let name = format!("{}_{}", preset.name(), sample);
            written.extend(writer.write(&name, plotter.build(preset)));
        }
    }
    written
}

fn plot_positions(archive: &Path, writer: &PlotWriter) -> Vec<PathBuf> {
    let samples: Vec<String> = match SummaryCsv::from_zip(archive) {
        Ok(tables) => tables
            .into_iter()
            .filter(|(_, table)| !table.is_empty())
            .map(|(name, _)| name)
            .collect(),
        Err(error) => {
            log::warn!("Skipped per-position charts: {:#}", error);
            return Vec::new();
        }
    };
    let mut written = Vec::new();
    if samples.len() > 1 && samples.len() <= MAX_OVERVIEW_SAMPLES {
        let plotter = ReadPlotter::new(archive, None, writer.style());
        let preset = ReadPlot::PositionQuality;
        written.extend(writer.write(preset.name(), plotter.build(&preset)));
    }
    for sample in &samples {
        let plotter = ReadPlotter::new(archive, Some(sample), writer.style());
        for preset in [ReadPlot::PositionQuality, ReadPlot::PositionComposition] {
            let name = format!("{}_{}", preset.name(), sample);
            written.extend(writer.write(&name, plotter.build(&preset)));
        }
    }
    written
}

/// Builds raw read summary charts.
pub struct ReadPlotter<'a> {
    input: &'a Path,
    /// Sample to plot from a per-position archive. All samples when `None`.
    sample: Option<&'a str>,
    style: &'a PlotStyle,
}

impl<'a> ReadPlotter<'a> {
    pub fn new(input: &'a Path, sample: Option<&'a str>, style: &'a PlotStyle) -> Self {
        Self {
            input,
            sample,
            style,
        }
    }

    pub fn build(&self, preset: &ReadPlot) -> Result<PlotSpec> {
        match preset {
            ReadPlot::PositionQuality => return self.position_quality(),
            ReadPlot::PositionComposition => return self.position_composition(),
            preset if preset.source() == ReadSource::Report => return self.report_chart(preset),
            _ => (),
        }
        let csv = SummaryCsv::from_path(self.input)?;
        if csv.is_empty() {
            bail!("No rows in {}", self.input.display());
        }
        let samples = csv.column_str("file_name")?;
        let spec = match preset {
            ReadPlot::ReadCount => {
                self.sample_bar(&csv, samples, "read_count", "Number of reads")?
            }
            ReadPlot::MeanLength => {
                self.sample_bar(&csv, samples, "mean_read_length", "Mean read length")?
            }
            ReadPlot::MeanQuality => {
                self.sample_bar(&csv, samples, "mean_QScore", "Mean quality score")?
            }
            ReadPlot::GcContent => self.sample_bar(&csv, samples, "GC_content", "GC content")?,
            ReadPlot::Q30Percent => {
                self.sample_bar(&csv, samples, "Q30_pct", "Bases with Q30 or higher (%)")?
            }
            ReadPlot::BaseComposition => self.base_composition(&csv, samples)?,
            ReadPlot::GcVsReads => scatter_spec(
                "GC content vs number of reads",
                ("Number of reads", "GC content"),
                csv.column_f64("read_count")?,
                csv.column_f64("GC_content")?,
                self.style,
            ),
            _ => unreachable!("Chart reads another summary file"),
        };
        Ok(spec)
    }

    fn sample_bar(
        &self,
        csv: &SummaryCsv,
        samples: Vec<String>,
        column: &str,
        label: &str,
    ) -> Result<PlotSpec> {
        Ok(bar_spec(
            &format!("{} per sample", label),
            ("Sample", label),
            samples,
            vec![Series::categorical(label, csv.column_f64(column)?)],
            self.style,
        ))
    }

    fn base_composition(&self, csv: &SummaryCsv, samples: Vec<String>) -> Result<PlotSpec> {
        let totals = csv.column_f64("base_count")?;
        let mut spec = bar_spec(
            "Base composition per sample",
            ("Sample", "Proportion of bases"),
            samples,
            Vec::new(),
            self.style,
        );
        spec.kind = ChartKind::StackedBar;
        for base in BASES {
            let proportions = csv
                .column_f64(base)?
                .iter()
                .zip(&totals)
                .map(|(count, total)| count / total)
                .collect();
            spec.series.push(Series::categorical(base, proportions));
        }
        Ok(spec)
    }

    fn position_quality(&self) -> Result<PlotSpec> {
        let tables = self.position_tables()?;
        let mut spec = PlotSpec::new(
            "Quality score by read position",
            ChartKind::Line,
            "Position in read (bp)",
            "Quality score",
        );
        let single = tables.len() == 1;
        for (name, table) in &tables {
            let mut series = Series::xy(
                name,
                table.column_f64("index")?,
                table.column_f64("mean_QScore")?,
            );
            // A min-max band is only readable for one sample.
            if single {
                series.lower = Some(table.column_f64("min_QScore")?);
                series.upper = Some(table.column_f64("max_QScore")?);
            }
            spec.series.push(series);
        }
        spec.style = self.style.clone();
        Ok(spec)
    }

    fn position_composition(&self) -> Result<PlotSpec> {
        let tables = self.position_tables()?;
        if tables.len() > 1 {
            let names: Vec<&str> = tables.iter().map(|(n, _)| n.as_str()).collect();
            bail!(
                "Base composition plots one sample at a time. Choose one of: {}",
                names.join(", ")
            );
        }
        let (name, table) = &tables[0];
        let mut spec = PlotSpec::new(
            &format!("Base composition by read position: {}", name),
            ChartKind::Line,
            "Position in read (bp)",
            "Proportion of bases",
        );
        let positions = table.column_f64("index")?;
        for base in POSITION_BASES {
            let column = format!("proportion_{}", base);
            spec.series.push(Series::xy(
                base,
                positions.clone(),
                table.column_f64(&column)?,
            ));
        }
        spec.style = self.style.clone();
        Ok(spec)
    }

    fn report_chart(&self, preset: &ReadPlot) -> Result<PlotSpec> {
        if *preset == ReadPlot::PairedQuality {
            let report = ReadReport::from_path(self.input)?;
            let mut spec = paired_quality(&report)?;
            spec.style = self.style.clone();
            return Ok(spec);
        }
        let samples = self.report_samples(preset.is_per_sample())?;
        let mut spec = match preset {
            ReadPlot::PositionQualityBox => position_quality_box(&samples[0]),
            ReadPlot::RelativePositionQuality => relative_position_quality(&samples)?,
            ReadPlot::LengthDistribution => overlay(
                "Read length distribution",
                ("Read length (bp)", "Number of reads"),
                &samples,
                |s| {
                    s.length_distribution
                        .iter()
                        .map(|l| (l.length as f64, l.reads as f64))
                        .collect()
                },
            ),
            ReadPlot::LengthQuality => length_quality(&samples[0])?,
            ReadPlot::ReadQualityDistribution => overlay(
                "Mean quality score per read",
                ("Mean quality score", "Number of reads"),
                &samples,
                |s| indexed(&s.read_quality_distribution),
            ),
            ReadPlot::ExpectedErrors => expected_errors(&samples[0])?,
            ReadPlot::Complexity => complexity(&samples)?,
            ReadPlot::GcDistribution => gc_distribution(&samples[0]),
            ReadPlot::PositionNContent => overlay(
                "N content by read position",
                ("Position in read (bp)", "N content (%)"),
                &samples,
                |s| {
                    s.positions
                        .iter()
                        .map(|p| {
                            let share = p.n_count as f64 / p.base_count().max(1) as f64;
                            (p.start as f64, 100.0 * share)
                        })
                        .collect()
                },
            ),
            ReadPlot::AdapterContent => adapter_content(&samples[0])?,
            ReadPlot::Duplication => duplication(&samples[0])?,
            _ => unreachable!("Chart reads another summary file"),
        };
        spec.style = self.style.clone();
        Ok(spec)
    }

    /// Samples with reads in `read-report.json`, filtered by sample.
    fn report_samples(&self, single: bool) -> Result<Vec<SampleReadReport>> {
        let report = ReadReport::from_path(self.input)?;
        let names: Vec<String> = report.samples.iter().map(|s| s.sample.clone()).collect();
        let samples: Vec<SampleReadReport> = match self.sample {
            Some(sample) => match report.samples.into_iter().find(|s| s.sample == sample) {
                Some(found) => vec![found],
                None => bail!(
                    "Sample '{}' not found. Available samples: {}",
                    sample,
                    names.join(", ")
                ),
            },
            None => report
                .samples
                .into_iter()
                .filter(|s| s.metrics.read_count > 0)
                .collect(),
        };
        if samples.is_empty() {
            bail!("No reads in {}", self.input.display());
        }
        if single && samples.len() > 1 {
            bail!(
                "This chart plots one sample at a time. Choose one of: {}",
                names.join(", ")
            );
        }
        Ok(samples)
    }

    /// Per-position tables with at least one row, filtered by sample.
    fn position_tables(&self) -> Result<Vec<(String, SummaryCsv)>> {
        let is_zip = self
            .input
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("zip"));
        let tables = if is_zip {
            SummaryCsv::from_zip(self.input)?
        } else {
            let name = self
                .input
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or_default()
                .to_string();
            vec![(name, SummaryCsv::from_path(self.input)?)]
        };
        let tables: Vec<(String, SummaryCsv)> =
            tables.into_iter().filter(|(_, t)| !t.is_empty()).collect();
        match self.sample {
            Some(sample) => {
                let names: Vec<String> = tables.iter().map(|(n, _)| n.clone()).collect();
                match tables.into_iter().find(|(n, _)| n == sample) {
                    Some(table) => Ok(vec![table]),
                    None => bail!(
                        "Sample '{}' not found. Available samples: {}",
                        sample,
                        names.join(", ")
                    ),
                }
            }
            None if tables.is_empty() => bail!("No reads in {}", self.input.display()),
            None => Ok(tables),
        }
    }
}

/// Line chart with one series per sample.
fn overlay(
    title: &str,
    labels: (&str, &str),
    samples: &[SampleReadReport],
    points: impl Fn(&SampleReadReport) -> Vec<(f64, f64)>,
) -> PlotSpec {
    let mut spec = PlotSpec::new(title, ChartKind::Line, labels.0, labels.1);
    spec.series = samples
        .iter()
        .map(|s| {
            let (x, y) = points(s).into_iter().unzip();
            Series::xy(&s.sample, x, y)
        })
        .collect();
    spec
}

fn indexed(counts: &[u64]) -> Vec<(f64, f64)> {
    counts
        .iter()
        .enumerate()
        .map(|(i, c)| (i as f64, *c as f64))
        .collect()
}

/// Box per position with 10th and 90th percentile whiskers, like FastQC.
fn position_quality_box(sample: &SampleReadReport) -> PlotSpec {
    let mut spec = PlotSpec::new(
        &format!("Quality score by read position: {}", sample.sample),
        ChartKind::BoxPlot,
        "Position in read (bp)",
        "Quality score",
    );
    let step = sample.positions.len().div_ceil(MAX_POSITION_BOXES).max(1);
    spec.boxes = sample
        .positions
        .iter()
        .step_by(step)
        .map(|p| BoxStats {
            label: p.start.to_string(),
            lower_whisker: p.p10_qscore as f64,
            q1: p.q1_qscore as f64,
            median: p.median_qscore as f64,
            q3: p.q3_qscore as f64,
            upper_whisker: p.p90_qscore as f64,
            outliers: Vec::new(),
        })
        .collect();
    spec
}

fn gc_distribution(sample: &SampleReadReport) -> PlotSpec {
    let mut spec = PlotSpec::new(
        &format!("GC content per read: {}", sample.sample),
        ChartKind::Line,
        "GC content (%)",
        "Number of reads",
    );
    let x: Vec<f64> = (0..sample.gc_distribution.len())
        .map(|i| i as f64)
        .collect();
    let y = sample.gc_distribution.clone();
    spec.series.push(Series::xy("Observed", x.clone(), y));
    spec.series
        .push(Series::xy("Theoretical", x, sample.gc_theoretical.clone()));
    spec
}

fn adapter_content(sample: &SampleReadReport) -> Result<PlotSpec> {
    if sample.adapters.is_empty() {
        bail!("No adapter content for {}", sample.sample);
    }
    let mut spec = PlotSpec::new(
        &format!("Adapter content: {}", sample.sample),
        ChartKind::Line,
        "Position in read (bp)",
        "Reads with adapter (%)",
    );
    let positions: Vec<f64> = sample.positions.iter().map(|p| p.start as f64).collect();
    spec.series = sample
        .adapters
        .iter()
        .filter(|a| a.cumulative_pct.iter().any(|pct| *pct > 0.0))
        .map(|a| Series::xy(&a.name, positions.clone(), a.cumulative_pct.clone()))
        .collect();
    if spec.series.is_empty() {
        let zeros = vec![0.0; positions.len()];
        spec.series
            .push(Series::xy("No adapters found", positions, zeros));
    }
    Ok(spec)
}

fn duplication(sample: &SampleReadReport) -> Result<PlotSpec> {
    let Some(duplication) = &sample.duplication else {
        bail!("No duplication estimate for {}", sample.sample);
    };
    let estimate = if duplication.exact { "" } else { ", estimated" };
    let spec = bar_spec(
        &format!(
            "Sequence duplication: {} ({:.1}% duplicate{})",
            sample.sample, duplication.duplicate_pct, estimate
        ),
        ("Copies of a sequence", "Share (%)"),
        duplication.levels.iter().map(|l| l.label.clone()).collect(),
        vec![
            Series::categorical(
                "Distinct sequences",
                duplication.levels.iter().map(|l| l.distinct_pct).collect(),
            ),
            Series::categorical(
                "Reads",
                duplication.levels.iter().map(|l| l.reads_pct).collect(),
            ),
        ],
        &PlotStyle::default(),
    );
    Ok(spec)
}

fn relative_position_quality(samples: &[SampleReadReport]) -> Result<PlotSpec> {
    let valid: Vec<&SampleReadReport> = samples
        .iter()
        .filter(|s| !s.relative_positions.is_empty())
        .collect();
    if valid.is_empty() {
        bail!("No relative-position statistics in report");
    }
    let mut spec = PlotSpec::new(
        "Effective quality across relative read position",
        ChartKind::Line,
        "Relative position (%)",
        "Effective quality score",
    );
    spec.series = valid
        .into_iter()
        .map(|s| {
            let (x, y) = s
                .relative_positions
                .iter()
                .map(|p| {
                    (
                        (p.start_pct + p.end_pct) as f64 / 2.0,
                        p.effective_mean_qscore,
                    )
                })
                .unzip();
            Series::xy(&s.sample, x, y)
        })
        .collect();
    Ok(spec)
}

fn length_quality(sample: &SampleReadReport) -> Result<PlotSpec> {
    if sample.length_quality.is_empty() {
        bail!("No length-quality statistics for {}", sample.sample);
    }
    Ok(bar_spec(
        &format!("Quality by read length: {}", sample.sample),
        ("Read length (bp)", "Quality score"),
        sample
            .length_quality
            .iter()
            .map(|b| b.label.clone())
            .collect(),
        vec![
            Series::categorical(
                "Effective Q",
                sample
                    .length_quality
                    .iter()
                    .map(|b| b.effective_mean_qscore)
                    .collect(),
            ),
            Series::categorical(
                "Mean Q",
                sample
                    .length_quality
                    .iter()
                    .map(|b| b.mean_qscore)
                    .collect(),
            ),
        ],
        &PlotStyle::default(),
    ))
}

fn expected_errors(sample: &SampleReadReport) -> Result<PlotSpec> {
    if sample.expected_error_distribution.is_empty() {
        bail!("No expected-error distribution for {}", sample.sample);
    }
    Ok(bar_spec(
        &format!("Expected errors per read: {}", sample.sample),
        ("Expected errors", "Reads (%)"),
        sample
            .expected_error_distribution
            .iter()
            .map(|b| b.label.clone())
            .collect(),
        vec![Series::categorical(
            "Reads (%)",
            sample
                .expected_error_distribution
                .iter()
                .map(|b| b.reads_pct)
                .collect(),
        )],
        &PlotStyle::default(),
    ))
}

fn complexity(samples: &[SampleReadReport]) -> Result<PlotSpec> {
    let valid: Vec<&SampleReadReport> = samples
        .iter()
        .filter(|s| !s.complexity_distribution.is_empty())
        .collect();
    if valid.is_empty() {
        bail!("No complexity distribution in report");
    }
    let mut spec = PlotSpec::new(
        "Sequence complexity distribution",
        ChartKind::Line,
        "Complexity (%)",
        "Number of reads",
    );
    spec.series = valid
        .into_iter()
        .map(|s| {
            let step = 100.0 / s.complexity_distribution.len() as f64;
            let (x, y) = s
                .complexity_distribution
                .iter()
                .enumerate()
                .map(|(i, &c)| ((i as f64 + 0.5) * step, c as f64))
                .unzip();
            Series::xy(&s.sample, x, y)
        })
        .collect();
    Ok(spec)
}

fn paired_quality(report: &ReadReport) -> Result<PlotSpec> {
    if report.pairs.is_empty() {
        bail!("No paired-end read pairs in report");
    }
    let q30_of = |name: &str| {
        report
            .samples
            .iter()
            .find(|s| s.sample == name)
            .map_or(0.0, |s| s.metrics.q30_pct)
    };
    let categories: Vec<String> = report.pairs.iter().map(|p| p.pair_name.clone()).collect();
    let r1: Vec<f64> = report.pairs.iter().map(|p| q30_of(&p.r1_sample)).collect();
    let r2: Vec<f64> = report.pairs.iter().map(|p| q30_of(&p.r2_sample)).collect();
    Ok(bar_spec(
        "R1 vs R2 Q30 bases per read pair",
        ("Pair", "Q30 bases (%)"),
        categories,
        vec![Series::categorical("R1", r1), Series::categorical("R2", r2)],
        &PlotStyle::default(),
    ))
}

#[cfg(test)]
mod test {
    use super::*;
    use crate::plot::fonts::PlotFonts;
    use crate::plot::spec::PlotFormat;

    const SUMMARY: &str = "../../tests/files/plot/default-read-summary.csv";
    const POSITIONS: &str = "../../tests/files/plot/read-pos-summary.zip";
    const REPORT: &str = "../../tests/files/plot/read-report.json";

    fn build(input: &str, sample: Option<&str>, preset: ReadPlot) -> Result<PlotSpec> {
        let style = PlotStyle::default();
        ReadPlotter::new(Path::new(input), sample, &style).build(&preset)
    }

    #[test]
    fn test_sample_presets_build() {
        for preset in ReadPlot::all()
            .iter()
            .filter(|p| p.source() == ReadSource::Sample)
        {
            build(SUMMARY, None, *preset).unwrap().validate().unwrap();
        }
    }

    #[test]
    fn test_base_composition() {
        let spec = build(SUMMARY, None, ReadPlot::BaseComposition).unwrap();
        assert_eq!(spec.series.len(), 5);
        // Empty files have no bases.
        assert!(spec.series[0].y[0].is_nan());
        // read_1.fastq: 21 G out of 72 bases.
        assert_eq!(spec.series[0].y[2], 21.0 / 72.0);
    }

    #[test]
    fn test_position_quality_all_samples() {
        let spec = build(POSITIONS, None, ReadPlot::PositionQuality).unwrap();
        // Empty samples are skipped.
        assert_eq!(spec.series.len(), 2);
        assert!(spec.series[0].lower.is_none());
        spec.validate().unwrap();
    }

    #[test]
    fn test_position_quality_one_sample() {
        let spec = build(POSITIONS, Some("read_1"), ReadPlot::PositionQuality).unwrap();
        assert_eq!(spec.series.len(), 1);
        assert!(spec.series[0].upper.is_some());
    }

    #[test]
    fn test_position_composition_needs_sample() {
        assert!(build(POSITIONS, None, ReadPlot::PositionComposition).is_err());
        let spec = build(POSITIONS, Some("read_2"), ReadPlot::PositionComposition).unwrap();
        assert_eq!(spec.series.len(), 4);
        assert!(build(POSITIONS, Some("missing"), ReadPlot::PositionComposition).is_err());
    }

    fn plot_files(mode: SummaryMode, positions: Option<&str>) -> Vec<String> {
        let dir = tempfile::TempDir::with_prefix("plot").unwrap();
        let style = PlotStyle::default();
        let fonts = PlotFonts::new();
        let writer = PlotWriter::new(dir.path(), None, &PlotFormat::Typst, &style, &fonts);
        let files = ReadSummaryFiles {
            summary: PathBuf::from(SUMMARY),
            mode,
            positions: positions.map(PathBuf::from),
            distributions: None,
            report: positions.map(|_| PathBuf::from(REPORT)),
        };
        plot_read_summary(&files, &writer)
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().to_string())
            .collect()
    }

    #[test]
    fn test_plot_read_summary_minimal() {
        assert_eq!(
            plot_files(SummaryMode::Minimal, None),
            vec!["read-count.typ"]
        );
    }

    #[test]
    fn test_plot_read_summary_complete() {
        let names = plot_files(SummaryMode::Complete, Some(POSITIONS));
        assert!(names.contains(&"base-composition.typ".to_string()));
        assert!(names.contains(&"pos-qscore.typ".to_string()));
        assert!(names.contains(&"pos-qscore_read_1.typ".to_string()));
        assert!(names.contains(&"pos-composition_read_2.typ".to_string()));
        // Empty samples get no per-position charts.
        assert!(!names.iter().any(|n| n.contains("read2_1")));
        assert!(names.contains(&"length-dist.typ".to_string()));
        assert!(names.contains(&"pos-qscore-box_read_1.typ".to_string()));
        assert!(names.contains(&"duplication_read_2.typ".to_string()));
    }

    #[test]
    fn test_report_presets_build() {
        let dir = tempfile::TempDir::with_prefix("read-plot").unwrap();
        let report_path = dir.path().join("read-report.json");
        let r1 = crate::stats::fastq::FastqAnalyzer::new(
            Path::new("../../tests/files/raw/read_1.fastq"),
            crate::helper::types::PhredOffset::Auto,
            true,
            1,
        )
        .analyze()
        .unwrap();
        let r2 = crate::stats::fastq::FastqAnalyzer::new(
            Path::new("../../tests/files/raw/read_2.fastq"),
            crate::helper::types::PhredOffset::Auto,
            true,
            1,
        )
        .analyze()
        .unwrap();
        let json = ReadReport::from_samples(vec![r1, r2], crate::stats::fastq::qc::QcProfile::Auto)
            .to_json()
            .unwrap();
        std::fs::write(&report_path, json).unwrap();
        for preset in ReadPlot::all()
            .iter()
            .filter(|p| p.source() == ReadSource::Report)
        {
            let sample = preset.is_per_sample().then_some("read_1");
            build(report_path.to_str().unwrap(), sample, *preset)
                .unwrap()
                .validate()
                .unwrap();
        }
    }

    #[test]
    fn test_adapter_chart_skips_missing() {
        let mut sample = ReadReport::from_path(Path::new(REPORT))
            .unwrap()
            .samples
            .into_iter()
            .find(|s| s.sample == "read_1")
            .unwrap();
        let positions = sample.positions.len();
        for adapter in &mut sample.adapters {
            adapter.cumulative_pct.clear();
        }
        let spec = adapter_content(&sample).unwrap();
        spec.validate().unwrap();
        assert_eq!(spec.series.len(), 1);
        assert_eq!(spec.series[0].name, "No adapters found");
        sample.adapters[1].cumulative_pct = vec![25.0; positions];
        let spec = adapter_content(&sample).unwrap();
        assert_eq!(spec.series.len(), 1);
        assert_eq!(spec.series[0].name, "Nextera");
    }

    #[test]
    fn test_report_per_sample_needs_sample() {
        assert!(build(REPORT, None, ReadPlot::PositionQualityBox).is_err());
        let spec = build(REPORT, Some("read_1"), ReadPlot::PositionQualityBox).unwrap();
        assert_eq!(spec.boxes.len(), 36);
        let spec = build(REPORT, Some("read_1"), ReadPlot::GcDistribution).unwrap();
        assert_eq!(spec.series.len(), 2);
    }
}
