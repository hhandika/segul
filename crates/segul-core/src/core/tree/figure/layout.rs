//! Sizes and positions of the parts of a tree figure.

use std::fmt::Write as _;

use segul_plot::color::ui::ChartTokens;
use segul_plot::typst::markup::{self, TextAlign, TextStyle};

use super::timescale::{numbers_height, timescale_row, timescale_rows};
use super::{
    AXIS_AREA, AXIS_GAP, CHAR_SHARE, CLADE_BAR_GAP, LABEL_GAP, Layout, MIN_SHOWN_TEXT,
    MIN_TREE_WIDTH, TreeAxisKind, TreeFigureStyle, TreeScene, clade_bar_stroke, clade_label_width,
    text_width, tip_display,
};
use crate::core::tree::recipe::CladeMarkAlign;

impl<'a> Layout<'a> {
    pub(super) fn with_flip(
        scene: &'a TreeScene,
        style: &'a TreeFigureStyle,
        flip_text: bool,
    ) -> Self {
        let tokens = ChartTokens::with_background(&style.theme, style.background);
        let line = style.branch_color.unwrap_or(tokens.text);
        let margin = style.margin_pt.max(0.0);
        let title_h = match &style.title {
            Some(title) if !title.is_empty() => style.tip_size_pt * 2.2,
            _ => 0.0,
        };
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
        let bars_w: f64 = bar_widths.iter().sum();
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
            names_end: left + tree_width,
            bar_xs: Vec::new(),
            timescale,
            width: 0.0,
            height,
            flip_text,
        };
        layout.names_end = layout.name_end(f64::NEG_INFINITY, f64::INFINITY);
        layout.bar_xs = layout.place_bars(&bar_widths);
        let bars_right = scene
            .clade_bars
            .iter()
            .zip(&layout.bar_xs)
            .map(|(bar, x)| x + clade_bar_stroke(style, bar) + clade_label_width(style, bar))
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
        for tip in &self.scene.tips {
            if tip.y < top_y || tip.y > bottom_y {
                continue;
            }
            let x = self.px(tip.x);
            let tip_end = if tip.folded_tips.is_some() {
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
        for tip in &self.scene.tips {
            if tip.y < top_y || tip.y > bottom_y {
                continue;
            }
            let x = self.px(tip.x);
            let tip_start = if !self.style.show_tip_names {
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

    // Left edge of each clade bar: after the names its alignment names,
    // pushed out past bars of lower columns on overlapping rows so bars
    // never cross, then past the lower columns themselves.
    pub(super) fn place_bars(&self, widths: &[f64]) -> Vec<f64> {
        let bars = &self.scene.clade_bars;
        let mut order: Vec<usize> = (0..bars.len()).collect();
        order.sort_by_key(|&i| bars[i].column);
        let mut anchors = vec![0.0; bars.len()];
        for (n, &i) in order.iter().enumerate() {
            let bar = &bars[i];
            let mut anchor = match bar.align_to {
                CladeMarkAlign::Tree => self.names_end,
                CladeMarkAlign::Clade => self.name_end(bar.top_y, bar.bottom_y),
            };
            for &j in &order[..n] {
                let lower = &bars[j];
                let overlaps = lower.column < bar.column
                    && !(lower.bottom_y < bar.top_y || lower.top_y > bar.bottom_y);
                if overlaps {
                    anchor = anchor.max(anchors[j]);
                }
            }
            anchors[i] = anchor;
        }
        bars.iter()
            .zip(anchors)
            .map(|(bar, anchor)| {
                let below: f64 = widths.iter().take(bar.column).sum();
                anchor + below + CLADE_BAR_GAP
            })
            .collect()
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

/// Width of each clade bar column, with the gap before it and its widest
/// label.
pub(super) fn clade_bar_widths(scene: &TreeScene, style: &TreeFigureStyle) -> Vec<f64> {
    let mut widths: Vec<f64> = Vec::new();
    for bar in &scene.clade_bars {
        if widths.len() <= bar.column {
            widths.resize(bar.column + 1, 0.0);
        }
        let w = CLADE_BAR_GAP + clade_bar_stroke(style, bar) + clade_label_width(style, bar);
        widths[bar.column] = widths[bar.column].max(w);
    }
    // Empty columns, if any, still keep the gap and a usual bar.
    let usual = (style.branch_width_pt * 2.0).max(1.5);
    for w in &mut widths {
        *w = w.max(CLADE_BAR_GAP + usual);
    }
    widths
}
