//! Render a [`PlotSpec`] to SVG, PNG, PDF, or Typst.
//!
//! By default (`render` feature), charts are drawn as SVG with `plotters` and
//! converted to PNG (`resvg`) or PDF (`svg2pdf`, behind `pdf`). When using
//! [`PlotBackend::Typst`] (with the `typst` feature), charts are generated as
//! Typst markup and compiled in process.
use std::fs;
#[cfg(feature = "render")]
use std::ops::Range;
use std::path::Path;

#[cfg(feature = "render")]
use anyhow::anyhow;
use anyhow::{Context, Result};
#[cfg(feature = "render")]
use plotters::coord::Shift;
#[cfg(feature = "render")]
use plotters::coord::ranged1d::{DefaultFormatting, KeyPointHint};
#[cfg(feature = "render")]
use plotters::coord::types::RangedCoordf64;
#[cfg(feature = "render")]
use plotters::prelude::*;
#[cfg(feature = "render")]
use plotters::style::text_anchor::{HPos, Pos, VPos};
#[cfg(feature = "render")]
use resvg::tiny_skia;

#[cfg(feature = "render")]
use crate::color::ui::ChartTokens;
#[cfg(feature = "render")]
use crate::color::{Rgb, best_text_on};
use crate::fonts::PlotFonts;
#[cfg(feature = "render")]
use crate::layout::{
    AXIS_TITLE_SIZE, BAR_RADIUS, COLORBAR_SPACE, COLORBAR_WIDTH, LABEL_SIZE, MARGIN,
    MAX_ANNOTATED_CELLS, TITLE_SIZE, X_LABEL_AREA, Y_LABEL_AREA, format_tick, label_width,
    padded_range, rotate_labels, truncate_label, x_label_area, y_axis_range,
};
#[cfg(feature = "render")]
use crate::spec::{ChartKind, LegendPosition};
use crate::spec::{PlotBackend, PlotFormat, PlotSpec};
use crate::typst::{TypstExporter, TypstOptions};

#[cfg(feature = "render")]
// Generic family in the SVG, so standalone SVG files use the viewer's
// sans-serif font. PlotFonts maps it to a real font for PNG and PDF.
const FONT: &str = "sans-serif";
#[cfg(feature = "render")]
// Line segments per rounded corner.
const CORNER_STEPS: u32 = 6;

#[cfg(feature = "render")]
type Area<'b> = DrawingArea<SVGBackend<'b>, Shift>;

/// Categorical axis: category `i` sits at `i`, with a tick on every category.
#[cfg(feature = "render")]
#[derive(Clone)]
struct CategoryCoord {
    count: usize,
}

#[cfg(feature = "render")]
impl Ranged for CategoryCoord {
    type FormatOption = DefaultFormatting;
    type ValueType = f64;

    fn map(&self, value: &f64, limit: (i32, i32)) -> i32 {
        let range = self.range();
        let t = (value - range.start) / (range.end - range.start);
        limit.0 + ((limit.1 - limit.0) as f64 * t).round() as i32
    }

    fn key_points<Hint: KeyPointHint>(&self, _hint: Hint) -> Vec<f64> {
        (0..self.count).map(|i| i as f64).collect()
    }

    fn range(&self) -> Range<f64> {
        -0.5..self.count as f64 - 0.5
    }
}

/// Draws a [`PlotSpec`] and writes it as SVG, PNG, PDF, or Typst.
///
/// # Example
/// ```rust
/// use segul_plot::fonts::PlotFonts;
/// use segul_plot::render::PlotRenderer;
/// use segul_plot::spec::{ChartKind, PlotFormat, PlotSpec, Series};
///
/// let mut spec = PlotSpec::new("Example", ChartKind::Scatter, "x", "y");
/// spec.series.push(Series::xy("points", vec![1.0, 2.0, 3.0], vec![2.0, 4.0, 3.0]));
/// // Typst source (and Plotters SVG) need no fonts. For PNG, PDF, or Typst
/// // compilation, pass a font with `PlotFonts::from_data` or `PlotFonts::system()`.
/// let fonts = PlotFonts::new();
/// let typ = PlotRenderer::new(&spec, &fonts)
///     .render_bytes(&PlotFormat::Typst)
///     .unwrap();
/// assert!(String::from_utf8(typ).unwrap().contains("#segul-chart()"));
/// ```
pub struct PlotRenderer<'a> {
    spec: &'a PlotSpec,
    fonts: &'a PlotFonts,
    backend: PlotBackend,
    typst_options: TypstOptions,
    #[cfg(feature = "render")]
    chrome: Chrome,
}

impl<'a> PlotRenderer<'a> {
    pub fn new(spec: &'a PlotSpec, fonts: &'a PlotFonts) -> Self {
        Self {
            spec,
            fonts,
            backend: PlotBackend::default(),
            typst_options: TypstOptions::default(),
            #[cfg(feature = "render")]
            chrome: Chrome::new(&ChartTokens::default()),
        }
    }

    /// Select the rendering backend (`Plotters` or `Typst`).
    pub fn with_backend(mut self, backend: PlotBackend) -> Self {
        self.backend = backend;
        self
    }

    /// Customize options used when exporting or rendering with Typst.
    pub fn with_typst_options(mut self, options: TypstOptions) -> Self {
        self.typst_options = options;
        self
    }

    /// Active rendering backend.
    pub fn backend(&self) -> PlotBackend {
        self.backend
    }

