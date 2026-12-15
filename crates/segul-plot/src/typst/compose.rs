//! Composed figures: charts and other Typst blocks laid out on a grid of
//! cells over one or more pages.
//!
//! A [`Composition`] holds the page [`CompositionLayout`] and its pages.
//! Each page is a grid of columns and rows; panels fill the cells in reading
//! order and may span several columns or rows. Panels hold a chart
//! ([`PlotSpec`]) or a ready Typst block, such as a tree figure from
//! `segul-core`. Every panel is placed at an exact position, so
//! [`panel_boxes`] gives the same geometry the compiled pages show.
//!
//! ```rust
//! use segul_plot::spec::{ChartKind, PlotSpec, Series};
//! use segul_plot::typst::compose::{ComposedPage, Composition, Panel, PanelContent};
//!
//! let mut spec = PlotSpec::new("Sites", ChartKind::Bar, "Type", "Count");
//! spec.categories = vec!["A".into(), "B".into()];
//! spec.series.push(Series::categorical("n", vec![1.0, 2.0]));
//! let page = ComposedPage::new(2, 1, vec![Panel::new(PanelContent::Chart(Box::new(spec)))]);
//! let composition = Composition::new(vec![page]);
//! assert!(composition.to_typst().unwrap().contains("(a)"));
//! ```
use std::fmt::Write;
use std::path::{Path, PathBuf};

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};

use crate::color::ui::ChartTokens;
use crate::color::{Rgb, Theme};
#[cfg(feature = "typst")]
use crate::fonts::PlotFonts;
#[cfg(feature = "typst")]
use crate::spec::PlotFormat;
use crate::spec::PlotSpec;
use crate::typst::emit::{emit_chart_block, emit_text_rule};
use crate::typst::markup::{num, rgb, string};
#[cfg(feature = "typst")]
use crate::typst::{TypstDocumentMode, TypstPdfStandard};
use crate::typst::{TypstOptions, write_bytes};

/// Points per millimeter.
pub const PT_PER_MM: f64 = 72.0 / 25.4;
/// Height kept for the figure title on the first page, in points.
const TITLE_HEIGHT_PT: f64 = 28.0;
/// Space between a panel and its caption, in points.
const CAPTION_GAP_PT: f64 = 3.0;
/// Space between a panel title and the panel, in points.
const PANEL_TITLE_GAP_PT: f64 = 2.0;
/// Inset of panel labels from the panel corner, in points.
const LABEL_INSET_PT: f64 = 2.0;
/// Smallest panel side that still draws, in points.
const MIN_PANEL_PT: f64 = 24.0;
/// Room taken off each grid row so rounding never spills onto a new page.
const ROUNDING_PT: f64 = 0.05;

/// Paper size of composed pages.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum PageSize {
    #[default]
    A4,
    UsLetter,
    Custom {
        width_mm: f64,
        height_mm: f64,
    },
}

impl PageSize {
    /// Portrait width and height in points.
    pub fn size_pt(self) -> (f64, f64) {
        match self {
            Self::A4 => (595.28, 841.89),
            Self::UsLetter => (612.0, 792.0),
            Self::Custom {
                width_mm,
                height_mm,
            } => (width_mm * PT_PER_MM, height_mm * PT_PER_MM),
        }
    }
}

/// How panels are labeled, counting across pages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum PanelLabels {
    None,
    /// `(a)`, `(b)`, ...
    #[default]
    LowerParen,
    /// `a`, `b`, ...
    Lower,
    /// `A`, `B`, ...
    Upper,
    /// `i`, `ii`, ...
    LowerRoman,
    /// `I`, `II`, ...
    UpperRoman,
}

impl PanelLabels {
    /// Label of the panel at `index`, or none.
    pub fn label(self, index: usize) -> Option<String> {
        match self {
            Self::None => None,
            Self::LowerParen => Some(format!("({})", letters(index))),
            Self::Lower => Some(letters(index)),
            Self::Upper => Some(letters(index).to_uppercase()),
            Self::LowerRoman => Some(roman(index + 1).to_lowercase()),
            Self::UpperRoman => Some(roman(index + 1)),
        }
    }
}

// I, II, ... in standard form; past 3999 the thousands repeat.
fn roman(mut n: usize) -> String {
    const NUMERALS: [(usize, &str); 13] = [
        (1000, "M"),
        (900, "CM"),
        (500, "D"),
        (400, "CD"),
        (100, "C"),
        (90, "XC"),
        (50, "L"),
        (40, "XL"),
        (10, "X"),
        (9, "IX"),
        (5, "V"),
        (4, "IV"),
        (1, "I"),
    ];
    let mut out = String::new();
    for (value, numeral) in NUMERALS {
        while n >= value {
            out.push_str(numeral);
            n -= value;
        }
    }
    out
}

// a..z, then aa, ab, ...
fn letters(index: usize) -> String {
    let mut n = index + 1;
    let mut out = Vec::new();
    while n > 0 {
        n -= 1;
        out.push((b'a' + (n % 26) as u8) as char);
        n /= 26;
    }
    out.iter().rev().collect()
}

/// Where a panel's title goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum PanelTitlePlacement {
    /// Centered above the panel, with the label at its left.
    #[default]
    Center,
    /// At the left above the panel; the label stays on the panel.
    Left,
    /// After the label, as in `(a) Species tree`.
    Label,
}

/// Page settings shared by every page of a composition.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CompositionLayout {
    pub page: PageSize,
    pub landscape: bool,
    pub margin_mm: f64,
    pub column_gutter_mm: f64,
    pub row_gutter_mm: f64,
    /// Title above the panels of the first page.
    pub title: Option<String>,
    pub panel_labels: PanelLabels,
    /// Text after every automatic label, such as `.` for `a.`.
    pub label_suffix: Option<String>,
    pub panel_title: PanelTitlePlacement,
    pub label_size_pt: f64,
    pub caption_size_pt: f64,
    pub theme: Theme,
    /// Page background; none uses the theme's. Text and lines follow it to
    /// stay readable.
    pub background: Option<Rgb>,
    /// Font family; none uses the fonts the compiler is given.
    pub font_family: Option<String>,
}

