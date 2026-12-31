//! Draws the chart sections of the reads viewer.

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style, Stylize};
use ratatui::symbols::Marker;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Axis, Block, BorderType, Chart, Dataset, GraphType, Paragraph, Wrap};
use segul_core::stats::fastq::qc::{overall_status, pair_qc_checks};
use segul_core::stats::fastq::report::OverrepresentedSequence;

use super::super::super::ui::{accent, bar, truncate};
use super::super::app::{App, SpreadView, Tab, keep_visible};
use super::super::metric::{ReadSample, compact};
use super::super::spread::Points;
use super::compare::{Comparison, render_comparison};
use super::{
    Colors, DOT, GOOD_QUALITY, MIN_SECTION_HEIGHT, POOR_QUALITY, SEPARATOR, axis_number, inset,
    placeholder, share, to_f64,
};
use crate::cli::view::thousands;

/// Charts of a tab other than the summary, stacked when they fit and one
/// at a time when they do not.
pub(super) fn render_sections(frame: &mut Frame, area: Rect, app: &mut App, colors: &Colors) {
    let sections = app.sections();
    app.is_stacked = area.height / sections as u16 >= MIN_SECTION_HEIGHT;
    let shown: Vec<usize> = if app.is_stacked {
        (0..sections).collect()
    } else {
        vec![app.section.min(sections - 1)]
    };
    let areas = Layout::vertical(shown.iter().map(|_| Constraint::Fill(1))).split(area);
    for (&section, &section_area) in shown.iter().zip(areas.iter()) {
        render_section(frame, section_area, app, colors, section, sections);
    }
}

