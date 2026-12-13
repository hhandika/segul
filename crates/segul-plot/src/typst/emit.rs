//! Self-contained Typst markup generator for [`PlotSpec`] and [`TypstDocument`].
use std::fmt::Write;
use std::ops::Range;

use crate::color::ui::ChartTokens;
use crate::color::{Rgb, best_text_on};
use crate::layout::{
    AXIS_TITLE_SIZE, BAR_RADIUS, CHAR_WIDTH, COLORBAR_SPACE, COLORBAR_WIDTH, LABEL_SIZE,
    MAX_ANNOTATED_CELLS, MAX_LABEL_CHARS, PX_TO_PT, TITLE_AREA, TITLE_SIZE, X_LABEL_AREA,
    Y_LABEL_AREA, format_tick, nice_ticks, padded_range, rotate_labels, truncate_label,
    x_label_area, y_axis_range,
};
use crate::spec::{ChartKind, PlotSpec};
use crate::typst::markup::{
    SYSTEM_FONTS as SYSTEM_FONT_LIST, hline as emit_hline, num as fmt, rgb as typst_rgb,
    rgba as typst_rgba, string as typst_str, vline as emit_vline,
};
use crate::typst::{TypstDocumentMode, TypstFigure, TypstOptions, TypstPageLayout, TypstPageSize};

/// Emit Typst source for a single chart.
pub(crate) fn emit_chart(spec: &PlotSpec, options: &TypstOptions) -> String {
    let tokens = ChartTokens::with_background(&options.theme, options.background);
    let width_pt = options
        .width_pt
        .unwrap_or(f64::from(spec.style.width) * PX_TO_PT)
        .max(120.0);
    let height_pt = options
        .height_pt
        .unwrap_or(f64::from(spec.style.height) * PX_TO_PT)
        .max(90.0);

    let mut out = String::with_capacity(4096);
    if options.mode == TypstDocumentMode::Standalone {
        let _ = writeln!(
            out,
            "#set page(width: auto, height: auto, margin: {}pt, fill: {})",
            fmt(options.page_margin_pt.max(0.0)),
            typst_rgb(tokens.background)
        );
        emit_text_rule(&mut out, options, &tokens);
        out.push('\n');
        let _ = writeln!(out, "#let segul-chart() = {{");
        let block = emit_chart_block(spec, width_pt, height_pt, &tokens);
        for line in block.lines() {
            let _ = writeln!(out, "  {}", line);
        }
        let _ = writeln!(out, "}}");
        let _ = writeln!(out);
        let _ = writeln!(out, "#segul-chart()");
    } else {
        out.push_str(&emit_chart_block(spec, width_pt, height_pt, &tokens));
    }
    out
}

