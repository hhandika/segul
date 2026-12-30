//! Page sizes that fit the panels of a page.

use super::page::{CompositionLayout, PageGrid, PageSize};
use super::panel::{PanelSlot, place_cells};
use super::{MIN_PANEL_PT, PT_PER_MM, ROUNDING_PT, TITLE_HEIGHT_PT};
use crate::typst::items::PageItem;

/// Longest side of a page sized to its panels, in millimeters. Larger
/// panels shrink to it.
pub const MAX_FIT_PAGE_MM: f64 = 1000.0;

/// The page that holds panels of `sizes`, each the width and height in
/// points of the content of a slot, at full size with their titles,
/// captions, borders, gaps, and margins. The page also reaches `items`
/// beside the panels. A page without panels is A4.
///
/// `layout` is that of the page, and `has_title` whether the figure title
/// sits on it.
pub(crate) fn fit_page_size(
    layout: &CompositionLayout,
    grid: &PageGrid,
    slots: &[PanelSlot],
    items: &[PageItem],
    sizes: &[(f64, f64)],
    has_title: bool,
) -> PageSize {
    if slots.is_empty() {
        return PageSize::A4;
    }
    let size = |scale: f64| panels_size(layout, grid, slots, sizes, has_title, scale);
    let max = MAX_FIT_PAGE_MM * PT_PER_MM;
    let (mut width, mut height) = size(1.0);
    if width > max || height > max {
        // The size grows no faster than linearly with the scale, so this
        // scale never passes the longest side.
        let (least_width, least_height) = size(0.0);
        let limit = |least: f64, full: f64| {
            if full > max {
                ((max - least) / (full - least)).max(0.0)
            } else {
                1.0
            }
        };
        (width, height) = size(limit(least_width, width).min(limit(least_height, height)));
    }
    let (mut width_mm, mut height_mm) = (width / PT_PER_MM, height / PT_PER_MM);
    for (right, bottom) in items.iter().map(PageItem::extent_mm) {
        width_mm = width_mm.max(right.min(MAX_FIT_PAGE_MM));
        height_mm = height_mm.max(bottom.min(MAX_FIT_PAGE_MM));
    }
    PageSize::Custom {
        width_mm,
        height_mm,
    }
}

// Page width and height in points with the content of the panels at `scale`.
// Columns are as wide as the widest panel needs, and rows as tall as the
// tallest, as in `panel_boxes`.
fn panels_size(
    layout: &CompositionLayout,
    grid: &PageGrid,
    slots: &[PanelSlot],
    sizes: &[(f64, f64)],
    has_title: bool,
    scale: f64,
) -> (f64, f64) {
    let col_gap = layout.column_gutter_mm.max(0.0) * PT_PER_MM;
    let row_gap = layout.row_gutter_mm.max(0.0) * PT_PER_MM;
    let margin = layout.margin_mm.to_pt();
    let cells = place_cells(grid, slots);
    let mut col_w = MIN_PANEL_PT;
    let mut row_h = MIN_PANEL_PT;
    let mut rows = grid.rows.max(1);
    for ((cell, slot), (width, height)) in cells.iter().zip(slots).zip(sizes) {
        let inset = slot.border.map_or(0.0, |b| b.inset_pt());
        let mut extra_h = 2.0 * inset;
        if slot.title().is_some() {
            extra_h += layout.panel_title_height_pt();
        }
        if slot.caption().is_some() {
            extra_h += layout.caption_height_pt();
        }
        let width = (width * scale).max(MIN_PANEL_PT) + 2.0 * inset;
        let height = (height * scale).max(MIN_PANEL_PT) + extra_h;
        let (cols, spanned) = (cell.col_span as f64, cell.row_span as f64);
        col_w = col_w.max((width - (cols - 1.0) * col_gap) / cols);
        row_h = row_h.max((height - (spanned - 1.0) * row_gap) / spanned);
        rows = rows.max(cell.row + cell.row_span);
    }
    let (cols, rows) = (grid.columns.max(1) as f64, rows as f64);
    let title_h = if has_title { TITLE_HEIGHT_PT } else { 0.0 };
    // Room for rounding on both sides keeps panels at full size.
    let width = cols * col_w + (cols - 1.0) * col_gap + margin.left + margin.right + ROUNDING_PT;
    let height = rows * (row_h + 2.0 * ROUNDING_PT)
        + (rows - 1.0) * row_gap
        + margin.top
        + margin.bottom
        + title_h;
    (width, height)
}