pub(super) fn render_section(
    frame: &mut Frame,
    area: Rect,
    app: &App,
    colors: &Colors,
    section: usize,
    sections: usize,
) {
    let sample = app.open_sample();
    let name = sample.name();
    let report = &sample.report;
    let (title, description, comparison) = match (app.tab, section) {
        (Tab::Quality, 0) => (
            if app.relative_pos && !report.relative_positions.is_empty() {
                format!("Relative-position quality: {name}")
            } else {
                format!("Per-base quality: {name}")
            },
            "Median, mean, and effective quality across read position, with the middle \
            half and 10th to 90th percentile of bases.",
            None,
        ),
        (Tab::Quality, 1) => (
            String::from("Per-read quality"),
            "Reads by their mean quality score.",
            Some(Comparison {
                points: |s| Points::indexed(&to_f64(&s.report.read_quality_distribution)),
                is_count: true,
                x_title: "Mean quality score",
                y_title: "Reads",
            }),
        ),
        (Tab::Quality, _) => (
            format!("Expected errors per read: {name}"),
            "Distribution of expected sequencing errors per read (sum of 10^(-Q/10)).",
            None,
        ),
        (Tab::Composition, 0) => (
            format!("GC content: {name}"),
            "Reads by GC content, with a normal curve of the same mean and deviation. \
            Peaks away from the curve can mean contamination.",
            None,
        ),
        (Tab::Composition, 1) => (
            if app.relative_pos && !report.relative_positions.is_empty() {
                format!("Relative base composition: {name}")
            } else {
                format!("Base composition: {name}")
            },
            "Share of each base at each position. Lines should be flat after the first \
            few bases of most libraries.",
            None,
        ),
        (Tab::Composition, _) => (
            String::from("N content"),
            "Share of bases called as N at each position.",
            Some(Comparison {
                points: |s| position_points(s, |p| share(p.n_count, p.base_count())),
                is_count: false,
                x_title: "Position (bp)",
                y_title: "N (%)",
            }),
        ),
        (Tab::Length, 0) => (
            String::from("Read length"),
            "Reads by length.",
            Some(Comparison {
                points: |s| Points {
                    x: s.report
                        .length_distribution
                        .iter()
                        .map(|l| l.length as f64)
                        .collect(),
                    y: s.report
                        .length_distribution
                        .iter()
                        .map(|l| l.reads as f64)
                        .collect(),
                },
                is_count: true,
                x_title: "Read length (bp)",
                y_title: "Reads",
            }),
        ),
        (Tab::Length, _) => (
            format!("Quality by read length: {name}"),
            "Effective and arithmetic mean quality stratified by read-length range.",
            None,
        ),
        (Tab::Duplication, _) => (
            format!("Duplication: {name}"),
            "Copies of each sequence across every read. Most reads of a diverse library \
            appear once.",
            None,
        ),
        _ => (
            format!("Adapter content: {name}"),
            "Reads with an adapter starting at or before each position. Rising lines \
            suggest the reads need trimming.",
            None,
        ),
    };
    let mut hints = String::new();
    if matches!(
        (app.tab, section),
        (Tab::Quality, 0) | (Tab::Composition, 1)
    ) && !report.relative_positions.is_empty()
    {
        hints.push_str(if app.relative_pos {
            " · r absolute bp"
        } else {
            " · r relative %"
        });
    }
    if comparison.is_some() {
        hints.push_str(if app.is_overlay() {
            " · x samples"
        } else {
            " · b band or heatmap"
        });
    }
    if !app.is_stacked && sections > 1 {
        hints.push_str(&format!(" · {} of {sections}, n p", section + 1));
    }
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .title(Line::from(vec![
            Span::from(format!(" {title}")).bold(),
            Span::from(format!("{hints} ")).dim(),
        ]));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let mut description = description.to_string();
    if let Some(comparison) = &comparison
        && !app.is_overlay()
    {
        if comparison.is_count {
            description.push_str(" Shares of each sample's reads.");
        }
        description.push_str(match app.spread_view {
            SpreadView::Band => {
                " Every listed sample as percentiles, with the open and outlying samples on top."
            }
            SpreadView::Heatmap => " Every listed sample as a row, in list order.",
        });
    }
    // Long descriptions give way to the chart on short screens.
    let description_rows = if inner.height >= 12 { 2 } else { 0 };
    let [text, chart] =
        Layout::vertical([Constraint::Length(description_rows), Constraint::Min(3)]).areas(inner);
    frame.render_widget(
        Paragraph::new(description).dim().wrap(Wrap { trim: true }),
        inset(text),
    );
    if let Some(comparison) = comparison {
        render_comparison(frame, chart, app, colors, &comparison);
        return;
    }
    match (app.tab, section) {
        (Tab::Quality, 0) => render_base_quality(frame, chart, sample, app.relative_pos, colors),
        (Tab::Quality, _) => render_expected_errors(frame, chart, sample, colors),
        (Tab::Length, _) => render_length_quality(frame, chart, sample, colors),
        (Tab::Composition, 0) => {
            let series = vec![
                Series::named(
                    "Observed",
                    Points::indexed(&report.gc_distribution).pairs(),
                    colors.series_at(0),
                ),
                Series::named(
                    "Theoretical",
                    Points::indexed(&report.gc_theoretical).pairs(),
                    colors.series_at(1),
                )
                .marker(Marker::Dot),
            ];
            line_chart(
                frame,
                chart,
                &series,
                "GC content (%)",
                "Reads",
                None,
                colors,
            );
        }
        (Tab::Composition, _) => {
            render_base_composition(frame, chart, sample, app.relative_pos, colors);
        }
        (Tab::Duplication, _) => render_duplication(frame, chart, sample, colors),
        _ => {
            // Only adapters found in the reads; each keeps its color across samples.
            let series: Vec<Series> = report
                .adapters
                .iter()
                .enumerate()
                .filter(|(_, adapter)| adapter.cumulative_pct.iter().any(|&v| v > 0.0))
                .map(|(i, adapter)| {
                    let points = Points {
                        x: report.positions.iter().map(|p| p.start as f64).collect(),
                        y: adapter.cumulative_pct.clone(),
                    };
                    Series::named(&adapter.name, points.pairs(), colors.series_at(i))
                })
                .collect();
            if series.is_empty() {
                placeholder(frame, chart, "No adapters found.");
                return;
            }
            line_chart(
                frame,
                chart,
                &series,
                "Position (bp)",
                "Reads (%)",
                Some(0.0),
                colors,
            );
        }
    }
}