impl Default for CompositionLayout {
    fn default() -> Self {
        Self {
            page: PageSize::A4,
            landscape: false,
            margin_mm: 12.0,
            column_gutter_mm: 4.0,
            row_gutter_mm: 6.0,
            title: None,
            panel_labels: PanelLabels::LowerParen,
            label_suffix: None,
            panel_title: PanelTitlePlacement::Center,
            label_size_pt: 10.0,
            caption_size_pt: 8.0,
            theme: Theme::Light,
            background: None,
            font_family: None,
        }
    }
}

impl CompositionLayout {
    /// Page width and height in points, after orientation.
    pub fn page_size_pt(&self) -> (f64, f64) {
        let (w, h) = self.page.size_pt();
        if self.landscape { (h, w) } else { (w, h) }
    }

    /// This layout with the settings `style` replaces.
    pub fn for_page(&self, style: &PageStyle) -> Self {
        Self {
            page: style.page.unwrap_or(self.page),
            landscape: style.landscape.unwrap_or(self.landscape),
            margin_mm: style.margin_mm.unwrap_or(self.margin_mm),
            column_gutter_mm: style.column_gutter_mm.unwrap_or(self.column_gutter_mm),
            row_gutter_mm: style.row_gutter_mm.unwrap_or(self.row_gutter_mm),
            title: self.title.clone(),
            panel_labels: style.panel_labels.unwrap_or(self.panel_labels),
            label_suffix: style
                .label_suffix
                .clone()
                .or_else(|| self.label_suffix.clone()),
            panel_title: style.panel_title.unwrap_or(self.panel_title),
            label_size_pt: style.label_size_pt.unwrap_or(self.label_size_pt),
            caption_size_pt: style.caption_size_pt.unwrap_or(self.caption_size_pt),
            theme: style.theme.unwrap_or(self.theme),
            background: style.background(self),
            font_family: self.font_family.clone(),
        }
    }

    fn title(&self) -> Option<&str> {
        self.title
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
    }

    /// Label of a panel in `slot` whose automatic label is number
    /// `number`, or none. A panel's own label is kept as typed.
    pub fn panel_label(&self, slot: &PanelSlot, number: usize) -> Option<String> {
        if slot.hide_label {
            return None;
        }
        if let Some(label) = slot.label() {
            return Some(label.to_string());
        }
        let label = self.panel_labels.label(number)?;
        Some(match self.label_suffix.as_deref() {
            Some(suffix) => format!("{label}{suffix}"),
            None => label,
        })
    }

    fn caption_height_pt(&self) -> f64 {
        self.caption_size_pt.max(1.0) * 1.4 + CAPTION_GAP_PT
    }

    // Panel titles use the caption size in bold, or the label size after
    // the label.
    fn panel_title_height_pt(&self) -> f64 {
        self.panel_title_size_pt() * 1.4 + PANEL_TITLE_GAP_PT
    }

    fn panel_title_size_pt(&self) -> f64 {
        match self.panel_title {
            PanelTitlePlacement::Label => self.label_size_pt.max(1.0),
            _ => self.caption_size_pt.max(1.0),
        }
    }
}

/// What a panel draws.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum PanelContent {
    /// A chart sized to its cell.
    Chart(Box<PlotSpec>),
    /// Typst markup of a fixed-size block, such as `#block(...)[...]`. It
    /// shrinks to fit its cell and is centered across it.
    Block {
        typst: String,
        width_pt: f64,
        height_pt: f64,
    },
}

/// Cells a panel covers, its title, and its caption.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PanelSlot {
    pub col_span: usize,
    pub row_span: usize,
    /// Title above the panel.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub caption: Option<String>,
    /// Label of this panel in place of the automatic one, such as `A1`.
    /// The panel still takes its place in the count.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Leaves the panel without a label; later panels keep counting from
    /// the last labeled one.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub hide_label: bool,
}

impl Default for PanelSlot {
    fn default() -> Self {
        Self {
            col_span: 1,
            row_span: 1,
            title: None,
            caption: None,
            label: None,
            hide_label: false,
        }
    }
}

impl PanelSlot {
    fn label(&self) -> Option<&str> {
        self.label
            .as_deref()
            .map(str::trim)
            .filter(|l| !l.is_empty())
    }

    fn title(&self) -> Option<&str> {
        self.title
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
    }

    fn caption(&self) -> Option<&str> {
        self.caption
            .as_deref()
            .map(str::trim)
            .filter(|c| !c.is_empty())
    }
}

/// One panel of a page.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Panel {
    pub content: PanelContent,
    #[serde(flatten)]
    pub slot: PanelSlot,
}

impl Panel {
    pub fn new(content: PanelContent) -> Self {
        Self {
            content,
            slot: PanelSlot::default(),
        }
    }

    pub fn with_span(mut self, col_span: usize, row_span: usize) -> Self {
        self.slot.col_span = col_span;
        self.slot.row_span = row_span;
        self
    }

    pub fn with_title(mut self, title: impl Into<String>) -> Self {
        self.slot.title = Some(title.into());
        self
    }

    pub fn with_caption(mut self, caption: impl Into<String>) -> Self {
        self.slot.caption = Some(caption.into());
        self
    }

    pub fn with_label(mut self, label: impl Into<String>) -> Self {
        self.slot.label = Some(label.into());
        self
    }

    pub fn without_label(mut self) -> Self {
        self.slot.hide_label = true;
        self
    }
}

/// Grid of one page. Rows grow when the panels need more.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageGrid {
    pub columns: usize,
    pub rows: usize,
}

