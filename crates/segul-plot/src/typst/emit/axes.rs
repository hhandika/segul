//! Draws the titles, axes, and legend of a chart.

use std::fmt::Write;
use std::ops::Range;

use super::LayoutBox;
use crate::color::Rgb;
use crate::color::ui::ChartTokens;
use crate::layout::{
    MIN_LABEL_PT, fit_labels, format_tick, nice_ticks, rotate_labels, text_width_em, truncate_label,
};
use crate::spec::{LegendPosition, PlotSpec};
use crate::typst::markup::{
    hline as emit_hline, num as fmt, rgb as typst_rgb, rgba as typst_rgba, string as typst_str,
    vline as emit_vline,
};

pub(super) fn emit_title_and_axes_titles(
    out: &mut String,
    spec: &PlotSpec,
    layout: &LayoutBox,
    tokens: &ChartTokens,
) {
    if !spec.title.is_empty() {
        emit_centered_text(
            out,
            layout.width_pt * 0.5,
            layout.plot_top * 0.5,
            layout.width_pt - 16.0,
            layout.title_pt * 1.8,
            &spec.title,
            layout.title_pt,
            tokens.text,
            true,
        );
    }
    if !spec.x_axis.label.is_empty() {
        let cx = (layout.plot_left + layout.plot_right) * 0.5;
        let cy = layout.height_pt - layout.axis_title_pt * 1.1;
        emit_centered_text(
            out,
            cx,
            cy,
            layout.plot_w(),
            layout.axis_title_pt * 1.8,
            &spec.x_axis.label,
            layout.axis_title_pt,
            tokens.text,
            false,
        );
    }
    if !spec.y_axis.label.is_empty() {
        let cx = layout.axis_title_pt * 1.1;
        let cy = (layout.plot_top + layout.plot_bottom) * 0.5;
        let box_w = layout.axis_title_pt * 1.8;
        let box_h = layout.plot_h();
        let _ = writeln!(
            out,
            "#place(top + left, dx: {}pt, dy: {}pt, box(width: {}pt, height: {}pt, align(center + horizon, rotate(-90deg, reflow: true, text(size: {}pt, fill: {}, {})))))",
            fmt((cx - box_w * 0.5).max(0.0)),
            fmt(cy - box_h * 0.5),
            fmt(box_w),
            fmt(box_h),
            fmt(layout.axis_title_pt),
            typst_rgb(tokens.text),
            typst_str(&spec.y_axis.label)
        );
    }
}

pub(super) fn emit_numeric_grid_and_ticks(
    out: &mut String,
    layout: &LayoutBox,
    x_range: Option<&Range<f64>>,
    y_range: &Range<f64>,
    tokens: &ChartTokens,
) {
    let grid_pt = 0.6 * layout.scale;
    let axis_pt = 0.75 * layout.scale;
    let tick_len = 4.0 * layout.scale;

    let y_ticks = nice_ticks(y_range.start, y_range.end, 6);
    let y_label_w = (layout.plot_left - tick_len - 8.0).max(20.0);
    let label_h = layout.label_pt * 1.5;
    for y_val in y_ticks {
        let py = layout.map_y(y_val, y_range);
        emit_hline(
            out,
            layout.plot_left,
            layout.plot_right,
            py,
            grid_pt,
            tokens.grid,
        );
        emit_hline(
            out,
            layout.plot_left - tick_len,
            layout.plot_left,
            py,
            axis_pt,
            tokens.axis,
        );
        emit_right_text(
            out,
            layout.plot_left - tick_len - 3.0 * layout.scale,
            py,
            y_label_w,
            label_h,
            &format_tick(&y_val),
            layout.label_pt,
            tokens.text,
        );
    }

    if let Some(xr) = x_range {
        let x_ticks = nice_ticks(xr.start, xr.end, 6);
        let slot_w = (layout.plot_w() / x_ticks.len().max(1) as f64).max(32.0);
        for x_val in x_ticks {
            let px = layout.map_x(x_val, xr);
            emit_vline(
                out,
                px,
                layout.plot_top,
                layout.plot_bottom,
                grid_pt,
                tokens.grid,
            );
            emit_vline(
                out,
                px,
                layout.plot_bottom,
                layout.plot_bottom + tick_len,
                axis_pt,
                tokens.axis,
            );
            emit_centered_text(
                out,
                px,
                layout.plot_bottom + tick_len + layout.label_pt * 0.85,
                slot_w,
                label_h,
                &format_tick(&x_val),
                layout.label_pt,
                tokens.text,
                false,
            );
        }
    }

    // Draw axis frame (L-shaped primary spines + light top/right border matching Plotters).
    emit_hline(
        out,
        layout.plot_left,
        layout.plot_right,
        layout.plot_bottom,
        axis_pt,
        tokens.axis,
    );
    emit_vline(
        out,
        layout.plot_left,
        layout.plot_top,
        layout.plot_bottom,
        axis_pt,
        tokens.axis,
    );
}