pub(super) fn render_base_quality(
    frame: &mut Frame,
    area: Rect,
    sample: &ReadSample,
    relative: bool,
    colors: &Colors,
) {
    if relative && !sample.report.relative_positions.is_empty() {
        let rel = &sample.report.relative_positions;
        let line =
            |value: fn(&segul_core::stats::fastq::report::RelativePositionSummary) -> f64| {
                rel.iter()
                    .map(|p| ((p.start_pct + p.end_pct) as f64 / 2.0, value(p)))
                    .collect::<Vec<_>>()
            };
        let first = rel
            .first()
            .map_or(0.0, |p| (p.start_pct + p.end_pct) as f64 / 2.0);
        let last = rel
            .last()
            .map_or(100.0, |p| (p.start_pct + p.end_pct) as f64 / 2.0);
        let zone = |y: f64| vec![(first, y), (last, y)];
        let series = vec![
            Series::named("Poor <20", zone(POOR_QUALITY), colors.fail).marker(Marker::Dot),
            Series::named("Good 28+", zone(GOOD_QUALITY), colors.pass).marker(Marker::Dot),
            Series::named(
                "10th to 90th",
                line(|p| p.p10_qscore as f64),
                colors.outlier,
            ),
            Series::unnamed(line(|p| p.p90_qscore as f64), colors.outlier),
            Series::named("Middle half", line(|p| p.q1_qscore as f64), colors.axis),
            Series::unnamed(line(|p| p.q3_qscore as f64), colors.axis),
            Series::named(
                "Eff Q",
                line(|p| p.effective_mean_qscore),
                colors.series_at(2),
            ),
            Series::named("Mean", line(|p| p.mean_qscore), colors.series_at(1)),
            Series::named(
                "Median",
                line(|p| p.median_qscore as f64),
                colors.series_at(0),
            ),
        ];
        line_chart(
            frame,
            area,
            &series,
            "Relative position (%)",
            "Quality score",
            Some(0.0),
            colors,
        );
        return;
    }
    let positions = &sample.report.positions;
    let line = |value: fn(&segul_core::stats::fastq::report::PositionSummary) -> f64| {
        positions
            .iter()
            .map(|p| (p.start as f64, value(p)))
            .collect::<Vec<_>>()
    };
    let first = positions.first().map_or(0.0, |p| p.start as f64);
    let last = positions.last().map_or(1.0, |p| p.start as f64);
    let zone = |y: f64| vec![(first, y), (last, y)];
    let mut series = vec![
        Series::named("Poor <20", zone(POOR_QUALITY), colors.fail).marker(Marker::Dot),
        Series::named("Good 28+", zone(GOOD_QUALITY), colors.pass).marker(Marker::Dot),
        Series::named(
            "10th to 90th",
            line(|p| p.p10_qscore as f64),
            colors.outlier,
        ),
        Series::unnamed(line(|p| p.p90_qscore as f64), colors.outlier),
        Series::named("Middle half", line(|p| p.q1_qscore as f64), colors.axis),
        Series::unnamed(line(|p| p.q3_qscore as f64), colors.axis),
        Series::named("Mean", line(|p| p.mean_qscore), colors.series_at(1)),
        Series::named(
            "Median",
            line(|p| p.median_qscore as f64),
            colors.series_at(0),
        ),
    ];
    if positions.iter().any(|p| p.effective_mean_qscore > 0.0) {
        series.push(Series::named(
            "Eff Q",
            line(|p| p.effective_mean_qscore),
            colors.series_at(2),
        ));
    }
    if positions.is_empty() {
        placeholder(frame, area, "No per-position statistics in this report.");
        return;
    }
    line_chart(
        frame,
        area,
        &series,
        "Position (bp)",
        "Quality score",
        Some(0.0),
        colors,
    );
}