#[cfg(test)]
mod test {
    use super::*;
    use crate::typst::compose::{PageMargins, PageStyle, PanelBorder, panel_boxes};
    use crate::typst::items::{LineItem, ShapeItem};

    fn fit(
        layout: &CompositionLayout,
        grid: PageGrid,
        slots: &[PanelSlot],
        sizes: &[(f64, f64)],
    ) -> CompositionLayout {
        let has_title = layout.title().is_some();
        let page = fit_page_size(layout, &grid, slots, &[], sizes, has_title);
        CompositionLayout {
            page,
            ..layout.clone()
        }
    }

    fn grid(columns: usize, rows: usize) -> PageGrid {
        PageGrid { columns, rows }
    }

    #[test]
    fn test_panels_keep_their_size() {
        let layout = CompositionLayout {
            title: Some("Figure".into()),
            margin_mm: PageMargins {
                top: 5.0,
                right: 10.0,
                bottom: 20.0,
                left: 30.0,
            },
            ..CompositionLayout::default()
        };
        let slots = [
            PanelSlot {
                title: Some("Tree".into()),
                caption: Some("Caption".into()),
                border: Some(PanelBorder::default()),
                ..PanelSlot::default()
            },
            PanelSlot::default(),
            PanelSlot {
                col_span: 2,
                ..PanelSlot::default()
            },
        ];
        let sizes = [(300.0, 200.0), (150.0, 260.0), (700.0, 90.0)];
        let fitted = fit(&layout, grid(2, 1), &slots, &sizes);
        let pages = [(grid(2, 1), PageStyle::default(), slots.to_vec())];
        let boxes = panel_boxes(&fitted, &pages).unwrap().remove(0);
        for (b, (width, height)) in boxes.iter().zip(sizes) {
            assert!(b.width_pt >= width && b.height_pt >= height);
        }
        // The widest and tallest panels leave no room to spare.
        assert!(boxes[2].width_pt < 700.1);
        assert!(boxes[1].height_pt < 260.1);
    }

    #[test]
    fn test_large_panels_shrink() {
        let layout = CompositionLayout::default();
        let slots = [PanelSlot::default(), PanelSlot::default()];
        let sizes = [(400.0, 90_000.0), (400.0, 300.0)];
        let fitted = fit(&layout, grid(2, 1), &slots, &sizes);
        let (width, height) = fitted.page_size_pt();
        let max = MAX_FIT_PAGE_MM * PT_PER_MM;
        assert!(height <= max + 1e-6 && height > max * 0.99);
        assert!(width < 400.0);
        let pages = [(grid(2, 1), PageStyle::default(), slots.to_vec())];
        assert!(panel_boxes(&fitted, &pages).is_ok());
    }

    #[test]
    fn test_items_extend_the_page() {
        let layout = CompositionLayout::default();
        let items = [
            PageItem::Shape(ShapeItem {
                x_mm: 270.0,
                ..ShapeItem::default()
            }),
            PageItem::Line(LineItem {
                y1_mm: 350.0,
                ..LineItem::default()
            }),
        ];
        let slots = [PanelSlot::default()];
        let page = fit_page_size(&layout, &grid(1, 1), &slots, &items, &[(90.0, 90.0)], false);
        let expected = PageSize::Custom {
            width_mm: 300.0,
            height_mm: 350.0,
        };
        assert_eq!(page, expected);
        // Pages without panels stay A4.
        let page = fit_page_size(&layout, &grid(1, 1), &[], &items, &[], false);
        assert_eq!(page, PageSize::A4);
    }
}
