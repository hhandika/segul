//! Draws the axis, grid, and legend of a tree figure.

use std::fmt::Write as _;

use segul_plot::color::Rgb;
use segul_plot::typst::markup::{self, TextAlign, TextStyle};

use super::style::{
    TreeAxisKind, TreeLegendBackground, TreeLegendCorner, TreeLegendEntry, TreeLegendNames,
    TreeScaleBarAlign,
};
use super::timescale::{axis_end, axis_text_size, timescale_row};
use super::{AXIS_GAP, CHAR_SHARE, Layout, RULER_TICKS};

impl<'a> Layout<'a> {
    // The legend, laid out by Typst, placed in its corner of the tree
    // drawing, above the axis.
    pub(super) fn emit_legend(&self, out: &mut String) {
        let Some(legend) = self.style.legend.as_ref() else {
            return;
        };
        let size = legend.size_pt;
        if legend.entries.is_empty() || !self.shows_text(size) {
            return;
        }
        let gap = markup::num(size * 0.4);
        // Each row as its name, unless hidden, and its keys, in the order shown.
        let rows: Vec<Vec<String>> = legend
            .entries
            .iter()
            .map(|entry| {
                let (name, keys) = self.legend_cells(entry, size);
                let keys = format!(
                    "grid(columns: {}, column-gutter: {}pt, align: horizon, {})",
                    keys.len(),
                    gap,
                    keys.join(", ")
                );
                match legend.names {
                    TreeLegendNames::First => vec![name, keys],
                    TreeLegendNames::Last => vec![keys, name],
                    TreeLegendNames::Hidden => vec![keys],
                }
            })
            .collect();
        let columns = if legend.names == TreeLegendNames::Hidden {
            1
        } else {
            2
        };
        let title = legend
            .title
            .as_deref()
            .filter(|t| !t.trim().is_empty())
            .map(|title| {
                format!(
                    "text(size: {}pt, weight: \"bold\", fill: {}, {})",
                    markup::num(size),
                    markup::rgb(self.tokens.text),
                    markup::string(title.trim())
                )
            });
        let content = if legend.is_row {
            let mut rows: Vec<String> = rows
                .iter()
                .map(|row| {
                    format!(
                        "grid(columns: {}, column-gutter: {}pt, align: horizon, {})",
                        columns,
                        gap,
                        row.join(", ")
                    )
                })
                .collect();
            rows.splice(0..0, title);
            format!(
                "stack(dir: ltr, spacing: {}pt, {})",
                markup::num(size * 1.2),
                rows.join(", ")
            )
        } else {
            // One grid, so names and keys line up in columns.
            let mut cells: Vec<String> = title
                .map(|t| format!("grid.cell(colspan: {columns}, {t})"))
                .into_iter()
                .collect();
            cells.extend(rows.into_iter().flatten());
            format!(
                "grid(columns: {}, column-gutter: {}pt, row-gutter: {}pt, align: left + horizon, {})",
                columns,
                markup::num(size * 0.8),
                markup::num(size * 0.4),
                cells.join(", ")
            )
        };
        let (fill, stroke) = match legend.background {
            TreeLegendBackground::Card => (
                markup::rgb(self.tokens.legend_background),
                format!("0.5pt + {}", markup::rgb(self.tokens.grid)),
            ),
            TreeLegendBackground::Outline => (
                "none".to_string(),
                format!("0.5pt + {}", markup::rgb(self.tokens.grid)),
            ),
            TreeLegendBackground::None => ("none".to_string(), "none".to_string()),
        };
        let margin = self.style.margin_pt.max(0.0);
        let tree_top = self.top - self.style.row_pt * 0.5;
        let tree_bottom = self.tree_bottom();
        let (align, dx, dy) = match legend.corner {
            TreeLegendCorner::TopLeft => ("top + left", self.left, tree_top),
            TreeLegendCorner::TopRight => ("top + right", -margin, tree_top),
            TreeLegendCorner::BottomLeft => ("bottom + left", self.left, tree_bottom - self.height),
            TreeLegendCorner::BottomRight => ("bottom + right", -margin, tree_bottom - self.height),
        };
        let _ = writeln!(
            out,
            "#place({}, dx: {}pt, dy: {}pt, block(inset: (x: {}pt, y: {}pt), radius: 2pt, \
             fill: {}, stroke: {}, {}))",
            align,
            markup::num(dx),
            markup::num(dy),
            markup::num(size * 0.6),
            markup::num(size * 0.4),
            fill,
            stroke,
            content
        );
    }