pub(super) fn render_base_composition(
    frame: &mut Frame,
    area: Rect,
    sample: &ReadSample,
    relative: bool,
    colors: &Colors,
) {
    if relative && !sample.report.relative_positions.is_empty() {
        type RelShare = fn(&segul_core::stats::fastq::report::RelativePositionSummary) -> f64;
        let bases: [(&str, RelShare); 5] = [
            ("A", |p| {
                share(
                    p.a_count,
                    p.a_count + p.c_count + p.g_count + p.t_count + p.n_count,
                )
            }),
            ("C", |p| {
                share(
                    p.c_count,
                    p.a_count + p.c_count + p.g_count + p.t_count + p.n_count,
                )
            }),
            ("G", |p| {
                share(
                    p.g_count,
                    p.a_count + p.c_count + p.g_count + p.t_count + p.n_count,
                )
            }),
            ("T", |p| {
                share(
                    p.t_count,
                    p.a_count + p.c_count + p.g_count + p.t_count + p.n_count,
                )
            }),
            ("N", |p| {
                share(
                    p.n_count,
                    p.a_count + p.c_count + p.g_count + p.t_count + p.n_count,
                )
            }),
        ];
        let series: Vec<Series> = bases
            .iter()
            .zip(colors.bases)
            .map(|((base, value), color)| {
                let pairs: Vec<(f64, f64)> = sample
                    .report
                    .relative_positions
                    .iter()
                    .map(|p| ((p.start_pct + p.end_pct) as f64 / 2.0, value(p)))
                    .collect();
                Series::named(base, pairs, color)
            })
            .collect();
        line_chart(
            frame,
            area,
            &series,
            "Relative position (%)",
            "Bases (%)",
            Some(0.0),
            colors,
        );
        return;
    }
    type BaseShare = fn(&segul_core::stats::fastq::report::PositionSummary) -> f64;
    let bases: [(&str, BaseShare); 5] = [
        ("A", |p| share(p.a_count, p.base_count())),
        ("C", |p| share(p.c_count, p.base_count())),
        ("G", |p| share(p.g_count, p.base_count())),
        ("T", |p| share(p.t_count, p.base_count())),
        ("N", |p| share(p.n_count, p.base_count())),
    ];
    let series: Vec<Series> = bases
        .iter()
        .zip(colors.bases)
        .map(|((base, value), color)| {
            Series::named(base, position_points(sample, *value).pairs(), color)
        })
        .collect();
    line_chart(
        frame,
        area,
        &series,
        "Position (bp)",
        "Bases (%)",
        Some(0.0),
        colors,
    );
}

pub(super) fn render_expected_errors(
    frame: &mut Frame,
    area: Rect,
    sample: &ReadSample,
    colors: &Colors,
) {
    let buckets = &sample.report.expected_error_distribution;
    if buckets.is_empty() {
        placeholder(frame, area, "No expected-error statistics in this report.");
        return;
    }
    let m = sample.metrics();
    let [summary, rows] = Layout::vertical([Constraint::Length(1), Constraint::Min(1)]).areas(area);
    frame.render_widget(
        Paragraph::new(format!(
            " Mean EE: {:.2}/read ({:.2}/100 bp) · Error-free est: {:.1}% · EE < 1: {:.1}%",
            m.mean_expected_errors,
            m.expected_errors_per_100bp,
            m.expected_error_free_reads_pct,
            m.reads_ee_lt_1_pct
        )),
        summary,
    );
    let label_width = 10;
    let value_width = 16;
    let bar_width = (area.width as usize).saturating_sub(label_width + value_width + 4);
    let max_pct = buckets
        .iter()
        .map(|b| b.reads_pct)
        .fold(0.0f64, f64::max)
        .max(1.0);
    let lines: Vec<Line> = buckets
        .iter()
        .take(rows.height as usize)
        .map(|b| {
            let cells = bar(b.reads_pct, max_pct, bar_width);
            let pad = " ".repeat(bar_width.saturating_sub(cells.chars().count()) + 1);
            Line::from(vec![
                Span::from(format!(" {:label_width$}", b.label)),
                Span::from(cells).fg(colors.series_at(0)),
                Span::from(pad),
                Span::from(format!(
                    "{:>5.1}% ({})",
                    b.reads_pct,
                    compact(b.reads as f64)
                )),
            ])
        })
        .collect();
    frame.render_widget(Paragraph::new(lines), rows);
}

