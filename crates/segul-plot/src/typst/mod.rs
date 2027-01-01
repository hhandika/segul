//! Native Typst plot export and compilation.
//!
//! Generates self-contained Typst source (`.typ`) from [`PlotSpec`] without any
//! external Typst packages. When the `typst` Cargo feature is enabled, the
//! embedded Typst compiler can also compile single charts and multi-plot
//! documents directly to PDF, SVG, and PNG in process.
#[cfg(feature = "typst")]
mod compile;
pub mod compose;
mod emit;
#[cfg(feature = "typst")]
pub mod import;
pub mod items;
pub mod markup;
pub mod recipe;
pub mod silhouette;

use std::fs;
use std::path::Path;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::color::{Rgb, Theme};
#[cfg(feature = "typst")]
use crate::fonts::PlotFonts;
#[cfg(feature = "typst")]
use crate::spec::PlotFormat;
use crate::spec::PlotSpec;
#[cfg(feature = "typst")]
use crate::typst::compile::TypstFiles;

/// Controls whether emitted `.typ` output is a complete standalone file or an
/// embeddable fragment without page setup rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TypstDocumentMode {
    /// Complete document with `#set page(...)` and `#set text(...)`.
    #[default]
    Standalone,
    /// Bare content block suitable for `#include` inside another document.
    Fragment,
}

/// PDF conformance profile when compiling Typst output to PDF.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TypstPdfStandard {
    /// Standard Typst PDF output.
    #[default]
    Default,
    /// PDF/A-2b archival output.
    PdfA2b,
    /// PDF/A-3b archival output.
    PdfA3b,
}

/// Configuration for Typst source generation and compilation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TypstOptions {
    pub mode: TypstDocumentMode,
    pub theme: Theme,
    /// Page and chart background; none uses the theme's. Text and lines
    /// follow it to stay readable.
    #[serde(default)]
    pub background: Option<Rgb>,
    /// Explicit font family name to emit in `#set text(font: ...)`.
    pub font_family: Option<String>,
    /// Override chart width in Typst points (`pt`). Defaults to `style.width * 0.75`.
    pub width_pt: Option<f64>,
    /// Override chart height in Typst points (`pt`). Defaults to `style.height * 0.75`.
    pub height_pt: Option<f64>,
    /// Page margin in points for standalone single-chart exports.
    pub page_margin_pt: f64,
    /// PDF conformance standard when exporting PDF.
    pub pdf_standard: TypstPdfStandard,
    /// Emit tagged PDF structure for accessibility.
    pub tagged_pdf: bool,
}

impl Default for TypstOptions {
    fn default() -> Self {
        Self {
            mode: TypstDocumentMode::Standalone,
            theme: Theme::Light,
            background: None,
            font_family: None,
            width_pt: None,
            height_pt: None,
            page_margin_pt: 0.0,
            pdf_standard: TypstPdfStandard::Default,
            tagged_pdf: true,
        }
    }
}

/// Page size for multi-plot [`TypstDocument`] exports.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TypstPageSize {
    Auto,
    #[default]
    A4,
    UsLetter,
    Custom {
        width_pt: f64,
        height_pt: f64,
    },
}

/// Page and grid layout for multi-plot [`TypstDocument`] exports.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TypstPageLayout {
    pub page: TypstPageSize,
    pub columns: usize,
    pub column_gutter_pt: f64,
    pub row_gutter_pt: f64,
    pub margin_pt: f64,
    pub title: Option<String>,
    pub subtitle: Option<String>,
    /// Prefix panels with `(a)`, `(b)`, `(c)`, ... labels.
    pub panel_labels: bool,
}

impl Default for TypstPageLayout {
    fn default() -> Self {
        Self {
            page: TypstPageSize::A4,
            columns: 1,
            column_gutter_pt: 12.0,
            row_gutter_pt: 16.0,
            margin_pt: 36.0,
            title: None,
            subtitle: None,
            panel_labels: false,
        }
    }
}

/// One chart entry inside a multi-plot [`TypstDocument`].
#[derive(Debug, Clone)]
pub struct TypstFigure<'a> {
    pub spec: &'a PlotSpec,
    pub caption: Option<String>,
    pub label: Option<String>,
}

