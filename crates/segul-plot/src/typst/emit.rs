//! Self-contained Typst markup generator for [`PlotSpec`] and [`TypstDocument`].
use std::fmt::Write;
use std::ops::Range;

use crate::color::Rgb;
use crate::color::ui::ChartTokens;
use crate::layout::{
    AXIS_TITLE_SIZE, LABEL_SIZE, PX_TO_PT, TITLE_AREA, TITLE_SIZE, X_LABEL_AREA, Y_LABEL_AREA,
    padded_range, y_axis_range,
};
use crate::spec::{ChartKind, LegendPosition, PlotSpec};
use crate::typst::markup::{
    SYSTEM_FONTS as SYSTEM_FONT_LIST, num as fmt, rgb as typst_rgb, rgba as typst_rgba,
    string as typst_str,
};
use crate::typst::{TypstDocumentMode, TypstFigure, TypstOptions, TypstPageLayout, TypstPageSize};

mod axes;
mod marks;

use axes::{emit_legend, emit_numeric_grid_and_ticks, emit_title_and_axes_titles};
use marks::{
    LineStroke, emit_bars, emit_boxes, emit_heatmap, emit_histogram, emit_line_band,
    emit_line_segments, emit_zones,
};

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

    if spec.series.len() > 1 && spec.legend != LegendPosition::Hidden {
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

    // Offsets of the legend box, from the `#place` line that draws it.
    fn legend_offset(spec: &PlotSpec) -> Option<(f64, f64)> {
        let typ = TypstExporter::new(spec).to_typst().unwrap();
        let line = typ.lines().find(|l| l.ends_with("radius: 2pt))"))?;
        let value = |key: &str| -> f64 {
            let start = line.find(key).unwrap() + key.len();
            let end = start + line[start..].find("pt").unwrap();
            line[start..end].parse().unwrap()
        };
        Some((value("dx: "), value("dy: ")))
    }

    #[test]
    fn test_emit_legend_position() {
        let mut spec = scatter();
        let (right, top) = legend_offset(&spec).unwrap();
        spec.legend = LegendPosition::BottomLeft;
        let (left, bottom) = legend_offset(&spec).unwrap();
        assert!(left < right);
        assert!(bottom > top);
        spec.legend = LegendPosition::Hidden;
        assert!(legend_offset(&spec).is_none());
    }

    #[test]
    fn test_legend_headroom_only_on_top() {
        let mut spec = scatter();
        let data = 0.0..10.0;
        let top = crate::layout::y_axis_range(&spec, data.clone());
        spec.legend = LegendPosition::BottomRight;
        let bottom = crate::layout::y_axis_range(&spec, data);
        assert!(top.end > bottom.end);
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