pub(super) fn render_length_quality(
    frame: &mut Frame,
    area: Rect,
    sample: &ReadSample,
    colors: &Colors,
) {
    let bins = &sample.report.length_quality;
    if bins.is_empty() {
        placeholder(frame, area, "No length-quality statistics in this report.");
        return;
    }
    let [header, rows] = Layout::vertical([Constraint::Length(1), Constraint::Min(1)]).areas(area);
    let label_width = 10;
    let stats_width = 34;
    let bar_width = (area.width as usize).saturating_sub(label_width + stats_width + 4);
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::from(format!(" {:label_width$}", "Length")).bold(),
            Span::from(format!("{:bar_width$} ", "Effective Q")).bold(),
            Span::from(format!(
                "{:>6} {:>6} {:>7} {:>7}",
                "Eff Q", "MeanQ", "Reads", "MeanEE"
            ))
            .bold(),
        ])),
        header,
    );
    let max_q = bins
        .iter()
        .map(|b| b.effective_mean_qscore.max(b.mean_qscore))
        .fold(40.0f64, f64::max);
    let lines: Vec<Line> = bins
        .iter()
        .take(rows.height as usize)
        .map(|b| {
            let cells = bar(b.effective_mean_qscore, max_q, bar_width);
            let pad = " ".repeat(bar_width.saturating_sub(cells.chars().count()) + 1);
            let color = if b.effective_mean_qscore < POOR_QUALITY {
                colors.fail
            } else if b.effective_mean_qscore < GOOD_QUALITY {
                colors.warn
            } else {
                colors.pass
            };
            Line::from(vec![
                Span::from(format!(" {:label_width$}", b.label)),
                Span::from(cells).fg(color),
                Span::from(pad),
                Span::from(format!(
                    "{:>6.1} {:>6.1} {:>7} {:>7.2}",
                    b.effective_mean_qscore,
                    b.mean_qscore,
                    compact(b.reads as f64),
                    b.mean_expected_errors
                )),
            ])
        })
        .collect();
    frame.render_widget(Paragraph::new(lines), rows);
}

pub(super) fn render_cohort(frame: &mut Frame, area: Rect, app: &App, colors: &Colors) {
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .title(Line::from(vec![
            Span::from(" Cohort balance & paired-end integrity ").bold(),
            Span::from(format!("· profile: {} ", app.qc_profile.label())).dim(),
        ]));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if app.cohort.is_none() && app.pairs.is_empty() {
        placeholder(
            frame,
            inner,
            "No cohort or paired-end summary in this report.",
        );
        return;
    }
    let mut lines: Vec<Line> = Vec::new();
    if let Some(cohort) = &app.cohort {
        lines.push(Line::from(Span::from(" Cohort depth balance").bold()));
        lines.push(Line::from(format!(
            " Samples: {} ({} empty) · Total reads: {} · Total bases: {}",
            thousands(cohort.sample_count as i128),
            thousands(cohort.empty_sample_count as i128),
            thousands(cohort.total_reads as i128),
            compact(cohort.total_bases as f64),
        )));
        lines.push(Line::from(format!(
            " Median reads: {} · P10-P90: {}-{} · P90/P10: {:.2}x · CV: {:.2} · Gini: {:.2}",
            compact(cohort.median_reads),
            compact(cohort.p10_reads),
            compact(cohort.p90_reads),
            cohort.depth_p90_p10_ratio,
            cohort.depth_cv,
            cohort.depth_gini,
        )));
        if !cohort.low_yield_samples.is_empty() {
            lines.push(Line::from(vec![
                Span::from(" Low-yield dropouts (<10% median): ")
                    .fg(colors.warn)
                    .bold(),
                Span::from(cohort.low_yield_samples.join(", ")),
            ]));
        }
        lines.push(Line::from(""));
    }
    if !app.pairs.is_empty() {
        lines.push(Line::from(
            Span::from(format!(
                " Paired-end R1/R2 consistency ({})",
                app.pairs.len()
            ))
            .bold(),
        ));
        lines.push(
            Line::from(format!(
                " {:<24} {:>10} {:>10} {:>7} {:>9} {:>9} {:>8}",
                "Pair", "R1 reads", "R2 reads", "Sync", "Q30 drop", "EffQ drop", "GC diff"
            ))
            .bold(),
        );
        for pair in &app.pairs {
            let status = overall_status(&pair_qc_checks(pair));
            let sync = if pair.in_sync { "OK" } else { "DIFF" };
            lines.push(Line::from(vec![
                Span::from(format!(" {DOT}")).fg(colors.status(status)),
                Span::from(format!(
                    " {:<22} {:>10} {:>10} ",
                    truncate(&pair.pair_name, 22),
                    compact(pair.r1_reads as f64),
                    compact(pair.r2_reads as f64),
                )),
                Span::from(format!("{:>7}", sync)).fg(if pair.in_sync {
                    colors.pass
                } else {
                    colors.fail
                }),
                Span::from(format!(
                    " {:>+8.1}% {:>+9.1} {:>+7.1}%",
                    pair.q30_drop_pct, pair.effective_q_drop, pair.gc_diff_pct
                )),
            ]));
        }
        lines.push(Line::from(""));
    }
    if let Some(cohort) = &app.cohort
        && !cohort.outliers.is_empty()
    {
        lines.push(Line::from(
            Span::from(format!(
                " Cohort-relative outliers ({})",
                cohort.outliers.len()
            ))
            .bold(),
        ));
        lines.push(
            Line::from(format!(
                " {:<24} {:<20} {:>10} {:>10} {:>8}",
                "Sample", "Metric", "Value", "Median", "Mod Z"
            ))
            .bold(),
        );
        for outlier in &cohort.outliers {
            lines.push(Line::from(vec![
                Span::from(format!(
                    " {:<24} {:<20} ",
                    truncate(&outlier.sample, 24),
                    outlier.metric
                )),
                Span::from(format!("{:>10.1}", outlier.value)).fg(colors.warn),
                Span::from(format!(
                    " {:>10.1} {:>+8.1}",
                    outlier.cohort_median, outlier.modified_z
                )),
            ]));
        }
    }
    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
}

