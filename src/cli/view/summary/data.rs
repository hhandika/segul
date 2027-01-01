//! Summary reports as overview values, charts, and tables for the viewer.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use anyhow::{Context, Result, bail};

use crate::cli::format_runtime;
use crate::cli::view::thousands;
use crate::stats::align_report::{AlignReport, LocusLength, SiteTypeSummary};
use crate::stats::contig_report::ContigReport;
use crate::stats::distance_report::{DistanceReport, PairStats};
use segul_core::report::stats::{
    ReportStatistics, TaskCounts, TreeDistanceStats, TreeInferStats, TreeSummaryStats, TrimEntry,
    TrimSiteStats, TrimStats, TrimStatus, TrimTaxon, ValueHistogram,
};
use segul_core::report::{RunReport, TaskKind};

/// Most bars in the pairwise distance histogram.
const DISTANCE_BINS: usize = 20;

/// Share of removed sites above which trimming is heavy. Removing up to a
/// fifth of sites had little effect on trees in Tan et al. (2015).
const HEAVY_TRIMMING: f64 = 0.2;

/// A report ready to show: overview values and charts, one table per
/// kind of item, such as loci and taxa, and any square matrices.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct SummaryData {
    /// What the report summarizes, such as "Alignment summary".
    pub(super) kind: &'static str,
    /// Short counts shown beside the file name.
    pub(super) headline: String,
    pub(super) overview: Vec<(String, String)>,
    pub(super) charts: Vec<Chart>,
    pub(super) tables: Vec<SummaryTable>,
    /// Shown after the tables.
    pub(super) matrices: Vec<SummaryMatrix>,
}

/// Values for every pair of items, such as distances between samples.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct SummaryMatrix {
    /// Name of the matrix, such as "Matrix".
    pub(super) name: &'static str,
    /// Plural name of the items, such as "samples".
    pub(super) item: &'static str,
    pub(super) names: Vec<String>,
    /// `values[i][j]` is the value of items `i` and `j`.
    pub(super) values: Vec<Vec<Option<f64>>>,
    pub(super) format: Format,
}

/// Labeled values drawn as bars on the overview.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Chart {
    pub(super) title: String,
    pub(super) labels: Vec<String>,
    pub(super) values: Vec<f64>,
    pub(super) format: Format,
}

/// Items such as loci, with one value per item in each column.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct SummaryTable {
    /// Plural name of the items, such as "Loci".
    pub(super) name: &'static str,
    /// Heading of the name column, such as "Locus".
    pub(super) item: &'static str,
    pub(super) names: Vec<String>,
    pub(super) columns: Vec<Column>,
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct Column {
    pub(super) label: &'static str,
    /// One value per item. Missing values are statistics a run did not
    /// compute.
    pub(super) values: Vec<Option<f64>>,
    pub(super) format: Format,
}

/// How values are written.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Format {
    /// Whole numbers with thousands separators.
    Count,
    /// One decimal.
    Decimal,
    /// Four decimals, for genetic distances and entropy.
    Distance,
}

impl Format {
    pub(super) fn show(self, value: f64) -> String {
        match self {
            Format::Count => thousands(value.round() as i128),
            Format::Decimal => format!("{:.1}", value),
            Format::Distance => format!("{:.4}", value),
        }
    }
}

impl SummaryData {
    /// Read a unified `report.json` or legacy alignment, distance, or contig report.
    pub(super) fn from_path(path: &Path) -> Result<Self> {
        let text = fs::read_to_string(path)
            .with_context(|| format!("Failed reading {}", path.display()))?;
        if let Ok(run_report) = RunReport::from_json(&text) {
            let mut data = match (run_report.kind, run_report.typed_statistics()?) {
                (TaskKind::AlignSummary, Some(ReportStatistics::Align(report))) => {
                    Self::from_alignment(&report)
                }
                (TaskKind::AlignDistance, Some(ReportStatistics::Distance(report))) => {
                    Self::from_distance(&report)
                }
                (TaskKind::ContigSummary, Some(ReportStatistics::Contig(report))) => {
                    Self::from_contig(&report)
                }
                (TaskKind::TreeSummary, Some(ReportStatistics::TreeSummary(stats))) => {
                    Self::from_tree_summary(&stats)
                }
                (TaskKind::TreeInfer, Some(ReportStatistics::TreeInfer(stats))) => {
                    Self::from_tree_infer(&stats)
                }
                (TaskKind::TreeDistance, Some(ReportStatistics::TreeDistance(stats))) => {
                    Self::from_tree_distance(&stats)
                }
                (TaskKind::AlignTrim, Some(ReportStatistics::Trim(stats))) => {
                    Self::from_trim(&stats)
                }
                (kind, Some(ReportStatistics::Counts(counts))) => {
                    Self::from_counts(kind.label(), &counts)
                }
                (kind, _) => bail!(
                    "{} is a '{}' report without statistics to show.",
                    path.display(),
                    kind
                ),
            };
            data.append_provenance(&run_report);
            return Ok(data);
        }
        if let Ok(report) = AlignReport::from_json(&text) {
            return Ok(Self::from_alignment(&report));
        }
        if let Ok(report) = DistanceReport::from_json(&text) {
            return Ok(Self::from_distance(&report));
        }
        if let Ok(report) = ContigReport::from_json(&text) {
            return Ok(Self::from_contig(&report));
        }
        bail!(
            "{} is not a segul summary report. Use report.json (or legacy \
            alignment-report.json, read-report.json, distance-report.json, \
            or contig-report.json).",
            path.display()
        )
    }

    fn append_provenance(&mut self, run: &RunReport) {
        let info = &run.run;
        self.overview.extend([
            (
                String::from("Frontend"),
                format!("{} {}", info.frontend.name, info.frontend.version),
            ),
            (String::from("SEGUL core"), info.segul_core_version.clone()),
            (String::from("Timestamp"), info.timestamp_utc.clone()),
            (String::from("Runtime"), format_runtime(info.elapsed_ms)),
            (
                String::from("Platform"),
                format!(
                    "{} {}, {} threads",
                    info.platform.os, info.platform.arch, info.platform.threads
                ),
            ),
            (String::from("Checksums"), info.checksum_mode.to_string()),
        ]);
    }