    // Typst name and key cells of one legend row.
    pub(super) fn legend_cells(&self, entry: &TreeLegendEntry, size: f64) -> (String, Vec<String>) {
        let (bold, italic) = self
            .style
            .legend
            .as_ref()
            .map_or((false, false), |l| (l.bold, l.italic));
        let weight = if bold { ", weight: \"bold\"" } else { "" };
        let slant = if italic { ", style: \"italic\"" } else { "" };
        let text = |value: &str, color: Rgb| {
            format!(
                "text(size: {}pt{weight}{slant}, fill: {}, {})",
                markup::num(size),
                markup::rgb(color),
                markup::string(value)
            )
        };
        let (value, dim) = (self.tokens.text, self.tokens.axis);
        let r = markup::num(size * 0.35);
        match entry {
            TreeLegendEntry::Symbols {
                strong,
                weak,
                label,
            } => {
                let mut keys = vec![
                    format!(
                        "circle(radius: {}pt, fill: {}, stroke: none)",
                        r,
                        markup::rgb(self.line)
                    ),
                    text(strong, value),
                ];
                if !weak.is_empty() {
                    keys.push(format!(
                        "circle(radius: {}pt, fill: {}, stroke: 0.6pt + {})",
                        r,
                        markup::rgb(self.tokens.background),
                        markup::rgb(self.line)
                    ));
                    keys.push(text(weak, value));
                }
                (text(label, dim), keys)
            }
            TreeLegendEntry::Colors { label, min, max } => {
                let stops: Vec<String> = (0..=4)
                    .map(|i| markup::rgb(self.style.colormap.at(f64::from(i) / 4.0)))
                    .collect();
                (
                    text(label, dim),
                    vec![
                        text(min, value),
                        format!(
                            "box(width: {}pt, height: {}pt, fill: gradient.linear({}))",
                            markup::num(size * 5.0),
                            markup::num(size * 0.4),
                            stops.join(", ")
                        ),
                        text(max, value),
                    ],
                )
            }
            TreeLegendEntry::Bars { label } => {
                let color = self.bar_color();
                (
                    text(label, dim),
                    vec![format!(
                        "rect(width: {}pt, height: {}pt, fill: {}, stroke: none)",
                        markup::num(size * 1.4),
                        markup::num(size * 0.5),
                        markup::rgba(color, self.style.bar_opacity)
                    )],
                )
            }
            TreeLegendEntry::Note { label, value: note } => {
                (text(label, dim), vec![text(note, value)])
            }
        }
    }

    // Bottom of the tree drawing.
    fn tree_bottom(&self) -> f64 {
        self.bottom.unwrap_or_else(|| {
            self.py(self.scene.row_count.saturating_sub(1) as f64) + self.style.row_pt * 0.5
        })
    }

    pub(super) fn axis_top(&self) -> f64 {
        self.tree_bottom() + AXIS_GAP
    }

    pub(super) fn emit_grid(&self, out: &mut String) {
        let bottom = self.axis_top() - AXIS_GAP;
        for (x, _) in self.ruler_ticks() {
            markup::vline(
                out,
                self.px(x),
                self.top - self.style.row_pt * 0.5,
                bottom,
                0.4,
                self.tokens.grid,
            );
        }
    }

