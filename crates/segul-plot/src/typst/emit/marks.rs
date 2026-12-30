//! Draws the bars, boxes, lines, and heatmaps of a chart.

use std::fmt::Write;
use std::ops::Range;

use super::LayoutBox;
use super::axes::{
    emit_centered_text, emit_left_text, emit_legend, emit_numeric_grid_and_ticks, emit_right_text,
    emit_title_and_axes_titles, emit_x_categories,
};
use crate::color::ui::ChartTokens;
use crate::color::{Rgb, best_text_on};
use crate::layout::{
    AXIS_TITLE_SIZE, BAR_RADIUS, CHAR_WIDTH, COLORBAR_SPACE, COLORBAR_WIDTH, MAX_ANNOTATED_CELLS,
    MAX_LABEL_CHARS, MIN_LABEL_PT, PX_TO_PT, X_LABEL_AREA, Y_LABEL_AREA, fit_labels, format_tick,
    padded_range, truncate_label, x_label_area, y_axis_range,
};
use crate::spec::{ChartKind, LegendPosition, PlotSpec};
use crate::typst::markup::{
    hline as emit_hline, num as fmt, rgb as typst_rgb, rgba as typst_rgba, vline as emit_vline,
};

/// Color, width, and dash of a line series.
pub(super) struct LineStroke {
    pub(super) color: Rgb,
    pub(super) width_pt: f64,
    pub(super) dashed: bool,
}