    fn from_trim(stats: &TrimStats) -> Self {
        let count = |n: usize| thousands(n as i128);
        let entries = &stats.entries;
        let initial: usize = entries.iter().map(|e| e.initial_sites).sum();
        let removed: usize = entries.iter().map(|e| e.removed_sites).sum();
        let shares: Vec<f64> = entries.iter().map(removed_share).collect();
        let heavy = shares.iter().filter(|&&s| s > HEAVY_TRIMMING).count();
        let emptied = entries.iter().filter(|e| e.final_sites == 0).count();
        let untouched = entries.iter().filter(|e| e.removed_sites == 0).count();
        let mut overview = vec![
            (String::from("Alignments"), count(stats.files)),
            (String::from("Sites before"), count(initial)),
            (String::from("Sites after"), count(initial - removed)),
            (
                String::from("Sites removed"),
                format!("{} ({:.1}%)", count(removed), percent(removed, initial)),
            ),
            (String::from("Without changes"), count(untouched)),
            (String::from("Without sites left"), count(emptied)),
            (String::from("Over 20% removed"), count(heavy)),
        ];
        if let (Some(before), Some(after)) = (&stats.before, &stats.after) {
            let change = |before: String, after: String| format!("{before} → {after}");
            let pct = |share: f64| format!("{:.1}%", 100.0 * share);
            overview.extend([
                (
                    String::from("Informative sites"),
                    change(count(before.informative), count(after.informative)),
                ),
                (
                    String::from("Missing data"),
                    change(pct(before.prop_missing()), pct(after.prop_missing())),
                ),
                (
                    String::from("Mean entropy"),
                    change(
                        format!("{:.4}", before.mean_entropy),
                        format!("{:.4}", after.mean_entropy),
                    ),
                ),
            ]);
            if let (Some(before), Some(after)) = (before.gc(), after.gc()) {
                overview.push((String::from("GC content"), change(pct(before), pct(after))));
            }
        }
        Self {
            kind: "Alignment trimming",
            headline: format!(
                "{} alignments · {:.1}% of sites removed",
                count(stats.files),
                percent(removed, initial)
            ),
            overview,
            charts: trim_charts(entries, &shares),
            tables: trim_tables(stats, &shares),
            matrices: Vec::new(),
        }
    }

    fn from_tree_summary(stats: &TreeSummaryStats) -> Self {
        let count = |n: usize| thousands(n as i128);
        let pct = |p: f64| format!("{:.1}%", 100.0 * p);
        let optional = |value: Option<String>| value.unwrap_or_else(|| String::from("-"));
        let mut overview = vec![
            (String::from("Method"), stats.method.to_uppercase()),
            (String::from("Files"), count(stats.files)),
            (String::from("Trees read"), count(stats.trees_read)),
            (String::from("Burn-in"), count(stats.trees_burned_in)),
            (
                String::from("Trees summarized"),
                count(stats.trees_summarized),
            ),
            (
                String::from("Taxa"),
                taxa_label(stats.ntax, stats.union_ntax),
            ),
            (String::from("Rooted"), yes_no(stats.rooted)),
            (
                String::from("Unique topologies"),
                count(stats.unique_topologies),
            ),
            (
                String::from("95% credible set"),
                optional(stats.credible_set_95_topologies.map(count)),
            ),
            (
                String::from("Top topology"),
                optional(stats.map_topology_frequency.map(pct)),
            ),
            (
                String::from("Internal nodes"),
                count(stats.summary_internal_nodes),
            ),
            (
                String::from("Support"),
                format!(
                    "mean {}, median {}",
                    optional(stats.mean_support.map(pct)),
                    optional(stats.median_support.map(pct))
                ),
            ),
            (
                String::from("Tree length"),
                optional(stats.tree_length.map(|v| format!("{v:.4}"))),
            ),
            (
                String::from("Tree height"),
                optional(stats.tree_height.map(|v| format!("{v:.4}"))),
            ),
        ];
        if let Some(score) = stats.mcc_log_score {
            overview.push((String::from("MCC log score"), format!("{score:.4}")));
        }
        let mut charts = Vec::new();
        if let Some(histogram) = &stats.support_histogram {
            let (labels, values) = histogram_bars(histogram, |v| format!("{:.0}", 100.0 * v));
            charts.push(Chart {
                title: String::from("Clade support (%)"),
                labels,
                values,
                format: Format::Count,
            });
        }
        if !stats.top_topologies.is_empty() {
            charts.push(Chart {
                title: String::from("Top topologies (% of trees)"),
                labels: stats
                    .top_topologies
                    .iter()
                    .map(|t| format!("#{}", t.rank))
                    .collect(),
                values: stats
                    .top_topologies
                    .iter()
                    .map(|t| 100.0 * t.frequency)
                    .collect(),
                format: Format::Decimal,
            });
        }
        let files = &stats.per_file;
        let counts = |values: Vec<usize>| values.into_iter().map(|v| Some(v as f64)).collect();
        Self {
            kind: "Tree summary",
            headline: format!(
                "{} trees · {} taxa · {}",
                count(stats.trees_summarized),
                count(stats.ntax),
                stats.method.to_uppercase()
            ),
            overview,
            charts,
            tables: vec![SummaryTable {
                name: "Files",
                item: "File",
                names: files.iter().map(|f| file_name(&f.path)).collect(),
                columns: vec![
                    Column {
                        label: "Read",
                        values: counts(files.iter().map(|f| f.trees_read).collect()),
                        format: Format::Count,
                    },
                    Column {
                        label: "Burn-in",
                        values: counts(files.iter().map(|f| f.trees_burned_in).collect()),
                        format: Format::Count,
                    },
                    Column {
                        label: "Retained",
                        values: counts(files.iter().map(|f| f.trees_retained).collect()),
                        format: Format::Count,
                    },
                ],
            }],
            matrices: Vec::new(),
        }
    }

