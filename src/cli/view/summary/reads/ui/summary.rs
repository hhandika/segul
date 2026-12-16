//! Draws the sample list and the summary section of the reads viewer.

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Paragraph};
use segul_core::color::best_text_on;
use segul_core::stats::fastq::qc::QcStatus;

use super::super::super::ui::{
    accent, bar, first_visible_column, last_visible_column, scale, selected_bar, truncate,
};
use super::super::app::{App, SummaryView, column_label, keep_visible};
use super::super::metric::{ReadMetric, compact};
use super::{Colors, DOT, HEAT, SEPARATOR, name_width};
use crate::cli::view::align::palette::{is_truecolor, to_color};

/// Every listed sample with its status, reads, and Q30 share.
pub(super) fn render_list(frame: &mut Frame, area: Rect, app: &mut App, colors: &Colors) {
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .title(format!(" Samples ({}) ", app.samples.len()))
        .title_bottom(Line::from(" / filter · o sort ").dim());
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let filter = app.filtering || !app.query.is_empty();
    let [head, rows] = Layout::vertical([
        Constraint::Length(if filter { 2 } else { 1 }),
        Constraint::Min(1),
    ])
    .areas(inner);
    let mut head_lines = vec![Line::from(format!(" {}", app.sort.describe(app.ascending))).dim()];
    if filter {
        let cursor = if app.filtering { "▏" } else { "" };
        head_lines.push(Line::from(vec![
            Span::from(" / ").fg(accent()),
            Span::from(format!("{}{cursor}", app.query)),
        ]));
    }
    frame.render_widget(Paragraph::new(head_lines), head);
    if app.view.is_empty() {
        frame.render_widget(Paragraph::new(" No samples match").dim(), rows);
        return;
    }
    let position = app.view.iter().position(|&i| i == app.open).unwrap_or(0);
    keep_visible(
        &mut app.list_offset,
        position,
        rows.height as usize,
        app.view.len(),
    );
    let name_width = (rows.width as usize).saturating_sub(16);
    let lines: Vec<Line> = app
        .view
        .iter()
        .skip(app.list_offset)
        .take(rows.height as usize)
        .map(|&i| {
            let sample = &app.samples[i];
            let text = format!(
                " {:name_width$} {:>6} {:>5.1}",
                truncate(sample.name(), name_width),
                compact(sample.metrics().read_count as f64),
                sample.metrics().q30_pct
            );
            let line = Line::from(vec![
                Span::from(format!(" {DOT}")).fg(colors.status(sample.status)),
                Span::from(text),
            ]);
            if i == app.open {
                line.add_modifier(Modifier::REVERSED)
            } else {
                line
            }
        })
        .collect();
    frame.render_widget(Paragraph::new(lines), rows);
}

pub(super) fn render_summary(frame: &mut Frame, area: Rect, app: &mut App, colors: &Colors) {
    let checks = check_lines(app, colors, area.width);
    let [controls, samples, checks_area] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(3),
        Constraint::Length(checks.len() as u16),
    ])
    .areas(area);
    let mut spans = vec![Span::from(" ")];
    for (i, view) in [SummaryView::Bars, SummaryView::Table, SummaryView::Heatmap]
        .into_iter()
        .enumerate()
    {
        if i > 0 {
            spans.push(Span::from(" │ ").dim());
        }
        spans.push(if view == app.summary_view {
            Span::from(view.label()).fg(accent()).bold()
        } else {
            Span::from(view.label()).dim()
        });
    }
    spans.push(Span::from("  v view").dim());
    match (app.summary_view, app.metric()) {
        (SummaryView::Bars, Some(metric)) => {
            spans.push(Span::from("   ◀ ").dim());
            spans.push(Span::from(metric.label()).bold());
            spans.push(Span::from(" ▶  ← → metric").dim());
        }
        (_, _) => {
            let order = match app.table_sort {
                Some((c, true)) => format!("sorted by {}, highest first", column_label(c)),
                Some((c, false)) => format!("sorted by {}, lowest first", column_label(c)),
                None => String::from("list order"),
            };
            spans.push(Span::from(format!("   {order} · ← → column · s sort")).dim());
        }
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), controls);
    if app.view.is_empty() {
        frame.render_widget(
            Paragraph::new(" No samples match the filter.").dim(),
            samples,
        );
    } else {
        match app.summary_view {
            SummaryView::Bars => render_summary_bars(frame, samples, app, colors),
            SummaryView::Table => render_summary_table(frame, samples, app, colors, false),
            SummaryView::Heatmap => render_summary_table(frame, samples, app, colors, true),
        }
    }
    frame.render_widget(Paragraph::new(checks), checks_area);
}

