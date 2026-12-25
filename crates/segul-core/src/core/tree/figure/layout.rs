//! Sizes and positions of the parts of a tree figure.

use std::collections::HashMap;
use std::fmt::Write as _;

use segul_plot::color::ui::ChartTokens;
use segul_plot::typst::markup::{self, TextAlign, TextStyle};

use super::scene::spans_overlap;
use super::timescale::{numbers_height, timescale_row, timescale_rows};
use super::{
    AXIS_AREA, AXIS_GAP, CHAR_SHARE, CLADE_BAR_GAP, LABEL_GAP, Layout, MIN_SHOWN_TEXT,
    MIN_TREE_WIDTH, SceneSilhouette, TreeAxisKind, TreeFigureStyle, TreeScene, clade_bar_stroke,
    clade_label_width, silhouette_width, text_width, tip_display,
};
use crate::core::tree::recipe::{CladeMarkAlign, SilhouetteSide};

/// A clade bar or silhouette after the tip names.
struct Beside {
    column: usize,
    align_to: CladeMarkAlign,
    /// Rows whose names it lines up after.
    rows: (f64, f64),
    /// Edges in rows of what it draws.
    edges: (f64, f64),
}

impl<'a> Layout<'a> {
    // The title, colors, and top of a figure that places the rest itself.
    pub(super) fn frame(scene: &'a TreeScene, style: &'a TreeFigureStyle) -> Self {
        let tokens = ChartTokens::with_background(&style.theme, style.background);
        let margin = style.margin_pt.max(0.0);
        Self {
            scene,
            style,
            tokens,
            line: style.branch_color.unwrap_or(tokens.text),
            left: margin,
            top: margin + title_height(style) + style.row_pt * 0.5,
            x_min: scene.x_range.0,
            per_unit: 0.0,
            tree_width: 0.0,
            label_x: 0.0,
            names_end: 0.0,
            bar_xs: Vec::new(),
            silhouette_xs: Vec::new(),
            pushed_names: Vec::new(),
            timescale: Vec::new(),
            bottom: None,
            width: 0.0,
            height: 0.0,
            flip_text: false,
        }
    }