    fn from_tree_infer(stats: &TreeInferStats) -> Self {
        let count = |n: usize| thousands(n as i128);
        let entries = &stats.entries;
        let rooted = entries.iter().filter(|e| e.rooted).count();
        let mean = |values: Vec<f64>| {
            (!values.is_empty()).then(|| values.iter().sum::<f64>() / values.len() as f64)
        };
        let mean_of =
            |value: fn(&segul_core::report::stats::LocusTreeInferStats) -> Option<f64>| {
                mean(entries.iter().filter_map(value).collect())
                    .map_or_else(|| String::from("-"), |v| format!("{v:.3}"))
            };
        let overview = vec![
            (String::from("Method"), stats.method.to_uppercase()),
            (String::from("Alignments"), count(stats.files)),
            (String::from("Trees written"), count(stats.trees_written)),
            (String::from("Rooted trees"), count(rooted)),
            (String::from("Mean CI"), mean_of(|e| e.ci)),
            (String::from("Mean RI"), mean_of(|e| e.ri)),
            (String::from("Mean tree length"), mean_of(|e| e.tree_length)),
        ];
        let mut charts = Vec::new();
        let ci: Vec<f64> = entries.iter().filter_map(|e| e.ci).collect();
        if !ci.is_empty() {
            let histogram = ValueHistogram::fixed(&ci, 0.0, 0.1, 10);
            let (labels, values) = histogram_bars(&histogram, |v| format!("{v:.1}"));
            charts.push(Chart {
                title: String::from("Consistency index"),
                labels,
                values,
                format: Format::Count,
            });
        }
        let lengths: Vec<f64> = entries.iter().filter_map(|e| e.tree_length).collect();
        if let Some(histogram) = ValueHistogram::of(&lengths, DISTANCE_BINS) {
            let (labels, values) = histogram_bars(&histogram, short_number);
            charts.push(Chart {
                title: String::from("Tree length"),
                labels,
                values,
                format: Format::Count,
            });
        }
        let counts = |values: Vec<usize>| values.into_iter().map(|v| Some(v as f64)).collect();
        let decimals = |label: &'static str, values: Vec<Option<f64>>| Column {
            label,
            values,
            format: Format::Distance,
        };
        let columns = vec![
            Column {
                label: "Taxa",
                values: counts(entries.iter().map(|e| e.ntax).collect()),
                format: Format::Count,
            },
            Column {
                label: "Sites",
                values: counts(entries.iter().map(|e| e.nchar).collect()),
                format: Format::Count,
            },
            Column {
                label: "Parsimony",
                values: entries
                    .iter()
                    .map(|e| e.parsimony_score.map(|v| v as f64))
                    .collect(),
                format: Format::Count,
            },
            decimals("CI", entries.iter().map(|e| e.ci).collect()),
            decimals("RI", entries.iter().map(|e| e.ri).collect()),
            decimals("Length", entries.iter().map(|e| e.tree_length).collect()),
            Column {
                label: "Bootstrap",
                values: counts(entries.iter().map(|e| e.bootstrap_replicates).collect()),
                format: Format::Count,
            },
            Column {
                label: "Undefined",
                values: counts(entries.iter().map(|e| e.undefined_pairs).collect()),
                format: Format::Count,
            },
        ];
        Self {
            kind: "Tree inference",
            headline: format!(
                "{} trees · {}",
                count(stats.trees_written),
                stats.method.to_uppercase()
            ),
            overview,
            charts,
            tables: vec![SummaryTable {
                name: "Loci",
                item: "Locus",
                names: entries.iter().map(|e| e.locus.clone()).collect(),
                columns,
            }],
            matrices: Vec::new(),
        }
    }

    fn from_tree_distance(stats: &TreeDistanceStats) -> Self {
        let count = |n: usize| thousands(n as i128);
        let mut overview = vec![
            (String::from("Mode"), stats.mode.clone()),
            (
                String::from("Trees"),
                if stats.files_b > 0 {
                    format!("{} vs {}", count(stats.trees_a), count(stats.trees_b))
                } else {
                    count(stats.trees_a)
                },
            ),
            (String::from("Burn-in"), count(stats.trees_burned_in)),
            (String::from("Thinned"), count(stats.trees_thinned)),
            (
                String::from("Taxa"),
                taxa_label(stats.ntax, stats.union_ntax),
            ),
            (String::from("Rooted"), yes_no(stats.rooted)),
            (
                String::from("Partial taxa"),
                yes_no(stats.allow_partial_taxa),
            ),
        ];
        if let Some(shared) = stats.mean_shared_taxa {
            overview.push((String::from("Mean shared taxa"), format!("{shared:.1}")));
        }
        let charts = stats
            .metrics
            .iter()
            .filter_map(|m| {
                let (labels, values) = histogram_bars(m.histogram.as_ref()?, short_number);
                Some(Chart {
                    title: format!("{} distances", m.metric.to_uppercase()),
                    labels,
                    values,
                    format: Format::Count,
                })
            })
            .collect();
        let metrics = &stats.metrics;
        let pairs = metrics.first().map_or(0, |m| m.pairs);
        let column = |label: &'static str, values: Vec<Option<f64>>| Column {
            label,
            values,
            format: Format::Distance,
        };
        let counts = |values: Vec<usize>| values.into_iter().map(|v| Some(v as f64)).collect();
        Self {
            kind: "Tree distance",
            headline: format!(
                "{} pairs · {} metrics · {}",
                count(pairs),
                metrics.len(),
                stats.mode
            ),
            overview,
            charts,
            tables: vec![SummaryTable {
                name: "Metrics",
                item: "Metric",
                names: metrics.iter().map(|m| m.metric.to_uppercase()).collect(),
                columns: vec![
                    Column {
                        label: "Pairs",
                        values: counts(metrics.iter().map(|m| m.pairs).collect()),
                        format: Format::Count,
                    },
                    Column {
                        label: "Undefined",
                        values: counts(metrics.iter().map(|m| m.undefined_pairs).collect()),
                        format: Format::Count,
                    },
                    column("Min", metrics.iter().map(|m| m.min).collect()),
                    column("Median", metrics.iter().map(|m| m.median).collect()),
                    column("Mean", metrics.iter().map(|m| m.mean).collect()),
                    column("SD", metrics.iter().map(|m| m.sd).collect()),
                    column("Max", metrics.iter().map(|m| m.max).collect()),
                ],
            }],
            matrices: Vec::new(),
        }
    }

    fn from_counts(kind: &'static str, counts: &TaskCounts) -> Self {
        let count = |n: usize| thousands(n as i128);
        let mut overview = vec![
            (String::from("Files read"), count(counts.files_read)),
            (String::from("Files written"), count(counts.files_written)),
        ];
        if let Some(n) = counts.items_processed {
            overview.push((String::from("Items processed"), count(n)));
        }
        if let Some(n) = counts.items_skipped {
            overview.push((String::from("Items skipped"), count(n)));
        }
        Self {
            kind,
            headline: format!(
                "{} files read · {} written",
                count(counts.files_read),
                count(counts.files_written)
            ),
            overview,
            charts: Vec::new(),
            tables: Vec::new(),
            matrices: Vec::new(),
        }
    }

    pub(super) fn from_alignment(report: &AlignReport) -> Self {
        let s = &report.summary;
        let is_dna = report.datatype == "dna";
        let pct = |p: f64| format!("{:.1}%", 100.0 * p);
        let count = |n: usize| thousands(n as i128);
        let range = |min: usize, mean: f64, max: usize| {
            format!("{} to {}, mean {:.1}", count(min), count(max), mean)
        };
        let site_type = |t: &SiteTypeSummary, loci: &str| {
            format!(
                "{} ({}), {} {}",
                count(t.sites),
                pct(t.prop_sites),
                count(t.loci),
                loci
            )
        };
        let mut overview = vec![
            (
                String::from("Data type"),
                String::from(if is_dna { "DNA" } else { "Amino acid" }),
            ),
            (String::from("Taxa"), count(s.taxa)),
            (String::from("Loci"), count(s.loci)),
            (String::from("Sites"), count(s.sites)),
            (String::from("Characters"), count(s.chars)),
            (
                String::from("Missing data"),
                format!("{} ({})", count(s.missing), pct(s.prop_missing)),
            ),
        ];
        if let (Some(gc), Some(at)) = (s.gc, s.at) {
            overview.push((String::from("GC content"), pct(gc)));
            overview.push((String::from("AT content"), pct(at)));
        }
        if let (Some(ambiguous), Some(prop)) = (s.ambiguous, s.prop_ambiguous) {
            overview.push((
                String::from("Ambiguous residues"),
                format!("{} ({})", count(ambiguous), pct(prop)),
            ));
        }
        overview.extend([
            (
                String::from("Locus length"),
                range(s.min_sites, s.mean_sites, s.max_sites),
            ),
            (
                String::from("Taxa per locus"),
                range(s.min_taxa, s.mean_taxa, s.max_taxa),
            ),
            (
                String::from("Conserved sites"),
                site_type(&s.conserved, "loci fully conserved"),
            ),
            (
                String::from("Variable sites"),
                site_type(&s.variable, "loci with any"),
            ),
            (
                String::from("Informative sites"),
                site_type(&s.informative, "loci with any"),
            ),
        ]);
        if let (Some(complete), Some(prop)) = (s.complete, s.prop_complete) {
            overview.push((
                String::from("Complete sites"),
                format!("{} ({})", count(complete), pct(prop)),
            ));
        }
        if let Some(entropy) = s.mean_entropy {
            overview.push((String::from("Mean entropy"), format!("{entropy:.3} bits")));
        }
        let charts = vec![
            Chart {
                title: String::from("Loci with at least this share of taxa"),
                labels: report
                    .completeness
                    .iter()
                    .map(|c| format!("{}%", c.percent))
                    .collect(),
                values: report.completeness.iter().map(|c| c.loci as f64).collect(),
                format: Format::Count,
            },
            Chart {
                title: String::from("Characters"),
                labels: report.chars.keys().map(|c| character_label(c)).collect(),
                values: report.chars.values().map(|&c| c as f64).collect(),
                format: Format::Count,
            },
        ];
        let loci = &report.loci;
        let taxa = &report.taxa;
        let counts = |values: Vec<usize>| values.into_iter().map(|v| Some(v as f64)).collect();
        let percents =
            |values: Vec<Option<f64>>| values.into_iter().map(|v| v.map(|p| 100.0 * p)).collect();
        let mut loci_columns = vec![
            Column {
                label: "Taxa",
                values: counts(loci.iter().map(|l| l.ntax).collect()),
                format: Format::Count,
            },
            Column {
                label: "Sites",
                values: counts(loci.iter().map(|l| l.sites).collect()),
                format: Format::Count,
            },
            Column {
                label: "Conserved",
                values: counts(loci.iter().map(|l| l.conserved).collect()),
                format: Format::Count,
            },
            Column {
                label: "Variable",
                values: counts(loci.iter().map(|l| l.variable).collect()),
                format: Format::Count,
            },
            Column {
                label: "Informative",
                values: counts(loci.iter().map(|l| l.informative).collect()),
                format: Format::Count,
            },
            Column {
                label: "Missing %",
                values: percents(loci.iter().map(|l| Some(l.prop_missing)).collect()),
                format: Format::Decimal,
            },
        ];
        let mut taxa_columns = vec![
            Column {
                label: "Loci",
                values: counts(taxa.iter().map(|t| t.loci).collect()),
                format: Format::Count,
            },
            Column {
                label: "Characters",
                values: counts(taxa.iter().map(|t| t.chars).collect()),
                format: Format::Count,
            },
            Column {
                label: "Missing",
                values: counts(taxa.iter().map(|t| t.missing).collect()),
                format: Format::Count,
            },
            Column {
                label: "Missing %",
                values: percents(taxa.iter().map(|t| Some(t.prop_missing)).collect()),
                format: Format::Decimal,
            },
        ];
        if is_dna {
            loci_columns.push(Column {
                label: "GC %",
                values: percents(loci.iter().map(|l| l.gc).collect()),
                format: Format::Decimal,
            });
            taxa_columns.push(Column {
                label: "GC %",
                values: percents(taxa.iter().map(|t| t.gc).collect()),
                format: Format::Decimal,
            });
        }
        // Reports from before these statistics leave the columns out.
        if taxa.iter().any(|t| t.locus_length.is_some()) {
            let lengths = |value: fn(&LocusLength) -> f64| {
                taxa.iter()
                    .map(|t| t.locus_length.as_ref().map(value))
                    .collect()
            };
            taxa_columns.extend([
                Column {
                    label: "Min length",
                    values: lengths(|l| l.min as f64),
                    format: Format::Count,
                },
                Column {
                    label: "Max length",
                    values: lengths(|l| l.max as f64),
                    format: Format::Count,
                },
                Column {
                    label: "Mean length",
                    values: lengths(|l| l.mean),
                    format: Format::Decimal,
                },
                Column {
                    label: "Median length",
                    values: lengths(|l| l.median),
                    format: Format::Decimal,
                },
            ]);
        }
        if s.mean_entropy.is_some() {
            loci_columns.extend([
                Column {
                    label: "Ambiguous %",
                    values: percents(loci.iter().map(|l| l.prop_ambiguous).collect()),
                    format: Format::Decimal,
                },
                Column {
                    label: "Complete %",
                    values: percents(loci.iter().map(|l| l.prop_complete).collect()),
                    format: Format::Decimal,
                },
                Column {
                    label: "Entropy",
                    values: loci.iter().map(|l| l.mean_entropy).collect(),
                    format: Format::Distance,
                },
            ]);
            taxa_columns.push(Column {
                label: "Ambiguous %",
                values: percents(taxa.iter().map(|t| t.prop_ambiguous).collect()),
                format: Format::Decimal,
            });
        }
        Self {
            kind: "Alignment summary",
            headline: format!(
                "{} taxa · {} loci · {}",
                count(s.taxa),
                count(s.loci),
                if is_dna { "DNA" } else { "Amino acid" }
            ),
            overview,
            charts,
            tables: vec![
                SummaryTable {
                    name: "Loci",
                    item: "Locus",
                    names: loci.iter().map(|l| l.name.clone()).collect(),
                    columns: loci_columns,
                },
                SummaryTable {
                    name: "Taxa",
                    item: "Taxon",
                    names: taxa.iter().map(|t| t.name.clone()).collect(),
                    columns: taxa_columns,
                },
            ],
            matrices: Vec::new(),
        }
    }

    pub(super) fn from_distance(report: &DistanceReport) -> Self {
        let s = &report.summary;
        let is_dna = report.datatype == "dna";
        let count = |n: usize| thousands(n as i128);
        let distance = |d: Option<f64>| d.map_or_else(|| String::from("-"), |d| format!("{d:.4}"));
        let mut overview = vec![
            (
                String::from("Data type"),
                String::from(if is_dna { "DNA" } else { "Amino acid" }),
            ),
            (String::from("Model"), report.model.clone()),
            (String::from("Loci"), count(s.loci)),
            (String::from("Samples"), count(s.samples)),
            (String::from("Pairs"), count(s.pairs)),
            (String::from("Undefined pairs"), count(s.undefined_pairs)),
            (
                String::from("Distance"),
                format!(
                    "{} to {}, mean {} (SD {})",
                    distance(s.min),
                    distance(s.max),
                    distance(s.mean),
                    distance(s.sd)
                ),
            ),
            (
                String::from("Median locus mean"),
                distance(s.median_locus_mean),
            ),
            (
                String::from("Compared sites"),
                s.mean_compared_sites
                    .map_or_else(|| String::from("-"), |n| format!("{n:.1} per pair")),
            ),
        ];
        if let Some(groups) = s.groups {
            overview.push((String::from("Groups"), count(groups)));
            overview.push((String::from("Unassigned samples"), count(s.unassigned)));
        }
        let (labels, values) = distance_bars(report);
        let charts = vec![Chart {
            title: String::from("Pairwise distances, all loci"),
            labels,
            values,
            format: Format::Count,
        }];
        let counts = |values: Vec<usize>| values.into_iter().map(|v| Some(v as f64)).collect();
        let column = |label: &'static str, values: Vec<Option<f64>>| Column {
            label,
            values,
            format: Format::Distance,
        };
        let loci = &report.loci;
        let loci_columns = vec![
            Column {
                label: "Samples",
                values: counts(loci.iter().map(|l| l.ntax).collect()),
                format: Format::Count,
            },
            Column {
                label: "Sites",
                values: counts(loci.iter().map(|l| l.nchar).collect()),
                format: Format::Count,
            },
            Column {
                label: "Pairs",
                values: counts(loci.iter().map(|l| l.pairs).collect()),
                format: Format::Count,
            },
            Column {
                label: "Undefined",
                values: counts(loci.iter().map(|l| l.undefined_pairs).collect()),
                format: Format::Count,
            },
            column("Mean", loci.iter().map(|l| l.mean).collect()),
            column("Median", loci.iter().map(|l| l.median).collect()),
            column("SD", loci.iter().map(|l| l.sd).collect()),
            column("Min", loci.iter().map(|l| l.min).collect()),
            column("Max", loci.iter().map(|l| l.max).collect()),
            Column {
                label: "Compared sites",
                values: loci.iter().map(|l| l.mean_compared_sites).collect(),
                format: Format::Decimal,
            },
        ];
        let samples = &report.samples;
        let mut sample_columns = vec![
            Column {
                label: "Loci",
                values: counts(samples.iter().map(|s| s.loci).collect()),
                format: Format::Count,
            },
            Column {
                label: "Pairs",
                values: counts(samples.iter().map(|s| s.stats.pairs).collect()),
                format: Format::Count,
            },
            column("Mean", samples.iter().map(|s| s.stats.mean).collect()),
            column("SD", samples.iter().map(|s| s.stats.sd).collect()),
            column("Min", samples.iter().map(|s| s.stats.min).collect()),
            column("Max", samples.iter().map(|s| s.stats.max).collect()),
        ];
        if report.matrix.is_some() {
            sample_columns.push(column(
                "Nearest",
                samples.iter().map(|s| s.nearest_distance).collect(),
            ));
        }
        if report.matrix.is_some() && report.groups.is_some() {
            sample_columns.push(column(
                "Max within",
                samples.iter().map(|s| s.max_within).collect(),
            ));
            sample_columns.push(column(
                "Min between",
                samples.iter().map(|s| s.min_between).collect(),
            ));
        }
        let mut tables = vec![
            SummaryTable {
                name: "Loci",
                item: "Locus",
                names: loci.iter().map(|l| l.name.clone()).collect(),
                columns: loci_columns,
            },
            SummaryTable {
                name: "Samples",
                item: "Sample",
                names: samples.iter().map(|s| s.name.clone()).collect(),
                columns: sample_columns,
            },
        ];
        let mut matrices = Vec::new();
        if let Some(matrix) = &report.matrix {
            matrices.push(SummaryMatrix {
                name: "Matrix",
                item: "samples",
                names: matrix.names.clone(),
                values: matrix.mean.clone(),
                format: Format::Distance,
            });
        }
        if let Some(groups) = &report.groups {
            let names: Vec<String> = groups.groups.iter().map(|g| g.name.clone()).collect();
            let mut means = vec![vec![None; names.len()]; names.len()];
            let position = |name: &str| names.iter().position(|n| n == name);
            for pair in &groups.pairs {
                if let (Some(i), Some(j)) = (position(&pair.group_1), position(&pair.group_2)) {
                    means[i][j] = pair.stats.mean;
                    means[j][i] = pair.stats.mean;
                }
            }
            // Lowest mean distance to any other group.
            let nearest: Vec<Option<f64>> = (0..names.len())
                .map(|i| {
                    (0..names.len())
                        .filter(|&j| j != i)
                        .filter_map(|j| means[i][j])
                        .reduce(f64::min)
                })
                .collect();
            let within = |value: fn(&PairStats) -> Option<f64>| {
                groups.groups.iter().map(|g| value(&g.within)).collect()
            };
            tables.push(SummaryTable {
                name: "Groups",
                item: "Group",
                names: names.clone(),
                columns: vec![
                    Column {
                        label: "Samples",
                        values: counts(groups.groups.iter().map(|g| g.samples).collect()),
                        format: Format::Count,
                    },
                    Column {
                        label: "Pairs",
                        values: counts(groups.groups.iter().map(|g| g.within.pairs).collect()),
                        format: Format::Count,
                    },
                    column("Mean within", within(|w| w.mean)),
                    column("SD within", within(|w| w.sd)),
                    column("Max within", within(|w| w.max)),
                    column("Nearest group", nearest),
                ],
            });
            matrices.push(SummaryMatrix {
                name: "Group matrix",
                item: "groups",
                names,
                values: means,
                format: Format::Distance,
            });
        }
        Self {
            kind: "Distance summary",
            headline: format!(
                "{} samples · {} loci · {}",
                count(s.samples),
                count(s.loci),
                report.model
            ),
            overview,
            charts,
            tables,
            matrices,
        }
    }

    pub(super) fn from_contig(report: &ContigReport) -> Self {
        let s = &report.summary;
        let pct = |p: f64| format!("{:.1}%", 100.0 * p);
        let count = |n: usize| thousands(n as i128);
        let mut overview = vec![
            (String::from("Samples"), count(s.samples)),
            (String::from("Contigs"), count(s.contigs)),
            (String::from("Bases"), count(s.bases)),
            (String::from("GC content"), pct(s.gc)),
            (
                String::from("N content"),
                format!("{} ({})", count(s.n_count), pct(s.prop_n)),
            ),
            (String::from("Unknown characters"), count(s.unknown)),
            (
                String::from("Contigs per sample"),
                format!(
                    "{} to {}, mean {:.1}",
                    count(s.min_contigs),
                    count(s.max_contigs),
                    s.mean_contigs
                ),
            ),
            (
                String::from("N50"),
                format!(
                    "{} to {}, median {:.1}",
                    count(s.min_n50),
                    count(s.max_n50),
                    s.median_n50
                ),
            ),
            (String::from("Longest contig"), count(s.longest)),
        ];
        if s.excluded > 0 {
            overview.push((String::from("Short contigs left out"), count(s.excluded)));
        }
        let samples = &report.samples;
        let charts = vec![
            Chart {
                title: String::from("Contigs by length (bp)"),
                labels: report.length_bins.iter().map(|b| b.label()).collect(),
                values: (0..report.length_bins.len())
                    .map(|i| {
                        samples
                            .iter()
                            .filter_map(|s| s.length_distribution.get(i))
                            .sum::<usize>() as f64
                    })
                    .collect(),
                format: Format::Count,
            },
            Chart {
                title: String::from("N50 per sample"),
                labels: samples.iter().map(|s| s.name.clone()).collect(),
                values: samples.iter().map(|s| s.n50 as f64).collect(),
                format: Format::Count,
            },
        ];
        let counts = |values: Vec<usize>| values.into_iter().map(|v| Some(v as f64)).collect();
        let column = |label: &'static str, values: Vec<usize>| Column {
            label,
            values: counts(values),
            format: Format::Count,
        };
        let longer_than = |length: usize| {
            samples
                .iter()
                .map(|s| {
                    s.long_contigs
                        .iter()
                        .find(|c| c.length == length)
                        .map_or(0, |c| c.contigs)
                })
                .collect()
        };
        let columns = vec![
            column("Contigs", samples.iter().map(|s| s.contigs).collect()),
            column("Bases", samples.iter().map(|s| s.bases).collect()),
            Column {
                label: "Mean",
                values: samples.iter().map(|s| Some(s.mean)).collect(),
                format: Format::Decimal,
            },
            Column {
                label: "Median",
                values: samples.iter().map(|s| Some(s.median)).collect(),
                format: Format::Decimal,
            },
            column("Max", samples.iter().map(|s| s.max).collect()),
            column("N50", samples.iter().map(|s| s.n50).collect()),
            column("N75", samples.iter().map(|s| s.n75).collect()),
            column("N90", samples.iter().map(|s| s.n90).collect()),
            column("L50", samples.iter().map(|s| s.l50).collect()),
            column("L90", samples.iter().map(|s| s.l90).collect()),
            Column {
                label: "auN",
                values: samples.iter().map(|s| Some(s.aun)).collect(),
                format: Format::Decimal,
            },
            column(">1000 bp", longer_than(1000)),
            Column {
                label: "GC %",
                values: samples.iter().map(|s| Some(100.0 * s.gc)).collect(),
                format: Format::Decimal,
            },
            Column {
                label: "N %",
                values: samples.iter().map(|s| Some(100.0 * s.prop_n)).collect(),
                format: Format::Decimal,
            },
            Column {
                label: "N/100 kb",
                values: samples.iter().map(|s| Some(s.n_per_100kb)).collect(),
                format: Format::Decimal,
            },
            Column {
                label: "Q1",
                values: samples.iter().map(|s| Some(s.q1)).collect(),
                format: Format::Decimal,
            },
            Column {
                label: "Q3",
                values: samples.iter().map(|s| Some(s.q3)).collect(),
                format: Format::Decimal,
            },
        ];
        Self {
            kind: "Contig summary",
            headline: format!(
                "{} samples · {} contigs",
                count(s.samples),
                count(s.contigs)
            ),
            overview,
            charts,
            tables: vec![SummaryTable {
                name: "Samples",
                item: "Sample",
                names: samples.iter().map(|s| s.name.clone()).collect(),
                columns,
            }],
            matrices: Vec::new(),
        }
    }
}