    /// Render the plot and write it to `output`, creating parent directories.
    pub fn render(&self, output: &Path, format: &PlotFormat) -> Result<()> {
        let bytes = self.render_bytes(format)?;
        if let Some(parent) = output.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent).with_context(|| {
                format!(
                    "Failed creating an output directory for {}",
                    output.display()
                )
            })?;
        }
        fs::write(output, bytes)
            .with_context(|| format!("Failed writing plot to {}", output.display()))
    }

    /// Render the plot to bytes in the given format.
    ///
    /// - `PlotFormat::Typst` needs no fonts or extra features.
    /// - `PlotBackend::Plotters` PDF needs the `pdf` feature.
    /// - `PlotBackend::Typst` SVG/PNG/PDF needs the `typst` feature.
    pub fn render_bytes(&self, format: &PlotFormat) -> Result<Vec<u8>> {
        if *format == PlotFormat::Typst {
            return Ok(self.to_typst()?.into_bytes());
        }
        match self.backend {
            PlotBackend::Plotters => self.render_plotters_bytes(format),
            PlotBackend::Typst => self.render_typst_bytes(format),
        }
    }

    /// Generate Typst source for the plot.
    pub fn to_typst(&self) -> Result<String> {
        TypstExporter::new(self.spec)
            .with_options(self.typst_options.clone())
            .to_typst()
    }

    /// Render the plot as an SVG string using the active backend.
    pub fn to_svg(&self) -> Result<String> {
        match self.backend {
            PlotBackend::Plotters => self.to_plotters_svg(),
            PlotBackend::Typst => self.to_typst_svg(),
        }
    }

    #[cfg(feature = "render")]
    fn render_plotters_bytes(&self, format: &PlotFormat) -> Result<Vec<u8>> {
        let svg = self.to_plotters_svg()?;
        match format {
            PlotFormat::Svg => Ok(svg.into_bytes()),
            PlotFormat::Png => to_png(&self.parse_svg(&svg)?, self.spec.style.png_scale),
            PlotFormat::Pdf => to_pdf(&self.parse_svg(&svg)?),
            PlotFormat::Typst => Ok(self.to_typst()?.into_bytes()),
        }
    }

    #[cfg(not(feature = "render"))]
    fn render_plotters_bytes(&self, _format: &PlotFormat) -> Result<Vec<u8>> {
        anyhow::bail!("Plotters rendering needs the `render` feature of segul-plot")
    }

    #[cfg(feature = "typst")]
    fn render_typst_bytes(&self, format: &PlotFormat) -> Result<Vec<u8>> {
        TypstExporter::new(self.spec)
            .with_options(self.typst_options.clone())
            .render_bytes(format, self.fonts)
    }

    #[cfg(not(feature = "typst"))]
    fn render_typst_bytes(&self, _format: &PlotFormat) -> Result<Vec<u8>> {
        anyhow::bail!("Typst compilation needs the `typst` feature of segul-plot")
    }

    #[cfg(feature = "typst")]
    fn to_typst_svg(&self) -> Result<String> {
        TypstExporter::new(self.spec)
            .with_options(self.typst_options.clone())
            .render_svg(self.fonts)
    }

    #[cfg(not(feature = "typst"))]
    fn to_typst_svg(&self) -> Result<String> {
        anyhow::bail!("Typst SVG rendering needs the `typst` feature of segul-plot")
    }

    #[cfg(feature = "render")]
    fn parse_svg(&self, svg: &str) -> Result<usvg::Tree> {
        let options = self.fonts.svg_options()?;
        usvg::Tree::from_str(svg, &options).context("Failed parsing the rendered SVG")
    }

    #[cfg(feature = "render")]
    fn to_plotters_svg(&self) -> Result<String> {
        self.spec.validate()?;
        let size = (self.spec.style.width, self.spec.style.height);
        let mut svg = String::new();
        {
            let root = SVGBackend::with_string(&mut svg, size).into_drawing_area();
            root.fill(&self.chrome.background).map_err(draw_error)?;
            match self.spec.kind {
                ChartKind::Scatter | ChartKind::Line => self.draw_xy(&root)?,
                ChartKind::Bar | ChartKind::StackedBar => self.draw_bars(&root)?,
                ChartKind::Histogram => self.draw_histogram(&root)?,
                ChartKind::Heatmap => self.draw_heatmap(&root)?,
                ChartKind::BoxPlot => self.draw_boxes(&root)?,
            }
            root.present().map_err(draw_error)?;
        }
        Ok(svg)
    }

    #[cfg(not(feature = "render"))]
    fn to_plotters_svg(&self) -> Result<String> {
        anyhow::bail!("Plotters rendering needs the `render` feature of segul-plot")
    }
}

