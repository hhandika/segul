//! Draws the overview plot above the tree.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Style;
use segul_core::core::tree::overview::{OverviewKind, OverviewPlot, overview_plot};

use super::super::app::App;
use super::{BARS, TreePalette};
use crate::cli::view::truncate;

// Mean tip distance from the root for runs of rows, as bars two cells tall,
// then a line marking the rows in view.
pub(super) fn render_overview(buf: &mut Buffer, area: Rect, app: &mut App, palette: &TreePalette) {
    let width = area.width as usize;
    let mode = app.overview_mode;
    let aligns = mode.aligns_with(app.scale);
    // Plots along the tree get a bar per column of the zoomed tree, so they
    // stay sharp when zoomed. The others fit the strip, less the y-axis.
    let y_axis = if mode == OverviewKind::Profile {
        String::new()
    } else {
        overview_y_axis(app, mode)
    };
    let bins = if aligns {
        app.virtual_cols().max(width)
    } else {
        width.saturating_sub(y_axis.chars().count() + 2).max(1)
    };
    let is_fresh = matches!(
        &app.overview,
        Some((w, v, m, _)) if *w == bins && *v == app.layout_version && *m == mode
    );
    if !is_fresh {
        let strip = overview_plot(&app.view, mode, bins, app.scale);
        app.overview = Some((bins, app.layout_version, mode, strip));
    }
    let Some((_, _, _, strip)) = &app.overview else {
        return;
    };
    let draw = |buf: &mut Buffer, x: usize, value: f64, is_profile: bool| {
        // The profile shows every run of rows, at least one eighth.
        let level = (value * 16.0).round() as usize;
        let level = if is_profile {
            level.clamp(1, 16)
        } else {
            level.min(16)
        };
        let top = if level > 8 { BARS[level - 8] } else { ' ' };
        let bottom = BARS[level.min(8)];
        let col = area.x + x as u16;
        buf[(col, area.y)].set_char(top).set_fg(palette.tertiary);
        buf[(col, area.y + 1)]
            .set_char(bottom)
            .set_fg(palette.tertiary);
    };
    // Where the y-axis goes: after the tips for plots along the tree, at
    // the end of the bars otherwise.
    let axis_x = if aligns {
        let offset = app.areas.canvas.x as isize - area.x as isize;
        let span = strip.hi - strip.lo;
        for x in 0..width {
            let col = x as isize - offset;
            if col < 0 {
                continue;
            }
            let at = app.x_at(col as f64);
            if span <= 0.0 || at < strip.lo || at > strip.hi {
                continue;
            }
            let bin = (((at - strip.lo) / span) * bins as f64) as usize;
            draw(buf, x, strip.bars[bin.min(bins - 1)], false);
        }
        (offset + app.column(strip.hi) + 1).clamp(0, width as isize) as usize
    } else {
        for (x, &value) in strip.bars.iter().enumerate().take(width) {
            draw(buf, x, value, mode == OverviewKind::Profile);
        }
        strip.bars.len().min(width)
    };
    if mode != OverviewKind::Profile {
        render_y_axis(buf, area, axis_x, strip, &y_axis);
        render_overview_labels(
            buf,
            Rect {
                y: area.y + 2,
                height: 1,
                ..area
            },
            app,
            strip,
            aligns,
        );
        return;
    }
    let rows = app.view.row_count().max(1);
    let from = app.top_row * width / rows;
    let to = ((app.top_row + app.canvas_rows).min(rows) * width).div_ceil(rows);
    let y = area.y + 2;
    for x in 0..width {
        let cell = &mut buf[(area.x + x as u16, y)];
        if x >= from && x < to.max(from + 1) {
            cell.set_char('━').set_fg(palette.accent);
        } else {
            cell.set_char('─').set_style(Style::new().dim());
        }
    }
}