/// Alignments by share of sites removed, and sites removed by reason.
fn trim_charts(entries: &[TrimEntry], shares: &[f64]) -> Vec<Chart> {
    let (labels, values) = histogram_bars(&ValueHistogram::fixed(shares, 0.0, 0.1, 10), |v| {
        format!("{:.0}", 100.0 * v)
    });
    let mut charts = vec![Chart {
        title: String::from("Alignments by sites removed (%)"),
        labels,
        values,
        format: Format::Count,
    }];
    let mut reasons: BTreeMap<&str, usize> = BTreeMap::new();
    for (reason, sites) in entries.iter().flat_map(|e| &e.reasons) {
        *reasons.entry(reason).or_default() += sites;
    }
    if !reasons.is_empty() {
        charts.push(Chart {
            title: String::from("Sites removed by reason"),
            labels: reasons.keys().map(|r| reason_label(r)).collect(),
            values: reasons.values().map(|&n| n as f64).collect(),
            format: Format::Count,
        });
    }
    charts
}

fn trim_tables(stats: &TrimStats, shares: &[f64]) -> Vec<SummaryTable> {
    let entries = &stats.entries;
    let column = |label, format, value: &dyn Fn(&TrimEntry) -> Option<f64>| Column {
        label,
        values: entries.iter().map(value).collect(),
        format,
    };
    let sites = |sites: usize| Some(sites as f64);
    let mut columns = vec![
        Column {
            label: "Removed %",
            values: shares.iter().map(|s| Some(100.0 * s)).collect(),
            format: Format::Decimal,
        },
        column("Before", Format::Count, &|e| sites(e.initial_sites)),
        column("After", Format::Count, &|e| sites(e.final_sites)),
        column("Removed", Format::Count, &|e| sites(e.removed_sites)),
    ];
    // Older reports only count sites.
    if entries.iter().any(|e| e.before.is_some()) {
        type Value = fn(&TrimSiteStats) -> f64;
        let missing: Value = |s| 100.0 * s.prop_missing();
        let informative: Value = |s| s.informative as f64;
        let entropy: Value = |s| s.mean_entropy;
        for (before, after, format, value) in [
            ("PIS before", "PIS after", Format::Count, informative),
            (
                "Missing % before",
                "Missing % after",
                Format::Decimal,
                missing,
            ),
            ("Entropy before", "Entropy after", Format::Distance, entropy),
        ] {
            columns.push(column(before, format, &|e| e.before.as_ref().map(value)));
            columns.push(column(after, format, &|e| e.after.as_ref().map(value)));
        }
        if entries.iter().any(|e| e.gap_cutoff.is_some()) {
            columns.push(column("Gap cutoff %", Format::Decimal, &|e| {
                e.gap_cutoff.map(|c| 100.0 * c)
            }));
        }
        columns.push(column("Taxa emptied", Format::Count, &|e| {
            e.status
                .filter(|&status| status != TrimStatus::Emptied)
                .map(|_| e.emptied_taxa.len() as f64)
        }));
    }
    let mut tables = vec![SummaryTable {
        name: "Alignments",
        item: "Alignment",
        names: entries.iter().map(|e| file_name(&e.path)).collect(),
        columns,
    }];
    if !stats.taxa.is_empty() {
        let taxa = &stats.taxa;
        let column = |label, value: &dyn Fn(&TrimTaxon) -> usize| Column {
            label,
            values: taxa.iter().map(|t| Some(value(t) as f64)).collect(),
            format: Format::Count,
        };
        tables.push(SummaryTable {
            name: "Taxa",
            item: "Taxon",
            names: taxa.iter().map(|t| t.name.clone()).collect(),
            columns: vec![
                Column {
                    label: "Removed %",
                    values: taxa
                        .iter()
                        .map(|t| t.initial_residues - t.final_residues)
                        .zip(taxa)
                        .map(|(lost, t)| Some(percent(lost, t.initial_residues)))
                        .collect(),
                    format: Format::Decimal,
                },
                column("Residues before", &|t| t.initial_residues),
                column("Residues after", &|t| t.final_residues),
                column("Alignments before", &|t| t.initial_loci),
                column("Alignments after", &|t| t.final_loci),
            ],
        });
    }
    tables
}