    pub(super) fn with_flip(
        scene: &'a TreeScene,
        style: &'a TreeFigureStyle,
        flip_text: bool,
    ) -> Self {
        let tokens = ChartTokens::with_background(&style.theme, style.background);
        let line = style.branch_color.unwrap_or(tokens.text);
        let margin = style.margin_pt.max(0.0);
        let title_h = title_height(style);
        let label_w = if style.show_tip_names {
            scene
                .tips
                .iter()
                .map(|t| tip_display(t).chars().count())
                .max()
                .unwrap_or(0) as f64
                * style.tip_size_pt
                * CHAR_SHARE
                + style.row_pt
        } else {
            0.0
        };
        let bar_widths = clade_bar_widths(scene, style);
        let bars_w: f64 = bar_widths.iter().sum::<f64>() + before_width(scene, style);
        let tree_width = match style.width_pt {
            Some(total) => {
                (total - 2.0 * margin - LABEL_GAP - label_w - bars_w).max(MIN_TREE_WIDTH)
            }
            None => style.tree_width_pt,
        };
        let (x_min, x_max) = scene.x_range;
        let span = (x_max - x_min).max(f64::EPSILON);
        let per_unit = tree_width / span;
        let left = margin;
        let top = margin + title_h + style.row_pt * 0.5;
        let label_x = left + tree_width + LABEL_GAP;
        let axis_h = match style.axis {
            TreeAxisKind::None => 0.0,
            _ => {
                AXIS_AREA
                    + if style.axis_label.is_some() {
                        12.0
                    } else {
                        0.0
                    }
            }
        };
        let timescale = timescale_rows(scene, style, tree_width);
        let timescale_h = if timescale.is_empty() {
            0.0
        } else {
            // Large axis numbers would reach past the usual axis area.
            let numbers = (numbers_height(style) - AXIS_AREA).max(0.0);
            let above = match style.axis {
                TreeAxisKind::None => AXIS_GAP,
                _ => numbers,
            };
            above + timescale.len() as f64 * timescale_row(style)
        };
        let height = top + scene.row_count as f64 * style.row_pt - style.row_pt * 0.5
            + axis_h
            + timescale_h
            + margin;
        let mut layout = Self {
            scene,
            style,
            tokens,
            line,
            left,
            top,
            x_min,
            per_unit,
            tree_width,
            label_x,
            silhouette_xs: vec![0.0; scene.silhouettes.len()],
            pushed_names: vec![None; scene.tips.len()],
            names_end: left + tree_width,
            bar_xs: Vec::new(),
            timescale,
            bottom: None,
            width: 0.0,
            height,
            flip_text,
        };
        layout.place_before_names();
        layout.names_end = layout.name_end(f64::NEG_INFINITY, f64::INFINITY);
        layout.place_bars(&bar_widths);
        layout.place_at_nodes();
        let bars_right = scene
            .clade_bars
            .iter()
            .zip(&layout.bar_xs)
            .map(|(bar, x)| x + clade_bar_stroke(style, bar) + clade_label_width(style, bar))
            .chain(
                scene
                    .silhouettes
                    .iter()
                    .zip(&layout.silhouette_xs)
                    .map(|(item, x)| x + silhouette_width(style, item)),
            )
            .fold(f64::NEG_INFINITY, f64::max);
        // Fitted figures end at the content; set widths never shrink.
        let content = layout
            .names_end
            .max(bars_right)
            .max(left + tree_width + LABEL_GAP)
            + margin;
        layout.width = match style.width_pt {
            Some(total) => total.max(content),
            None => content,
        };
        layout
    }

    // Right end of the drawn tip names on rows `top_y` to `bottom_y`, or of
    // the tips without names. Text widths are estimated, so a little room
    // is left after them.
    pub(super) fn name_end(&self, top_y: f64, bottom_y: f64) -> f64 {
        let row = self.style.row_pt;
        // Names hidden in a shrunk figure keep their room, so the size does
        // not depend on the scale it is shown at.
        let shows_names = self.style.show_tip_names;
        let size = self.style.tip_size_pt;
        let mut end = f64::NEG_INFINITY;
        for (tip, pushed) in self.scene.tips.iter().zip(&self.pushed_names) {
            if tip.y < top_y || tip.y > bottom_y {
                continue;
            }
            let x = self.px(tip.x);
            let tip_end = if let Some(start) = pushed {
                if shows_names {
                    start + text_width(&tip_display(tip), size)
                } else {
                    *start
                }
            } else if tip.folded_tips.is_some() {
                let wedge = x + tip.wedge_width(row);
                if shows_names {
                    wedge + LABEL_GAP + text_width(&tip_display(tip), size)
                } else {
                    wedge
                }
            } else if !shows_names {
                x
            } else {
                let start = if self.style.align_tips {
                    self.label_x
                } else {
                    x + LABEL_GAP
                };
                start + text_width(&tip_display(tip), size)
            };
            end = end.max(tip_end);
        }
        if end.is_finite() {
            end + row * 0.25
        } else {
            self.left + self.tree_width
        }
    }

    /// Where the first tip name on the rows from `top_y` to `bottom_y`
    /// starts, or the tips themselves when names are hidden.
    pub(super) fn name_start(&self, top_y: f64, bottom_y: f64) -> f64 {
        let mut start = f64::INFINITY;
        for (tip, pushed) in self.scene.tips.iter().zip(&self.pushed_names) {
            if tip.y < top_y || tip.y > bottom_y {
                continue;
            }
            let x = self.px(tip.x);
            let tip_start = if let Some(start) = pushed {
                *start
            } else if !self.style.show_tip_names {
                x
            } else if tip.folded_tips.is_some() {
                x + tip.wedge_width(self.style.row_pt) + LABEL_GAP
            } else if self.style.align_tips {
                self.label_x
            } else {
                x + LABEL_GAP
            };
            start = start.min(tip_start);
        }
        if start.is_finite() {
            start
        } else {
            self.left + self.tree_width
        }
    }

