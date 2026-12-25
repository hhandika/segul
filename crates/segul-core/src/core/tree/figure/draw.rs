//! Draws the branches, names, marks, and symbols of a tree figure.

use std::collections::HashMap;
use std::fmt::Write as _;

use segul_plot::color::Rgb;
use segul_plot::typst::markup::{self, TextAlign, TextStyle};
use segul_plot::typst::silhouette::SilhouetteLook;

use super::scene::LabelSpan;
use super::{
    CHAR_SHARE, CLADE_BOX_OPACITY, LABEL_GAP, Layout, MERGE_DISTANCE, clade_bar_stroke,
    clade_box_radius, clade_label_size, clade_label_width, silhouette_width, tip_display,
};
use crate::core::tree::recipe::{CladeBoxReach, CladeLabelAlign, CladeMarkAlign, SilhouetteSide};

/// How far a clade bar, and its shaded band, reach past the centers of its
/// first and last rows, in rows.
const CLADE_BAR_REACH: f64 = 0.4;

impl<'a> Layout<'a> {
    pub(super) fn emit_bars(&self, out: &mut String) {
        let color = self.bar_color();
        let h = self.style.row_pt * self.style.bar_thickness.clamp(0.05, 1.0);
        for bar in &self.scene.bars {
            let (a, b) = (self.px(bar.from), self.px(bar.to));
            let _ = writeln!(
                out,
                "#place(top + left, dx: {}pt, dy: {}pt, rect(width: {}pt, height: {}pt, fill: {}, stroke: none))",
                markup::num(a.min(b)),
                markup::num(self.py(bar.y) - h * 0.5),
                markup::num((b - a).abs()),
                markup::num(h),
                markup::rgba(color, self.style.bar_opacity)
            );
        }
    }

    pub(super) fn emit_clade_boxes(&self, out: &mut String) {
        let row = self.style.row_pt;
        // Padding around the node and the tips, so both sit inside.
        let pad = row * 0.35;
        for clade in &self.scene.clade_boxes {
            let x = self.px(clade.x) - pad;
            let right = match (clade.reach, clade.align_to) {
                (CladeBoxReach::Tips, _) => self.px(clade.tips_x) + pad,
                (CladeBoxReach::Names, CladeMarkAlign::Tree) => self.names_end,
                (CladeBoxReach::Names, CladeMarkAlign::Clade) => {
                    self.name_end(clade.top_y, clade.bottom_y)
                }
            };
            let y = self.py(clade.top_y) - row * 0.5;
            let width = (right - x).max(0.0);
            let height = (clade.bottom_y - clade.top_y) * row + row;
            let _ = writeln!(
                out,
                "#place(top + left, dx: {}pt, dy: {}pt, rect(width: {}pt, height: {}pt, radius: {}pt, fill: {}, stroke: none))",
                markup::num(x),
                markup::num(y),
                markup::num(width),
                markup::num(height),
                markup::num(clade_box_radius(width, height, clade.radius)),
                markup::rgba(clade.color, CLADE_BOX_OPACITY)
            );
        }
    }

    // Bands behind shaded clade labels, from the tip names of their rows out
    // past the label text.
    pub(super) fn emit_clade_shades(&self, out: &mut String) {
        let row = self.style.row_pt;
        let pad = row * 0.25;
        for (bar, &x) in self.scene.clade_bars.iter().zip(&self.bar_xs) {
            if !bar.style.shade {
                continue;
            }
            // The band runs from the names to the bar, fading out toward the tips.
            let left = self.name_start(bar.top_y, bar.bottom_y) - pad;
            let right = x;
            // As tall as the bar, so bands of neighboring groups stay apart.
            let top = self.py(bar.top_y) - row * CLADE_BAR_REACH;
            let bottom = self.py(bar.bottom_y) + row * CLADE_BAR_REACH;
            let _ = writeln!(
                out,
                "#place(top + left, dx: {}pt, dy: {}pt, rect(width: {}pt, height: {}pt, \
                 fill: gradient.linear({}, {}), stroke: none))",
                markup::num(left),
                markup::num(top),
                markup::num((right - left).max(0.0)),
                markup::num(bottom - top),
                markup::rgba(bar.color, 0.0),
                markup::rgba(bar.color, CLADE_BOX_OPACITY)
            );
        }
    }