fn removed_share(entry: &TrimEntry) -> f64 {
    entry.removed_sites as f64 / entry.initial_sites.max(1) as f64
}

fn percent(part: usize, whole: usize) -> f64 {
    100.0 * part as f64 / whole.max(1) as f64
}

/// Chart label of a reason in trimming reports.
fn reason_label(reason: &str) -> String {
    String::from(match reason {
        "missing_data" => "Missing data",
        "pars_inf" => "Not informative",
        "auto_gap" => "Gap cutoff",
        "singleton" => "Singletons",
        "entropy" => "Entropy",
        "codon" => "Rest of codon",
        "short_block" => "Short blocks",
        _ => reason,
    })
}

/// Labels and counts of the pairwise distance histogram in at most
/// [`DISTANCE_BINS`] bars of a round width.
fn distance_bars(report: &DistanceReport) -> (Vec<String>, Vec<f64>) {
    let histogram = &report.histogram;
    let counts = &histogram.counts;
    if counts.is_empty() || histogram.bin_width <= 0.0 {
        return (Vec::new(), Vec::new());
    }
    let width = histogram.bin_width;
    let step = round_step(counts.len() as f64 * width / DISTANCE_BINS as f64).max(width);
    let per_bar = (step / width).round().max(1.0) as usize;
    let decimals = (-step.log10().floor()).max(0.0) as usize;
    counts
        .chunks(per_bar)
        .enumerate()
        .map(|(i, bins)| {
            let from = i as f64 * per_bar as f64 * width;
            let to = from + per_bar as f64 * width;
            (
                format!("{from:.decimals$}-{to:.decimals$}"),
                bins.iter().sum::<usize>() as f64,
            )
        })
        .unzip()
}