/// Bands behind the plot area, clipped to the y range.
pub(super) fn emit_zones(
    out: &mut String,
    spec: &PlotSpec,
    layout: &LayoutBox,
    y_range: &Range<f64>,
) {
    for zone in &spec.zones {
        let low = zone.from.min(zone.to).max(y_range.start);
        let high = zone.from.max(zone.to).min(y_range.end);
        if !(low.is_finite() && high.is_finite()) || high <= low {
            continue;
        }
        let top = layout.map_y(high, y_range);
        let bottom = layout.map_y(low, y_range);
        let _ = writeln!(
            out,
            "#place(top + left, dx: {}pt, dy: {}pt, rect(width: {}pt, height: {}pt, fill: {}, stroke: none))",
            fmt(layout.plot_left),
            fmt(top),
            fmt(layout.plot_w()),
            fmt(bottom - top),
            typst_rgba(zone.color, zone.opacity.clamp(0.0, 1.0))
        );
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn emit_line_band(
    out: &mut String,
    layout: &LayoutBox,
    x_range: &Range<f64>,
    y_range: &Range<f64>,
    xs: &[f64],
    lower: &[f64],
    upper: &[f64],
    color: Rgb,
) {
    let mut segment: Vec<(f64, f64, f64)> = Vec::new();
    let flush = |out: &mut String, seg: &mut Vec<(f64, f64, f64)>| {
        if seg.len() >= 2 {
            let mut parts = Vec::with_capacity(seg.len() * 2 + 1);
            for (i, (px, _, py_hi)) in seg.iter().enumerate() {
                if i == 0 {
                    parts.push(format!("curve.move(({}pt, {}pt))", fmt(*px), fmt(*py_hi)));
                } else {
                    parts.push(format!("curve.line(({}pt, {}pt))", fmt(*px), fmt(*py_hi)));
                }
            }
            for (px, py_lo, _) in seg.iter().rev() {
                parts.push(format!("curve.line(({}pt, {}pt))", fmt(*px), fmt(*py_lo)));
            }
            parts.push("curve.close()".to_string());
            let _ = writeln!(
                out,
                "#place(top + left, dx: 0pt, dy: 0pt, curve(fill: {}, stroke: none, {}))",
                typst_rgba(color, 0.2),
                parts.join(", ")
            );
        }
        seg.clear();
    };

    for ((x, lo), hi) in xs.iter().zip(lower).zip(upper) {
        if x.is_finite() && lo.is_finite() && hi.is_finite() {
            segment.push((
                layout.map_x(*x, x_range),
                layout.map_y(*lo, y_range),
                layout.map_y(*hi, y_range),
            ));
        } else {
            flush(out, &mut segment);
        }
    }
    flush(out, &mut segment);
}

pub(super) fn emit_line_segments(
    out: &mut String,
    layout: &LayoutBox,
    x_range: &Range<f64>,
    y_range: &Range<f64>,
    xs: &[f64],
    ys: &[f64],
    stroke: &LineStroke,
) {
    let (line, stroke_pt) = (stroke.color, stroke.width_pt);
    let paint = if stroke.dashed {
        format!(
            "(paint: {}, thickness: {}pt, dash: \"dashed\")",
            typst_rgb(line),
            fmt(stroke_pt)
        )
    } else {
        format!("{}pt + {}", fmt(stroke_pt), typst_rgb(line))
    };
    let mut segment: Vec<(f64, f64)> = Vec::new();
    let flush = |out: &mut String, seg: &mut Vec<(f64, f64)>| {
        if seg.len() >= 2 {
            let parts: Vec<String> = seg
                .iter()
                .enumerate()
                .map(|(i, (px, py))| {
                    if i == 0 {
                        format!("curve.move(({}pt, {}pt))", fmt(*px), fmt(*py))
                    } else {
                        format!("curve.line(({}pt, {}pt))", fmt(*px), fmt(*py))
                    }
                })
                .collect();
            let _ = writeln!(
                out,
                "#place(top + left, dx: 0pt, dy: 0pt, curve(stroke: {}, {}))",
                paint,
                parts.join(", ")
            );
        } else if seg.len() == 1 {
            let (px, py) = seg[0];
            let r = stroke_pt;
            let _ = writeln!(
                out,
                "#place(top + left, dx: {}pt, dy: {}pt, circle(radius: {}pt, fill: {}, stroke: none))",
                fmt(px - r),
                fmt(py - r),
                fmt(r),
                typst_rgb(line)
            );
        }
        seg.clear();
    };

    for (x, y) in xs.iter().zip(ys) {
        if x.is_finite() && y.is_finite() {
            segment.push((layout.map_x(*x, x_range), layout.map_y(*y, y_range)));
        } else {
            flush(out, &mut segment);
        }
    }
    flush(out, &mut segment);
}

pub(super) fn emit_bars(
    out: &mut String,
    spec: &PlotSpec,
    width_pt: f64,
    height_pt: f64,
    tokens: &ChartTokens,
) {
    let stacked = spec.kind == ChartKind::StackedBar;
    let n_series = spec.series.len();
    let n_cats = spec.categories.len();
    let ys: Vec<f64> = if stacked {
        (0..n_cats)
            .map(|i| {
                spec.series
                    .iter()
                    .map(|s| s.y[i])
                    .filter(|y| y.is_finite())
                    .sum()
            })
            .collect()
    } else {
        spec.series
            .iter()
            .flat_map(|s| s.y.iter().copied())
            .collect()
    };
    let y_range = y_axis_range(spec, padded_range(&ys, true));
    let x_range = -0.5..(n_cats as f64 - 0.5);

    let scale = (width_pt / (f64::from(spec.style.width.max(1)) * PX_TO_PT)).clamp(0.55, 1.25);
    // Labels are drawn at `scale`, so they are measured in unscaled pixels.
    let px_w = (width_pt / (PX_TO_PT * scale)).round() as u32;
    let px_h = (height_pt / (PX_TO_PT * scale)).round() as u32;
    let x_area_pt = f64::from(x_label_area(&spec.categories, px_w, px_h)) * PX_TO_PT * scale;
    let layout = LayoutBox::new(
        spec,
        width_pt,
        height_pt,
        f64::from(Y_LABEL_AREA) * PX_TO_PT * scale,
        x_area_pt,
        16.0 * PX_TO_PT * scale,
    );

    emit_title_and_axes_titles(out, spec, &layout, tokens);
    emit_zones(out, spec, &layout, &y_range);
    emit_numeric_grid_and_ticks(out, &layout, None, &y_range, tokens);
    emit_x_categories(out, &layout, &spec.categories, px_w, tokens);

    let colors = spec.series_colors();
    let lines: Vec<Rgb> = colors.iter().map(|&c| tokens.line(c)).collect();
    let group_width = 0.8;
    let bar_width = if stacked {
        group_width
    } else {
        group_width / n_series as f64
    };
    let mut bases = vec![0.0; n_cats];
    let top_series: Vec<Option<usize>> = (0..n_cats)
        .map(|i| {
            spec.series
                .iter()
                .rposition(|s| s.y[i].is_finite() && s.y[i] != 0.0)
        })
        .collect();
    let radius_pt = BAR_RADIUS * PX_TO_PT * layout.scale;
    let stroke_pt = 0.75 * layout.scale;

    for (j, ((series, color), line)) in spec.series.iter().zip(&colors).zip(&lines).enumerate() {
        for (i, y) in series.y.iter().enumerate() {
            if !y.is_finite() {
                continue;
            }
            let center = i as f64;
            let (x0, x1, base, end) = if stacked {
                let base = bases[i];
                bases[i] += y;
                (
                    center - bar_width / 2.0,
                    center + bar_width / 2.0,
                    base,
                    base + *y,
                )
            } else {
                let x0 = center - group_width / 2.0 + bar_width * j as f64;
                (x0, x0 + bar_width, 0.0, *y)
            };
            let is_rounded = !stacked || top_series[i] == Some(j);
            emit_bar_rect(
                out,
                &layout,
                &x_range,
                &y_range,
                x0,
                x1,
                base,
                end,
                if is_rounded { radius_pt } else { 0.0 },
                *color,
                *line,
                stroke_pt,
            );
        }
    }

    if n_series > 1 && spec.legend != LegendPosition::Hidden {
        let entries: Vec<(String, Rgb, Rgb)> = spec
            .series
            .iter()
            .zip(colors)
            .zip(lines)
            .map(|((s, fill), line)| (s.name.clone(), fill, line))
            .collect();
        emit_legend(out, &layout, &entries, spec.legend, tokens);
    }
}

pub(super) fn emit_histogram(
    out: &mut String,
    spec: &PlotSpec,
    width_pt: f64,
    height_pt: f64,
    tokens: &ChartTokens,
) {
    let series = &spec.series[0];
    let x_range = padded_range(&series.x, false);
    let y_range = padded_range(&series.y, true);

    let scale = (width_pt / (f64::from(spec.style.width.max(1)) * PX_TO_PT)).clamp(0.55, 1.25);
    let layout = LayoutBox::new(
        spec,
        width_pt,
        height_pt,
        f64::from(Y_LABEL_AREA) * PX_TO_PT * scale,
        f64::from(X_LABEL_AREA) * PX_TO_PT * scale,
        16.0 * PX_TO_PT * scale,
    );

    emit_title_and_axes_titles(out, spec, &layout, tokens);
    emit_numeric_grid_and_ticks(out, &layout, Some(&x_range), &y_range, tokens);

    let color = spec.series_colors()[0];
    let line = tokens.line(color);
    let radius_pt = BAR_RADIUS * PX_TO_PT * layout.scale;
    let stroke_pt = 0.75 * layout.scale;

    for (edge, count) in series.x.windows(2).zip(&series.y) {
        if count.is_finite() {
            emit_bar_rect(
                out, &layout, &x_range, &y_range, edge[0], edge[1], 0.0, *count, radius_pt, color,
                line, stroke_pt,
            );
        }
    }
}

pub(super) fn emit_boxes(
    out: &mut String,
    spec: &PlotSpec,
    width_pt: f64,
    height_pt: f64,
    tokens: &ChartTokens,
) {
    let categories: Vec<String> = spec.boxes.iter().map(|b| b.label.clone()).collect();
    let values: Vec<f64> = spec
        .boxes
        .iter()
        .flat_map(|b| {
            let mut v = vec![b.lower_whisker, b.upper_whisker];
            v.extend(&b.outliers);
            v
        })
        .collect();
    let y_range = padded_range(&values, false);
    let x_range = -0.5..(categories.len() as f64 - 0.5);

    let scale = (width_pt / (f64::from(spec.style.width.max(1)) * PX_TO_PT)).clamp(0.55, 1.25);
    // Labels are drawn at `scale`, so they are measured in unscaled pixels.
    let px_w = (width_pt / (PX_TO_PT * scale)).round() as u32;
    let px_h = (height_pt / (PX_TO_PT * scale)).round() as u32;
    let x_area_pt = f64::from(x_label_area(&categories, px_w, px_h)) * PX_TO_PT * scale;
    let layout = LayoutBox::new(
        spec,
        width_pt,
        height_pt,
        f64::from(Y_LABEL_AREA) * PX_TO_PT * scale,
        x_area_pt,
        16.0 * PX_TO_PT * scale,
    );

    emit_title_and_axes_titles(out, spec, &layout, tokens);
    emit_numeric_grid_and_ticks(out, &layout, None, &y_range, tokens);
    emit_x_categories(out, &layout, &categories, px_w, tokens);

    let colors = spec.style.series_colors(spec.boxes.len());
    let half = 0.3;
    let cap = 0.15;
    let stroke_pt = 0.75 * layout.scale;
    let median_pt = 1.5 * layout.scale;
    let outlier_r = 2.25 * layout.scale;

    for (i, (b, color)) in spec.boxes.iter().zip(colors).enumerate() {
        let x = i as f64;
        let px = layout.map_x(x, &x_range);
        let px_l = layout.map_x(x - half, &x_range);
        let px_r = layout.map_x(x + half, &x_range);
        let cap_l = layout.map_x(x - cap, &x_range);
        let cap_r = layout.map_x(x + cap, &x_range);
        let py_low = layout.map_y(b.lower_whisker, &y_range);
        let py_q1 = layout.map_y(b.q1, &y_range);
        let py_med = layout.map_y(b.median, &y_range);
        let py_q3 = layout.map_y(b.q3, &y_range);
        let py_high = layout.map_y(b.upper_whisker, &y_range);

        emit_vline(out, px, py_q1, py_low, stroke_pt, tokens.axis);
        emit_vline(out, px, py_high, py_q3, stroke_pt, tokens.axis);
        emit_hline(out, cap_l, cap_r, py_low, stroke_pt, tokens.axis);
        emit_hline(out, cap_l, cap_r, py_high, stroke_pt, tokens.axis);

        let box_h = (py_q1 - py_q3).max(0.5);
        let _ = writeln!(
            out,
            "#place(top + left, dx: {}pt, dy: {}pt, rect(width: {}pt, height: {}pt, fill: {}, stroke: {}pt + {}))",
            fmt(px_l),
            fmt(py_q3),
            fmt((px_r - px_l).max(1.0)),
            fmt(box_h),
            typst_rgba(color, 0.75),
            fmt(stroke_pt),
            typst_rgb(tokens.axis)
        );
        emit_hline(out, px_l, px_r, py_med, median_pt, tokens.text);

        for outlier in &b.outliers {
            if outlier.is_finite() {
                let py_out = layout.map_y(*outlier, &y_range);
                let _ = writeln!(
                    out,
                    "#place(top + left, dx: {}pt, dy: {}pt, circle(radius: {}pt, fill: none, stroke: {}pt + {}))",
                    fmt(px - outlier_r),
                    fmt(py_out - outlier_r),
                    fmt(outlier_r),
                    fmt(stroke_pt),
                    typst_rgb(tokens.axis)
                );
            }
        }
    }
}

pub(super) fn emit_heatmap(
    out: &mut String,
    spec: &PlotSpec,
    width_pt: f64,
    height_pt: f64,
    tokens: &ChartTokens,
) {
    let heatmap = spec
        .heatmap
        .as_ref()
        .expect("Failed reading heatmap values");
    let (n_rows, n_cols) = (heatmap.rows.len(), heatmap.cols.len());
    let (min, max) = heatmap.range().unwrap_or((0.0, 1.0));
    let span = if max > min { max - min } else { 1.0 };

    let scale = (width_pt / (f64::from(spec.style.width.max(1)) * PX_TO_PT)).clamp(0.55, 1.25);
    let px_w = (width_pt / PX_TO_PT).round() as u32;
    let px_h = (height_pt / PX_TO_PT).round() as u32;
    let row_label_w = heatmap
        .rows
        .iter()
        .map(|l| l.chars().count().min(MAX_LABEL_CHARS))
        .max()
        .unwrap_or(0) as f64
        * f64::from(CHAR_WIDTH);
    let y_area_pt = (row_label_w + AXIS_TITLE_SIZE * 2.0) * PX_TO_PT * scale;
    let x_area_pt = f64::from(x_label_area(&heatmap.cols, px_w, px_h)) * PX_TO_PT * scale;
    let right_area_pt = f64::from(COLORBAR_SPACE) * PX_TO_PT * scale;
    let layout = LayoutBox::new(
        spec,
        width_pt,
        height_pt,
        y_area_pt,
        x_area_pt,
        right_area_pt,
    );

    emit_title_and_axes_titles(out, spec, &layout, tokens);

    let cell_w = layout.plot_w() / n_cols as f64;
    let cell_h = layout.plot_h() / n_rows as f64;
    let stroke_pt = 0.75 * layout.scale;
    let annotate = n_rows * n_cols <= MAX_ANNOTATED_CELLS;

    for row in 0..n_rows {
        let cy = layout.plot_top + row as f64 * cell_h;
        for col in 0..n_cols {
            let cx = layout.plot_left + col as f64 * cell_w;
            let value = heatmap.get(row, col);
            let fill = value.map(|v| spec.style.colormap_at((v - min) / span));
            let fill_color = fill.unwrap_or(tokens.missing);
            let _ = writeln!(
                out,
                "#place(top + left, dx: {}pt, dy: {}pt, rect(width: {}pt, height: {}pt, fill: {}, stroke: {}pt + {}))",
                fmt(cx),
                fmt(cy),
                fmt(cell_w),
                fmt(cell_h),
                typst_rgb(fill_color),
                fmt(stroke_pt),
                typst_rgb(tokens.background)
            );
            if fill.is_none() {
                let inset = (cell_w.min(cell_h) * 0.05).max(0.5);
                let _ = writeln!(
                    out,
                    "#place(top + left, dx: {}pt, dy: {}pt, rect(width: {}pt, height: {}pt, fill: none, stroke: {}pt + {}))",
                    fmt(cx + inset),
                    fmt(cy + inset),
                    fmt((cell_w - 2.0 * inset).max(1.0)),
                    fmt((cell_h - 2.0 * inset).max(1.0)),
                    fmt(stroke_pt),
                    typst_rgb(tokens.axis)
                );
            }
            if let (true, Some(v), Some(bg)) = (annotate, value, fill) {
                let text_color = best_text_on(bg);
                emit_centered_text(
                    out,
                    cx + cell_w * 0.5,
                    cy + cell_h * 0.5,
                    cell_w,
                    cell_h,
                    &format_tick(&v),
                    layout.label_pt,
                    text_color,
                    false,
                );
            }
        }
    }

    // Outer axis border around heatmap.
    let _ = writeln!(
        out,
        "#place(top + left, dx: {}pt, dy: {}pt, rect(width: {}pt, height: {}pt, fill: none, stroke: {}pt + {}))",
        fmt(layout.plot_left),
        fmt(layout.plot_top),
        fmt(layout.plot_w()),
        fmt(layout.plot_h()),
        fmt(stroke_pt),
        typst_rgb(tokens.axis)
    );

    emit_x_categories(out, &layout, &heatmap.cols, px_w, tokens);
    let label_box_w = (layout.plot_left - 8.0 * layout.scale).max(20.0);
    let row_room = (layout.plot_left - 5.0 * layout.scale - layout.axis_title_pt * 2.0).max(20.0);
    let fit = fit_labels(
        &heatmap.rows,
        layout.label_pt,
        MIN_LABEL_PT * layout.scale,
        cell_h,
        row_room,
    );
    let label_box_h = fit.size * 1.6;
    for (row, label) in heatmap.rows.iter().enumerate().step_by(fit.step) {
        let cy = layout.plot_top + (row as f64 + 0.5) * cell_h;
        emit_right_text(
            out,
            layout.plot_left - 5.0 * layout.scale,
            cy,
            label_box_w,
            label_box_h,
            &truncate_label(label),
            fit.size,
            tokens.text,
        );
    }

    emit_colorbar(out, &layout, spec, min, max, tokens);
}

pub(super) fn emit_colorbar(
    out: &mut String,
    layout: &LayoutBox,
    spec: &PlotSpec,
    min: f64,
    max: f64,
    tokens: &ChartTokens,
) {
    let cb_x = layout.plot_right + 18.0 * layout.scale;
    let cb_w = f64::from(COLORBAR_WIDTH) * PX_TO_PT * layout.scale;
    let cb_y = layout.plot_top;
    let cb_h = layout.plot_h();
    let stroke_pt = 0.75 * layout.scale;

    let stops: Vec<String> = spec
        .style
        .colormap_stops(16)
        .into_iter()
        .rev()
        .map(typst_rgb)
        .collect();
    let _ = writeln!(
        out,
        "#place(top + left, dx: {}pt, dy: {}pt, rect(width: {}pt, height: {}pt, fill: gradient.linear(dir: ttb, {}), stroke: {}pt + {}))",
        fmt(cb_x),
        fmt(cb_y),
        fmt(cb_w),
        fmt(cb_h),
        stops.join(", "),
        fmt(stroke_pt),
        typst_rgb(tokens.axis)
    );

    let ticks = if max > min { 5 } else { 1 };
    let tick_w = 3.0 * layout.scale;
    let label_w = (layout.width_pt - (cb_x + cb_w + tick_w + 4.0)).max(24.0);
    let label_h = layout.label_pt * 1.5;
    for i in 0..ticks {
        let t = if ticks > 1 {
            i as f64 / (ticks - 1) as f64
        } else {
            0.5
        };
        let value = min + (max - min) * t;
        let y = cb_y + cb_h * (1.0 - t);
        emit_hline(
            out,
            cb_x + cb_w,
            cb_x + cb_w + tick_w,
            y,
            stroke_pt,
            tokens.axis,
        );
        emit_left_text(
            out,
            cb_x + cb_w + tick_w + 3.0 * layout.scale,
            y,
            label_w,
            label_h,
            &format_tick(&value),
            layout.label_pt,
            tokens.text,
        );
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn emit_bar_rect(
    out: &mut String,
    layout: &LayoutBox,
    x_range: &Range<f64>,
    y_range: &Range<f64>,
    x0: f64,
    x1: f64,
    base: f64,
    end: f64,
    radius_pt: f64,
    fill: Rgb,
    line: Rgb,
    stroke_pt: f64,
) {
    let px0 = layout.map_x(x0, x_range);
    let px1 = layout.map_x(x1, x_range);
    let left = px0.min(px1);
    let bar_w = (px1 - px0).abs().max(0.5);

    let py_base = layout.map_y(base, y_range);
    let py_end = layout.map_y(end, y_range);
    let top = py_base.min(py_end);
    let bar_h = (py_base - py_end).abs().max(0.5);

    let r = radius_pt.min(bar_w * 0.5).min(bar_h);
    let radius_expr = if r < 0.75 {
        "0pt".to_string()
    } else if py_end <= py_base {
        format!("(top: {}pt)", fmt(r))
    } else {
        format!("(bottom: {}pt)", fmt(r))
    };

    let _ = writeln!(
        out,
        "#place(top + left, dx: {}pt, dy: {}pt, rect(width: {}pt, height: {}pt, fill: {}, stroke: {}pt + {}, radius: {}))",
        fmt(left),
        fmt(top),
        fmt(bar_w),
        fmt(bar_h),
        typst_rgb(fill),
        fmt(stroke_pt),
        typst_rgb(line),
        radius_expr
    );
}