impl<'a> TypstFigure<'a> {
    pub fn new(spec: &'a PlotSpec) -> Self {
        Self {
            spec,
            caption: None,
            label: None,
        }
    }

    pub fn with_caption(mut self, caption: impl Into<String>) -> Self {
        self.caption = Some(caption.into());
        self
    }

    pub fn with_label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }
}

impl<'a> From<&'a PlotSpec> for TypstFigure<'a> {
    fn from(spec: &'a PlotSpec) -> Self {
        Self::new(spec)
    }
}

/// Exports a single [`PlotSpec`] to `.typ` source, or compiles it to PDF/SVG/PNG
/// when the `typst` feature is enabled.
pub struct TypstExporter<'a> {
    spec: &'a PlotSpec,
    options: TypstOptions,
}

impl<'a> TypstExporter<'a> {
    pub fn new(spec: &'a PlotSpec) -> Self {
        Self {
            spec,
            options: TypstOptions::default(),
        }
    }

    pub fn with_options(mut self, options: TypstOptions) -> Self {
        self.options = options;
        self
    }

    /// Generate Typst source code for this chart.
    pub fn to_typst(&self) -> Result<String> {
        self.spec.validate()?;
        Ok(emit::emit_chart(self.spec, &self.options))
    }

    /// Write the generated `.typ` source file to `output`, creating parent directories.
    pub fn write_typst(&self, output: &Path) -> Result<()> {
        let source = self.to_typst()?;
        write_bytes(output, source.as_bytes())
    }

    /// Render the chart to bytes in the requested format.
    #[cfg(feature = "typst")]
    pub fn render_bytes(&self, format: &PlotFormat, fonts: &PlotFonts) -> Result<Vec<u8>> {
        match format {
            PlotFormat::Typst => Ok(self.to_typst()?.into_bytes()),
            PlotFormat::Pdf => self.render_pdf(fonts),
            PlotFormat::Svg => Ok(self.render_svg(fonts)?.into_bytes()),
            PlotFormat::Png => self.render_png(fonts),
        }
    }

    /// Render the chart to `output` in the requested format, creating parent directories.
    #[cfg(feature = "typst")]
    pub fn render(&self, output: &Path, format: &PlotFormat, fonts: &PlotFonts) -> Result<()> {
        let bytes = self.render_bytes(format, fonts)?;
        write_bytes(output, &bytes)
    }

    /// Compile the chart to PDF using the embedded Typst compiler.
    #[cfg(feature = "typst")]
    pub fn render_pdf(&self, fonts: &PlotFonts) -> Result<Vec<u8>> {
        let (source, opts) = self.compile_source(fonts)?;
        compile_to_pdf(&source, fonts, &opts)
    }

    /// Compile the chart to SVG using the embedded Typst compiler.
    #[cfg(feature = "typst")]
    pub fn render_svg(&self, fonts: &PlotFonts) -> Result<String> {
        let (source, opts) = self.compile_source(fonts)?;
        let pages = compile_to_svg(&source, fonts, &opts)?;
        pages
            .into_iter()
            .next()
            .context("Typst compilation produced no pages")
    }

    /// Compile the chart to PNG using the embedded Typst compiler.
    #[cfg(feature = "typst")]
    pub fn render_png(&self, fonts: &PlotFonts) -> Result<Vec<u8>> {
        let (source, opts) = self.compile_source(fonts)?;
        let pages = compile_to_png(&source, fonts, &opts, self.spec.style.png_scale)?;
        pages
            .into_iter()
            .next()
            .context("Typst compilation produced no pages")
    }

    #[cfg(feature = "typst")]
    fn compile_source(&self, fonts: &PlotFonts) -> Result<(String, TypstOptions)> {
        self.spec.validate()?;
        let mut opts = self.options.clone();
        opts.mode = TypstDocumentMode::Standalone;
        if opts.font_family.is_none() {
            opts.font_family = fonts.family().map(str::to_string);
        }
        let source = emit::emit_chart(self.spec, &opts);
        Ok((source, opts))
    }
}

/// Exports multiple [`PlotSpec`]s as a single multi-panel or multi-page Typst document.
pub struct TypstDocument<'a> {
    figures: Vec<TypstFigure<'a>>,
    options: TypstOptions,
    layout: TypstPageLayout,
}