#[cfg(feature = "render")]
impl<'a> PlotRenderer<'a> {
    fn draw_xy(&self, root: &Area) -> Result<()> {
        let spec = self.spec;
        let xs: Vec<f64> = spec.series.iter().flat_map(|s| s.x.clone()).collect();
        let ys: Vec<f64> = spec
            .series
            .iter()
            .flat_map(|s| {
                let band = s.lower.iter().chain(s.upper.iter()).flatten();
                s.y.iter().chain(band).copied().collect::<Vec<f64>>()
            })
            .collect();
        let x_range = padded_range(&xs, false);
        let y_range = y_axis_range(spec, padded_range(&ys, false));
        let mut chart = ChartBuilder::on(root)
            .caption(&spec.title, (FONT, TITLE_SIZE))
            .margin(MARGIN)
            .x_label_area_size(X_LABEL_AREA)
            .y_label_area_size(Y_LABEL_AREA)
            .build_cartesian_2d(x_range.clone(), y_range.clone())
            .map_err(draw_error)?;
        draw_zones(&mut chart, spec, x_range, &y_range)?;
        chart
            .configure_mesh()
            .x_desc(&spec.x_axis.label)
            .y_desc(&spec.y_axis.label)
            .x_label_formatter(&format_tick)
            .y_label_formatter(&format_tick)
            .label_style((FONT, LABEL_SIZE))
            .axis_desc_style((FONT, AXIS_TITLE_SIZE))
            .axis_style(self.chrome.axis)
            .bold_line_style(self.chrome.grid)
            .light_line_style(TRANSPARENT)
            .draw()
            .map_err(draw_error)?;

        let colors = spec.series_colors();
        let lines = spec.line_colors();
        for ((series, color), line) in spec.series.iter().zip(colors).zip(lines) {
            let (color, line) = (to_rgb(color), to_rgb(line));
            let points: Vec<(f64, f64)> = series
                .x
                .iter()
                .zip(&series.y)
                .filter(|(x, y)| x.is_finite() && y.is_finite())
                .map(|(x, y)| (*x, *y))
                .collect();
            let anno = match spec.kind {
                ChartKind::Line => {
                    if let (Some(lower), Some(upper)) = (&series.lower, &series.upper) {
                        let band: Vec<(f64, f64)> = series
                            .x
                            .iter()
                            .zip(upper)
                            .chain(series.x.iter().zip(lower).rev())
                            .filter(|(x, y)| x.is_finite() && y.is_finite())
                            .map(|(x, y)| (*x, *y))
                            .collect();
                        chart
                            .draw_series(std::iter::once(Polygon::new(
                                band,
                                color.mix(0.2).filled(),
                            )))
                            .map_err(draw_error)?;
                    }
                    if series.dashed {
                        chart
                            .draw_series(DashedLineSeries::new(points, 8, 5, line.stroke_width(2)))
                            .map_err(draw_error)?
                    } else {
                        chart
                            .draw_series(LineSeries::new(points, line.stroke_width(2)))
                            .map_err(draw_error)?
                    }
                }
                _ => {
                    // Outlined in the line color so pale fills reach 3:1.
                    chart
                        .draw_series(
                            points
                                .iter()
                                .map(|p| Circle::new(*p, 4, line.stroke_width(1))),
                        )
                        .map_err(draw_error)?;
                    chart
                        .draw_series(
                            points
                                .into_iter()
                                .map(|p| Circle::new(p, 4, color.mix(0.8).filled())),
                        )
                        .map_err(draw_error)?
                }
            };
            anno.label(&series.name).legend(move |(x, y)| {
                // Fill outlined in the line color, like the marks.
                let corners = [(0, -5), (12, 5)];
                EmptyElement::at((x, y))
                    + Rectangle::new(corners, color.filled())
                    + Rectangle::new(corners, line.stroke_width(1))
            });
        }
        if spec.series.len() > 1 && spec.legend != LegendPosition::Hidden {
            chart
                .configure_series_labels()
                .position(series_label_position(spec.legend))
                .background_style(self.chrome.legend.mix(0.85))
                .border_style(self.chrome.axis.mix(0.4))
                .label_font((FONT, LABEL_SIZE))
                .draw()
                .map_err(draw_error)?;
        }
        Ok(())
    }

    fn draw_bars(&self, root: &Area) -> Result<()> {
        let spec = self.spec;
        let stacked = spec.kind == ChartKind::StackedBar;
        let n_series = spec.series.len();
        let ys: Vec<f64> = if stacked {
            (0..spec.categories.len())
                .map(|i| {
                    spec.series
                        .iter()
                        .map(|s| s.y[i])
                        .filter(|y| y.is_finite())
                        .sum()
                })
                .collect()
        } else {
            spec.series.iter().flat_map(|s| s.y.clone()).collect()
        };
        let y_range = y_axis_range(spec, padded_range(&ys, true));
        let y_start = y_range.start;
        let mut chart = self.categorical_chart(root, &spec.categories, y_range.clone())?;
        let n_cats = spec.categories.len() as f64;
        draw_zones(&mut chart, spec, -0.5..n_cats - 0.5, &y_range)?;

        let colors = spec.series_colors();
        let lines = spec.line_colors();
        let group_width = 0.8;
        let bar_width = if stacked {
            group_width
        } else {
            group_width / n_series as f64
        };
        let mut bases = vec![0.0; spec.categories.len()];
        // Stacks round only their top segment.
        let top_series: Vec<Option<usize>> = (0..spec.categories.len())
            .map(|i| {
                spec.series
                    .iter()
                    .rposition(|s| s.y[i].is_finite() && s.y[i] != 0.0)
            })
            .collect();
        for (j, ((series, color), line)) in spec.series.iter().zip(colors).zip(lines).enumerate() {
            let (color, line) = (to_rgb(color), to_rgb(line));
            let bars: Vec<(usize, [(f64, f64); 2])> = series
                .y
                .iter()
                .enumerate()
                .filter(|(_, y)| y.is_finite())
                .map(|(i, y)| {
                    let center = i as f64;
                    let corners = if stacked {
                        let base = bases[i];
                        bases[i] += y;
                        [
                            (center - bar_width / 2.0, base),
                            (center + bar_width / 2.0, base + y),
                        ]
                    } else {
                        let x0 = center - group_width / 2.0 + bar_width * j as f64;
                        [(x0, 0.0), (x0 + bar_width, *y)]
                    };
                    (i, corners)
                })
                .collect();
            for (i, corners) in &bars {
                let is_rounded = !stacked || top_series[*i] == Some(j);
                draw_bar(root, &chart, corners, is_rounded, color, line)?;
            }
            // Bars are drawn above; this empty series carries the legend entry.
            chart
                .draw_series(std::iter::empty::<Rectangle<(f64, f64)>>())
                .map_err(draw_error)?
                .label(&series.name)
                .legend(move |(x, y)| {
                    // Fill outlined in the line color, like the marks.
                    let corners = [(0, -5), (12, 5)];
                    EmptyElement::at((x, y))
                        + Rectangle::new(corners, color.filled())
                        + Rectangle::new(corners, line.stroke_width(1))
                });
        }
        if n_series > 1 && spec.legend != LegendPosition::Hidden {
            chart
                .configure_series_labels()
                .position(series_label_position(spec.legend))
                .background_style(self.chrome.legend.mix(0.85))
                .border_style(self.chrome.axis.mix(0.4))
                .label_font((FONT, LABEL_SIZE))
                .draw()
                .map_err(draw_error)?;
        }
        self.draw_x_categories(root, &chart, &spec.categories, y_start)
    }