/// Settings of one page that replace the layout's; none uses the layout's.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PageStyle {
    /// Paper of this page.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page: Option<PageSize>,
    /// Turns the paper sideways.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub landscape: Option<bool>,
    /// Margin of this page.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub margin_mm: Option<f64>,
    /// Gap between columns.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub column_gutter_mm: Option<f64>,
    /// Gap between rows.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub row_gutter_mm: Option<f64>,
    /// Labels of the panels.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub panel_labels: Option<PanelLabels>,
    /// Text after automatic labels; empty adds none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label_suffix: Option<String>,
    /// Where panel titles go.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub panel_title: Option<PanelTitlePlacement>,
    /// Size of the labels.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label_size_pt: Option<f64>,
    /// Size of the captions.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub caption_size_pt: Option<f64>,
    /// Theme of this page. It also replaces the layout's background.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub theme: Option<Theme>,
    /// Background of this page.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub background: Option<Rgb>,
}

impl PageStyle {
    /// Margin of the page in points.
    pub fn margin_pt(&self, layout: &CompositionLayout) -> f64 {
        self.margin_mm.unwrap_or(layout.margin_mm).max(0.0) * PT_PER_MM
    }

    /// Background of the page, or none for the theme's.
    pub fn background(&self, layout: &CompositionLayout) -> Option<Rgb> {
        match self.theme {
            Some(_) => self.background,
            None => self.background.or(layout.background),
        }
    }
}

/// Grid, style, and panels of one page, as [`panel_boxes`] places them.
pub type PageSlots = (PageGrid, PageStyle, Vec<PanelSlot>);

/// One page of a composition.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ComposedPage {
    #[serde(flatten)]
    pub grid: PageGrid,
    #[serde(flatten)]
    pub style: PageStyle,
    pub panels: Vec<Panel>,
}

impl ComposedPage {
    pub fn new(columns: usize, rows: usize, panels: Vec<Panel>) -> Self {
        Self {
            grid: PageGrid { columns, rows },
            style: PageStyle::default(),
            panels,
        }
    }

    pub fn with_style(mut self, style: PageStyle) -> Self {
        self.style = style;
        self
    }
}

/// Where a panel sits on its page, in points from the top-left corner.
#[derive(Debug, Clone, PartialEq)]
pub struct PanelBox {
    /// Page index.
    pub page: usize,
    /// Panel index on its page.
    pub index: usize,
    /// Number of the panel's label, counting labeled panels across pages.
    pub number: usize,
    pub column: usize,
    pub row: usize,
    pub col_span: usize,
    pub row_span: usize,
    pub x_pt: f64,
    /// Top of the panel content, below its title.
    pub y_pt: f64,
    /// Height of the title row above `y_pt`, or 0 without a title.
    pub title_height_pt: f64,
    /// Width of the cells the panel covers.
    pub width_pt: f64,
    /// Height of the cells the panel covers, with the caption.
    pub cell_height_pt: f64,
    /// Height left for the panel content above its caption.
    pub height_pt: f64,
}

/// Places the panels of `pages` and returns their boxes, page by page.
///
/// Panels fill cells in reading order, skipping cells already covered.
/// Spans wider than the grid are narrowed to it, and pages gain rows when
/// the panels need more than the grid has.
pub fn panel_boxes(layout: &CompositionLayout, pages: &[PageSlots]) -> Result<Vec<Vec<PanelBox>>> {
    let mut number = 0;
    let mut all = Vec::with_capacity(pages.len());
    for (page, (grid, style, slots)) in pages.iter().enumerate() {
        let layout = layout.for_page(style);
        let (page_w, page_h) = layout.page_size_pt();
        let col_gap = layout.column_gutter_mm.max(0.0) * PT_PER_MM;
        let row_gap = layout.row_gutter_mm.max(0.0) * PT_PER_MM;
        let margin = style.margin_pt(&layout);
        let usable_w = page_w - 2.0 * margin;
        if grid.columns == 0 {
            bail!("Page {} needs at least one column", page + 1);
        }
        let title_h = if page == 0 && layout.title().is_some() {
            TITLE_HEIGHT_PT
        } else {
            0.0
        };
        let cells = place_cells(grid, slots);
        let rows = cells
            .iter()
            .map(|c| c.row + c.row_span)
            .max()
            .unwrap_or(0)
            .max(grid.rows)
            .max(1);
        let usable_h = page_h - 2.0 * margin - title_h;
        let cols = grid.columns as f64;
        let col_w = (usable_w - col_gap * (cols - 1.0)) / cols;
        let row_h = (usable_h - row_gap * (rows as f64 - 1.0)) / rows as f64 - ROUNDING_PT;
        if col_w < MIN_PANEL_PT || row_h < MIN_PANEL_PT {
            bail!(
                "Page {} has too many columns or rows for its size",
                page + 1
            );
        }
        let mut boxes = Vec::with_capacity(slots.len());
        for (index, (cell, slot)) in cells.iter().zip(slots).enumerate() {
            let width = cell.col_span as f64 * col_w + (cell.col_span as f64 - 1.0) * col_gap;
            let cell_h = cell.row_span as f64 * row_h + (cell.row_span as f64 - 1.0) * row_gap;
            let panel_title_h = if slot.title().is_some() {
                layout.panel_title_height_pt()
            } else {
                0.0
            };
            let caption_h = if slot.caption().is_some() {
                layout.caption_height_pt()
            } else {
                0.0
            };
            let height = cell_h - panel_title_h - caption_h;
            if height < MIN_PANEL_PT {
                bail!(
                    "Panel {} of page {} is too small for its title and caption",
                    index + 1,
                    page + 1
                );
            }
            boxes.push(PanelBox {
                page,
                index,
                number,
                column: cell.column,
                row: cell.row,
                col_span: cell.col_span,
                row_span: cell.row_span,
                x_pt: margin + cell.column as f64 * (col_w + col_gap),
                y_pt: margin + title_h + cell.row as f64 * (row_h + row_gap) + panel_title_h,
                title_height_pt: panel_title_h,
                width_pt: width,
                cell_height_pt: cell_h,
                height_pt: height,
            });
            if !slot.hide_label {
                number += 1;
            }
        }
        all.push(boxes);
    }
    Ok(all)
}

struct Cell {
    column: usize,
    row: usize,
    col_span: usize,
    row_span: usize,
}

