//! Panels of composed pages, and where they sit.

use std::fmt::Write;

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};

use super::page::{CompositionLayout, PageGrid, PanelTitlePlacement};
use super::{
    CAPTION_GAP_PT, LABEL_INSET_PT, MIN_PANEL_PT, PT_PER_MM, PageSlots, ROUNDING_PT,
    TITLE_HEIGHT_PT,
};
use crate::color::ui::ChartTokens;
use crate::layout::PX_TO_PT;
use crate::spec::PlotSpec;
use crate::typst::emit::emit_chart_block;
use crate::typst::items::LineStroke;
use crate::typst::markup::{num, rgb, string};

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
    /// The image of the composition named `source`. It shrinks to fit its
    /// cell and is centered across it.
    Image {
        source: String,
        width_pt: f64,
        height_pt: f64,
    },
}

impl PanelContent {
    /// Width and height the content has when nothing limits it, in points.
    pub fn natural_size_pt(&self) -> (f64, f64) {
        match self {
            Self::Chart(spec) => (
                f64::from(spec.style.width.max(1)) * PX_TO_PT,
                f64::from(spec.style.height.max(1)) * PX_TO_PT,
            ),
            Self::Block {
                width_pt,
                height_pt,
                ..
            }
            | Self::Image {
                width_pt,
                height_pt,
                ..
            } => (*width_pt, *height_pt),
        }
    }
}

/// A frame around a panel with its title and caption.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PanelBorder {
    pub stroke: LineStroke,
    /// Corner radius.
    pub radius_pt: f64,
    /// Space between the frame and the panel.
    pub padding_pt: f64,
}

impl Default for PanelBorder {
    fn default() -> Self {
        Self {
            stroke: LineStroke::default(),
            radius_pt: 0.0,
            padding_pt: 4.0,
        }
    }
}

impl PanelBorder {
    /// Room the frame and its padding take on each side, in points.
    pub fn inset_pt(&self) -> f64 {
        self.stroke.width_pt.max(0.0) + self.padding_pt.max(0.0)
    }
}

/// Cells a panel covers, its title, its caption, and its border.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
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
    /// Frame around the panel.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub border: Option<PanelBorder>,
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
            border: None,
        }
    }
}

impl PanelSlot {
    pub(super) fn label(&self) -> Option<&str> {
        self.label
            .as_deref()
            .map(str::trim)
            .filter(|l| !l.is_empty())
    }

    pub(super) fn title(&self) -> Option<&str> {
        self.title
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
    }

    pub(super) fn caption(&self) -> Option<&str> {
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

    pub fn with_border(mut self, border: PanelBorder) -> Self {
        self.slot.border = Some(border);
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
    /// Width left for the panel content inside its border.
    pub width_pt: f64,
    /// Height of the cells the panel covers, with the caption.
    pub cell_height_pt: f64,
    /// Height left for the panel content above its caption.
    pub height_pt: f64,
    /// Room the border takes on each side, or 0 without one.
    pub inset_pt: f64,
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
        let usable_w = page_w - margin.left - margin.right;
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
        let usable_h = page_h - margin.top - margin.bottom - title_h;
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
            let inset = slot.border.map_or(0.0, |b| b.inset_pt());
            let width = width - 2.0 * inset;
            let height = cell_h - panel_title_h - caption_h - 2.0 * inset;
            if width < MIN_PANEL_PT || height < MIN_PANEL_PT {
                bail!(
                    "Panel {} of page {} is too small for its title, caption, and border",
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
                x_pt: margin.left + cell.column as f64 * (col_w + col_gap) + inset,
                y_pt: margin.top
                    + title_h
                    + cell.row as f64 * (row_h + row_gap)
                    + inset
                    + panel_title_h,
                title_height_pt: panel_title_h,
                width_pt: width,
                cell_height_pt: cell_h,
                height_pt: height,
                inset_pt: inset,
            });
            if !slot.hide_label {
                number += 1;
            }
        }
        all.push(boxes);
    }
    Ok(all)
}

pub(super) struct Cell {
    pub(super) column: usize,
    pub(super) row: usize,
    pub(super) col_span: usize,
    pub(super) row_span: usize,
}

// Row-major auto placement, like Typst's grid.
pub(super) fn place_cells(grid: &PageGrid, slots: &[PanelSlot]) -> Vec<Cell> {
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

pub(super) fn is_free(
    taken: &[Vec<bool>],
    row: usize,
    column: usize,
    cols: usize,
    rows: usize,
) -> bool {
    (row..row + rows).all(|r| {
        taken
            .get(r)
            .is_none_or(|line| (column..column + cols).all(|c| !line[c]))
    })
}

pub(super) fn emit_panel(
    out: &mut String,
    panel: &Panel,
    b: &PanelBox,
    layout: &CompositionLayout,
    tokens: &ChartTokens,
    image_path: impl Fn(&str) -> Option<String>,
) {
    let label = layout.panel_label(&panel.slot, b.number);
    let _ = writeln!(out, "// Panel {}", b.index + 1);
    if let Some(border) = &panel.slot.border {
        emit_panel_border(out, border, b, tokens);
    }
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
        PanelContent::Image {
            source,
            width_pt,
            height_pt,
        } => {
            let scale = (b.width_pt / width_pt)
                .min(b.height_pt / height_pt)
                .min(1.0);
            let alt = panel
                .slot
                .title()
                .map(|title| format!(", alt: {}", string(title)))
                .unwrap_or_default();
            let _ = writeln!(
                out,
                "#place(top + left, dx: {}pt, dy: {}pt, image({}, width: {}pt, height: {}pt{}))",
                num(b.x_pt + (b.width_pt - width_pt * scale) / 2.0),
                num(b.y_pt),
                string(&image_path(source).unwrap_or_default()),
                num(width_pt * scale),
                num(height_pt * scale),
                alt
            );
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

// The frame lies inside the cell, so frames of neighbors never overlap.
pub(super) fn emit_panel_border(
    out: &mut String,
    border: &PanelBorder,
    b: &PanelBox,
    tokens: &ChartTokens,
) {
    let half = border.stroke.width_pt.max(0.0) / 2.0;
    let _ = writeln!(
        out,
        "#place(top + left, dx: {}pt, dy: {}pt, rect(width: {}pt, height: {}pt, radius: {}pt, \
         stroke: {}))",
        num(b.x_pt - b.inset_pt + half),
        num(b.y_pt - b.title_height_pt - b.inset_pt + half),
        num(b.width_pt + 2.0 * (b.inset_pt - half)),
        num(b.cell_height_pt - 2.0 * half),
        num(border.radius_pt.max(0.0)),
        border.stroke.typst(tokens)
    );
}