    fn draw_histogram(&self, root: &Area) -> Result<()> {
        let spec = self.spec;
        let series = &spec.series[0];
        let x_range = padded_range(&series.x, false);
        let y_range = padded_range(&series.y, true);
        let mut chart = ChartBuilder::on(root)
            .caption(&spec.title, (FONT, TITLE_SIZE))
            .margin(MARGIN)
            .x_label_area_size(X_LABEL_AREA)
            .y_label_area_size(Y_LABEL_AREA)
            .build_cartesian_2d(x_range, y_range)
            .map_err(draw_error)?;
        chart
            .configure_mesh()
            .disable_x_mesh()
            .x_desc(&spec.x_axis.label)
            .y_desc(&spec.y_axis.label)
            .x_label_formatter(&format_tick)
            .y_label_formatter(&format_tick)
            .label_style((FONT, LABEL_SIZE))
            .axis_desc_style((FONT, AXIS_TITLE_SIZE))
            .axis_style(self.chrome.axis)
            .bold_line_style(self.chrome.grid)
            .light_line_style(TRANSPARENT)
            .draw()
            .map_err(draw_error)?;
        let color = to_rgb(spec.series_colors()[0]);
        let line = to_rgb(spec.line_colors()[0]);
        let bins: Vec<[(f64, f64); 2]> = series
            .x
            .windows(2)
            .zip(&series.y)
            .map(|(edge, count)| [(edge[0], 0.0), (edge[1], *count)])
            .collect();
        for corners in &bins {
            draw_bar(root, &chart, corners, true, color, line)?;
        }
        Ok(())
    }

    fn draw_boxes(&self, root: &Area) -> Result<()> {
        let spec = self.spec;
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
        let y_start = y_range.start;
        let mut chart = self.categorical_chart(root, &categories, y_range)?;
        let colors = spec.style.series_colors(spec.boxes.len());
        let half = 0.3;
        let cap = 0.15;
        for (i, (b, color)) in spec.boxes.iter().zip(colors).enumerate() {
            let color = to_rgb(color);
            let x = i as f64;
            let lines = vec![
                vec![(x, b.lower_whisker), (x, b.q1)],
                vec![(x, b.q3), (x, b.upper_whisker)],
                vec![(x - cap, b.lower_whisker), (x + cap, b.lower_whisker)],
                vec![(x - cap, b.upper_whisker), (x + cap, b.upper_whisker)],
            ];
            chart
                .draw_series(
                    lines
                        .into_iter()
                        .map(|l| PathElement::new(l, self.chrome.axis.stroke_width(1))),
                )
                .map_err(draw_error)?;
            let body = [(x - half, b.q1), (x + half, b.q3)];
            chart
                .draw_series([
                    Rectangle::new(body, color.mix(0.75).filled()),
                    Rectangle::new(body, self.chrome.axis.stroke_width(1)),
                ])
                .map_err(draw_error)?;
            chart
                .draw_series(std::iter::once(PathElement::new(
                    vec![(x - half, b.median), (x + half, b.median)],
                    self.chrome.text.stroke_width(2),
                )))
                .map_err(draw_error)?;
            chart
                .draw_series(
                    b.outliers
                        .iter()
                        .map(|y| Circle::new((x, *y), 3, self.chrome.axis.stroke_width(1))),
                )
                .map_err(draw_error)?;
        }
        self.draw_x_categories(root, &chart, &categories, y_start)
    }