pub(super) fn emit_x_categories(
    out: &mut String,
    layout: &LayoutBox,
    categories: &[String],
    px_w: u32,
    tokens: &ChartTokens,
) {
    if categories.is_empty() {
        return;
    }
    let rotate = rotate_labels(categories, px_w);
    let x_range = -0.5..(categories.len() as f64 - 0.5);
    let slot_w = layout.plot_w() / categories.len() as f64;
    let min_pt = MIN_LABEL_PT * layout.scale;
    let top = layout.plot_bottom + 4.0 * layout.scale;
    let rotated_h = (layout.height_pt - top - layout.axis_title_pt * 1.8).max(20.0);
    let fit = if rotate {
        fit_labels(categories, layout.label_pt, min_pt, slot_w, rotated_h)
    } else {
        fit_labels(categories, layout.label_pt, min_pt, f64::INFINITY, slot_w)
    };
    let label_h = fit.size * 1.6;

    for (i, label) in categories.iter().enumerate().step_by(fit.step) {
        let px = layout.map_x(i as f64, &x_range);
        let short = truncate_label(label);
        if rotate {
            // A box at least as long as the label keeps it on one line.
            let length = rotated_h.max(text_width_em(&short) * fit.size);
            let _ = writeln!(
                out,
                "#place(top + left, dx: {}pt, dy: {}pt, box(width: {}pt, height: {}pt, align(center + top, rotate(-90deg, reflow: true, box(width: {}pt, align(right, text(size: {}pt, fill: {}, {})))))))",
                fmt(px - label_h * 0.5),
                fmt(top),
                fmt(label_h),
                fmt(length),
                fmt(length),
                fmt(fit.size),
                typst_rgb(tokens.text),
                typst_str(&short)
            );
        } else {
            emit_centered_text(
                out,
                px,
                layout.plot_bottom + 4.0 * layout.scale + layout.label_pt * 0.8,
                slot_w.max(16.0),
                label_h,
                &short,
                fit.size,
                tokens.text,
                false,
            );
        }
    }
}