    pub(super) fn highlight_width(&self) -> f64 {
        (self.style.branch_width_pt * 2.0).max(self.style.branch_width_pt + 0.75)
    }

    pub(super) fn emit_highlights(&self, out: &mut String) {
        let width = self.highlight_width();
        let cap = width / 2.0;
        for highlight in &self.scene.highlights {
            for c in &highlight.connectors {
                markup::vline(
                    out,
                    self.px(c.x),
                    self.py(c.top_y) - cap,
                    self.py(c.bottom_y) + cap,
                    width,
                    highlight.color,
                );
            }
            for b in &highlight.branches {
                markup::hline(
                    out,
                    self.px(b.from),
                    self.px(b.to),
                    self.py(b.y),
                    width,
                    highlight.color,
                );
            }
        }
    }

    pub(super) fn emit_clade_bars(&self, out: &mut String) {
        let row = self.style.row_pt;
        for (bar, &x) in self.scene.clade_bars.iter().zip(&self.bar_xs) {
            let stroke = clade_bar_stroke(self.style, bar);
            let size = clade_label_size(self.style, bar);
            // Inset from the row edges so bars of adjacent clades stay apart.
            let top = self.py(bar.top_y) - row * CLADE_BAR_REACH;
            let bottom = self.py(bar.bottom_y) + row * CLADE_BAR_REACH;
            let _ = writeln!(
                out,
                "#place(top + left, dx: {}pt, dy: {}pt, rect(width: {}pt, height: {}pt, fill: {}, stroke: none))",
                markup::num(x),
                markup::num(top),
                markup::num(stroke),
                markup::num(bottom - top),
                markup::rgb(bar.color)
            );
            if !self.shows_text(size) || bar.label.is_empty() {
                continue;
            }
            let h = row.max(size * 1.2);
            let y = match bar.align {
                CladeLabelAlign::Top => top,
                CladeLabelAlign::Center => (top + bottom) * 0.5 - h * 0.5,
                CladeLabelAlign::Bottom => bottom - h,
            };
            self.text_box(
                out,
                x + stroke + LABEL_GAP,
                y,
                clade_label_width(self.style, bar) - LABEL_GAP,
                h,
                &bar.label,
                TextStyle {
                    size_pt: size,
                    color: self.tokens.text,
                    bold: bar.style.bold,
                    italic: bar.style.italic,
                    align: TextAlign::Left,
                },
            );
        }
    }

    pub(super) fn emit_silhouettes(&self, out: &mut String) {
        let (open, close) = self.flip_marks();
        for (item, &x) in self.scene.silhouettes.iter().zip(&self.silhouette_xs) {
            let height = (item.draw_bottom - item.draw_top) * self.style.row_pt;
            if !self.shows_text(height) {
                continue;
            }
            let look = SilhouetteLook {
                color: item.color,
                opacity: 1.0,
                flip: item.flip,
                alt: Some(item.silhouette.name.clone()),
            };
            let _ = writeln!(
                out,
                "#place(top + left, dx: {}pt, dy: {}pt, {open}{}{close})",
                markup::num(x),
                markup::num(self.py(item.draw_top)),
                item.silhouette
                    .typst_image(&look, silhouette_width(self.style, item), height)
            );
        }
    }

    pub(super) fn emit_branches(&self, out: &mut String) {
        if self.is_shrunk() {
            self.emit_merged_branches(out);
            return;
        }
        let width = self.style.branch_width_pt;
        // Connectors reach half a line past their ends to fill the outer
        // corner where they meet the flat-ended branches.
        let cap = width / 2.0;
        for c in &self.scene.connectors {
            markup::vline(
                out,
                self.px(c.x),
                self.py(c.top_y) - cap,
                self.py(c.bottom_y) + cap,
                width,
                self.line,
            );
        }
        for b in &self.scene.branches {
            let color = b.color.map_or(self.line, |t| self.style.colormap.at(t));
            markup::hline(
                out,
                self.px(b.from),
                self.px(b.to),
                self.py(b.y),
                width,
                color,
            );
        }
    }