    pub(super) fn emit_axis(&self, out: &mut String) {
        let y = self.axis_top();
        let size = axis_text_size(self.style);
        let text_style = TextStyle {
            size_pt: size,
            color: self.tokens.text,
            bold: false,
            italic: false,
            align: TextAlign::Center,
        };
        match self.style.axis {
            TreeAxisKind::None => return,
            TreeAxisKind::ScaleBar => {
                let span = self.scene.x_range.1 - self.scene.x_range.0;
                let length = self
                    .style
                    .scale_bar_length
                    .filter(|l| *l > 0.0)
                    .unwrap_or_else(|| nice_step(span / RULER_TICKS));
                let w = length * self.per_unit;
                let text = self.axis_text(length, length);
                let box_w = (text.chars().count() as f64 * size * CHAR_SHARE).max(w) + 8.0;
                // The bar with its length centered below it, kept inside the
                // tree drawing.
                let room = (self.tree_width - box_w).max(0.0);
                let start = self.left
                    + match self.style.scale_bar_align {
                        TreeScaleBarAlign::Left => 0.0,
                        TreeScaleBarAlign::Center => room * 0.5,
                        TreeScaleBarAlign::Right => room,
                    };
                let bar_x = match self.style.scale_bar_align {
                    TreeScaleBarAlign::Left => self.left,
                    _ => start + (box_w - w) * 0.5,
                };
                markup::hline(out, bar_x, bar_x + w, y, 1.0, self.tokens.text);
                self.text_box(
                    out,
                    bar_x + w * 0.5 - box_w * 0.5,
                    y + 2.0,
                    box_w,
                    size * 1.4,
                    &text,
                    text_style,
                );
            }
            TreeAxisKind::Ruler => {
                let right = self.px(axis_end(self.scene));
                markup::hline(out, self.left, right, y, 0.6, self.tokens.axis);
                let ticks = self.ruler_ticks();
                let step = ticks.get(1).map_or(1.0, |t| (t.0 - ticks[0].0).abs());
                let last = ticks.len().saturating_sub(1);
                for (i, (x, value)) in ticks.into_iter().enumerate() {
                    let px = self.px(x);
                    markup::vline(out, px, y, y + 3.0, 0.6, self.tokens.axis);
                    // The unit follows the last number only.
                    let text = if i == last {
                        self.axis_text(value, step)
                    } else {
                        self.axis_number(value, step)
                    };
                    let box_w = text.chars().count() as f64 * size * CHAR_SHARE + 8.0;
                    self.text_box(
                        out,
                        px - box_w * 0.5,
                        y + 4.0,
                        box_w,
                        size * 1.4,
                        &text,
                        text_style,
                    );
                }
            }
        }
        if let Some(label) = self.style.axis_label.as_deref().filter(|l| !l.is_empty()) {
            let w = self.tree_width;
            let bands = self.timescale.len() as f64 * timescale_row(self.style);
            self.text_box(
                out,
                self.left,
                y + 4.0 + size * 1.6 + bands,
                w,
                size * 1.6,
                label,
                TextStyle {
                    size_pt: size * 1.1,
                    ..text_style
                },
            );
        }
    }

    /// Positions across, up to the tips, and the numbers shown there, ages
    /// when the scene has them.
    pub(super) fn ruler_ticks(&self) -> Vec<(f64, f64)> {
        let (lo, hi) = self.scene.x_range;
        let step = nice_step((hi - lo) / RULER_TICKS);
        if step.is_nan() || step <= 0.0 {
            return Vec::new();
        }
        // Bars may reach past the tips; the axis does not.
        let end = axis_end(self.scene);
        let mut ticks = Vec::new();
        match self.scene.age_top {
            Some(top) => {
                // Round ages, counted back from the root age.
                let mut age = (top / step).floor() * step;
                while age >= -step * 1e-6 {
                    let x = top - age;
                    if x >= lo - step * 1e-6 && x <= end + step * 1e-6 {
                        ticks.push((x, age.max(0.0)));
                    }
                    age -= step;
                }
            }
            None => {
                let mut x = (lo / step).ceil() * step;
                while x <= end + step * 1e-6 {
                    ticks.push((x, x));
                    x += step;
                }
            }
        }
        ticks
    }

    pub(super) fn axis_number(&self, value: f64, step: f64) -> String {
        let decimals = self
            .style
            .axis_decimals
            .unwrap_or_else(|| step_decimals(step));
        format!("{value:.decimals$}")
    }

    pub(super) fn axis_text(&self, value: f64, step: f64) -> String {
        let number = self.axis_number(value, step);
        if self.style.axis_unit.is_empty() {
            number
        } else {
            format!("{number} {}", self.style.axis_unit)
        }
    }
}

pub(super) fn nice_step(raw: f64) -> f64 {
    if !(raw.is_finite() && raw > 0.0) {
        return 1.0;
    }
    let power = 10f64.powf(raw.log10().floor());
    let fraction = raw / power;
    let nice = if fraction < 1.5 {
        1.0
    } else if fraction < 3.5 {
        2.0
    } else if fraction < 7.5 {
        5.0
    } else {
        10.0
    };
    nice * power
}

/// Decimals needed to show multiples of `step`.
pub(super) fn step_decimals(step: f64) -> usize {
    if !(step.is_finite() && step > 0.0) || step >= 1.0 {
        return 0;
    }
    (-step.log10().floor()).max(0.0) as usize
}