/// Emit Typst source for a multi-plot document / figure grid.
pub(crate) fn emit_document(
    figures: &[TypstFigure<'_>],
    options: &TypstOptions,
    layout: &TypstPageLayout,
) -> String {
    let tokens = ChartTokens::with_background(&options.theme, options.background);
    let cols = layout.columns.max(1);
    let mut out = String::with_capacity(8192);

    if options.mode == TypstDocumentMode::Standalone {
        emit_document_page_rule(&mut out, layout, &tokens);
        emit_text_rule(&mut out, options, &tokens);
        out.push('\n');
    }

    if let Some(title) = &layout.title
        && !title.is_empty()
    {
        let _ = writeln!(
            out,
            "#text(size: 16pt, weight: \"bold\", fill: {}, {})",
            typst_rgb(tokens.text),
            typst_str(title)
        );
        if layout.subtitle.as_deref().is_some_and(|s| !s.is_empty()) {
            let _ = writeln!(out, "#v(3pt)");
        } else {
            let _ = writeln!(out, "#v(10pt)");
        }
    }
    if let Some(subtitle) = &layout.subtitle
        && !subtitle.is_empty()
    {
        let _ = writeln!(
            out,
            "#text(size: 10pt, fill: {}, {})",
            typst_rgb(tokens.axis),
            typst_str(subtitle)
        );
        let _ = writeln!(out, "#v(10pt)");
    }

    let usable_width = usable_page_width_pt(layout);
    let col_spec = if cols == 1 {
        "(1fr,)".to_string()
    } else {
        format!("(1fr,) * {}", cols)
    };
    let _ = writeln!(
        out,
        "#grid(\n  columns: {},\n  column-gutter: {}pt,\n  row-gutter: {}pt,",
        col_spec,
        fmt(layout.column_gutter_pt.max(0.0)),
        fmt(layout.row_gutter_pt.max(0.0))
    );

    for (idx, fig) in figures.iter().enumerate() {
        let (chart_w, chart_h) = figure_dimensions(fig.spec, options, layout, usable_width, cols);
        let mut cell = String::new();
        let block = emit_chart_block(fig.spec, chart_w, chart_h, &tokens);
        if layout.panel_labels {
            let tag = panel_tag(idx);
            let _ = writeln!(
                cell,
                "block(breakable: false)[\n  #{}\n  #place(top + left, dx: 4pt, dy: 4pt, text(size: 10pt, weight: \"bold\", fill: {}, {}))\n]",
                indent_after_first(&block, "  "),
                typst_rgb(tokens.text),
                typst_str(&tag),
            );
        } else {
            cell.push_str(&block);
        }

        let wrapped = wrap_figure_cell(&cell, fig.caption.as_deref(), fig.label.as_deref());
        for line in wrapped.lines() {
            let _ = writeln!(out, "  {}", line);
        }
        out.push_str("  ,\n");
    }

    let _ = writeln!(out, ")");
    out
}

fn emit_document_page_rule(out: &mut String, layout: &TypstPageLayout, tokens: &ChartTokens) {
    let margin = fmt(layout.margin_pt.max(0.0));
    let fill = typst_rgb(tokens.background);
    match layout.page {
        TypstPageSize::Auto => {
            let _ = writeln!(
                out,
                "#set page(width: auto, height: auto, margin: {}pt, fill: {})",
                margin, fill
            );
        }
        TypstPageSize::A4 => {
            let _ = writeln!(
                out,
                "#set page(paper: \"a4\", margin: {}pt, fill: {})",
                margin, fill
            );
        }
        TypstPageSize::UsLetter => {
            let _ = writeln!(
                out,
                "#set page(paper: \"us-letter\", margin: {}pt, fill: {})",
                margin, fill
            );
        }
        TypstPageSize::Custom {
            width_pt,
            height_pt,
        } => {
            let _ = writeln!(
                out,
                "#set page(width: {}pt, height: {}pt, margin: {}pt, fill: {})",
                fmt(width_pt.max(72.0)),
                fmt(height_pt.max(72.0)),
                margin,
                fill
            );
        }
    }
}

pub(crate) fn emit_text_rule(out: &mut String, options: &TypstOptions, tokens: &ChartTokens) {
    let font_expr = match &options.font_family {
        Some(family) => typst_str(family),
        None => {
            let items: Vec<String> = SYSTEM_FONT_LIST.iter().map(|f| typst_str(f)).collect();
            format!("({})", items.join(", "))
        }
    };
    let _ = writeln!(
        out,
        "#set text(font: {}, fill: {}, size: 10.5pt)",
        font_expr,
        typst_rgb(tokens.text)
    );
}

fn usable_page_width_pt(layout: &TypstPageLayout) -> Option<f64> {
    let page_w = match layout.page {
        TypstPageSize::Auto => return None,
        TypstPageSize::A4 => 595.28,
        TypstPageSize::UsLetter => 612.0,
        TypstPageSize::Custom { width_pt, .. } => width_pt,
    };
    Some((page_w - 2.0 * layout.margin_pt.max(0.0)).max(120.0))
}

fn figure_dimensions(
    spec: &PlotSpec,
    options: &TypstOptions,
    layout: &TypstPageLayout,
    usable_width: Option<f64>,
    cols: usize,
) -> (f64, f64) {
    let default_w = f64::from(spec.style.width.max(1)) * PX_TO_PT;
    let default_h = f64::from(spec.style.height.max(1)) * PX_TO_PT;
    let aspect = default_h / default_w;
    let w = match usable_width {
        Some(usable) => {
            let total_gutter = layout.column_gutter_pt.max(0.0) * (cols - 1) as f64;
            let col_w = ((usable - total_gutter) / cols as f64).max(120.0);
            options.width_pt.map_or(col_w, |req| req.min(col_w))
        }
        None => options.width_pt.unwrap_or(default_w),
    }
    .max(120.0);
    let h = options.height_pt.unwrap_or(w * aspect).max(90.0);
    (w, h)
}

fn panel_tag(index: usize) -> String {
    let letter = (b'a' + (index % 26) as u8) as char;
    format!("({})", letter)
}

fn wrap_figure_cell(chart_expr: &str, caption: Option<&str>, label: Option<&str>) -> String {
    let has_caption = caption.is_some_and(|c| !c.is_empty());
    let has_label = label.is_some_and(|l| !l.is_empty());
    if !has_caption && !has_label {
        return chart_expr.to_string();
    }
    let mut out = String::from("[#figure(\n");
    for line in chart_expr.lines() {
        let _ = writeln!(out, "  {}", line);
    }
    if let Some(cap) = caption
        && !cap.is_empty()
    {
        let _ = writeln!(out, "  , caption: [{}]", typst_text_content(cap));
    }
    out.push(')');
    if let Some(lbl) = label
        && !lbl.is_empty()
    {
        let _ = write!(out, " <{}>", sanitize_label(lbl));
    }
    out.push_str("]\n");
    out
}

pub(crate) fn emit_chart_block(
    spec: &PlotSpec,
    width_pt: f64,
    height_pt: f64,
    tokens: &ChartTokens,
) -> String {
    let mut out = String::with_capacity(2048);
    let _ = writeln!(
        out,
        "block(width: {}pt, height: {}pt, fill: {}, clip: true, breakable: false)[",
        fmt(width_pt),
        fmt(height_pt),
        typst_rgb(tokens.background)
    );

    let mut body = String::new();
    match spec.kind {
        ChartKind::Scatter | ChartKind::Line => {
            emit_xy(&mut body, spec, width_pt, height_pt, tokens)
        }
        ChartKind::Bar | ChartKind::StackedBar => {
            emit_bars(&mut body, spec, width_pt, height_pt, tokens)
        }
        ChartKind::Histogram => emit_histogram(&mut body, spec, width_pt, height_pt, tokens),
        ChartKind::BoxPlot => emit_boxes(&mut body, spec, width_pt, height_pt, tokens),
        ChartKind::Heatmap => emit_heatmap(&mut body, spec, width_pt, height_pt, tokens),
    }

    for line in body.lines() {
        if line.is_empty() {
            out.push('\n');
        } else {
            let _ = writeln!(out, "  {}", line);
        }
    }
    let _ = writeln!(out, "]");
    out
}

struct LayoutBox {
    width_pt: f64,
    height_pt: f64,
    scale: f64,
    title_pt: f64,
    axis_title_pt: f64,
    label_pt: f64,
    plot_left: f64,
    plot_top: f64,
    plot_right: f64,
    plot_bottom: f64,
}

impl LayoutBox {
    fn new(
        spec: &PlotSpec,
        width_pt: f64,
        height_pt: f64,
        y_area_pt: f64,
        x_area_pt: f64,
        right_area_pt: f64,
    ) -> Self {
        let base_w = (f64::from(spec.style.width.max(1)) * PX_TO_PT).max(1.0);
        let scale = (width_pt / base_w).clamp(0.55, 1.25);
        let margin_pt = 16.0 * PX_TO_PT * scale;
        let title_area_pt = if spec.title.is_empty() {
            margin_pt * 0.5
        } else {
            f64::from(TITLE_AREA) * PX_TO_PT * scale
        };
        let plot_left = margin_pt + y_area_pt;
        let plot_top = margin_pt + title_area_pt;
        let plot_right = (width_pt - right_area_pt).max(plot_left + 24.0);
        let plot_bottom = (height_pt - margin_pt - x_area_pt).max(plot_top + 24.0);

        Self {
            width_pt,
            height_pt,
            scale,
            title_pt: TITLE_SIZE * PX_TO_PT * scale,
            axis_title_pt: AXIS_TITLE_SIZE * PX_TO_PT * scale,
            label_pt: LABEL_SIZE * PX_TO_PT * scale,
            plot_left,
            plot_top,
            plot_right,
            plot_bottom,
        }
    }

    fn plot_w(&self) -> f64 {
        self.plot_right - self.plot_left
    }

    fn plot_h(&self) -> f64 {
        self.plot_bottom - self.plot_top
    }

    fn map_x(&self, value: f64, range: &Range<f64>) -> f64 {
        let span = (range.end - range.start).max(f64::EPSILON);
        let t = (value - range.start) / span;
        self.plot_left + t * self.plot_w()
    }

    fn map_y(&self, value: f64, range: &Range<f64>) -> f64 {
        let span = (range.end - range.start).max(f64::EPSILON);
        let t = (value - range.start) / span;
        self.plot_bottom - t * self.plot_h()
    }
}

fn emit_xy(out: &mut String, spec: &PlotSpec, width_pt: f64, height_pt: f64, tokens: &ChartTokens) {
    let xs: Vec<f64> = spec
        .series
        .iter()
        .flat_map(|s| s.x.iter().copied())
        .collect();
    let ys: Vec<f64> = spec
        .series
        .iter()
        .flat_map(|s| {
            let band = s.lower.iter().chain(s.upper.iter()).flatten();
            s.y.iter().chain(band).copied()
        })
        .collect();
    let x_range = padded_range(&xs, false);
    let y_range = y_axis_range(spec, padded_range(&ys, false));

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
    emit_zones(out, spec, &layout, &y_range);
    emit_numeric_grid_and_ticks(out, &layout, Some(&x_range), &y_range, tokens);

    let colors = spec.series_colors();
    let lines: Vec<Rgb> = colors.iter().map(|&c| tokens.line(c)).collect();
    let radius_pt = 3.0 * layout.scale;
    let stroke_pt = 0.75 * layout.scale;
    let line_pt = 1.5 * layout.scale;

    for ((series, color), line) in spec.series.iter().zip(&colors).zip(&lines) {
        if spec.kind == ChartKind::Line {
            if let (Some(lower), Some(upper)) = (&series.lower, &series.upper) {
                emit_line_band(
                    out, &layout, &x_range, &y_range, &series.x, lower, upper, *color,
                );
            }
            let stroke = LineStroke {
                color: *line,
                width_pt: line_pt,
                dashed: series.dashed,
            };
            emit_line_segments(
                out, &layout, &x_range, &y_range, &series.x, &series.y, &stroke,
            );
        } else {
            let points: Vec<(f64, f64)> = series
                .x
                .iter()
                .zip(&series.y)
                .filter(|(x, y)| x.is_finite() && y.is_finite())
                .map(|(x, y)| (layout.map_x(*x, &x_range), layout.map_y(*y, &y_range)))
                .collect();
            if !points.is_empty() {
                let coords: Vec<String> = points
                    .iter()
                    .map(|(px, py)| format!("({}pt, {}pt)", fmt(*px), fmt(*py)))
                    .collect();
                let _ = writeln!(
                    out,
                    "#for (x, y) in ({},) {{\n  place(top + left, dx: x - {}pt, dy: y - {}pt, circle(radius: {}pt, fill: {}, stroke: {}pt + {}))\n}}",
                    coords.join(", "),
                    fmt(radius_pt),
                    fmt(radius_pt),
                    fmt(radius_pt),
                    typst_rgba(*color, 0.8),
                    fmt(stroke_pt),
                    typst_rgb(*line)
                );
            }
        }
    }

    if spec.series.len() > 1 {
        let entries: Vec<(String, Rgb, Rgb)> = spec
            .series
            .iter()
            .zip(colors)
            .zip(lines)
            .map(|((s, fill), line)| (s.name.clone(), fill, line))
            .collect();
        emit_legend(out, &layout, &entries, tokens);
    }
}

/// Color, width, and dash of a line series.
struct LineStroke {
    color: Rgb,
    width_pt: f64,
    dashed: bool,
}

/// Bands behind the plot area, clipped to the y range.
fn emit_zones(out: &mut String, spec: &PlotSpec, layout: &LayoutBox, y_range: &Range<f64>) {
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
fn emit_line_band(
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

fn emit_line_segments(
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

fn emit_bars(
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

    if n_series > 1 {
        let entries: Vec<(String, Rgb, Rgb)> = spec
            .series
            .iter()
            .zip(colors)
            .zip(lines)
            .map(|((s, fill), line)| (s.name.clone(), fill, line))
            .collect();
        emit_legend(out, &layout, &entries, tokens);
    }
}

fn emit_histogram(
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

fn emit_boxes(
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

fn emit_heatmap(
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
    let label_box_h = layout.label_pt * 1.6;
    for (row, label) in heatmap.rows.iter().enumerate() {
        let cy = layout.plot_top + (row as f64 + 0.5) * cell_h;
        emit_right_text(
            out,
            layout.plot_left - 5.0 * layout.scale,
            cy,
            label_box_w,
            label_box_h,
            &truncate_label(label),
            layout.label_pt,
            tokens.text,
        );
    }

    emit_colorbar(out, &layout, spec, min, max, tokens);
}

fn emit_colorbar(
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
fn emit_bar_rect(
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

fn emit_title_and_axes_titles(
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

fn emit_numeric_grid_and_ticks(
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

fn emit_x_categories(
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
    let slot_w = (layout.plot_w() / categories.len() as f64).max(16.0);
    let label_h = layout.label_pt * 1.6;
    let rotated_h = (layout.height_pt - layout.plot_bottom - layout.axis_title_pt * 1.8).max(20.0);

    for (i, label) in categories.iter().enumerate() {
        let px = layout.map_x(i as f64, &x_range);
        let short = truncate_label(label);
        if rotate {
            let box_w = slot_w.max(label_h);
            let _ = writeln!(
                out,
                "#place(top + left, dx: {}pt, dy: {}pt, box(width: {}pt, height: {}pt, align(center + top, rotate(-90deg, reflow: true, text(size: {}pt, fill: {}, {})))))",
                fmt(px - box_w * 0.5),
                fmt(layout.plot_bottom + 4.0 * layout.scale),
                fmt(box_w),
                fmt(rotated_h),
                fmt(layout.label_pt),
                typst_rgb(tokens.text),
                typst_str(&short)
            );
        } else {
            emit_centered_text(
                out,
                px,
                layout.plot_bottom + 4.0 * layout.scale + label_h * 0.5,
                slot_w,
                label_h,
                &short,
                layout.label_pt,
                tokens.text,
                false,
            );
        }
    }
}

fn emit_legend(
    out: &mut String,
    layout: &LayoutBox,
    entries: &[(String, Rgb, Rgb)],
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
    let lx = (layout.plot_right - box_w - 6.0 * layout.scale).max(layout.plot_left + 4.0);
    let ly = layout.plot_top + 6.0 * layout.scale;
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
fn emit_centered_text(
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
fn emit_right_text(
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
fn emit_left_text(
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

fn typst_text_content(raw: &str) -> String {
    format!("#text({})", typst_str(raw))
}

fn sanitize_label(raw: &str) -> String {
    let clean: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | ':' | '.') {
                c
            } else {
                '-'
            }
        })
        .collect();
    if clean.is_empty() {
        "fig".to_string()
    } else {
        clean
    }
}

fn indent_after_first(text: &str, prefix: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for (idx, line) in text.lines().enumerate() {
        if idx > 0 {
            out.push('\n');
            out.push_str(prefix);
        }
        out.push_str(line);
    }
    out
}

#[cfg(test)]
mod test {
    use super::*;
    use crate::color::{CvdKind, Theme};
    use crate::spec::{BoxStats, HeatmapData, Series};
    use crate::typst::{TypstDocument, TypstExporter, TypstFigure};

    fn scatter() -> PlotSpec {
        let mut spec = PlotSpec::new("Scatter", ChartKind::Scatter, "x", "y");
        spec.series
            .push(Series::xy("a", vec![1.0, 2.0, 3.0], vec![3.0, 1.0, 2.0]));
        spec.series
            .push(Series::xy("b", vec![1.0, 2.0], vec![2.0, 2.5]));
        spec
    }

    #[test]
    fn test_emit_standalone_and_fragment() {
        let spec = scatter();
        let standalone = TypstExporter::new(&spec).to_typst().unwrap();
        assert!(standalone.contains("#set page("));
        assert!(standalone.contains("#let segul-chart() = {"));
        assert!(standalone.contains("#segul-chart()"));
        assert!(standalone.contains("circle(radius:"));

        let fragment = TypstExporter::new(&spec)
            .with_options(TypstOptions {
                mode: TypstDocumentMode::Fragment,
                ..Default::default()
            })
            .to_typst()
            .unwrap();
        assert!(!fragment.contains("#set page("));
        assert!(fragment.starts_with("block("));
    }

    #[test]
    fn test_emit_escapes_special_characters() {
        let mut spec = PlotSpec::new(
            "Title #1 *bold* $math$ @ref [a] \"q\" \\s",
            ChartKind::Scatter,
            "x_1",
            "y_2",
        );
        spec.series.push(Series::xy("s*1", vec![1.0], vec![2.0]));
        let typ = TypstExporter::new(&spec).to_typst().unwrap();
        assert!(typ.contains("\"Title #1 *bold* $math$ @ref [a] \\\"q\\\" \\\\s\""));
    }

    #[test]
    fn test_emit_all_chart_kinds_and_dark_theme() {
        let mut line = PlotSpec::new("Line", ChartKind::Line, "x", "y");
        let mut ls = Series::xy(
            "q",
            vec![1.0, 2.0, f64::NAN, 4.0, 5.0],
            vec![10.0, 12.0, f64::NAN, 11.0, 15.0],
        );
        ls.lower = Some(vec![8.0, 9.0, f64::NAN, 9.0, 12.0]);
        ls.upper = Some(vec![12.0, 15.0, f64::NAN, 13.0, 18.0]);
        line.series.push(ls);
        let typ_line = TypstExporter::new(&line).to_typst().unwrap();
        assert!(typ_line.contains("curve(fill:"));
        assert!(typ_line.contains("curve.close()"));

        let mut bar = PlotSpec::new("Bars", ChartKind::Bar, "sample", "count");
        bar.categories = vec!["s1".into(), "s2".into()];
        bar.series.push(Series::categorical("a", vec![2.0, -3.0]));
        let typ_bar = TypstExporter::new(&bar).to_typst().unwrap();
        assert!(typ_bar.contains("(top:"));
        assert!(typ_bar.contains("(bottom:"));

        let mut stacked = PlotSpec::new("Stacked", ChartKind::StackedBar, "sample", "count");
        stacked.categories = vec!["s1".into()];
        stacked.series.push(Series::categorical("a", vec![2.0]));
        stacked.series.push(Series::categorical("b", vec![3.0]));
        let typ_stacked = TypstExporter::new(&stacked).to_typst().unwrap();
        assert!(typ_stacked.contains("rgb("));

        let mut hist = PlotSpec::new("Hist", ChartKind::Histogram, "x", "count");
        hist.series
            .push(Series::histogram("x", &[1.0, 2.0, 2.0, 5.0], 3));
        assert!(
            TypstExporter::new(&hist)
                .to_typst()
                .unwrap()
                .contains("rect(")
        );

        let mut heatmap = PlotSpec::new("Heatmap", ChartKind::Heatmap, "", "");
        heatmap.heatmap = Some(
            HeatmapData::new(
                vec!["r1".into(), "r2".into()],
                vec!["c1".into(), "c2".into()],
                vec![0.0, 0.5, f64::NAN, 1.0],
            )
            .unwrap(),
        );
        heatmap.style.cvd = Some(CvdKind::Achromatopsia);
        let typ_hm = TypstExporter::new(&heatmap)
            .with_options(TypstOptions {
                theme: Theme::Dark,
                ..Default::default()
            })
            .to_typst()
            .unwrap();
        assert!(typ_hm.contains("gradient.linear(dir: ttb"));
        assert!(typ_hm.contains("#121212"));

        let mut boxes = PlotSpec::new("Box", ChartKind::BoxPlot, "", "val");
        boxes
            .boxes
            .push(BoxStats::from_values("a", &[1.0, 2.0, 3.0, 4.0, 50.0]).unwrap());
        assert!(
            TypstExporter::new(&boxes)
                .to_typst()
                .unwrap()
                .contains("circle(")
        );
    }

    #[test]
    fn test_emit_series_colors_dashes_and_zones() {
        use crate::spec::{Series, YZone};
        let mut spec = PlotSpec::new("Quality", ChartKind::Line, "Position", "Q");
        let red = Rgb::new(200, 0, 0);
        spec.series = vec![
            Series {
                color: Some(red),
                dashed: true,
                ..Series::xy("Mean", vec![1.0, 2.0], vec![30.0, 32.0])
            },
            Series::xy("Median", vec![1.0, 2.0], vec![31.0, 33.0]),
        ];
        spec.y_min = Some(0.0);
        spec.y_max = Some(42.0);
        spec.zones = vec![
            YZone::new(0.0, 20.0, red, 0.1),
            YZone::new(50.0, 60.0, red, 0.1),
        ];
        let source = emit_chart(&spec, &TypstOptions::default());
        assert!(source.contains("dash: \"dashed\""));
        assert!(source.contains(&typst_rgba(red, 0.1)));
        // The zone above the y range is left out.
        assert_eq!(source.matches(&typst_rgba(red, 0.1)).count(), 1);
    }

    #[test]
    fn test_emit_document_grid_with_captions_and_labels() {
        let s1 = scatter();
        let mut s2 = PlotSpec::new("Hist", ChartKind::Histogram, "x", "n");
        s2.series.push(Series::histogram("x", &[1.0, 2.0, 3.0], 2));
        let doc = TypstDocument::new(vec![
            TypstFigure::new(&s1)
                .with_caption("Scatter #1")
                .with_label("fig:scatter"),
            TypstFigure::new(&s2)
                .with_caption("Histogram")
                .with_label("fig:hist"),
        ])
        .with_layout(TypstPageLayout {
            columns: 2,
            panel_labels: true,
            title: Some("Combined".into()),
            ..Default::default()
        });
        let typ = doc.to_typst().unwrap();
        assert!(typ.contains("#grid("));
        assert!(typ.contains("columns: (1fr,) * 2"));
        assert!(typ.contains("\"(a)\""));
        assert!(typ.contains("\"(b)\""));
        assert!(typ.contains("<fig:scatter>"));
        assert!(typ.contains("<fig:hist>"));
    }

    #[test]
    fn test_write_typst_file() {
        let dir = tempfile::TempDir::with_prefix("typst_emit").unwrap();
        let out = dir.path().join("nested").join("plot.typ");
        TypstExporter::new(&scatter()).write_typst(&out).unwrap();
        let contents = std::fs::read_to_string(&out).unwrap();
        assert!(contents.contains("#segul-chart()"));
    }
}