// Row-major auto placement, like Typst's grid.
fn place_cells(grid: &PageGrid, slots: &[PanelSlot]) -> Vec<Cell> {
    let cols = grid.columns.max(1);
    let mut taken: Vec<Vec<bool>> = Vec::new();
    let mut cells = Vec::with_capacity(slots.len());
    let mut cursor = 0usize;
    for slot in slots {
        let col_span = slot.col_span.clamp(1, cols);
        let row_span = slot.row_span.max(1);
        let mut pos = cursor;
        loop {
            let (row, column) = (pos / cols, pos % cols);
            if column + col_span <= cols && is_free(&taken, row, column, col_span, row_span) {
                for r in row..row + row_span {
                    if taken.len() <= r {
                        taken.resize(r + 1, vec![false; cols]);
                    }
                    taken[r][column..column + col_span].fill(true);
                }
                cells.push(Cell {
                    column,
                    row,
                    col_span,
                    row_span,
                });
                cursor = pos + col_span;
                break;
            }
            pos += 1;
        }
    }
    cells
}

fn is_free(taken: &[Vec<bool>], row: usize, column: usize, cols: usize, rows: usize) -> bool {
    (row..row + rows).all(|r| {
        taken
            .get(r)
            .is_none_or(|line| (column..column + cols).all(|c| !line[c]))
    })
}

/// Charts and blocks laid out over one or more pages.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Composition {
    #[serde(default)]
    pub layout: CompositionLayout,
    pub pages: Vec<ComposedPage>,
}

impl Composition {
    pub fn new(pages: Vec<ComposedPage>) -> Self {
        Self {
            layout: CompositionLayout::default(),
            pages,
        }
    }

    pub fn with_layout(mut self, layout: CompositionLayout) -> Self {
        self.layout = layout;
        self
    }

    /// Boxes of every panel, page by page.
    pub fn panel_boxes(&self) -> Result<Vec<Vec<PanelBox>>> {
        panel_boxes(&self.layout, &self.slots())
    }

    /// Typst source of the whole composition.
    pub fn to_typst(&self) -> Result<String> {
        self.source(self.layout.font_family.as_deref())
    }

    /// Writes the Typst source to `output`.
    pub fn write_typst(&self, output: &Path) -> Result<()> {
        write_bytes(output, self.to_typst()?.as_bytes())
    }

    /// Compiles the composition to a PDF with one page per composed page.
    #[cfg(feature = "typst")]
    pub fn render_pdf(&self, fonts: &PlotFonts, pdf_standard: TypstPdfStandard) -> Result<Vec<u8>> {
        let (source, options) = self.compile_source(fonts, pdf_standard)?;
        crate::typst::compile_to_pdf(&source, fonts, &options)
    }

    /// Compiles the composition to one SVG per page.
    #[cfg(feature = "typst")]
    pub fn render_svg_pages(&self, fonts: &PlotFonts) -> Result<Vec<String>> {
        let (source, options) = self.compile_source(fonts, TypstPdfStandard::Default)?;
        crate::typst::compile_to_svg(&source, fonts, &options)
    }

    /// Compiles the composition to one PNG per page. `png_scale` is pixels
    /// per CSS pixel, as in [`PlotStyle::png_scale`](crate::spec::PlotStyle).
    #[cfg(feature = "typst")]
    pub fn render_png_pages(&self, fonts: &PlotFonts, png_scale: f32) -> Result<Vec<Vec<u8>>> {
        let (source, options) = self.compile_source(fonts, TypstPdfStandard::Default)?;
        crate::typst::compile_to_png(&source, fonts, &options, png_scale)
    }

    /// Writes the composition to `output` in `format` and returns the files
    /// written. PDF and Typst write one file. SVG and PNG write one file per
    /// page, numbered `name-1.svg`, `name-2.svg`, ... when there are several.
    #[cfg(feature = "typst")]
    pub fn render(
        &self,
        output: &Path,
        format: &PlotFormat,
        fonts: &PlotFonts,
        pdf_standard: TypstPdfStandard,
        png_scale: f32,
    ) -> Result<Vec<PathBuf>> {
        let pages: Vec<Vec<u8>> = match format {
            PlotFormat::Typst => {
                let (source, _) = self.compile_source(fonts, pdf_standard)?;
                vec![source.into_bytes()]
            }
            PlotFormat::Pdf => vec![self.render_pdf(fonts, pdf_standard)?],
            PlotFormat::Svg => self
                .render_svg_pages(fonts)?
                .into_iter()
                .map(String::into_bytes)
                .collect(),
            PlotFormat::Png => self.render_png_pages(fonts, png_scale)?,
        };
        let paths = page_paths(output, pages.len());
        for (path, bytes) in paths.iter().zip(&pages) {
            write_bytes(path, bytes)?;
        }
        Ok(paths)
    }

    fn slots(&self) -> Vec<PageSlots> {
        self.pages
            .iter()
            .map(|p| {
                let slots = p.panels.iter().map(|x| x.slot.clone()).collect();
                (p.grid, p.style.clone(), slots)
            })
            .collect()
    }

    fn validate(&self) -> Result<()> {
        if self.pages.is_empty() {
            bail!("The figure has no pages");
        }
        if self.pages.iter().all(|p| p.panels.is_empty()) {
            bail!("The figure has no panels");
        }
        for panel in self.pages.iter().flat_map(|p| &p.panels) {
            match &panel.content {
                PanelContent::Chart(spec) => spec.validate()?,
                PanelContent::Block {
                    width_pt,
                    height_pt,
                    ..
                } => {
                    if !(*width_pt > 0.0 && *height_pt > 0.0) {
                        bail!("Panel blocks need a size above zero");
                    }
                }
            }
        }
        Ok(())
    }

