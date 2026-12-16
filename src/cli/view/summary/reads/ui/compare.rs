//! Draws comparisons of samples in the reads viewer.

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use super::super::super::ui::{scale, truncate};
use super::super::app::{App, SpreadView};
use super::super::metric::ReadSample;
use super::super::spread::{Points, SampleMatrix, SampleSpread};
use super::sections::{Series, line_chart};
use super::{Colors, HEAT, axis_number, name_width, placeholder};
use crate::cli::view::align::palette::{is_truecolor, to_color};

/// Points of a chart comparing samples.
pub(super) struct Comparison {
    pub(super) points: fn(&ReadSample) -> Points,
    /// Histograms of reads, compared as shares in a band or heatmap since
    /// depths differ. X values a sample lacks count as zero.
    pub(super) is_count: bool,
    pub(super) x_title: &'static str,
    pub(super) y_title: &'static str,
}

/// Chosen samples as lines in small reports, and every listed sample as
/// a band or heatmap in larger ones.
pub(super) fn render_comparison(
    frame: &mut Frame,
    area: Rect,
    app: &App,
    colors: &Colors,
    comparison: &Comparison,
) {
    if app.is_overlay() {
        if app.compared.is_empty() {
            placeholder(frame, area, "No samples chosen. Press x to choose some.");
            return;
        }
        let series: Vec<Series> = app
            .compared
            .iter()
            .map(|&i| {
                let sample = &app.samples[i];
                Series::named(
                    sample.name(),
                    (comparison.points)(sample).pairs(),
                    colors.series_at(i),
                )
            })
            .collect();
        let min_y = (!comparison.is_count).then_some(0.0);
        line_chart(
            frame,
            area,
            &series,
            comparison.x_title,
            comparison.y_title,
            min_y,
            colors,
        );
        return;
    }
    if app.view.is_empty() {
        placeholder(frame, area, "No samples match the filter.");
        return;
    }
    let points: Vec<Points> = app
        .view
        .iter()
        .map(|&i| {
            let points = (comparison.points)(&app.samples[i]);
            if comparison.is_count {
                points.shares()
            } else {
                points
            }
        })
        .collect();
    let y_title = if comparison.is_count {
        format!("{} (%)", comparison.y_title)
    } else {
        comparison.y_title.to_string()
    };
    let matrix = SampleMatrix::of(&points, comparison.is_count);
    match app.spread_view {
        SpreadView::Band => {
            let spread = SampleSpread::of(&matrix);
            let line = |y: &[f64]| -> Vec<(f64, f64)> {
                spread.x.iter().copied().zip(y.iter().copied()).collect()
            };
            let mut series = vec![
                Series::named("10th to 90th", line(&spread.p10), colors.axis),
                Series::unnamed(line(&spread.p90), colors.axis),
                Series::named("Middle half", line(&spread.q1), colors.series_at(4)),
                Series::unnamed(line(&spread.q3), colors.series_at(4)),
                Series::named("Median", line(&spread.median), colors.series_at(0)),
            ];
            for (n, &row) in spread.outliers.iter().enumerate() {
                let pairs = points[row].pairs();
                series.push(if n == 0 {
                    Series::named("Outliers", pairs, colors.outlier)
                } else {
                    Series::unnamed(pairs, colors.outlier)
                });
            }
            if let Some(row) = app.view.iter().position(|&i| i == app.open) {
                series.push(Series::named(
                    app.open_sample().name(),
                    points[row].pairs(),
                    colors.open,
                ));
            }
            line_chart(
                frame,
                area,
                &series,
                comparison.x_title,
                &y_title,
                Some(0.0),
                colors,
            );
        }
        SpreadView::Heatmap => render_spread_heatmap(frame, area, app, &matrix, comparison),
    }
}

/// One row per listed sample, one cell per x range, colored by value.
pub(super) fn render_spread_heatmap(
    frame: &mut Frame,
    area: Rect,
    app: &App,
    matrix: &SampleMatrix,
    comparison: &Comparison,
) {
    let [body, legend] = Layout::vertical([Constraint::Min(1), Constraint::Length(1)]).areas(area);
    let name_width = name_width(app.view.iter().map(|&i| app.samples[i].name()));
    let cells = (body.width as usize)
        .saturating_sub(name_width + 3)
        .min(matrix.x.len())
        .max(1);
    let largest = matrix.max_value();
    let truecolor = is_truecolor();
    let open = app.view.iter().position(|&i| i == app.open).unwrap_or(0);
    let rows = body.height as usize;
    // Keeps the open sample in view without state of its own.
    let offset = open.saturating_sub(rows.saturating_sub(1));
    let lines: Vec<Line> = app
        .view
        .iter()
        .zip(&matrix.values)
        .enumerate()
        .skip(offset)
        .take(rows)
        .map(|(position, (&i, values))| {
            let name = Span::from(format!(
                " {:name_width$} ",
                truncate(app.samples[i].name(), name_width)
            ));
            let mut spans = vec![if position == open {
                name.add_modifier(Modifier::REVERSED)
            } else {
                name
            }];
            for cell in 0..cells {
                let from = cell * values.len() / cells;
                let to = ((cell + 1) * values.len() / cells).max(from + 1);
                let present: Vec<f64> = values[from..to].iter().flatten().copied().collect();
                spans.push(if present.is_empty() {
                    Span::from("·").dim()
                } else {
                    let mean = present.iter().sum::<f64>() / present.len() as f64;
                    let color = app.colormap.at(scale(mean, 0.0, largest));
                    Span::from(HEAT).fg(to_color(color, truecolor))
                });
            }
            Line::from(spans)
        })
        .collect();
    frame.render_widget(Paragraph::new(lines), body);
    let mut key = vec![Span::from(" 0 ").dim()];
    key.extend(
        app.colormap
            .stops(8)
            .into_iter()
            .map(|color| Span::from(HEAT).fg(to_color(color, truecolor))),
    );
    let range = match (matrix.x.first(), matrix.x.last()) {
        (Some(first), Some(last)) => format!(
            " · {} from {} to {}",
            comparison.x_title,
            axis_number(*first),
            axis_number(*last)
        ),
        _ => String::new(),
    };
    key.push(Span::from(format!(" {}{range}", axis_number(largest))).dim());
    frame.render_widget(Paragraph::new(Line::from(key)), legend);
}