/// A width of 1, 2, or 5 times a power of ten, at least [raw].
pub(super) fn round_step(raw: f64) -> f64 {
    if raw <= 0.0 {
        return 1.0;
    }
    let scale = 10_f64.powf(raw.log10().floor());
    [1.0, 2.0, 5.0, 10.0]
        .into_iter()
        .map(|s| s * scale)
        .find(|&s| s >= raw)
        .unwrap_or(10.0 * scale)
}

/// Labels and counts of a histogram, each bar labeled by its lower edge.
fn histogram_bars(
    histogram: &ValueHistogram,
    label: impl Fn(f64) -> String,
) -> (Vec<String>, Vec<f64>) {
    histogram
        .counts
        .iter()
        .enumerate()
        .map(|(i, &n)| {
            let from = histogram.start + i as f64 * histogram.bin_width;
            let to = from + histogram.bin_width;
            (format!("{}-{}", label(from), label(to)), n as f64)
        })
        .unzip()
}

/// A bin edge with at most four decimals and no trailing zeros.
fn short_number(value: f64) -> String {
    let text = format!("{value:.4}");
    let text = text.trim_end_matches('0').trim_end_matches('.');
    if text == "-0" {
        String::from("0")
    } else {
        text.to_string()
    }
}

/// Taxa per tree, with the union across trees when it differs.
fn taxa_label(ntax: usize, union_ntax: usize) -> String {
    if union_ntax > ntax {
        format!(
            "{} ({} across trees)",
            thousands(ntax as i128),
            thousands(union_ntax as i128)
        )
    } else {
        thousands(ntax as i128)
    }
}