    #[cfg(feature = "typst")]
    fn compile_source(
        &self,
        fonts: &PlotFonts,
        pdf_standard: TypstPdfStandard,
    ) -> Result<(String, TypstOptions)> {
        let family = self
            .layout
            .font_family
            .clone()
            .or_else(|| fonts.family().map(str::to_string));
        let source = self.source(family.as_deref())?;
        let options = TypstOptions {
            mode: TypstDocumentMode::Standalone,
            theme: self.layout.theme,
            background: self.layout.background,
            font_family: family,
            pdf_standard,
            ..TypstOptions::default()
        };
        Ok((source, options))
    }

    fn source(&self, family: Option<&str>) -> Result<String> {
        self.validate()?;
        let boxes = self.panel_boxes()?;
        let layout = &self.layout;
        let tokens = ChartTokens::with_background(&layout.theme, layout.background);
        let (page_w, page_h) = layout.page_size_pt();
        let mut out = String::with_capacity(8192);
        let _ = writeln!(
            out,
            "#set page(width: {}pt, height: {}pt, margin: 0pt)",
            num(page_w),
            num(page_h)
        );
        let options = TypstOptions {
            theme: layout.theme,
            background: layout.background,
            font_family: family.map(str::to_string),
            ..TypstOptions::default()
        };
        emit_text_rule(&mut out, &options, &tokens);
        for (page_index, (page, page_boxes)) in self.pages.iter().zip(&boxes).enumerate() {
            // Each page is its own `page` call, so pages can differ in fill
            // and size.
            let layout = layout.for_page(&page.style);
            let tokens = ChartTokens::with_background(&layout.theme, layout.background);
            let margin = page.style.margin_pt(&layout);
            out.push('\n');
            let _ = writeln!(out, "// Page {}", page_index + 1);
            let size = layout.page_size_pt();
            let own_size = if size == (page_w, page_h) {
                String::new()
            } else {
                format!(", width: {}pt, height: {}pt", num(size.0), num(size.1))
            };
            let _ = writeln!(out, "#page(fill: {}{})[", rgb(tokens.background), own_size);
            let _ = writeln!(out, "#set text(fill: {})", rgb(tokens.text));
            if page_index == 0
                && let Some(title) = layout.title()
            {
                let _ = writeln!(
                    out,
                    "#place(top + left, dx: {}pt, dy: {}pt, text(size: 16pt, weight: \"bold\", \
                     {}))",
                    num(margin),
                    num(margin),
                    string(title)
                );
            }
            // An empty page still needs content to exist.
            if page.panels.is_empty() {
                let _ = writeln!(out, "#box()");
            }
            for (panel, b) in page.panels.iter().zip(page_boxes) {
                emit_panel(&mut out, panel, b, &layout, &tokens);
            }
            let _ = writeln!(out, "]");
        }
        Ok(out)
    }
}

fn emit_panel(
    out: &mut String,
    panel: &Panel,
    b: &PanelBox,
    layout: &CompositionLayout,
    tokens: &ChartTokens,
) {
    let label = layout.panel_label(&panel.slot, b.number);
    let _ = writeln!(out, "// Panel {}", b.index + 1);
    // Captions sit under what is drawn, so short blocks keep theirs close.
    let content_h = match &panel.content {
        PanelContent::Chart(spec) => {
            let block = emit_chart_block(spec, b.width_pt, b.height_pt, tokens);
            let _ = writeln!(
                out,
                "#place(top + left, dx: {}pt, dy: {}pt, {})",
                num(b.x_pt),
                num(b.y_pt),
                block.trim_end()
            );
            b.height_pt
        }
        PanelContent::Block {
            typst,
            width_pt,
            height_pt,
        } => {
            let scale = (b.width_pt / width_pt)
                .min(b.height_pt / height_pt)
                .min(1.0);
            let dx = b.x_pt + (b.width_pt - width_pt * scale) / 2.0;
            let _ = writeln!(
                out,
                "#place(top + left, dx: {}pt, dy: {}pt, scale(x: {}%, y: {}%, origin: top + \
                 left, reflow: true)[",
                num(dx),
                num(b.y_pt),
                num(scale * 100.0),
                num(scale * 100.0)
            );
            for line in typst.lines() {
                let _ = writeln!(out, "  {}", line);
            }
            let _ = writeln!(out, "])");
            height_pt * scale
        }
    };
    // A title takes the row above the panel. A centered title takes the
    // label into its row, and a title after the label joins it.
    let title = panel.slot.title();
    let title_y = b.y_pt - b.title_height_pt;
    let mut label = label;
    let mut label_in_title_row = false;
    if let Some(title) = title {
        let (text, x, width, align) = match layout.panel_title {
            PanelTitlePlacement::Label => {
                let text = match label.take() {
                    Some(label) => format!("{label} {title}"),
                    None => title.to_string(),
                };
                let inset = LABEL_INSET_PT;
                (text, b.x_pt + inset, b.width_pt - inset, "left")
            }
            PanelTitlePlacement::Left => (title.to_string(), b.x_pt, b.width_pt, "left"),
            PanelTitlePlacement::Center => {
                label_in_title_row = true;
                (title.to_string(), b.x_pt, b.width_pt, "center")
            }
        };
        let _ = writeln!(
            out,
            "#place(top + left, dx: {}pt, dy: {}pt, block(width: {}pt, align({}, text(size: \
             {}pt, weight: \"bold\", fill: {}, {}))))",
            num(x),
            num(title_y),
            num(width),
            align,
            num(layout.panel_title_size_pt()),
            rgb(tokens.text),
            string(&text)
        );
    }
    if let Some(label) = label {
        let label_y = if label_in_title_row {
            title_y
        } else {
            b.y_pt + LABEL_INSET_PT
        };
        let _ = writeln!(
            out,
            "#place(top + left, dx: {}pt, dy: {}pt, text(size: {}pt, weight: \"bold\", fill: \
             {}, {}))",
            num(b.x_pt + LABEL_INSET_PT),
            num(label_y),
            num(layout.label_size_pt.max(1.0)),
            rgb(tokens.text),
            string(&label)
        );
    }
    if let Some(caption) = panel.slot.caption() {
        let _ = writeln!(
            out,
            "#place(top + left, dx: {}pt, dy: {}pt, block(width: {}pt, align(center, text(size: \
             {}pt, fill: {}, {}))))",
            num(b.x_pt),
            num(b.y_pt + content_h + CAPTION_GAP_PT),
            num(b.width_pt),
            num(layout.caption_size_pt.max(1.0)),
            rgb(tokens.axis),
            string(caption)
        );
    }
}