pub(super) fn render_summary_bars(frame: &mut Frame, area: Rect, app: &mut App, colors: &Colors) {
    let Some(metric) = app.metric() else {
        return;
    };
    let rows = app.summary_rows();
    let open = rows.iter().position(|&i| i == app.open).unwrap_or(0);
    app.page_rows = area.height as usize;
    keep_visible(
        &mut app.summary_offset,
        open,
        area.height as usize,
        rows.len(),
    );
    let value = |i: usize| metric.value_of(app.samples[i].metrics()).unwrap_or(0.0);
    let largest = rows.iter().map(|&i| value(i)).fold(0.0, f64::max);
    let name_width = name_width(rows.iter().map(|&i| app.samples[i].name()));
    let texts: Vec<String> = rows.iter().map(|&i| metric.short(value(i))).collect();
    let value_width = texts.iter().map(|t| t.len()).max().unwrap_or(1);
    let bar_width = (area.width as usize).saturating_sub(name_width + value_width + 7);
    let lines: Vec<Line> = rows
        .iter()
        .zip(&texts)
        .enumerate()
        .skip(app.summary_offset)
        .take(area.height as usize)
        .map(|(position, (&i, text))| {
            let sample = &app.samples[i];
            let cells = bar(value(i), largest, bar_width);
            let pad = " ".repeat(bar_width.saturating_sub(cells.chars().count()) + 1);
            let label = Span::from(format!(
                " {:name_width$} ",
                truncate(sample.name(), name_width)
            ));
            let text = Span::from(format!("{text:>value_width$}"));
            let dot = Span::from(format!(" {DOT}")).fg(colors.status(sample.status));
            // Reversing the whole line would hide the bar, so only the
            // label and value are reversed.
            if position == open {
                Line::from(vec![
                    dot,
                    label.add_modifier(Modifier::REVERSED),
                    Span::from(cells).style(selected_bar()),
                    Span::from(pad),
                    text.add_modifier(Modifier::REVERSED),
                ])
            } else {
                Line::from(vec![
                    dot,
                    label,
                    Span::from(cells).fg(accent()),
                    Span::from(pad),
                    text,
                ])
            }
        })
        .collect();
    frame.render_widget(Paragraph::new(lines), area);
}