    fn draw_heatmap(&self, root: &Area) -> Result<()> {
        let spec = self.spec;
        let heatmap = spec
            .heatmap
            .as_ref()
            .expect("Failed reading heatmap values");
        let (n_rows, n_cols) = (heatmap.rows.len(), heatmap.cols.len());
        let (min, max) = heatmap.range().unwrap_or((0.0, 1.0));
        let span = if max > min { max - min } else { 1.0 };
        let x_label_area = x_label_area(&heatmap.cols, spec.style.width, spec.style.height);
        let y_label_area = label_width(&heatmap.rows) + AXIS_TITLE_SIZE as u32 * 2;
        let mut chart = ChartBuilder::on(root)
            .caption(&spec.title, (FONT, TITLE_SIZE))
            .margin(MARGIN)
            .margin_right(COLORBAR_SPACE)
            .x_label_area_size(x_label_area)
            .y_label_area_size(y_label_area)
            .build_cartesian_2d(category_coord(n_cols), category_coord(n_rows))
            .map_err(draw_error)?;
        chart
            .configure_mesh()
            .disable_mesh()
            .x_desc(&spec.x_axis.label)
            .y_desc(&spec.y_axis.label)
            .x_label_formatter(&|_| String::new())
            .y_label_formatter(&|_| String::new())
            .axis_desc_style((FONT, AXIS_TITLE_SIZE))
            .axis_style(self.chrome.axis)
            .draw()
            .map_err(draw_error)?;

        let annotate = n_rows * n_cols <= MAX_ANNOTATED_CELLS;
        for row in 0..n_rows {
            // First row at the top.
            let y = (n_rows - 1 - row) as f64;
            for col in 0..n_cols {
                let x = col as f64;
                let value = heatmap.get(row, col);
                let fill = value.map(|v| spec.style.colormap_at((v - min) / span));
                let cell = [(x - 0.5, y - 0.5), (x + 0.5, y + 0.5)];
                let fill_color = fill.map(to_rgb).unwrap_or(self.chrome.missing);
                chart
                    .draw_series([
                        Rectangle::new(cell, fill_color.filled()),
                        Rectangle::new(cell, self.chrome.background.stroke_width(1)),
                    ])
                    .map_err(draw_error)?;
                if fill.is_none() {
                    // Missing cells are pale, so outline them to reach 3:1.
                    let inset = [(x - 0.45, y - 0.45), (x + 0.45, y + 0.45)];
                    chart
                        .draw_series(std::iter::once(Rectangle::new(
                            inset,
                            self.chrome.axis.stroke_width(1),
                        )))
                        .map_err(draw_error)?;
                }
                if let (true, Some(v), Some(fill)) = (annotate, value, fill) {
                    let text_color = to_rgb(best_text_on(fill));
                    let style = TextStyle::from((FONT, LABEL_SIZE).into_font())
                        .color(&text_color)
                        .pos(Pos::new(HPos::Center, VPos::Center));
                    chart
                        .draw_series(std::iter::once(Text::new(format_tick(&v), (x, y), style)))
                        .map_err(draw_error)?;
                }
            }
        }

        let (x_start, y_start) = (-0.5, -0.5);
        self.draw_x_categories(root, &chart, &heatmap.cols, y_start)?;
        let style = TextStyle::from((FONT, LABEL_SIZE).into_font())
            .color(&self.chrome.text)
            .pos(Pos::new(HPos::Right, VPos::Center));
        for (row, label) in heatmap.rows.iter().enumerate() {
            let y = (n_rows - 1 - row) as f64;
            let (px, py) = chart.backend_coord(&(x_start, y));
            root.draw(&Text::new(
                truncate_label(label),
                (px - 6, py),
                style.clone(),
            ))
            .map_err(draw_error)?;
        }
        self.draw_colorbar(root, &chart, min, max)
    }

    fn draw_colorbar(
        &self,
        root: &Area,
        chart: &ChartContext<SVGBackend, Cartesian2d<CategoryCoord, CategoryCoord>>,
        min: f64,
        max: f64,
    ) -> Result<()> {
        let (x_pixels, y_pixels) = chart.plotting_area().get_pixel_range();
        let x0 = x_pixels.end + 24;
        let (top, bottom) = (y_pixels.start, y_pixels.end);
        let steps = 64;
        let step = (bottom - top) as f64 / steps as f64;
        for k in 0..steps {
            // Highest value at the top.
            let t = 1.0 - (k as f64 + 0.5) / steps as f64;
            let color = to_rgb(self.spec.style.colormap_at(t));
            let y0 = top + (step * k as f64).floor() as i32;
            let y1 = top + (step * (k + 1) as f64).ceil() as i32;
            root.draw(&Rectangle::new(
                [(x0, y0), (x0 + COLORBAR_WIDTH, y1)],
                color.filled(),
            ))
            .map_err(draw_error)?;
        }
        root.draw(&Rectangle::new(
            [(x0, top), (x0 + COLORBAR_WIDTH, bottom)],
            self.chrome.axis.stroke_width(1),
        ))
        .map_err(draw_error)?;
        let style = TextStyle::from((FONT, LABEL_SIZE).into_font())
            .color(&self.chrome.text)
            .pos(Pos::new(HPos::Left, VPos::Center));
        let ticks = if max > min { 5 } else { 1 };
        for i in 0..ticks {
            let t = if ticks > 1 {
                i as f64 / (ticks - 1) as f64
            } else {
                0.5
            };
            let value = min + (max - min) * t;
            let y = bottom - ((bottom - top) as f64 * t).round() as i32;
            let tick_end = x0 + COLORBAR_WIDTH + 4;
            root.draw(&PathElement::new(
                vec![(x0 + COLORBAR_WIDTH, y), (tick_end, y)],
                self.chrome.axis.stroke_width(1),
            ))
            .map_err(draw_error)?;
            root.draw(&Text::new(
                format_tick(&value),
                (tick_end + 4, y),
                style.clone(),
            ))
            .map_err(draw_error)?;
        }
        Ok(())
    }