    // Puts silhouettes between the tips and names of their rows, and moves
    // those names past them. Aligned names keep one column, so all move.
    fn place_before_names(&mut self) {
        let row = self.style.row_pt;
        let is_aligned = self.style.align_tips && self.style.show_tip_names;
        let items = &self.scene.silhouettes;
        let mut order: Vec<usize> = (0..items.len())
            .filter(|&i| items[i].side == SilhouetteSide::Before)
            .collect();
        if order.is_empty() {
            return;
        }
        order.sort_by_key(|&i| items[i].column);
        let covered = |item: &SceneSilhouette| self.tips_on(item.top_y, item.bottom_y);
        let end = |i: usize, x: f64| x + silhouette_width(self.style, &items[i]) + LABEL_GAP;
        let mut xs = vec![0.0; items.len()];
        for (n, &i) in order.iter().enumerate() {
            let mut x = self.scene.tips[covered(&items[i])]
                .iter()
                .map(|t| {
                    let wedge = t.folded_tips.map_or(0.0, |_| t.wedge_width(row));
                    self.px(t.x) + wedge + LABEL_GAP
                })
                .fold(self.left, f64::max);
            if is_aligned {
                x = x.max(self.label_x);
            }
            // Those of one column never overlap.
            let lower = order[..n]
                .iter()
                .take_while(|&&j| items[j].column < items[i].column);
            for &j in lower {
                let (a, b) = (&items[i], &items[j]);
                if spans_overlap(
                    (a.top_y - 0.5, a.bottom_y + 0.5),
                    (b.top_y - 0.5, b.bottom_y + 0.5),
                ) {
                    x = x.max(end(j, xs[j]));
                }
            }
            xs[i] = x;
        }
        let mut pushed: Vec<Option<f64>> = vec![None; self.scene.tips.len()];
        for &i in &order {
            for start in &mut pushed[covered(&items[i])] {
                let x = end(i, xs[i]);
                *start = Some(start.map_or(x, |s| s.max(x)));
            }
        }
        self.pushed_names = pushed;
        if is_aligned {
            let column = order
                .iter()
                .map(|&i| end(i, xs[i]))
                .fold(self.label_x, f64::max);
            self.label_x = column;
            for start in self.pushed_names.iter_mut().flatten() {
                *start = column;
            }
        }
        self.silhouette_xs = xs;
    }

    // Indexes of the tips on rows `top_y` to `bottom_y`; tips are listed
    // from the top row down.
    pub(super) fn tips_on(&self, top_y: f64, bottom_y: f64) -> std::ops::Range<usize> {
        let tips = &self.scene.tips;
        let start = tips.partition_point(|t| t.y < top_y);
        start..tips.partition_point(|t| t.y <= bottom_y).max(start)
    }

    // Puts silhouettes at their nodes, inside the left edge of the tree.
    fn place_at_nodes(&mut self) {
        for (i, item) in self.scene.silhouettes.iter().enumerate() {
            let width = silhouette_width(self.style, item);
            let x = match item.side {
                SilhouetteSide::Above | SilhouetteSide::Below => self.px(item.x) - width,
                SilhouetteSide::Node => self.px(item.x) - width / 2.0,
                SilhouetteSide::Before | SilhouetteSide::After => continue,
            };
            self.silhouette_xs[i] = x.max(self.left);
        }
    }