fn yes_no(value: bool) -> String {
    String::from(if value { "Yes" } else { "No" })
}

/// Last component of a recorded path.
fn file_name(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map_or_else(|| path.to_string(), |n| n.to_string_lossy().into_owned())
}

/// Chart label of an alignment character, naming gaps (`-`) and missing
/// data (`?`).
fn character_label(character: &str) -> String {
    match character {
        "-" => String::from("- (gap)"),
        "?" => String::from("? (missing)"),
        _ => character.to_string(),
    }
}

#[cfg(test)]
mod test {
    use super::*;

    const ALIGN: &str = "tests/files/plot/alignment-report.json";
    const DISTANCE: &str = "tests/files/plot/distance-report.json";
    const CONTIG: &str = "tests/files/plot/contig-report.json";
    const TREE_SUMMARY: &str = "tests/files/report/tree-summary-report.json";
    const TREE_INFER: &str = "tests/files/report/tree-infer-report.json";
    const TRIM: &str = "tests/files/report/trim-report.json";
    const OLD_TRIM: &str = "tests/files/report/trim-report-v0.25.json";
    const TREE_DISTANCE: &str = "tests/files/report/tree-distance-report.json";

    #[test]
    fn test_character_label() {
        assert_eq!(character_label("-"), "- (gap)");
        assert_eq!(character_label("?"), "? (missing)");
        assert_eq!(character_label("A"), "A");
    }