pub(super) fn render_duplication(
    frame: &mut Frame,
    area: Rect,
    sample: &ReadSample,
    colors: &Colors,
) {
    let Some(duplication) = &sample.report.duplication else {
        placeholder(
            frame,
            area,
            "Run the read summary in Complete mode to estimate duplication.",
        );
        return;
    };
    let method = if duplication.exact {
        String::from("counted exactly")
    } else {
        format!(
            "estimated. Levels use a sample of {} sequences",
            thousands(duplication.sketch_size as i128)
        )
    };
    let [text, header, rows] = Layout::vertical([
        Constraint::Length(2),
        Constraint::Length(1),
        Constraint::Min(1),
    ])
    .areas(area);
    frame.render_widget(
        Paragraph::new(format!(
            " {:.1}% of {} reads repeat another read, {method}.",
            duplication.duplicate_pct,
            thousands(duplication.reads as i128)
        )),
        text,
    );
    // Copies, then a bar and share for distinct sequences and for reads.
    let label_width = 7;
    let value_width = 7;
    let bar_width = (area.width as usize).saturating_sub(label_width + 2 * value_width + 4) / 2;
    let (distinct, reads) = (colors.series_at(0), colors.series_at(1));
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::from(format!(" {:label_width$}", "Copies")).bold(),
            Span::from(format!(
                "{:width$}",
                "Distinct sequences (%)",
                width = bar_width + value_width + 1
            ))
            .fg(distinct)
            .bold(),
            Span::from(SEPARATOR).dim(),
            Span::from(" Reads (%)").fg(reads).bold(),
        ])),
        header,
    );
    let column = |pct: f64, color: Color| {
        let cells = bar(pct, 100.0, bar_width);
        let pad = bar_width.saturating_sub(cells.chars().count());
        [
            Span::from(cells).fg(color),
            Span::from(format!("{}{:>value_width$.1} ", " ".repeat(pad), pct)),
        ]
    };
    let lines: Vec<Line> = duplication
        .levels
        .iter()
        .take(rows.height as usize)
        .map(|level| {
            let mut spans = vec![Span::from(format!(" {:label_width$}", level.label))];
            spans.extend(column(level.distinct_pct, distinct));
            spans.push(Span::from(SEPARATOR).dim());
            spans.push(Span::from(" "));
            spans.extend(column(level.reads_pct, reads));
            Line::from(spans)
        })
        .collect();
    frame.render_widget(Paragraph::new(lines), rows);
}