    // Places the clade bars and the silhouettes after the names: past the
    // names their alignment names, pushed out past marks of lower columns on
    // overlapping rows so marks never cross, then past the lower columns
    // themselves.
    fn place_bars(&mut self, widths: &[f64]) {
        let after: Vec<usize> = (0..self.scene.silhouettes.len())
            .filter(|&i| self.scene.silhouettes[i].side == SilhouetteSide::After)
            .collect();
        let bars = self.scene.clade_bars.iter().map(|bar| Beside {
            column: bar.column,
            align_to: bar.align_to,
            rows: (bar.top_y, bar.bottom_y),
            edges: (bar.top_y - 0.5, bar.bottom_y + 0.5),
        });
        let silhouettes = after.iter().map(|&i| {
            let item = &self.scene.silhouettes[i];
            Beside {
                column: item.column,
                align_to: item.align_to,
                rows: item.align_rows,
                edges: (item.draw_top, item.draw_bottom),
            }
        });
        let marks: Vec<Beside> = bars.chain(silhouettes).collect();
        let mut order: Vec<usize> = (0..marks.len()).collect();
        order.sort_by_key(|&i| marks[i].column);
        let mut anchors = vec![0.0; marks.len()];
        // Drawings of a mark that repeats line up after the same names.
        let mut ends: HashMap<(u64, u64), f64> = HashMap::new();
        for (n, &i) in order.iter().enumerate() {
            let mark = &marks[i];
            let mut anchor = match mark.align_to {
                CladeMarkAlign::Tree => self.names_end,
                CladeMarkAlign::Clade => *ends
                    .entry((mark.rows.0.to_bits(), mark.rows.1.to_bits()))
                    .or_insert_with(|| self.name_end(mark.rows.0, mark.rows.1)),
            };
            for &j in &order[..n] {
                let lower = &marks[j];
                if lower.column >= mark.column {
                    break;
                }
                if spans_overlap(lower.edges, mark.edges) {
                    anchor = anchor.max(anchors[j]);
                }
            }
            anchors[i] = anchor;
        }
        let xs: Vec<f64> = marks
            .iter()
            .zip(anchors)
            .map(|(mark, anchor)| {
                let below: f64 = widths.iter().take(mark.column).sum();
                anchor + below + CLADE_BAR_GAP
            })
            .collect();
        let (bars, silhouettes) = xs.split_at(self.scene.clade_bars.len());
        self.bar_xs = bars.to_vec();
        for (&i, &x) in after.iter().zip(silhouettes) {
            self.silhouette_xs[i] = x;
        }
    }

    /// Right end of the tip name on row `y`, or of the tip without names.
    pub(in crate::core::tree) fn tip_end(&self, y: f64) -> f64 {
        self.name_end(y - 0.25, y + 0.25)
    }

    // Items `emit` draws, counted without drawing them.
    pub(in crate::core::tree) fn drawn_items(&self) -> usize {
        let lines = if self.is_shrunk() {
            let (vertical, horizontal) = self.merged_lines();
            vertical.len() + horizontal.len()
        } else {
            self.scene.connectors.len() + self.scene.branches.len()
        };
        let symbols = if self.shows_text(self.style.symbol_size_pt) {
            self.scene.symbols.len()
        } else {
            0
        };
        let node_labels =
            if self.style.show_node_labels && self.shows_text(self.style.node_label_size_pt) {
                self.scene.node_labels.len()
            } else {
                0
            };
        let shows_names = self.style.show_tip_names && self.shows_text(self.style.tip_size_pt);
        let folded = self
            .scene
            .tips
            .iter()
            .filter(|t| t.folded_tips.is_some())
            .count();
        let names = if shows_names {
            // Aligned names add a dotted leader each.
            self.scene.tips.len() * if self.style.align_tips { 2 } else { 1 }
        } else {
            0
        };
        let highlights: usize = self
            .scene
            .highlights
            .iter()
            .map(|h| h.branches.len() + h.connectors.len())
            .sum();
        let clade_marks = self.scene.clade_boxes.len() + self.scene.clade_bars.len() * 2;
        lines
            + self.scene.silhouettes.len()
            + self.scene.bars.len()
            + symbols
            + node_labels
            + folded
            + names
            + highlights
            + clade_marks
    }