    /// Chart with a categorical x axis (one slot per category) and numeric y axis.
    fn categorical_chart<'b>(
        &self,
        root: &Area<'b>,
        categories: &[String],
        y_range: Range<f64>,
    ) -> Result<ChartContext<'b, SVGBackend<'b>, Cartesian2d<CategoryCoord, RangedCoordf64>>> {
        let spec = self.spec;
        let mut chart = ChartBuilder::on(root)
            .caption(&spec.title, (FONT, TITLE_SIZE))
            .margin(MARGIN)
            .x_label_area_size(x_label_area(
                categories,
                spec.style.width,
                spec.style.height,
            ))
            .y_label_area_size(Y_LABEL_AREA)
            .build_cartesian_2d(category_coord(categories.len()), y_range)
            .map_err(draw_error)?;
        chart
            .configure_mesh()
            .disable_x_mesh()
            .x_desc(&spec.x_axis.label)
            .y_desc(&spec.y_axis.label)
            // Category labels are drawn separately so long labels can rotate.
            .x_label_formatter(&|_| String::new())
            .y_label_formatter(&format_tick)
            .label_style((FONT, LABEL_SIZE))
            .axis_desc_style((FONT, AXIS_TITLE_SIZE))
            .axis_style(self.chrome.axis)
            .bold_line_style(self.chrome.grid)
            .light_line_style(TRANSPARENT)
            .draw()
            .map_err(draw_error)?;
        Ok(chart)
    }

    /// Draw category labels under the x axis, rotated when they would overlap.
    fn draw_x_categories<Y: Ranged<ValueType = f64>>(
        &self,
        root: &Area,
        chart: &ChartContext<SVGBackend, Cartesian2d<CategoryCoord, Y>>,
        categories: &[String],
        y_start: f64,
    ) -> Result<()> {
        let rotate = rotate_labels(categories, self.spec.style.width);
        let base = TextStyle::from((FONT, LABEL_SIZE).into_font()).color(&self.chrome.text);
        let style = if rotate {
            base.transform(FontTransform::Rotate270)
                .pos(Pos::new(HPos::Right, VPos::Center))
        } else {
            base.pos(Pos::new(HPos::Center, VPos::Top))
        };
        for (i, label) in categories.iter().enumerate() {
            let (px, py) = chart.backend_coord(&(i as f64, y_start));
            root.draw(&Text::new(
                truncate_label(label),
                (px, py + 8),
                style.clone(),
            ))
            .map_err(draw_error)?;
        }
        Ok(())
    }
}

#[cfg(feature = "render")]
fn category_coord(count: usize) -> CategoryCoord {
    CategoryCoord { count }
}

/// Draw a bar from `corners[0]` (base) to `corners[1]` (value end) in data
/// coordinates: the fill, then an outline in the line color. Rounded bars
/// get rounded corners at the value end, like SEGUI chart bars.
#[cfg(feature = "render")]
fn draw_bar<X, Y>(
    root: &Area,
    chart: &ChartContext<SVGBackend, Cartesian2d<X, Y>>,
    corners: &[(f64, f64); 2],
    is_rounded: bool,
    fill: RGBColor,
    line: RGBColor,
) -> Result<()>
where
    X: Ranged<ValueType = f64>,
    Y: Ranged<ValueType = f64>,
{
    let (x0, base) = chart.backend_coord(&corners[0]);
    let (x1, end) = chart.backend_coord(&corners[1]);
    let radius = if is_rounded { BAR_RADIUS } else { 0.0 };
    let mut points = bar_outline(x0, x1, base, end, radius);
    root.draw(&Polygon::new(points.clone(), fill.filled()))
        .map_err(draw_error)?;
    points.push(points[0]);
    root.draw(&PathElement::new(points, line.stroke_width(1)))
        .map_err(draw_error)
}

/// Outline of a bar in pixels, from `base` to `end`, with the two corners
/// at `end` rounded by up to `radius`. The radius shrinks to fit narrow or
/// short bars, and bars hanging below the base round their lower end.
#[cfg(feature = "render")]
fn bar_outline(x0: i32, x1: i32, base: i32, end: i32, radius: f64) -> Vec<(i32, i32)> {
    let (left, right) = (x0.min(x1) as f64, x0.max(x1) as f64);
    let (base, end) = (base as f64, end as f64);
    let r = radius.min((right - left) / 2.0).min((end - base).abs());
    let point = |x: f64, y: f64| (x.round() as i32, y.round() as i32);
    if r < 1.0 {
        return vec![
            point(left, base),
            point(left, end),
            point(right, end),
            point(right, base),
        ];
    }
    // Pixel y grows downward, so the corners bend from `end` toward `base`.
    let toward_base = if end < base { 1.0 } else { -1.0 };
    let mut points = vec![point(left, base)];
    for k in 0..=CORNER_STEPS {
        let a = std::f64::consts::FRAC_PI_2 * k as f64 / CORNER_STEPS as f64;
        points.push(point(
            left + r * (1.0 - a.cos()),
            end + toward_base * r * (1.0 - a.sin()),
        ));
    }
    for k in 0..=CORNER_STEPS {
        let a = std::f64::consts::FRAC_PI_2 * k as f64 / CORNER_STEPS as f64;
        points.push(point(
            right - r * (1.0 - a.sin()),
            end + toward_base * r * (1.0 - a.cos()),
        ));
    }
    points.push(point(right, base));
    points
}

/// Chart chrome in plotters colors.
#[cfg(feature = "render")]
struct Chrome {
    background: RGBColor,
    text: RGBColor,
    axis: RGBColor,
    grid: RGBColor,
    missing: RGBColor,
    legend: RGBColor,
}

#[cfg(feature = "render")]
impl Chrome {
    fn new(tokens: &ChartTokens) -> Self {
        Self {
            background: to_rgb(tokens.background),
            text: to_rgb(tokens.text),
            axis: to_rgb(tokens.axis),
            grid: to_rgb(tokens.grid),
            missing: to_rgb(tokens.missing),
            legend: to_rgb(tokens.legend_background),
        }
    }
}