/// The overrepresented sequences of the open sample.
pub(super) fn render_sequences(frame: &mut Frame, area: Rect, app: &mut App) {
    let sample = app.open_sample();
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .title(Line::from(vec![
            Span::from(format!(" Overrepresented sequences: {}", sample.name())).bold(),
            Span::from(" · ← → column · s sort · y copy ").dim(),
        ]));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let [text, header, body] = Layout::vertical([
        Constraint::Length(2),
        Constraint::Length(1),
        Constraint::Min(1),
    ])
    .areas(inner);
    frame.render_widget(
        Paragraph::new(
            "Read starts above 0.1% of all reads. Reads longer than 75 bp are compared \
            by their first 50 bp.",
        )
        .dim()
        .wrap(Wrap { trim: true }),
        inset(text),
    );
    let sequences = &sample.report.overrepresented;
    if sequences.is_empty() {
        frame.render_widget(
            Paragraph::new(" No overrepresented sequences.").dim(),
            header,
        );
        return;
    }
    let rows = app.sequence_rows();
    app.page_rows = body.height as usize;
    app.sequence_row = app.sequence_row.min(rows.len() - 1);
    keep_visible(
        &mut app.sequence_offset,
        app.sequence_row,
        body.height as usize,
        rows.len(),
    );
    let sequences = &app.open_sample().report.overrepresented;
    let labels = ["Sequence", "Count", "Reads (%)", "Possible source"];
    let count_width = 12;
    let percent_width = 18;
    let rest = (inner.width as usize).saturating_sub(count_width + percent_width + 5);
    let source_width = rest.saturating_sub(rest * 2 / 3).max(8);
    let sequence_width = rest.saturating_sub(source_width).max(10);
    let widths = [sequence_width, count_width, percent_width, source_width];
    let cell = |c: usize, text: String| -> String {
        if c == 1 || c == 2 {
            format!("{:>width$} ", text, width = widths[c] - 1)
        } else {
            format!(
                " {:width$}",
                truncate(&text, widths[c] - 1),
                width = widths[c] - 1
            )
        }
    };
    let mut head = vec![Span::from("")];
    for (c, label) in labels.iter().enumerate() {
        let arrow = match app.sequence_sort {
            Some((s, true)) if s == c => "↓",
            Some((s, false)) if s == c => "↑",
            _ => "",
        };
        let text = cell(c, format!("{arrow}{label}"));
        if c > 0 {
            head.push(Span::from(SEPARATOR).dim());
        }
        head.push(if c == app.sequence_column {
            Span::from(text).fg(accent()).bold()
        } else {
            Span::from(text).bold()
        });
    }
    frame.render_widget(Paragraph::new(Line::from(head)), header);
    let lines: Vec<Line> = rows
        .iter()
        .enumerate()
        .skip(app.sequence_offset)
        .take(body.height as usize)
        .map(|(position, &row)| {
            let seq = &sequences[row];
            let percent = if seq.max_error_pct > 0.0 {
                format!("{:.2} (+{:.3})", seq.percent, seq.max_error_pct)
            } else {
                format!("{:.2}", seq.percent)
            };
            let texts = [
                seq.sequence.clone(),
                thousands(seq.count as i128),
                percent,
                sequence_source(seq),
            ];
            let mut spans = vec![];
            for (c, text) in texts.into_iter().enumerate() {
                if c > 0 {
                    spans.push(Span::from(SEPARATOR).dim());
                }
                spans.push(Span::from(cell(c, text)));
            }
            let line = Line::from(spans);
            if position == app.sequence_row {
                line.add_modifier(Modifier::REVERSED)
            } else {
                line
            }
        })
        .collect();
    frame.render_widget(Paragraph::new(lines), body);
}

/// The source of a sequence with how it matches, such as
/// "Nextera (reverse, 32 bp)".
fn sequence_source(seq: &OverrepresentedSequence) -> String {
    let Some(matched) = &seq.matched else {
        return seq.source.clone();
    };
    let mismatches = match matched.mismatches {
        0 => String::new(),
        1 => String::from(", 1 mismatch"),
        n => format!(", {n} mismatches"),
    };
    format!(
        "{} ({}, {} bp{})",
        seq.source, matched.strand, matched.overlap, mismatches
    )
}

/// A line of a chart, named in the legend or not.
pub(super) struct Series {
    pub(super) name: Option<String>,
    pub(super) points: Vec<(f64, f64)>,
    pub(super) color: Color,
    pub(super) marker: Marker,
}