    // Branches of a shrunken figure, merged where they meet on the page: a
    // tree of thousands of tips shrunk into a panel draws hundreds of lines
    // instead of tens of thousands.
    pub(super) fn emit_merged_branches(&self, out: &mut String) {
        let width = self.style.branch_width_pt;
        let cap = width / 2.0;
        let (vertical, horizontal) = self.merged_lines();
        for (x, top, bottom) in vertical {
            markup::vline(out, x, top - cap, bottom + cap, width, self.line);
        }
        for (y, from, to, color) in horizontal {
            markup::hline(out, from, to, y, width, color);
        }
    }

    // Connectors as (x, top, bottom) and branches as (y, from, to, color),
    // in points, joined where they lie within one merge step on the page.
    #[allow(clippy::type_complexity)]
    pub(super) fn merged_lines(&self) -> (Vec<(f64, f64, f64)>, Vec<(f64, f64, f64, Rgb)>) {
        let step = MERGE_DISTANCE / self.display_scale();
        let snap = |v: f64| (v / step).round() as i64;
        let mut columns: HashMap<i64, Vec<(f64, f64)>> = HashMap::new();
        for c in &self.scene.connectors {
            let (top, bottom) = (self.py(c.top_y), self.py(c.bottom_y));
            columns
                .entry(snap(self.px(c.x)))
                .or_default()
                .push((top.min(bottom), top.max(bottom)));
        }
        let mut rows: HashMap<(i64, [u8; 3]), Vec<(f64, f64)>> = HashMap::new();
        for b in &self.scene.branches {
            let color = b.color.map_or(self.line, |t| self.style.colormap.at(t));
            let (from, to) = (self.px(b.from), self.px(b.to));
            rows.entry((snap(self.py(b.y)), [color.r, color.g, color.b]))
                .or_default()
                .push((from.min(to), from.max(to)));
        }
        let mut columns: Vec<_> = columns.into_iter().collect();
        columns.sort_unstable_by_key(|(x, _)| *x);
        let vertical = columns
            .into_iter()
            .flat_map(|(x, spans)| {
                merge_spans(spans, step)
                    .into_iter()
                    .map(move |(top, bottom)| (x as f64 * step, top, bottom))
            })
            .collect();
        let mut rows: Vec<_> = rows.into_iter().collect();
        rows.sort_unstable_by_key(|(key, _)| *key);
        let horizontal = rows
            .into_iter()
            .flat_map(|((y, [r, g, b]), spans)| {
                merge_spans(spans, step)
                    .into_iter()
                    .map(move |(from, to)| (y as f64 * step, from, to, Rgb::new(r, g, b)))
            })
            .collect();
        (vertical, horizontal)
    }

    pub(super) fn emit_symbols(&self, out: &mut String) {
        if !self.shows_text(self.style.symbol_size_pt) {
            return;
        }
        let r = self.style.symbol_size_pt * 0.5;
        for s in &self.scene.symbols {
            let (cx, cy) = (self.px(s.x), self.py(s.y));
            if s.strong {
                markup::dot(out, cx, cy, r, self.line);
            } else {
                let _ = writeln!(
                    out,
                    "#place(top + left, dx: {}pt, dy: {}pt, circle(radius: {}pt, fill: {}, stroke: 0.6pt + {}))",
                    markup::num(cx - r),
                    markup::num(cy - r),
                    markup::num(r),
                    markup::rgb(self.tokens.background),
                    markup::rgb(self.line)
                );
            }
        }
    }

    pub(super) fn emit_node_labels(&self, out: &mut String) {
        if !self.style.show_node_labels || !self.shows_text(self.style.node_label_size_pt) {
            return;
        }
        let size = self.style.node_label_size_pt;
        for label in &self.scene.node_labels {
            let w = label.text.chars().count() as f64 * size * CHAR_SHARE + 2.0;
            // Above the branch, ending at the node.
            self.text_box(
                out,
                self.px(label.x) - w - 1.0,
                self.py(label.y) - size * 1.3,
                w,
                size * 1.2,
                &label.text,
                TextStyle {
                    size_pt: size,
                    color: self.tokens.axis,
                    bold: false,
                    italic: false,
                    align: TextAlign::Right,
                },
            );
        }
    }