impl<'a> TypstDocument<'a> {
    pub fn new(figures: Vec<TypstFigure<'a>>) -> Self {
        Self {
            figures,
            options: TypstOptions::default(),
            layout: TypstPageLayout::default(),
        }
    }

    pub fn from_specs(specs: &'a [PlotSpec]) -> Self {
        Self::new(specs.iter().map(TypstFigure::from).collect())
    }

    pub fn with_options(mut self, options: TypstOptions) -> Self {
        self.options = options;
        self
    }

    pub fn with_layout(mut self, layout: TypstPageLayout) -> Self {
        self.layout = layout;
        self
    }

    /// Generate Typst source code for the entire document.
    pub fn to_typst(&self) -> Result<String> {
        self.validate()?;
        Ok(emit::emit_document(
            &self.figures,
            &self.options,
            &self.layout,
        ))
    }

    /// Write the generated `.typ` source file to `output`, creating parent directories.
    pub fn write_typst(&self, output: &Path) -> Result<()> {
        let source = self.to_typst()?;
        write_bytes(output, source.as_bytes())
    }

    /// Compile the multi-plot document to a multi-page PDF.
    #[cfg(feature = "typst")]
    pub fn render_pdf(&self, fonts: &PlotFonts) -> Result<Vec<u8>> {
        let (source, opts) = self.compile_source(fonts)?;
        compile_to_pdf(&source, fonts, &opts)
    }

    /// Compile the document and return one SVG string per page.
    #[cfg(feature = "typst")]
    pub fn render_svg_pages(&self, fonts: &PlotFonts) -> Result<Vec<String>> {
        let (source, opts) = self.compile_source(fonts)?;
        compile_to_svg(&source, fonts, &opts)
    }

    /// Compile the document and return all pages stacked vertically into one SVG.
    #[cfg(feature = "typst")]
    pub fn render_svg_merged(&self, fonts: &PlotFonts, gap_pt: f64) -> Result<String> {
        let (source, opts) = self.compile_source(fonts)?;
        let doc = compile::compile_document(
            &source,
            fonts,
            opts.font_family.as_deref(),
            &TypstFiles::new(),
        )?;
        Ok(compile::export_svg_merged(&doc, gap_pt))
    }

    /// Compile the document and return one PNG image per page.
    #[cfg(feature = "typst")]
    pub fn render_png_pages(&self, fonts: &PlotFonts) -> Result<Vec<Vec<u8>>> {
        let (source, opts) = self.compile_source(fonts)?;
        let scale = self
            .figures
            .first()
            .map(|f| f.spec.style.png_scale)
            .unwrap_or(crate::spec::DEFAULT_PNG_SCALE);
        compile_to_png(&source, fonts, &opts, scale)
    }

    /// Render the document to `output`.
    ///
    /// Writes `.typ` source, a multi-page `.pdf`, a vertically merged `.svg`,
    /// or a PNG (single page directly, or vertically merged when multi-page).
    #[cfg(feature = "typst")]
    pub fn render(&self, output: &Path, format: &PlotFormat, fonts: &PlotFonts) -> Result<()> {
        match format {
            PlotFormat::Typst => self.write_typst(output),
            PlotFormat::Pdf => write_bytes(output, &self.render_pdf(fonts)?),
            PlotFormat::Svg => write_bytes(output, self.render_svg_merged(fonts, 12.0)?.as_bytes()),
            PlotFormat::Png => {
                let (source, opts) = self.compile_source(fonts)?;
                let scale = self
                    .figures
                    .first()
                    .map(|f| f.spec.style.png_scale)
                    .unwrap_or(crate::spec::DEFAULT_PNG_SCALE);
                let doc = compile::compile_document(
                    &source,
                    fonts,
                    opts.font_family.as_deref(),
                    &TypstFiles::new(),
                )?;
                let bytes = compile::export_png_merged(&doc, scale, 12.0)?;
                write_bytes(output, &bytes)
            }
        }
    }

    fn validate(&self) -> Result<()> {
        if self.figures.is_empty() {
            bail!("No figures to export in Typst document");
        }
        if self.layout.columns == 0 {
            bail!("Typst document layout requires at least 1 column");
        }
        for fig in &self.figures {
            fig.spec.validate()?;
        }
        Ok(())
    }