/// `output` for one page, or `name-1.ext`, `name-2.ext`, ... beside it for
/// several.
pub fn page_paths(output: &Path, pages: usize) -> Vec<PathBuf> {
    if pages <= 1 {
        return vec![output.to_path_buf()];
    }
    let stem = output
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let ext = output
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    (1..=pages)
        .map(|i| output.with_file_name(format!("{}-{}{}", stem, i, ext)))
        .collect()
}

#[cfg(test)]
mod test {
    use super::*;
    use crate::spec::{ChartKind, Series};

    fn chart() -> PlotSpec {
        let mut spec = PlotSpec::new("Sites", ChartKind::Bar, "Type", "Count");
        spec.categories = vec!["A".into(), "B".into()];
        spec.series.push(Series::categorical("n", vec![1.0, 2.0]));
        spec
    }

    fn block() -> PanelContent {
        PanelContent::Block {
            typst: "#block(width: 400pt, height: 100pt)[tree]".to_string(),
            width_pt: 400.0,
            height_pt: 100.0,
        }
    }

    fn slot(col_span: usize, row_span: usize) -> PanelSlot {
        PanelSlot {
            col_span,
            row_span,
            title: None,
            caption: None,
            label: None,
            hide_label: false,
        }
    }

    #[test]
    fn test_letters() {
        assert_eq!(PanelLabels::LowerParen.label(0).unwrap(), "(a)");
        assert_eq!(PanelLabels::Upper.label(25).unwrap(), "Z");
        assert_eq!(PanelLabels::Lower.label(26).unwrap(), "aa");
        assert!(PanelLabels::None.label(0).is_none());
    }

    #[test]
    fn test_roman_labels() {
        assert_eq!(PanelLabels::UpperRoman.label(0).unwrap(), "I");
        assert_eq!(PanelLabels::UpperRoman.label(3).unwrap(), "IV");
        assert_eq!(PanelLabels::LowerRoman.label(8).unwrap(), "ix");
        assert_eq!(PanelLabels::LowerRoman.label(13).unwrap(), "xiv");
        assert_eq!(PanelLabels::UpperRoman.label(1993).unwrap(), "MCMXCIV");
        let json = serde_json::to_string(&PanelLabels::LowerRoman).unwrap();
        assert_eq!(json, "\"lower-roman\"");
    }

    #[test]
    fn test_label_suffix_and_own_labels() {
        let layout = CompositionLayout {
            panel_labels: PanelLabels::Upper,
            label_suffix: Some(".".into()),
            ..CompositionLayout::default()
        };
        assert_eq!(layout.panel_label(&slot(1, 1), 1).unwrap(), "B.");
        let mut own = slot(1, 1);
        own.label = Some(" A1 ".into());
        assert_eq!(layout.panel_label(&own, 0).unwrap(), "A1");
        own.hide_label = true;
        assert!(layout.panel_label(&own, 0).is_none());
        // Own labels show even when automatic labels are off.
        let off = CompositionLayout {
            panel_labels: PanelLabels::None,
            ..layout.clone()
        };
        own.hide_label = false;
        assert_eq!(off.panel_label(&own, 0).unwrap(), "A1");
        assert!(off.panel_label(&slot(1, 1), 0).is_none());
        // A panel with its own label keeps its place in the count.
        let composition = Composition::new(vec![ComposedPage::new(
            3,
            1,
            vec![
                Panel::new(block()).with_label("A1"),
                Panel::new(block()).with_label("A2").with_title("Tree"),
                Panel::new(block()),
            ],
        )])
        .with_layout(CompositionLayout {
            panel_title: PanelTitlePlacement::Label,
            ..layout
        });
        let source = composition.to_typst().unwrap();
        assert!(source.contains("\"A1\""));
        assert!(source.contains("\"A2 Tree\""));
        assert!(source.contains("\"C.\""));
    }

    #[test]
    fn test_place_cells_spans() {
        let grid = PageGrid {
            columns: 2,
            rows: 2,
        };
        let cells = place_cells(&grid, &[slot(1, 2), slot(1, 1), slot(1, 1), slot(3, 1)]);
        let pos: Vec<_> = cells
            .iter()
            .map(|c| (c.column, c.row, c.col_span))
            .collect();
        assert_eq!(pos, vec![(0, 0, 1), (1, 0, 1), (1, 1, 1), (0, 2, 2)]);
    }

    #[test]
    fn test_panel_boxes_geometry() {
        let layout = CompositionLayout {
            title: Some("Figure".into()),
            ..CompositionLayout::default()
        };
        let pages = vec![
            (
                PageGrid {
                    columns: 2,
                    rows: 2,
                },
                PageStyle::default(),
                vec![slot(2, 1), slot(1, 1)],
            ),
            (
                PageGrid {
                    columns: 1,
                    rows: 1,
                },
                PageStyle::default(),
                vec![slot(1, 1)],
            ),
        ];
        let boxes = panel_boxes(&layout, &pages).unwrap();
        let margin = 12.0 * PT_PER_MM;
        let first = &boxes[0][0];
        assert!((first.x_pt - margin).abs() < 1e-9);
        assert!((first.y_pt - (margin + TITLE_HEIGHT_PT)).abs() < 1e-9);
        assert!((first.width_pt - (595.28 - 2.0 * margin)).abs() < 1e-9);
        assert_eq!(boxes[0][1].row, 1);
        // Numbers count across pages; the title is only on page one.
        assert_eq!(boxes[1][0].number, 2);
        assert!((boxes[1][0].y_pt - margin).abs() < 1e-9);
    }