    pub(super) fn is_shrunk(&self) -> bool {
        self.display_scale() < 1.0
    }

    pub(super) fn display_scale(&self) -> f64 {
        let scale = self.style.display_scale;
        if scale.is_finite() && scale > 0.0 {
            scale.min(1.0)
        } else {
            1.0
        }
    }

    // Whether text `size_pt` tall is large enough to read as shown.
    pub(super) fn shows_text(&self, size_pt: f64) -> bool {
        size_pt * self.display_scale() >= MIN_SHOWN_TEXT
    }

    // A text box, as `markup::text_box` draws it. On a mirrored figure the
    // box turns back around its middle, so left and right alignment swap
    // to keep the text at the same end of the box.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn text_box(
        &self,
        out: &mut String,
        x: f64,
        y: f64,
        w: f64,
        h: f64,
        content: &str,
        style: TextStyle,
    ) {
        if !self.flip_text {
            markup::text_box(out, x, y, w, h, content, style);
            return;
        }
        let align = match style.align {
            TextAlign::Left => "right",
            TextAlign::Center => "center",
            TextAlign::Right => "left",
        };
        let weight = if style.bold { ", weight: \"bold\"" } else { "" };
        let italic = if style.italic {
            ", style: \"italic\""
        } else {
            ""
        };
        let _ = writeln!(
            out,
            "#place(top + left, dx: {}pt, dy: {}pt, scale(x: -100%, box(width: {}pt, height: {}pt, \
             align({align} + horizon, text(size: {}pt{weight}{italic}, fill: {}, {})))))",
            markup::num(x),
            markup::num(y),
            markup::num(w.max(0.0)),
            markup::num(h.max(0.0)),
            markup::num(style.size_pt),
            markup::rgb(style.color),
            markup::string(content)
        );
    }
}

fn title_height(style: &TreeFigureStyle) -> f64 {
    match &style.title {
        Some(title) if !title.is_empty() => style.tip_size_pt * 2.2,
        _ => 0.0,
    }
}

/// Width of each clade bar column, with the gap before it and its widest
/// label or silhouette.
pub(super) fn clade_bar_widths(scene: &TreeScene, style: &TreeFigureStyle) -> Vec<f64> {
    let mut widths: Vec<f64> = Vec::new();
    for bar in &scene.clade_bars {
        if widths.len() <= bar.column {
            widths.resize(bar.column + 1, 0.0);
        }
        let w = CLADE_BAR_GAP + clade_bar_stroke(style, bar) + clade_label_width(style, bar);
        widths[bar.column] = widths[bar.column].max(w);
    }
    for item in &scene.silhouettes {
        if item.side != SilhouetteSide::After {
            continue;
        }
        if widths.len() <= item.column {
            widths.resize(item.column + 1, 0.0);
        }
        let w = CLADE_BAR_GAP + silhouette_width(style, item);
        widths[item.column] = widths[item.column].max(w);
    }
    // Empty columns, if any, still keep the gap and a usual bar.
    let usual = (style.branch_width_pt * 2.0).max(1.5);
    for w in &mut widths {
        *w = w.max(CLADE_BAR_GAP + usual);
    }
    widths
}

// Room silhouettes take before the tip names, column by column.
fn before_width(scene: &TreeScene, style: &TreeFigureStyle) -> f64 {
    let mut widths: Vec<f64> = Vec::new();
    for item in &scene.silhouettes {
        if item.side != SilhouetteSide::Before {
            continue;
        }
        if widths.len() <= item.column {
            widths.resize(item.column + 1, 0.0);
        }
        let w = silhouette_width(style, item) + LABEL_GAP;
        widths[item.column] = widths[item.column].max(w);
    }
    widths.iter().sum()
}