/// Bands behind the plot area, clipped to the y range.
#[cfg(feature = "render")]
fn draw_zones<DB, X>(
    chart: &mut ChartContext<'_, DB, Cartesian2d<X, RangedCoordf64>>,
    spec: &PlotSpec,
    x_range: Range<f64>,
    y_range: &Range<f64>,
) -> Result<()>
where
    DB: DrawingBackend,
    X: Ranged<ValueType = f64>,
{
    for zone in &spec.zones {
        let low = zone.from.min(zone.to).max(y_range.start);
        let high = zone.from.max(zone.to).min(y_range.end);
        if !(low.is_finite() && high.is_finite()) || high <= low {
            continue;
        }
        let fill = to_rgb(zone.color)
            .mix(zone.opacity.clamp(0.0, 1.0))
            .filled();
        chart
            .draw_series(std::iter::once(Rectangle::new(
                [(x_range.start, low), (x_range.end, high)],
                fill,
            )))
            .map_err(draw_error)?;
    }
    Ok(())
}

#[cfg(feature = "render")]
fn to_rgb(color: Rgb) -> RGBColor {
    RGBColor(color.r, color.g, color.b)
}

#[cfg(feature = "render")]
fn draw_error<E: std::error::Error + Send + Sync>(error: DrawingAreaErrorKind<E>) -> anyhow::Error {
    anyhow!("Failed drawing plot: {}", error)
}