    #[test]
    fn test_rows_grow_with_panels() {
        let layout = CompositionLayout::default();
        let pages = vec![(
            PageGrid {
                columns: 1,
                rows: 1,
            },
            PageStyle::default(),
            vec![slot(1, 1), slot(1, 1)],
        )];
        let boxes = panel_boxes(&layout, &pages).unwrap();
        assert_eq!(boxes[0][1].row, 1);
        assert!(boxes[0][1].y_pt > boxes[0][0].y_pt + boxes[0][0].cell_height_pt);
    }

    #[test]
    fn test_too_many_rows() {
        let layout = CompositionLayout::default();
        let pages = vec![(
            PageGrid {
                columns: 1,
                rows: 100,
            },
            PageStyle::default(),
            vec![slot(1, 1)],
        )];
        assert!(panel_boxes(&layout, &pages).is_err());
    }

    #[test]
    fn test_caption_reduces_height() {
        let layout = CompositionLayout::default();
        let grid = PageGrid {
            columns: 1,
            rows: 1,
        };
        let mut captioned = slot(1, 1);
        captioned.caption = Some("Caption".into());
        let plain =
            panel_boxes(&layout, &[(grid, PageStyle::default(), vec![slot(1, 1)])]).unwrap();
        let with = panel_boxes(&layout, &[(grid, PageStyle::default(), vec![captioned])]).unwrap();
        assert!(with[0][0].height_pt < plain[0][0].height_pt);
        assert_eq!(with[0][0].cell_height_pt, plain[0][0].cell_height_pt);
    }

    #[test]
    fn test_panel_title_moves_content_down() {
        let layout = CompositionLayout::default();
        let grid = PageGrid {
            columns: 1,
            rows: 1,
        };
        let mut titled = slot(1, 1);
        titled.title = Some("Tree".into());
        titled.caption = Some("Caption".into());
        let plain =
            panel_boxes(&layout, &[(grid, PageStyle::default(), vec![slot(1, 1)])]).unwrap();
        let with = panel_boxes(&layout, &[(grid, PageStyle::default(), vec![titled])]).unwrap();
        let (plain, with) = (&plain[0][0], &with[0][0]);
        let title_h = layout.panel_title_height_pt();
        assert!((with.y_pt - (plain.y_pt + title_h)).abs() < 1e-9);
        let expected = plain.height_pt - title_h - layout.caption_height_pt();
        assert!((with.height_pt - expected).abs() < 1e-9);
        assert_eq!(with.cell_height_pt, plain.cell_height_pt);
    }

    #[test]
    fn test_blank_panel_title_is_ignored() {
        let layout = CompositionLayout::default();
        let grid = PageGrid {
            columns: 1,
            rows: 1,
        };
        let mut blank = slot(1, 1);
        blank.title = Some("  ".into());
        let plain =
            panel_boxes(&layout, &[(grid, PageStyle::default(), vec![slot(1, 1)])]).unwrap();
        let with = panel_boxes(&layout, &[(grid, PageStyle::default(), vec![blank])]).unwrap();
        assert_eq!(with[0][0], plain[0][0]);
    }

    #[test]
    fn test_panel_title_in_typst() {
        let composition = Composition::new(vec![ComposedPage::new(
            1,
            1,
            vec![Panel::new(PanelContent::Chart(Box::new(chart()))).with_title("Counts")],
        )]);
        let source = composition.to_typst().unwrap();
        assert!(source.contains("\"Counts\""));
    }

    #[test]
    fn test_hidden_labels_keep_count() {
        let layout = CompositionLayout::default();
        let grid = PageGrid {
            columns: 3,
            rows: 1,
        };
        let mut hidden = slot(1, 1);
        hidden.hide_label = true;
        let pages = [(
            grid,
            PageStyle::default(),
            vec![slot(1, 1), hidden, slot(1, 1)],
        )];
        let boxes = panel_boxes(&layout, &pages).unwrap();
        let numbers: Vec<_> = boxes[0].iter().map(|b| b.number).collect();
        assert_eq!(numbers, vec![0, 1, 1]);
        let composition = Composition::new(vec![ComposedPage::new(
            3,
            1,
            vec![
                Panel::new(block()),
                Panel::new(block()).without_label(),
                Panel::new(block()),
            ],
        )]);
        let source = composition.to_typst().unwrap();
        assert!(source.contains("\"(b)\""));
        assert!(!source.contains("\"(c)\""));
    }

    #[test]
    fn test_page_style_margin_and_background() {
        let layout = CompositionLayout::default();
        let grid = PageGrid {
            columns: 1,
            rows: 1,
        };
        let own = PageStyle {
            margin_mm: Some(2.0),
            background: Some(Rgb::new(0, 0, 0)),
            ..PageStyle::default()
        };
        let pages = [
            (grid, PageStyle::default(), vec![slot(1, 1)]),
            (grid, own.clone(), vec![slot(1, 1)]),
        ];
        let boxes = panel_boxes(&layout, &pages).unwrap();
        assert!((boxes[0][0].x_pt - 12.0 * PT_PER_MM).abs() < 1e-9);
        assert!((boxes[1][0].x_pt - 2.0 * PT_PER_MM).abs() < 1e-9);
        let composition = Composition::new(vec![
            ComposedPage::new(1, 1, vec![Panel::new(block())]),
            ComposedPage::new(1, 1, vec![Panel::new(block())]).with_style(own),
        ]);
        let source = composition.to_typst().unwrap();
        let fills: Vec<_> = source
            .lines()
            .filter(|l| l.starts_with("#page(fill:"))
            .collect();
        assert_eq!(fills.len(), 2);
        assert_ne!(fills[0], fills[1]);
        // Pages without a style keep the layout's background.
        let json = serde_json::to_string(&composition.pages[0]).unwrap();
        assert!(!json.contains("margin_mm"));
    }