// The y-axis title for `mode`, as wide as the label it draws, so the strip
// can keep room for it.
pub(super) fn overview_y_axis(app: &App, mode: OverviewKind) -> String {
    match &app.overview {
        Some((_, _, m, strip)) if *m == mode => y_axis_title(strip),
        // Room for a typical title until the plot is made.
        _ => String::from("000 Branches"),
    }
}

pub(super) fn y_axis_title(strip: &OverviewPlot) -> String {
    let scale = if strip.y_log { ", log" } else { "" };
    format!("{} {}{scale}", format_axis_value(strip.y_hi), strip.y_label)
}

// The y-axis beside the bars at column `x`: the top value and title on the
// top line, 0 on the bottom line.
pub(super) fn render_y_axis(
    buf: &mut Buffer,
    area: Rect,
    x: usize,
    strip: &OverviewPlot,
    title: &str,
) {
    let width = area.width as usize;
    let full = if strip.y_label.is_empty() {
        title.to_string()
    } else {
        y_axis_title(strip)
    };
    let value = format_axis_value(strip.y_hi);
    let fits = |text: &str| x + 1 + text.chars().count() <= width;
    // The title after the tips when it fits, else the top value alone, else
    // the title kept in view when the tips are past the right edge.
    let (x, title) = if fits(&full) {
        (x, full)
    } else if fits(&value) {
        (x, value)
    } else {
        (x.min(width.saturating_sub(full.chars().count() + 1)), full)
    };
    let style = Style::new().dim();
    let room = width.saturating_sub(x);
    // Clears bars under the axis when it is kept in view.
    for col in x..width {
        for y in [area.y, area.y + 1] {
            buf[(area.x + col as u16, y)]
                .set_char(' ')
                .set_style(Style::new());
        }
    }
    buf.set_stringn(area.x + x as u16, area.y, format!("┤{title}"), room, style);
    buf.set_stringn(area.x + x as u16, area.y + 1, "┤0", room, style);
}

// Whole numbers for counts, a few significant digits for densities.
pub(super) fn format_axis_value(value: f64) -> String {
    if value >= 10.0 || value == value.round() {
        format!("{value:.0}")
    } else if value >= 1.0 {
        format!("{value:.1}")
    } else {
        let digits = (-value.log10().floor()) as usize + 1;
        format!("{value:.digits$}")
    }
}

// The plot's name in the middle, with its range at both ends unless it
// lines up with the tree, whose rulers show the positions.
pub(super) fn render_overview_labels(
    buf: &mut Buffer,
    area: Rect,
    app: &App,
    strip: &OverviewPlot,
    aligns: bool,
) {
    let width = area.width as usize;
    let style = Style::new().dim();
    let mode = app.overview_mode;
    let title = if strip.note.is_empty() {
        mode.name().to_string()
    } else {
        format!("{} · {}", mode.name(), strip.note)
    };
    if aligns {
        let title = truncate(&title, width);
        let start = width.saturating_sub(title.chars().count()) / 2;
        buf.set_stringn(area.x + start as u16, area.y, &title, width, style);
        return;
    }
    let (lo, hi) = (strip.lo, strip.hi);
    let format = |v: f64| {
        let digits = if v.abs() >= 100.0 {
            0
        } else if v.abs() >= 1.0 {
            2
        } else {
            3
        };
        format!("{v:.digits$}")
    };
    let plot_width = strip.bars.len().min(width);
    let (left, right) = (format(lo), format(hi));
    buf.set_stringn(area.x, area.y, &left, plot_width, style);
    let right_x = plot_width.saturating_sub(right.chars().count());
    buf.set_stringn(
        area.x + right_x as u16,
        area.y,
        &right,
        plot_width - right_x,
        style,
    );
    let room = plot_width.saturating_sub(left.chars().count() + right.chars().count() + 2);
    let title = truncate(&title, room);
    let start = plot_width.saturating_sub(title.chars().count()) / 2;
    buf.set_stringn(area.x + start as u16, area.y, &title, room, style);
}