#[cfg(feature = "render")]
fn to_png(tree: &usvg::Tree, scale: f32) -> Result<Vec<u8>> {
    let scale = if scale > 0.0 { scale } else { 1.0 };
    let size = tree
        .size()
        .to_int_size()
        .scale_by(scale)
        .context("Failed scaling the PNG output")?;
    let mut pixmap = tiny_skia::Pixmap::new(size.width(), size.height())
        .context("Failed allocating the PNG canvas")?;
    pixmap.fill(tiny_skia::Color::WHITE);
    resvg::render(
        tree,
        tiny_skia::Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    pixmap.encode_png().context("Failed encoding PNG")
}

// Plotters' corner for a legend position. Hidden legends are not drawn.
#[cfg(feature = "render")]
fn series_label_position(position: LegendPosition) -> SeriesLabelPosition {
    match position {
        LegendPosition::TopLeft => SeriesLabelPosition::UpperLeft,
        LegendPosition::BottomLeft => SeriesLabelPosition::LowerLeft,
        LegendPosition::BottomRight => SeriesLabelPosition::LowerRight,
        LegendPosition::TopRight | LegendPosition::Hidden => SeriesLabelPosition::UpperRight,
    }
}

#[cfg(all(feature = "render", feature = "pdf"))]
fn to_pdf(tree: &usvg::Tree) -> Result<Vec<u8>> {
    svg2pdf::to_pdf(
        tree,
        svg2pdf::ConversionOptions::default(),
        svg2pdf::PageOptions::default(),
    )
    .map_err(|e| anyhow!("Failed converting plot to PDF: {}", e))
}

#[cfg(all(feature = "render", not(feature = "pdf")))]
fn to_pdf(_tree: &usvg::Tree) -> Result<Vec<u8>> {
    anyhow::bail!("PDF output needs the `pdf` feature of segul-plot")
}

#[cfg(test)]
mod test {
    use super::*;
    #[cfg(feature = "render")]
    use crate::color::CvdKind;
    use crate::spec::ChartKind;
    use crate::spec::Series;
    #[cfg(feature = "render")]
    use crate::spec::{BoxStats, HeatmapData};

    #[cfg(feature = "render")]
    #[test]
    fn test_bar_outline_rounds_value_end() {
        // A bar from y = 100 (base) up to y = 20, 10 pixels wide.
        let points = bar_outline(0, 10, 100, 20, BAR_RADIUS);
        assert_eq!(points.first(), Some(&(0, 100)));
        assert_eq!(points.last(), Some(&(10, 100)));
        assert!(points.contains(&(0, 24)));
        assert!(points.contains(&(4, 20)));
        assert!(points.contains(&(6, 20)));
        assert!(points.contains(&(10, 24)));
        // The base corners stay square.
        assert!(points.iter().all(|&(_, y)| (20..=100).contains(&y)));
    }

    #[cfg(feature = "render")]
    #[test]
    fn test_bar_outline_below_base_and_small() {
        // Negative bars hang below the base and round their lower end.
        let points = bar_outline(0, 10, 50, 90, BAR_RADIUS);
        assert!(points.contains(&(0, 86)));
        assert!(points.contains(&(4, 90)));
        // Narrow bars shrink the radius; square bars keep four corners.
        let narrow = bar_outline(0, 4, 100, 20, BAR_RADIUS);
        assert!(narrow.contains(&(2, 20)));
        assert_eq!(bar_outline(0, 10, 100, 20, 0.0).len(), 4);
        assert_eq!(bar_outline(0, 10, 100, 100, BAR_RADIUS).len(), 4);
    }

    fn scatter() -> PlotSpec {
        let mut spec = PlotSpec::new("Scatter", ChartKind::Scatter, "x", "y");
        spec.series
            .push(Series::xy("a", vec![1.0, 2.0, 3.0], vec![3.0, 1.0, 2.0]));
        spec.series
            .push(Series::xy("b", vec![1.0, 2.0], vec![2.0, 2.5]));
        spec
    }

    #[cfg(feature = "render")]
    fn render_svg(spec: &PlotSpec) -> String {
        PlotRenderer::new(spec, &PlotFonts::new())
            .with_backend(PlotBackend::Plotters)
            .to_svg()
            .unwrap()
    }

    #[test]
    fn test_render_typst_source_without_fonts() {
        let spec = scatter();
        let fonts = PlotFonts::new();
        let renderer = PlotRenderer::new(&spec, &fonts);
        let typ = renderer.render_bytes(&PlotFormat::Typst).unwrap();
        assert!(String::from_utf8(typ).unwrap().contains("#segul-chart()"));
    }

    #[cfg(feature = "render")]
    #[test]
    fn test_render_svg_without_fonts() {
        let spec = scatter();
        let fonts = PlotFonts::new();
        let renderer = PlotRenderer::new(&spec, &fonts);
        let svg = renderer.render_bytes(&PlotFormat::Svg).unwrap();
        assert!(String::from_utf8(svg).unwrap().contains("<svg"));
        assert!(renderer.render_bytes(&PlotFormat::Png).is_err());
    }

    #[cfg(feature = "render")]
    #[test]
    fn test_render_png_and_pdf() {
        let spec = scatter();
        let fonts = PlotFonts::system();
        let renderer = PlotRenderer::new(&spec, &fonts);
        let png = renderer.render_bytes(&PlotFormat::Png).unwrap();
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
        let pdf = renderer.render_bytes(&PlotFormat::Pdf);
        if cfg!(feature = "pdf") {
            assert_eq!(&pdf.unwrap()[..5], b"%PDF-");
        } else {
            assert!(pdf.is_err());
        }
    }

    #[cfg(feature = "typst")]
    #[test]
    fn test_render_with_typst_backend() {
        let spec = scatter();
        let fonts = PlotFonts::system();
        if fonts.is_empty() {
            return;
        }
        let renderer = PlotRenderer::new(&spec, &fonts).with_backend(PlotBackend::Typst);
        assert_eq!(renderer.backend(), PlotBackend::Typst);
        let pdf = renderer.render_bytes(&PlotFormat::Pdf).unwrap();
        assert_eq!(&pdf[..5], b"%PDF-");
        let svg = renderer.to_svg().unwrap();
        assert!(svg.contains("<svg"));
        let png = renderer.render_bytes(&PlotFormat::Png).unwrap();
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
    }

    #[cfg(feature = "render")]
    #[test]
    fn test_render_to_file() {
        let dir = tempfile::TempDir::with_prefix("plot").unwrap();
        let output = dir.path().join("nested").join("plot.png");
        let fonts = PlotFonts::system();
        PlotRenderer::new(&scatter(), &fonts)
            .render(&output, &PlotFormat::Png)
            .unwrap();
        assert!(output.is_file());
    }

    #[cfg(feature = "render")]
    #[test]
    fn test_render_line_band() {
        let mut spec = PlotSpec::new("Line", ChartKind::Line, "x", "y");
        let mut series = Series::xy("q", vec![1.0, 2.0, 3.0], vec![30.0, 32.0, 31.0]);
        series.lower = Some(vec![20.0, 22.0, 21.0]);
        series.upper = Some(vec![40.0, 40.0, 40.0]);
        spec.series.push(series);
        assert!(render_svg(&spec).contains("<polygon"));
    }

    #[cfg(feature = "render")]
    #[test]
    fn test_render_bars() {
        for kind in [ChartKind::Bar, ChartKind::StackedBar] {
            let mut spec = PlotSpec::new("Bars", kind, "sample", "count");
            spec.categories = vec!["s1".into(), "s2".into()];
            spec.series.push(Series::categorical("a", vec![1.0, 2.0]));
            spec.series
                .push(Series::categorical("b", vec![3.0, f64::NAN]));
            let svg = render_svg(&spec);
            assert!(svg.contains(">\ns1\n<"));
            assert!(svg.contains(">\ns2\n<"));
        }
    }

    #[cfg(feature = "render")]
    #[test]
    fn test_render_histogram() {
        let mut spec = PlotSpec::new("Hist", ChartKind::Histogram, "x", "count");
        spec.series
            .push(Series::histogram("x", &[1.0, 2.0, 2.0, 5.0], 0));
        assert!(render_svg(&spec).contains("<rect"));
    }

    #[cfg(feature = "render")]
    #[test]
    fn test_render_heatmap_with_cvd() {
        let mut spec = PlotSpec::new("Heatmap", ChartKind::Heatmap, "", "");
        spec.heatmap = Some(
            HeatmapData::new(
                vec!["r1".into(), "r2".into()],
                vec!["c1".into(), "c2".into()],
                vec![0.0, 0.5, f64::NAN, 1.0],
            )
            .unwrap(),
        );
        spec.style.cvd = Some(CvdKind::Achromatopsia);
        let svg = render_svg(&spec);
        assert!(svg.contains(">\nr2\n<"));
        assert!(svg.contains(">\n0.5\n<"));
    }

    #[cfg(feature = "render")]
    #[test]
    fn test_render_boxes() {
        let mut spec = PlotSpec::new("Box", ChartKind::BoxPlot, "", "value");
        spec.boxes
            .push(BoxStats::from_values("a", &[1.0, 2.0, 3.0, 4.0, 50.0]).unwrap());
        spec.boxes
            .push(BoxStats::from_values("b", &[2.0, 2.0, 3.0]).unwrap());
        assert!(render_svg(&spec).contains("<circle"));
    }

    #[test]
    fn test_render_invalid_spec() {
        let spec = PlotSpec::new("Empty", ChartKind::Bar, "", "");
        let fonts = PlotFonts::new();
        assert!(PlotRenderer::new(&spec, &fonts).to_typst().is_err());
        #[cfg(feature = "render")]
        assert!(PlotRenderer::new(&spec, &fonts).to_svg().is_err());
    }
}