    #[test]
    fn test_page_style_replaces_layout() {
        let layout = CompositionLayout {
            label_suffix: Some(".".into()),
            background: Some(Rgb::new(0, 0, 0)),
            ..CompositionLayout::default()
        };
        assert_eq!(layout.for_page(&PageStyle::default()), layout);
        let style = PageStyle {
            landscape: Some(true),
            column_gutter_mm: Some(10.0),
            panel_labels: Some(PanelLabels::Upper),
            label_suffix: Some(String::new()),
            theme: Some(Theme::Light),
            ..PageStyle::default()
        };
        let own = layout.for_page(&style);
        // A page's own theme drops the background of the layout.
        assert!(own.background.is_none());
        assert_eq!(own.panel_label(&slot(1, 1), 1).unwrap(), "B");
        let composition = Composition::new(vec![
            ComposedPage::new(2, 1, vec![Panel::new(block())]),
            ComposedPage::new(2, 1, vec![Panel::new(block())]).with_style(style),
        ])
        .with_layout(layout.clone());
        let boxes = composition.panel_boxes().unwrap();
        let (width, height) = layout.page_size_pt();
        let margins = 24.0 * PT_PER_MM;
        let expected = |page: f64, gap: f64| (page - margins - gap * PT_PER_MM) / 2.0;
        assert!((boxes[0][0].width_pt - expected(width, 4.0)).abs() < 1e-9);
        assert!((boxes[1][0].width_pt - expected(height, 10.0)).abs() < 1e-9);
        let source = composition.to_typst().unwrap();
        assert!(source.contains("\"(a).\""));
        assert!(source.contains("\"B\""));
        let own_size = format!("width: {}pt, height: {}pt)[", num(height), num(width));
        assert_eq!(source.matches(&own_size).count(), 1);
    }

    #[test]
    fn test_panel_title_after_label() {
        let layout = CompositionLayout {
            panel_title: PanelTitlePlacement::Label,
            ..CompositionLayout::default()
        };
        let composition = Composition::new(vec![ComposedPage::new(
            2,
            1,
            vec![
                Panel::new(block()).with_title("IQ-Tree Species"),
                Panel::new(block()).with_title("Plain").without_label(),
            ],
        )])
        .with_layout(layout.clone());
        let source = composition.to_typst().unwrap();
        assert!(source.contains("\"(a) IQ-Tree Species\""));
        assert!(source.contains("\"Plain\""));
        assert!(!source.contains("\"(a)\""));
        // The title row follows the label size.
        let grid = PageGrid {
            columns: 1,
            rows: 1,
        };
        let mut titled = slot(1, 1);
        titled.title = Some("T".into());
        let boxes = panel_boxes(&layout, &[(grid, PageStyle::default(), vec![titled])]).unwrap();
        assert!((boxes[0][0].title_height_pt - (10.0 * 1.4 + PANEL_TITLE_GAP_PT)).abs() < 1e-9);
    }

    #[test]
    fn test_to_typst() {
        let composition = Composition::new(vec![
            ComposedPage::new(
                2,
                1,
                vec![
                    Panel::new(PanelContent::Chart(Box::new(chart()))).with_caption("Bars"),
                    Panel::new(block()),
                ],
            ),
            ComposedPage::new(
                1,
                1,
                vec![Panel::new(PanelContent::Chart(Box::new(chart())))],
            ),
        ]);
        let source = composition.to_typst().unwrap();
        assert_eq!(source.matches("#page(fill:").count(), 2);
        assert!(source.contains("\"(c)\""));
        assert!(source.contains("\"Bars\""));
        // The 400 pt block shrinks into its half-page cell.
        assert!(source.contains("reflow: true"));
        assert!(!source.contains("x: 100.00%"));
    }

    #[test]
    fn test_validate() {
        assert!(Composition::new(Vec::new()).to_typst().is_err());
        assert!(
            Composition::new(vec![ComposedPage::new(1, 1, Vec::new())])
                .to_typst()
                .is_err()
        );
        let mut bad = chart();
        bad.series[0].y.pop();
        let page = ComposedPage::new(1, 1, vec![Panel::new(PanelContent::Chart(Box::new(bad)))]);
        assert!(Composition::new(vec![page]).to_typst().is_err());
    }

    #[test]
    fn test_serde_round_trip() {
        let composition = Composition::new(vec![ComposedPage::new(
            1,
            1,
            vec![Panel::new(block()).with_span(1, 1)],
        )]);
        let json = serde_json::to_string(&composition).unwrap();
        let back: Composition = serde_json::from_str(&json).unwrap();
        assert_eq!(back, composition);
    }

    #[test]
    fn test_page_paths() {
        let out = Path::new("figs").join("figure.png");
        assert_eq!(page_paths(&out, 1), vec![out.clone()]);
        let many = page_paths(&out, 2);
        assert_eq!(many[1], Path::new("figs").join("figure-2.png"));
    }

    #[cfg(feature = "typst")]
    #[test]
    fn test_render_pages() {
        let fonts = PlotFonts::system();
        if fonts.is_empty() {
            return;
        }
        let composition = Composition::new(vec![
            ComposedPage::new(
                1,
                1,
                vec![Panel::new(PanelContent::Chart(Box::new(chart())))],
            ),
            ComposedPage::new(1, 1, vec![Panel::new(block())]).with_style(PageStyle {
                margin_mm: Some(4.0),
                background: Some(Rgb::new(20, 20, 40)),
                landscape: Some(true),
                ..PageStyle::default()
            }),
            ComposedPage::new(1, 1, Vec::new()),
        ]);
        // Pages of their own fill never add blank pages between them.
        let pngs = composition.render_png_pages(&fonts, 0.5).unwrap();
        assert_eq!(pngs.len(), 3);
        let pdf = composition
            .render_pdf(&fonts, TypstPdfStandard::Default)
            .unwrap();
        assert!(pdf.starts_with(b"%PDF"));
        let dir = tempfile::tempdir().unwrap();
        let written = composition
            .render(
                &dir.path().join("figure.svg"),
                &PlotFormat::Svg,
                &fonts,
                TypstPdfStandard::Default,
                1.0,
            )
            .unwrap();
        assert_eq!(written.len(), 3);
        assert!(written.iter().all(|p| p.exists()));
    }
}