    pub(super) fn emit_tips(&self, out: &mut String) {
        let row = self.style.row_pt;
        let shows_names = self.style.show_tip_names && self.shows_text(self.style.tip_size_pt);
        for (tip, pushed) in self.scene.tips.iter().zip(&self.pushed_names) {
            let cy = self.py(tip.y);
            let mut x = self.px(tip.x) + LABEL_GAP;
            if tip.folded_tips.is_some() {
                let x0 = self.px(tip.x);
                let x1 = x0 + tip.wedge_width(row);
                // Points to the clade's branch, widening to its span.
                let (top, bottom) = tip.wedge_span();
                let _ = writeln!(
                    out,
                    "#place(top + left, polygon(fill: {}, stroke: none, ({}pt, {}pt), ({}pt, {}pt), ({}pt, {}pt)))",
                    markup::rgba(self.line, 0.35),
                    markup::num(x0),
                    markup::num(cy),
                    markup::num(x1),
                    markup::num(self.py(top)),
                    markup::num(x1),
                    markup::num(self.py(bottom))
                );
                x = pushed.unwrap_or(x1 + LABEL_GAP);
                if shows_names {
                    self.emit_label(out, x, cy, &[LabelSpan::plain(tip_display(tip))]);
                }
                continue;
            }
            if !shows_names {
                continue;
            }
            if self.style.align_tips {
                // Leaders stop at a silhouette before the name.
                let end = self.leader_end(tip.y) - LABEL_GAP * 0.5;
                if end - x > 2.0 {
                    let _ = writeln!(
                        out,
                        "#place(top + left, dx: {}pt, dy: {}pt, line(length: {}pt, stroke: (paint: {}, thickness: 0.4pt, dash: \"dotted\")))",
                        markup::num(x),
                        markup::num(cy),
                        markup::num(end - x),
                        markup::rgba(self.tokens.axis, 0.6)
                    );
                }
                x = self.label_x;
            } else if let Some(start) = pushed {
                x = *start;
            }
            self.emit_label(out, x, cy, &tip.label);
        }
    }

    // Where the dotted leader of an aligned name on row `y` ends.
    fn leader_end(&self, y: f64) -> f64 {
        self.scene
            .silhouettes
            .iter()
            .zip(&self.silhouette_xs)
            .filter(|(item, _)| {
                item.side == SilhouetteSide::Before && item.top_y <= y && y <= item.bottom_y
            })
            .map(|(_, &x)| x)
            .fold(self.label_x, f64::min)
    }

    pub(super) fn emit_label(&self, out: &mut String, x: f64, cy: f64, spans: &[LabelSpan]) {
        let size = self.style.tip_size_pt;
        let h = self.style.row_pt.max(size * 1.2);
        let weight = if self.style.bold_tips {
            ", weight: \"bold\""
        } else {
            ""
        };
        let parts: Vec<String> = spans
            .iter()
            .filter(|s| !s.text.is_empty())
            .map(|s| {
                let style = if s.italic { ", style: \"italic\"" } else { "" };
                format!("text({}{})", markup::string(&s.text), style)
            })
            .collect();
        if parts.is_empty() {
            return;
        }
        let (open, close) = self.flip_marks();
        let _ = writeln!(
            out,
            "#place(top + left, dx: {}pt, dy: {}pt, {open}box(height: {}pt, align(left + horizon, text(size: {}pt{}, fill: {})[#{}])){close})",
            markup::num(x),
            markup::num(cy - h * 0.5),
            markup::num(h),
            markup::num(size),
            weight,
            markup::rgb(self.tokens.text),
            parts.join("#")
        );
    }
}

// `spans` sorted and joined where they overlap or lie within `gap`.
pub(super) fn merge_spans(mut spans: Vec<(f64, f64)>, gap: f64) -> Vec<(f64, f64)> {
    spans.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
    let mut merged: Vec<(f64, f64)> = Vec::with_capacity(spans.len());
    for (start, end) in spans {
        match merged.last_mut() {
            Some(last) if start <= last.1 + gap => last.1 = last.1.max(end),
            _ => merged.push((start, end)),
        }
    }
    merged
}