    #[cfg(feature = "typst")]
    fn compile_source(&self, fonts: &PlotFonts) -> Result<(String, TypstOptions)> {
        self.validate()?;
        let mut opts = self.options.clone();
        opts.mode = TypstDocumentMode::Standalone;
        if opts.font_family.is_none() {
            opts.font_family = fonts.family().map(str::to_string);
        }
        let source = emit::emit_document(&self.figures, &opts, &self.layout);
        Ok((source, opts))
    }
}

/// Most pixels a PNG export may hold, about 400 MB in memory.
pub const MAX_PNG_PIXELS: u64 = 100_000_000;
/// Longest side of a PNG export in pixels; the rasterizer draws larger
/// images incorrectly.
pub const MAX_PNG_SIDE: u64 = 32_767;

/// Pixel width and height of a PNG of a `width_pt` by `height_pt` page at
/// `png_scale`, as the Typst compiler renders it.
pub fn png_size(width_pt: f64, height_pt: f64, png_scale: f32) -> (u64, u64) {
    let pixel_per_pt = png_pixel_per_pt(png_scale);
    let side = |pt: f64| (pt.max(0.0) * pixel_per_pt).round().max(1.0) as u64;
    (side(width_pt), side(height_pt))
}

/// Fails when a `width_px` by `height_px` PNG is over [`MAX_PNG_PIXELS`] or
/// [`MAX_PNG_SIDE`], before any memory is used for it.
pub fn check_png_size(width_px: u64, height_px: u64) -> Result<()> {
    let too_many = width_px.saturating_mul(height_px) > MAX_PNG_PIXELS;
    if too_many || width_px.max(height_px) > MAX_PNG_SIDE {
        bail!(
            "Figure too large for PNG at this resolution ({width_px} × {height_px} px). \
             Use PDF or SVG, or a lower resolution"
        );
    }
    Ok(())
}

/// Fails when a PNG of a `width_pt` by `height_pt` page at `png_scale` is
/// too large. See [`check_png_size`].
pub fn check_png_page(width_pt: f64, height_pt: f64, png_scale: f32) -> Result<()> {
    let (width_px, height_px) = png_size(width_pt, height_pt, png_scale);
    check_png_size(width_px, height_px)
}

pub(crate) fn png_pixel_per_pt(png_scale: f32) -> f64 {
    let scale = if png_scale.is_finite() && png_scale > 0.0 {
        png_scale
    } else {
        1.0
    };
    f64::from(scale) / crate::layout::PX_TO_PT
}

/// Compile arbitrary Typst source to PDF using `fonts` and PDF options from `options`.
#[cfg(feature = "typst")]
pub fn compile_to_pdf(source: &str, fonts: &PlotFonts, options: &TypstOptions) -> Result<Vec<u8>> {
    let doc = compile::compile_document(
        source,
        fonts,
        options.font_family.as_deref(),
        &TypstFiles::new(),
    )?;
    compile::export_pdf(&doc, options)
}

/// Compile arbitrary Typst source to one SVG string per page.
#[cfg(feature = "typst")]
pub fn compile_to_svg(
    source: &str,
    fonts: &PlotFonts,
    options: &TypstOptions,
) -> Result<Vec<String>> {
    let doc = compile::compile_document(
        source,
        fonts,
        options.font_family.as_deref(),
        &TypstFiles::new(),
    )?;
    Ok(doc.pages().iter().map(compile::export_svg_page).collect())
}

/// Compile arbitrary Typst source to one PNG byte buffer per page.
#[cfg(feature = "typst")]
pub fn compile_to_png(
    source: &str,
    fonts: &PlotFonts,
    options: &TypstOptions,
    png_scale: f32,
) -> Result<Vec<Vec<u8>>> {
    let doc = compile::compile_document(
        source,
        fonts,
        options.font_family.as_deref(),
        &TypstFiles::new(),
    )?;
    doc.pages()
        .iter()
        .map(|page| compile::export_png_page(page, png_scale))
        .collect()
}

pub(crate) fn write_bytes(output: &Path, bytes: &[u8]) -> Result<()> {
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
    fs::write(output, bytes).with_context(|| format!("Failed writing plot to {}", output.display()))
}