impl Series {
    pub(super) fn named(name: &str, points: Vec<(f64, f64)>, color: Color) -> Self {
        Self {
            name: Some(name.to_string()),
            points,
            color,
            marker: Marker::Braille,
        }
    }

    pub(super) fn unnamed(points: Vec<(f64, f64)>, color: Color) -> Self {
        Self {
            name: None,
            points,
            color,
            marker: Marker::Braille,
        }
    }

    pub(super) fn marker(mut self, marker: Marker) -> Self {
        self.marker = marker;
        self
    }
}

/// Lines of [series] on shared axes starting at [min_y], or at the lowest
/// value when none, under a legend of the named series.
pub(super) fn line_chart(
    frame: &mut Frame,
    area: Rect,
    series: &[Series],
    x_title: &str,
    y_title: &str,
    min_y: Option<f64>,
    colors: &Colors,
) {
    let all = || series.iter().flat_map(|s| s.points.iter());
    if all().next().is_none() {
        placeholder(frame, area, "No values to plot.");
        return;
    }
    let [legend, area] = Layout::vertical([Constraint::Length(1), Constraint::Min(2)]).areas(area);
    let mut key = vec![Span::from(" ")];
    for s in series {
        if let Some(name) = &s.name {
            let symbol = if s.marker == Marker::Dot {
                "┅"
            } else {
                "━"
            };
            key.push(Span::from(symbol).fg(s.color));
            key.push(Span::from(format!(" {name}  ")));
        }
    }
    frame.render_widget(Paragraph::new(Line::from(key)), legend);
    let bounds = |values: Vec<f64>| {
        let low = values.iter().copied().fold(f64::INFINITY, f64::min);
        let high = values.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        if high > low {
            [low, high]
        } else {
            [low, low + 1.0]
        }
    };
    let x = bounds(all().map(|p| p.0).collect());
    let mut y = bounds(all().map(|p| p.1).collect());
    if let Some(min) = min_y {
        y[0] = min.min(y[0]);
    }
    let labels = |[low, high]: [f64; 2]| {
        let mut middle = (low + high) / 2.0;
        // Whole-number axes keep a whole middle tick.
        if low.fract() == 0.0 && high.fract() == 0.0 && high - low >= 2.0 {
            middle = middle.round();
        }
        [low, middle, high]
            .into_iter()
            .map(axis_number)
            .collect::<Vec<_>>()
    };
    let datasets: Vec<Dataset> = series
        .iter()
        .map(|s| {
            Dataset::default()
                .marker(s.marker)
                .graph_type(GraphType::Line)
                .style(Style::new().fg(s.color))
                .data(&s.points)
        })
        .collect();
    let axis_style = Style::new().fg(colors.axis);
    let chart = Chart::new(datasets)
        .x_axis(
            Axis::default()
                .title(Line::from(x_title).dim())
                .bounds(x)
                .labels(labels(x))
                .style(axis_style),
        )
        .y_axis(
            Axis::default()
                .title(Line::from(y_title).dim())
                .bounds(y)
                .labels(labels(y))
                .style(axis_style),
        )
        .legend_position(None);
    frame.render_widget(chart, area);
}

/// Points of a per-position statistic of [sample].
pub(super) fn position_points(
    sample: &ReadSample,
    value: fn(&segul_core::stats::fastq::report::PositionSummary) -> f64,
) -> Points {
    let positions = &sample.report.positions;
    Points {
        x: positions.iter().map(|p| p.start as f64).collect(),
        y: positions.iter().map(value).collect(),
    }
}

#[cfg(test)]
mod test {
    use super::*;

    use segul_core::stats::fastq::adapters::{MatchStrand, SequenceMatch};

    #[test]
    fn test_sequence_source() {
        let mut seq = OverrepresentedSequence {
            sequence: String::from("ACGT"),
            count: 2,
            percent: 1.0,
            max_error_pct: 0.0,
            source: String::from("Primer"),
            matched: None,
        };
        assert_eq!(sequence_source(&seq), "Primer");
        seq.matched = Some(SequenceMatch {
            name: String::from("Primer"),
            strand: MatchStrand::Reverse,
            overlap: 32,
            mismatches: 1,
        });
        assert_eq!(sequence_source(&seq), "Primer (reverse, 32 bp, 1 mismatch)");
    }
}