pub(super) fn emit_legend(
    out: &mut String,
    layout: &LayoutBox,
    entries: &[(String, Rgb, Rgb)],
    position: LegendPosition,
    tokens: &ChartTokens,
) {
    let max_chars = entries
        .iter()
        .map(|(n, _, _)| truncate_label(n).chars().count())
        .max()
        .unwrap_or(1)
        .max(1);
    let row_h = 15.0 * layout.scale;
    let pad = 6.0 * layout.scale;
    let swatch_w = 9.0 * layout.scale;
    let swatch_h = 7.5 * layout.scale;
    let text_w = max_chars as f64 * layout.label_pt * 0.58 + 8.0 * layout.scale;
    let box_w = (pad * 2.0 + swatch_w + 6.0 * layout.scale + text_w).min(layout.plot_w() * 0.65);
    let box_h = pad * 2.0 + entries.len() as f64 * row_h;
    let inset = 6.0 * layout.scale;
    let lx = if position.is_left() {
        layout.plot_left + inset
    } else {
        (layout.plot_right - box_w - inset).max(layout.plot_left + 4.0)
    };
    let ly = if position.is_top() {
        layout.plot_top + inset
    } else {
        (layout.plot_bottom - box_h - inset).max(layout.plot_top)
    };
    let stroke_pt = 0.75 * layout.scale;

    let _ = writeln!(
        out,
        "#place(top + left, dx: {}pt, dy: {}pt, rect(width: {}pt, height: {}pt, fill: {}, stroke: {}pt + {}, radius: 2pt))",
        fmt(lx),
        fmt(ly),
        fmt(box_w),
        fmt(box_h),
        typst_rgba(tokens.legend_background, 0.85),
        fmt(stroke_pt),
        typst_rgba(tokens.axis, 0.4)
    );

    let label_w = (box_w - pad * 2.0 - swatch_w - 6.0 * layout.scale).max(16.0);
    for (idx, (name, fill, line)) in entries.iter().enumerate() {
        let cy = ly + pad + (idx as f64 + 0.5) * row_h;
        let _ = writeln!(
            out,
            "#place(top + left, dx: {}pt, dy: {}pt, rect(width: {}pt, height: {}pt, fill: {}, stroke: {}pt + {}))",
            fmt(lx + pad),
            fmt(cy - swatch_h * 0.5),
            fmt(swatch_w),
            fmt(swatch_h),
            typst_rgb(*fill),
            fmt(stroke_pt),
            typst_rgb(*line)
        );
        emit_left_text(
            out,
            lx + pad + swatch_w + 5.0 * layout.scale,
            cy,
            label_w,
            row_h,
            &truncate_label(name),
            layout.label_pt * 0.9,
            tokens.text,
        );
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn emit_centered_text(
    out: &mut String,
    cx: f64,
    cy: f64,
    w: f64,
    h: f64,
    content: &str,
    size_pt: f64,
    color: Rgb,
    bold: bool,
) {
    let weight = if bold { ", weight: \"bold\"" } else { "" };
    let _ = writeln!(
        out,
        "#place(top + left, dx: {}pt, dy: {}pt, box(width: {}pt, height: {}pt, align(center + horizon, text(size: {}pt{}, fill: {}, {}))))",
        fmt(cx - w * 0.5),
        fmt(cy - h * 0.5),
        fmt(w),
        fmt(h),
        fmt(size_pt),
        weight,
        typst_rgb(color),
        typst_str(content)
    );
}

#[allow(clippy::too_many_arguments)]
pub(super) fn emit_right_text(
    out: &mut String,
    rx: f64,
    cy: f64,
    w: f64,
    h: f64,
    content: &str,
    size_pt: f64,
    color: Rgb,
) {
    let _ = writeln!(
        out,
        "#place(top + left, dx: {}pt, dy: {}pt, box(width: {}pt, height: {}pt, align(right + horizon, text(size: {}pt, fill: {}, {}))))",
        fmt(rx - w),
        fmt(cy - h * 0.5),
        fmt(w),
        fmt(h),
        fmt(size_pt),
        typst_rgb(color),
        typst_str(content)
    );
}

#[allow(clippy::too_many_arguments)]
pub(super) fn emit_left_text(
    out: &mut String,
    lx: f64,
    cy: f64,
    w: f64,
    h: f64,
    content: &str,
    size_pt: f64,
    color: Rgb,
) {
    let _ = writeln!(
        out,
        "#place(top + left, dx: {}pt, dy: {}pt, box(width: {}pt, height: {}pt, align(left + horizon, text(size: {}pt, fill: {}, {}))))",
        fmt(lx),
        fmt(cy - h * 0.5),
        fmt(w),
        fmt(h),
        fmt(size_pt),
        typst_rgb(color),
        typst_str(content)
    );
}