/// Every metric of every listed sample, colored by status in columns with
/// a check, or as a [heatmap] scaled per column.
pub(super) fn render_summary_table(
    frame: &mut Frame,
    area: Rect,
    app: &mut App,
    colors: &Colors,
    heatmap: bool,
) {
    let [header, body, legend] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(1),
        Constraint::Length(1),
    ])
    .areas(area);
    let rows = app.summary_rows();
    let open = rows.iter().position(|&i| i == app.open).unwrap_or(0);
    app.page_rows = body.height as usize;
    keep_visible(
        &mut app.summary_offset,
        open,
        body.height as usize,
        rows.len(),
    );
    let name_width = name_width(rows.iter().map(|&i| app.samples[i].name()));
    let columns = ReadMetric::TABLE.len() + 1;
    let text_of = |i: usize, c: usize| -> String {
        match c {
            0 => format!("{DOT} {}", app.samples[i].status.label()),
            c => {
                let metric = ReadMetric::TABLE[c - 1];
                metric
                    .value_of(app.samples[i].metrics())
                    .map_or_else(|| String::from("-"), |v| metric.exact(v))
            }
        }
    };
    let widths: Vec<usize> = (0..columns)
        .map(|c| {
            let longest = rows
                .iter()
                .map(|&i| text_of(i, c).chars().count())
                .max()
                .unwrap_or(1);
            (longest + 1).max(column_label(c).chars().count() + 1) + 2
        })
        .collect();
    let used = name_width + 2;
    let first = first_visible_column(&widths, used, area.width as usize, app.column);
    let last = last_visible_column(&widths, used, area.width as usize, first);
    let mut head = vec![Span::from(format!(" {:name_width$} ", "Sample")).bold()];
    for (c, width) in widths.iter().enumerate().take(last + 1).skip(first) {
        let arrow = match app.table_sort {
            Some((s, true)) if s == c => "↓",
            Some((s, false)) if s == c => "↑",
            _ => "",
        };
        let label = format!(
            "{:>width$} ",
            format!("{arrow}{}", column_label(c)),
            width = width - 2
        );
        head.push(Span::from(SEPARATOR).dim());
        head.push(if c == app.column {
            Span::from(label).fg(accent()).bold()
        } else {
            Span::from(label).bold()
        });
    }
    frame.render_widget(Paragraph::new(Line::from(head)), header);
    let ranges: Vec<Option<(f64, f64)>> = (0..columns)
        .map(|c| {
            rows.iter()
                .filter_map(|&i| app.summary_value(i, c))
                .fold(None, |range, v| {
                    Some(range.map_or((v, v), |(lo, hi): (f64, f64)| (lo.min(v), hi.max(v))))
                })
        })
        .collect();
    let truecolor = is_truecolor();
    let lines: Vec<Line> = rows
        .iter()
        .enumerate()
        .skip(app.summary_offset)
        .take(body.height as usize)
        .map(|(position, &i)| {
            let sample = &app.samples[i];
            let selected = position == open;
            let name = Span::from(format!(
                " {:name_width$} ",
                truncate(sample.name(), name_width)
            ));
            let mut spans = vec![if selected {
                name.add_modifier(Modifier::REVERSED)
            } else {
                name
            }];
            for c in first..=last {
                spans.push(Span::from(SEPARATOR).dim());
                let width = widths[c] - 2;
                let text = format!("{:>width$} ", text_of(i, c));
                let value = app.summary_value(i, c);
                let span = match (c, value, ranges[c]) {
                    (0, _, _) => Span::from(text).fg(colors.status(sample.status)),
                    (_, Some(v), Some((lo, hi))) if heatmap => {
                        let color = app.colormap.at(scale(v, lo, hi));
                        Span::from(text)
                            .bg(to_color(color, truecolor))
                            .fg(to_color(best_text_on(color), truecolor))
                    }
                    (_, Some(v), _) => match ReadMetric::TABLE[c - 1].rule() {
                        Some(rule) => Span::from(text).fg(colors.status(rule.status_of(v))),
                        None => Span::from(text),
                    },
                    _ => Span::from(text).dim(),
                };
                spans.push(if selected && !heatmap {
                    span.add_modifier(Modifier::REVERSED)
                } else {
                    span
                });
            }
            Line::from(spans)
        })
        .collect();
    frame.render_widget(Paragraph::new(lines), body);
    let key = if heatmap {
        let mut key = vec![Span::from(" low ").dim()];
        key.extend(
            app.colormap
                .stops(8)
                .into_iter()
                .map(|color| Span::from(HEAT).fg(to_color(color, truecolor))),
        );
        key.push(Span::from(" high · scaled per column").dim());
        key
    } else {
        let mut key = vec![Span::from(" ")];
        for status in [QcStatus::Pass, QcStatus::Warn, QcStatus::Fail] {
            key.push(Span::from(DOT).fg(colors.status(status)));
            key.push(Span::from(format!(" {}  ", status.label())).dim());
        }
        key.push(Span::from("Values colored by their check").dim());
        key
    };
    frame.render_widget(Paragraph::new(Line::from(key)), legend);
}

/// Checks of the open sample under a heading, one colored item each,
/// wrapped between items to fit [width].
pub(super) fn check_lines(app: &App, colors: &Colors, width: u16) -> Vec<Line<'static>> {
    let sample = app.open_sample();
    let mut lines = vec![Line::from(vec![
        Span::from(format!(" Checks for {}", sample.name())).bold(),
        Span::from(" · c ranges").dim(),
    ])];
    let mut line: Vec<Span> = vec![];
    let mut used = 0;
    for check in &sample.checks {
        let text = format!(" {}: {}  ", check.name, check.value_text());
        let item = text.chars().count() + 2;
        if used > 0 && used + item > width as usize {
            lines.push(Line::from(std::mem::take(&mut line)));
            used = 0;
        }
        line.push(Span::from(format!(" {DOT}")).fg(colors.status(check.status)));
        line.push(Span::from(text));
        used += item;
    }
    lines.push(Line::from(line));
    lines
}