    #[test]
    fn test_alignment_report() {
        let data = SummaryData::from_path(Path::new(ALIGN)).expect("Failed reading fixture");
        assert_eq!(data.kind, "Alignment summary");
        assert_eq!(data.headline, "3 taxa · 4 loci · DNA");
        let loci = &data.tables[0];
        assert_eq!(loci.names, vec!["gene_1", "gene_2", "gene_3", "gene_4"]);
        assert_eq!(loci.columns[1].label, "Sites");
        assert_eq!(loci.columns.last().unwrap().label, "GC %");
        assert_eq!(data.tables[1].names.len(), 3);
        assert!(data.overview.iter().any(|(k, _)| k == "GC content"));
    }

    #[test]
    fn test_distance_report() {
        let data = SummaryData::from_path(Path::new(DISTANCE)).expect("Failed reading fixture");
        assert_eq!(data.kind, "Distance summary");
        assert_eq!(data.headline, "6 samples · 3 loci · K2P");
        let names: Vec<&str> = data.tables.iter().map(|t| t.name).collect();
        assert_eq!(names, ["Loci", "Samples", "Groups"]);
        let samples = &data.tables[1];
        assert_eq!(samples.names[0], "Mus_musculus_A");
        assert_eq!(samples.columns.last().unwrap().label, "Min between");
        let groups = &data.tables[2];
        assert_eq!(groups.names.len(), 3);
        assert_eq!(data.matrices.len(), 2);
        let matrix = &data.matrices[0];
        assert_eq!(matrix.names.len(), 6);
        assert_eq!(matrix.values[0][0], Some(0.0));
        let means = &data.matrices[1];
        assert_eq!(means.values[0][1], means.values[1][0]);
        assert!(means.values[0][0].is_some());
        let chart = &data.charts[0];
        assert!(chart.values.len() <= DISTANCE_BINS);
        assert_eq!(chart.values.iter().sum::<f64>(), 31.0);
        assert_eq!(chart.labels[0], "0.00-0.05");
        assert!(data.overview.iter().any(|(k, v)| k == "Groups" && v == "3"));
    }

    #[test]
    fn test_contig_report() {
        let data = SummaryData::from_path(Path::new(CONTIG)).expect("Failed reading fixture");
        assert_eq!(data.kind, "Contig summary");
        assert_eq!(data.headline, "2 samples · 4 contigs");
        let samples = &data.tables[0];
        assert_eq!(samples.names, vec!["contigs1", "contigs2"]);
        assert_eq!(samples.columns[5].label, "N50");
        assert_eq!(samples.columns[5].values, vec![Some(258.0), Some(316.0)]);
        let lengths = &data.charts[0];
        assert_eq!(lengths.labels[1], "200-500");
        assert_eq!(lengths.values[1], 4.0);
        // The viewer tries read reports first; a contig report is not one.
        assert!(
            segul_core::stats::fastq::report::ReadReport::from_path(Path::new(CONTIG)).is_err()
        );
    }

    #[test]
    fn test_tree_summary_report() {
        let data = SummaryData::from_path(Path::new(TREE_SUMMARY)).expect("Failed reading fixture");
        assert_eq!(data.kind, "Tree summary");
        assert_eq!(data.headline, "8 trees · 4 taxa · MCC");
        assert_eq!(data.charts.len(), 2);
        assert_eq!(data.charts[0].labels[0], "0-10");
        assert_eq!(data.charts[0].values.iter().sum::<f64>(), 2.0);
        assert_eq!(data.charts[1].labels, ["#1", "#2", "#3"]);
        let files = &data.tables[0];
        assert_eq!(files.names, ["posterior_beast.trees"]);
        assert_eq!(files.columns[2].values, [Some(8.0)]);
        assert!(
            data.overview
                .iter()
                .any(|(k, v)| k == "Platform" && v.contains("threads"))
        );
    }

    #[test]
    fn test_tree_infer_report() {
        let data = SummaryData::from_path(Path::new(TREE_INFER)).expect("Failed reading fixture");
        assert_eq!(data.kind, "Tree inference");
        assert_eq!(data.tables[0].names, ["dna_6taxa", "dna_locus2"]);
        assert_eq!(data.tables[0].columns[2].values, [Some(60.0), Some(25.0)]);
        assert_eq!(data.charts[0].values.iter().sum::<f64>(), 2.0);
    }

    #[test]
    fn test_tree_distance_report() {
        let data =
            SummaryData::from_path(Path::new(TREE_DISTANCE)).expect("Failed reading fixture");
        assert_eq!(data.kind, "Tree distance");
        assert_eq!(data.tables[0].names, ["RF", "NRF", "WRF", "KF"]);
        assert_eq!(data.charts.len(), 4);
        assert_eq!(data.charts[0].values.iter().sum::<f64>(), 45.0);
        assert_eq!(data.charts[0].labels[0], "0-0.5");
    }

    #[test]
    fn test_trim_report() {
        let data = SummaryData::from_path(Path::new(TRIM)).expect("Failed reading fixture");
        assert_eq!(data.kind, "Alignment trimming");
        assert!(data.headline.starts_with("2 alignments · "));
        assert_eq!(data.charts[0].values.iter().sum::<f64>(), 2.0);
        assert_eq!(data.charts[1].labels, ["Missing data"]);
        assert_eq!(data.tables[0].names.len(), 2);
        assert_eq!(data.tables[1].name, "Taxa");
        assert!(data.overview.iter().any(|(k, _)| k == "Informative sites"));
    }

    #[test]
    fn test_old_trim_report() {
        let data = SummaryData::from_path(Path::new(OLD_TRIM)).expect("Failed reading fixture");
        assert_eq!(data.charts.len(), 1);
        assert_eq!(data.tables.len(), 1);
        assert_eq!(data.tables[0].columns.len(), 4);
        assert_eq!(data.tables[0].columns[0].values, [Some(62.5)]);
    }

    #[test]
    fn test_runtime() {
        assert_eq!(format_runtime(12), "12 ms");
        assert_eq!(format_runtime(1_500), "1.5 s");
        assert_eq!(format_runtime(125_000), "2 min 5 s");
        assert_eq!(short_number(0.050), "0.05");
        assert_eq!(short_number(2.0), "2");
    }

    #[test]
    fn test_other_json() {
        let dir = tempfile::TempDir::with_prefix("view").unwrap();
        let path = dir.path().join("other.json");
        fs::write(&path, "{\"a\": 1}").unwrap();
        let err = SummaryData::from_path(&path).unwrap_err().to_string();
        assert!(err.contains("not a segul summary report"));
    }

    #[test]
    fn test_format() {
        assert_eq!(Format::Decimal.show(2.345), "2.3");
        assert_eq!(Format::Distance.show(0.123456), "0.1235");
        assert_eq!(round_step(0.04), 0.05);
    }
}
