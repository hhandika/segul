//! Lays out and draws a tree figure as a circle or a fan.
//!
//! The scene stays in rows and scale units: rows turn into angles, clockwise
//! from the right, and positions across into distances from the middle, as
//! [`crate::core::tree::shape`] places them for viewers.

use std::collections::BTreeMap;
use std::f64::consts::{FRAC_PI_2, PI, TAU};
use std::fmt::Write as _;

use segul_plot::color::{Rgb, blend};
use segul_plot::typst::markup::{self, TextAlign, TextStyle};

use super::draw::Drawings;
use super::timescale::{Cell, axis_text_size, timescale_rows};
use super::{
    AXIS_AREA, AXIS_GAP, CHAR_SHARE, CLADE_BAR_GAP, LABEL_GAP, LabelSpan, Layout, MIN_TREE_WIDTH,
    SceneSilhouette, SceneTip, TreeAxisKind, TreeFigureStyle, TreeScene, text_width, tip_display,
};
use crate::core::tree::recipe::{CladeMarkAlign, SilhouetteSide};

/// Height of a row of names as a share of their text size.
const NAME_ROW: f64 = 1.15;
/// How far timescale rings reach past the outer tips of a fan, in radians.
const RING_PAD: f64 = 0.05;
/// Most lines drawn as one Typst curve.
const LINES_PER_CURVE: usize = 200;

/// A box around the middle of the circle, in points.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Bounds {
    left: f64,
    top: f64,
    right: f64,
    bottom: f64,
}

impl Bounds {
    const EMPTY: Self = Self {
        left: f64::INFINITY,
        top: f64::INFINITY,
        right: f64::NEG_INFINITY,
        bottom: f64::NEG_INFINITY,
    };

    fn add(&mut self, (x, y): (f64, f64)) {
        self.left = self.left.min(x);
        self.top = self.top.min(y);
        self.right = self.right.max(x);
        self.bottom = self.bottom.max(y);
    }

    // The arc of `radius` between two angles, which may bulge past its ends.
    fn add_arc(&mut self, radius: f64, from: f64, to: f64) {
        self.add(polar(radius, from));
        self.add(polar(radius, to));
        let mut quarter = (from / FRAC_PI_2).ceil();
        while quarter * FRAC_PI_2 < to {
            self.add(polar(radius, quarter * FRAC_PI_2));
            quarter += 1.0;
        }
    }

    fn width(&self) -> f64 {
        self.right - self.left
    }

    fn height(&self) -> f64 {
        self.bottom - self.top
    }
}

/// A silhouette around the circle: its middle from that of the circle, and
/// its size, in points.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Drawing {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

impl Drawing {
    // An upright drawing whose nearest side is `start` from the middle, in
    // the direction of `angle`.
    fn beyond(start: f64, angle: f64, (width, height): (f64, f64)) -> Self {
        let (x, y) = polar(start + reach(angle, (width, height)), angle);
        Self {
            x,
            y,
            width,
            height,
        }
    }

    // Where what follows it in the direction of `angle`, `off` radians from
    // its own, may start.
    fn end(&self, angle: f64, off: f64) -> f64 {
        let across = self.x.hypot(self.y) + reach(angle, (self.width, self.height));
        let bent = off.cos();
        if bent > 1e-3 {
            (across / bent).min(self.outer())
        } else {
            self.outer()
        }
    }

    // Distance of its farthest corner from the middle.
    fn outer(&self) -> f64 {
        (self.x.abs() + self.width / 2.0).hypot(self.y.abs() + self.height / 2.0)
    }
}

fn polar(radius: f64, angle: f64) -> (f64, f64) {
    (radius * angle.cos(), radius * angle.sin())
}

// How far an upright box reaches from its middle in the direction `angle`.
fn reach(angle: f64, (width, height): (f64, f64)) -> f64 {
    (angle.cos().abs() * width + angle.sin().abs() * height) / 2.0
}

/// Everything that depends on the size of the circle.
#[derive(Debug, Clone, PartialEq)]
struct Arrangement {
    /// Distance of the farthest tip from the middle.
    radius: f64,
    /// Text size of the tip names.
    text_size: f64,
    /// Where each name starts from the middle, in the order of
    /// `scene.tips`.
    names: Vec<f64>,
    /// In the order of `scene.silhouettes`.
    drawings: Vec<Drawing>,
    bounds: Bounds,
}

/// How rows and positions across turn into angles and distances.
struct Frame<'a> {
    scene: &'a TreeScene,
    style: &'a TreeFigureStyle,
    /// Radians between two rows.
    step: f64,
    is_full: bool,
    /// Positions across of the root and the farthest tip.
    x_min: f64,
    x_max: f64,
}

impl<'a> Frame<'a> {
    fn new(scene: &'a TreeScene, style: &'a TreeFigureStyle, open_angle: f64) -> Self {
        let open = open_angle.clamp(1.0, 360.0).to_radians();
        let is_full = open >= TAU - 1e-9;
        // A full circle leaves a row between the last tip and the first.
        let steps = if is_full {
            scene.row_count.max(1)
        } else {
            scene.row_count.saturating_sub(1).max(1)
        };
        // Node bars may reach past the tree; they are not drawn here.
        let across = scene
            .branches
            .iter()
            .flat_map(|b| [b.from, b.to])
            .chain(scene.connectors.iter().map(|c| c.x))
            .chain(scene.tips.iter().map(|t| t.x));
        let (x_min, x_max) = across.fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), x| {
            (lo.min(x), hi.max(x))
        });
        let (x_min, x_max) = if x_min.is_finite() {
            (x_min, x_max)
        } else {
            scene.x_range
        };
        Self {
            scene,
            style,
            step: open / steps as f64,
            is_full,
            x_min,
            x_max,
        }
    }

    fn span(&self) -> f64 {
        (self.x_max - self.x_min).max(f64::EPSILON)
    }

    fn angle(&self, y: f64) -> f64 {
        y * self.step
    }

    fn radius(&self, x: f64, per_unit: f64) -> f64 {
        ((x - self.x_min) * per_unit).max(0.0)
    }

    // The rows from `top` to `bottom`, which may run past the ends: a full
    // circle goes on from the other end.
    fn rows(&self, top: f64, bottom: f64) -> Vec<usize> {
        let count = self.scene.row_count.max(1) as i64;
        let (first, last) = ((top - 1e-6).ceil() as i64, (bottom + 1e-6).floor() as i64);
        if first > last {
            // Between two rows, such as beside a folded clade.
            let row = ((top + bottom) / 2.0).round() as i64;
            return vec![row.clamp(0, count - 1) as usize];
        }
        let last = last.min(first + count - 1);
        (first..=last)
            .filter(|row| self.is_full || (0..count).contains(row))
            .map(|row| row.rem_euclid(count) as usize)
            .collect()
    }

    fn tip_rows(&self, tip: &SceneTip) -> Vec<usize> {
        let (top, bottom) = tip.fold_span.unwrap_or((tip.y, tip.y));
        self.rows(top, bottom)
    }

    // How far the wedge of a folded clade reaches out from its node.
    fn wedge(&self, tip: &SceneTip, radius: f64) -> f64 {
        let row = self.style.row_pt;
        match (tip.folded_tips, tip.fold_span) {
            (None, _) => 0.0,
            (_, Some((top, bottom))) => (self.angle(bottom - top) * radius / 2.0)
                .min(row * 1.5)
                .max(row * 0.5),
            _ => row * 0.5,
        }
    }

    // The arrangement of a circle that draws `per_unit` points for each
    // scale unit.
    fn arrange(&self, per_unit: f64) -> Arrangement {
        let scene = self.scene;
        let radius = self.span() * per_unit;
        // Names no taller than the room between two tips.
        let text_size = self
            .style
            .tip_size_pt
            .min((self.step * radius / NAME_ROW).max(0.01));
        let shows_names = self.style.show_tip_names;
        let is_aligned = self.style.align_tips && shows_names;
        let row_count = scene.row_count.max(1);
        let mut drawings = vec![Drawing::default(); scene.silhouettes.len()];

        // Where the next mark or name may start on each row.
        let mut front = vec![0.0f64; row_count];
        let tip_rows: Vec<Vec<usize>> = scene.tips.iter().map(|t| self.tip_rows(t)).collect();
        for (tip, rows) in scene.tips.iter().zip(&tip_rows) {
            let r = self.radius(tip.x, per_unit);
            let start = r + self.wedge(tip, r);
            let start = if is_aligned { start.max(radius) } else { start };
            for &row in rows {
                front[row] = front[row].max(start + LABEL_GAP);
            }
        }
        for i in self.in_columns(SilhouetteSide::Before) {
            let item = &scene.silhouettes[i];
            let rows = self.rows(item.top_y, item.bottom_y);
            let angle = self.angle((item.top_y + item.bottom_y) / 2.0);
            let start = self.clear(&front, &rows, angle);
            let drawing = self.fitted(item, start, angle);
            drawings[i] = drawing;
            for row in rows {
                front[row] = drawing.end(angle, self.angle(row as f64) - angle) + LABEL_GAP;
            }
        }
        if is_aligned {
            // Aligned names keep one circle, so all move.
            let column = front.iter().copied().fold(0.0, f64::max);
            front.fill(column);
        }
        let names: Vec<f64> = tip_rows.iter().map(|rows| most(&front, rows)).collect();

        // Where the names, and then the marks after them, end on each row.
        let mut ends = front;
        let mut bounds = Bounds::EMPTY;
        bounds.add((0.0, 0.0));
        for ((tip, rows), &start) in scene.tips.iter().zip(&tip_rows).zip(&names) {
            let end = if shows_names {
                start + text_width(&tip_display(tip), text_size)
            } else {
                start - LABEL_GAP
            };
            let angle = self.angle(tip.y);
            let (x, y) = polar(end, angle);
            let half = polar(text_size * NAME_ROW / 2.0, angle + FRAC_PI_2);
            bounds.add((x + half.0, y + half.1));
            bounds.add((x - half.0, y - half.1));
            for &row in rows {
                ends[row] = end;
            }
        }
        let name_ends = ends.clone();
        let farthest = name_ends.iter().copied().fold(0.0, f64::max);
        for i in self.in_columns(SilhouetteSide::After) {
            let item = &scene.silhouettes[i];
            let middle = (item.top_y + item.bottom_y) / 2.0;
            let angle = self.angle(middle);
            let line = match item.align_to {
                CladeMarkAlign::Tree => farthest,
                CladeMarkAlign::Clade => {
                    let (top, bottom) = if item.repeats {
                        item.align_rows
                    } else {
                        (item.top_y, item.bottom_y)
                    };
                    let rows = self.rows(top, bottom);
                    if item.repeats {
                        most(&name_ends, &rows)
                    } else {
                        self.clear(&name_ends, &rows, angle)
                    }
                }
            };
            let size = self.size(item);
            // Rows it covers, which are fewer the farther out it sits.
            let half = reach(angle + FRAC_PI_2, size);
            let covered = |start: f64| {
                let around = (half / start.max(half)).asin() / self.step;
                self.rows(
                    item.top_y.min(middle - around),
                    item.bottom_y.max(middle + around),
                )
            };
            let start = line.max(self.clear(&ends, &covered(line), angle));
            let drawing = if item.repeats {
                self.fitted(item, start + CLADE_BAR_GAP, angle)
            } else {
                Drawing::beyond(start + CLADE_BAR_GAP, angle, size)
            };
            drawings[i] = drawing;
            for row in covered(start) {
                let end = drawing.end(angle, self.angle(row as f64) - angle);
                ends[row] = ends[row].max(end);
            }
        }
        for (item, drawing) in scene.silhouettes.iter().zip(&mut drawings) {
            if item.side.is_at_node() {
                *drawing = self.at_node(item, per_unit);
            }
        }

        for c in &scene.connectors {
            let r = self.radius(c.x, per_unit);
            bounds.add_arc(r, self.angle(c.top_y), self.angle(c.bottom_y));
        }
        if self.style.timescale.is_some() && scene.age_top.is_some() {
            let (from, to) = self.ring_angles();
            bounds.add_arc(radius, from, to);
        }
        for d in &drawings {
            bounds.add((d.x - d.width / 2.0, d.y - d.height / 2.0));
            bounds.add((d.x + d.width / 2.0, d.y + d.height / 2.0));
        }
        Arrangement {
            radius,
            text_size,
            names,
            drawings,
            bounds,
        }
    }

    // How far in the direction of `angle` the `ends` of `rows` reach, which
    // an upright drawing may sit right past.
    fn clear(&self, ends: &[f64], rows: &[usize], angle: f64) -> f64 {
        rows.iter()
            .map(|&row| ends[row] * (self.angle(row as f64) - angle).cos())
            .fold(0.0, f64::max)
    }

    // Silhouettes on `side`, from the innermost column out.
    fn in_columns(&self, side: SilhouetteSide) -> Vec<usize> {
        let items = &self.scene.silhouettes;
        let mut order: Vec<usize> = (0..items.len())
            .filter(|&i| items[i].side == side)
            .collect();
        order.sort_by_key(|&i| items[i].column);
        order
    }

    // Width and height of a silhouette as asked for.
    fn size(&self, item: &SceneSilhouette) -> (f64, f64) {
        let height = f64::from(item.size) / 100.0 * self.style.row_pt;
        (height * item.ratio, height)
    }

    // A silhouette past `start`, no wider around the circle than its rows.
    fn fitted(&self, item: &SceneSilhouette, start: f64, angle: f64) -> Drawing {
        let (width, height) = self.size(item);
        let rows = item.bottom_y - item.top_y + 1.0;
        let room = start * (rows * self.step / 2.0).min(FRAC_PI_2).sin();
        let half = reach(angle + FRAC_PI_2, (width, height));
        let scale = (room / half).min(1.0);
        Drawing::beyond(start, angle, (width * scale, height * scale))
    }

    // A silhouette at its node: on it, or beside the branch that leads to
    // it, on the side that is up or down on the page.
    fn at_node(&self, item: &SceneSilhouette, per_unit: f64) -> Drawing {
        let (width, height) = self.size(item);
        let angle = self.angle(item.y);
        let radius = self.radius(item.x, per_unit);
        let (mut x, mut y) = polar(radius, angle);
        if item.side != SilhouetteSide::Node {
            let up = if angle.cos() >= -1e-9 { -1.0 } else { 1.0 };
            let side = if item.side == SilhouetteSide::Above {
                up
            } else {
                -up
            };
            let across = angle + FRAC_PI_2;
            let gap = self.style.row_pt * super::scene::NODE_GAP;
            let back = polar(reach(angle, (width, height)), angle);
            let out = polar(side * (reach(across, (width, height)) + gap), across);
            x += out.0 - back.0;
            y += out.1 - back.1;
            // The arc past the node bends toward it, so a little farther back.
            let mut drawing = Drawing {
                x,
                y,
                width,
                height,
            };
            for _ in 0..8 {
                let over = drawing.outer() + gap - radius;
                if over <= gap / 2.0 {
                    return drawing;
                }
                let back = polar(over, angle);
                drawing.x -= back.0;
                drawing.y -= back.1;
            }
            // No room inside the arc, such as near the middle.
        }
        Drawing {
            x,
            y,
            width,
            height,
        }
    }

    // Angles between which timescale rings are drawn.
    fn ring_angles(&self) -> (f64, f64) {
        if self.is_full {
            return (0.0, TAU);
        }
        let last = self.scene.row_count.saturating_sub(1) as f64;
        (-RING_PAD, self.angle(last) + RING_PAD)
    }
}

fn most(values: &[f64], rows: &[usize]) -> f64 {
    rows.iter().map(|&row| values[row]).fold(0.0, f64::max)
}

/// A tree figure drawn as a circle or a fan.
pub(super) struct Circle<'a> {
    // Draws the title, scale bar, and legend, which sit as in rows.
    base: Layout<'a>,
    frame: Frame<'a>,
    parts: Arrangement,
    per_unit: f64,
    // Middle of the circle on the page.
    middle: (f64, f64),
    rings: Vec<Cell<'a>>,
}

impl<'a> Circle<'a> {
    pub(super) fn new(scene: &'a TreeScene, style: &'a TreeFigureStyle, open_angle: f64) -> Self {
        let frame = Frame::new(scene, style, open_angle);
        let margin = style.margin_pt.max(0.0);
        let least = MIN_TREE_WIDTH / 2.0 / frame.span();
        let per_unit = match style.width_pt {
            Some(total) => {
                let room = total - 2.0 * margin;
                let fits = |per_unit: f64| frame.arrange(per_unit).bounds.width() <= room;
                // The largest circle that fits, halving the range each time.
                let (mut low, mut high) = (least, least.max(room / frame.span()));
                for _ in 0..24 {
                    let half = (low + high) / 2.0;
                    if fits(half) {
                        low = half;
                    } else {
                        high = half;
                    }
                }
                low
            }
            // Far enough out for a row of names at each tip.
            None => (style.tree_width_pt / 2.0).max(style.row_pt / frame.step) / frame.span(),
        };
        let parts = frame.arrange(per_unit);
        let bounds = parts.bounds;
        let rings = timescale_rows(scene, style, parts.radius)
            .pop()
            .unwrap_or_default();

        let mut base = Layout::frame(scene, style);
        let content = bounds.width() + 2.0 * margin;
        base.width = style.width_pt.map_or(content, |total| total.max(content));
        base.tree_width = base.width - 2.0 * margin;
        base.per_unit = per_unit;
        let top = base.top - style.row_pt * 0.5;
        base.bottom = Some(top + bounds.height());
        let axis_h = match style.axis {
            TreeAxisKind::ScaleBar if style.axis_label.is_some() => AXIS_GAP + AXIS_AREA + 12.0,
            TreeAxisKind::ScaleBar => AXIS_GAP + AXIS_AREA,
            _ => 0.0,
        };
        base.height = top + bounds.height() + axis_h + margin;
        let left = (base.width - bounds.width()) / 2.0;
        Self {
            middle: (left - bounds.left, top - bounds.top),
            base,
            frame,
            parts,
            per_unit,
            rings,
        }
    }

    pub(super) fn size(&self) -> (f64, f64) {
        (self.base.width, self.base.height)
    }

    /// Items [`Self::emit`] draws, counted without drawing them.
    pub(super) fn drawn_items(&self) -> usize {
        let (scene, style) = (self.frame.scene, self.frame.style);
        let names = match (self.shows_names(), style.align_tips) {
            (false, _) => 0,
            (true, false) => scene.tips.len(),
            (true, true) => scene.tips.len() * 2,
        };
        scene.branches.len()
            + scene.connectors.len()
            + scene.symbols.len()
            + scene.silhouettes.len()
            + self.rings.len() * 2
            + names
    }

    pub(super) fn emit(&self) -> String {
        let mut out = String::with_capacity(128 + self.frame.scene.row_count * 400);
        self.base.open_block(&mut out);
        self.base.emit_title(&mut out);
        self.emit_rings(&mut out);
        self.emit_branches(&mut out);
        self.emit_symbols(&mut out);
        self.emit_tips(&mut out);
        self.emit_silhouettes(&mut out);
        // A ruler has no straight line to follow here.
        if self.frame.style.axis == TreeAxisKind::ScaleBar {
            self.base.emit_axis(&mut out);
        }
        self.base.emit_legend(&mut out);
        out.push_str("]\n");
        out
    }

    fn shows_names(&self) -> bool {
        self.frame.style.show_tip_names && self.base.shows_text(self.parts.text_size)
    }

    // The place on the page `radius` from the middle at `angle`.
    fn at(&self, radius: f64, angle: f64) -> (f64, f64) {
        let (x, y) = polar(radius, angle);
        (self.middle.0 + x, self.middle.1 + y)
    }

    fn radius(&self, x: f64) -> f64 {
        self.frame.radius(x, self.per_unit)
    }

    // Curve segments from where the last ended along the arc of `radius`
    // from one angle to another, either way around.
    fn arc(&self, out: &mut String, radius: f64, from: f64, to: f64) {
        let pieces = ((to - from).abs() / (PI / 4.0)).ceil().max(1.0);
        let turn = (to - from) / pieces;
        let handle = 4.0 / 3.0 * (turn / 4.0).tan() * radius;
        for i in 0..pieces as usize {
            let start = from + turn * i as f64;
            let end = start + turn;
            let (a, b) = (self.at(radius, start), self.at(radius, end));
            let _ = write!(
                out,
                ", curve.cubic({}, {}, {})",
                point((a.0 - handle * start.sin(), a.1 + handle * start.cos())),
                point((b.0 + handle * end.sin(), b.1 - handle * end.cos())),
                point(b)
            );
        }
    }

    // Timescale rings behind the tree, with their names along the opening of
    // a fan or straight up.
    fn emit_rings(&self, out: &mut String) {
        let (from, to) = self.frame.ring_angles();
        let background = self.base.tokens.background;
        // Full colors on light pages, faded where branches are light.
        let alpha = if background.luminance() < 0.5 {
            0.45
        } else {
            1.0
        };
        let radii = |cell: &Cell| (self.radius(cell.from), self.radius(cell.to));
        for cell in &self.rings {
            let (inner, outer) = radii(cell);
            let mut path = format!("curve.move({})", point(self.at(outer, from)));
            self.arc(&mut path, outer, from, to);
            if self.frame.is_full {
                let _ = write!(
                    path,
                    ", curve.close(), curve.move({})",
                    point(self.at(inner, to))
                );
            } else {
                let _ = write!(path, ", curve.line({})", point(self.at(inner, to)));
            }
            self.arc(&mut path, inner, to, from);
            let _ = writeln!(
                out,
                "#place(top + left, curve(fill: {}, fill-rule: \"even-odd\", stroke: none, \
                 {path}, curve.close()))",
                markup::rgb(blend(cell.fill, background, alpha))
            );
        }
        let size = axis_text_size(self.frame.style);
        if !self.base.shows_text(size) {
            return;
        }
        let angle = if self.frame.is_full {
            -FRAC_PI_2
        } else {
            (from + to) / 2.0 + PI
        };
        for cell in &self.rings {
            let (inner, outer) = radii(cell);
            let height = size * 1.4;
            if outer - inner < height {
                continue;
            }
            let (x, y) = self.at((inner + outer) / 2.0, angle);
            let width = cell.name.chars().count() as f64 * size * CHAR_SHARE + 8.0;
            self.base.text_box(
                out,
                x - width / 2.0,
                y - height / 2.0,
                width,
                height,
                cell.name,
                TextStyle {
                    size_pt: size,
                    color: self.base.line,
                    bold: false,
                    italic: false,
                    align: TextAlign::Center,
                },
            );
        }
    }

    // Branches run out from the middle, and arcs join their children.
    fn emit_branches(&self, out: &mut String) {
        let style = self.frame.style;
        let mut lines: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut add = |color: Rgb, path: String| {
            lines.entry(markup::rgb(color)).or_default().push(path);
        };
        for c in &self.frame.scene.connectors {
            let (from, to) = (self.frame.angle(c.top_y), self.frame.angle(c.bottom_y));
            let r = self.radius(c.x);
            if r * (to - from) < 0.05 {
                continue;
            }
            let mut path = format!("curve.move({})", point(self.at(r, from)));
            self.arc(&mut path, r, from, to);
            add(self.base.line, path);
        }
        for b in &self.frame.scene.branches {
            let (from, to) = (self.radius(b.from), self.radius(b.to));
            if to - from < 0.05 {
                continue;
            }
            let angle = self.frame.angle(b.y);
            let color = b.color.map_or(self.base.line, |t| style.colormap.at(t));
            add(
                color,
                format!(
                    "curve.move({}), curve.line({})",
                    point(self.at(from, angle)),
                    point(self.at(to, angle))
                ),
            );
        }
        for (color, paths) in lines {
            for paths in paths.chunks(LINES_PER_CURVE) {
                let _ = writeln!(
                    out,
                    "#place(top + left, curve(stroke: (paint: {color}, thickness: {}pt, \
                     cap: \"round\"), {}))",
                    markup::num(style.branch_width_pt),
                    paths.join(", ")
                );
            }
        }
    }

    fn emit_symbols(&self, out: &mut String) {
        if !self.base.shows_text(self.frame.style.symbol_size_pt) {
            return;
        }
        for s in &self.frame.scene.symbols {
            let (x, y) = self.at(self.radius(s.x), self.frame.angle(s.y));
            self.base.emit_symbol(out, (x, y), s.strong);
        }
    }

    fn emit_tips(&self, out: &mut String) {
        let style = self.frame.style;
        let shows_names = self.shows_names();
        // Leaders stop at a silhouette before the name.
        let mut leader_ends = vec![f64::INFINITY; self.frame.scene.row_count.max(1)];
        if shows_names && style.align_tips {
            for (item, d) in self
                .frame
                .scene
                .silhouettes
                .iter()
                .zip(&self.parts.drawings)
            {
                if item.side == SilhouetteSide::Before {
                    let angle = self.frame.angle((item.top_y + item.bottom_y) / 2.0);
                    let inner = d.x.hypot(d.y) - reach(angle, (d.width, d.height));
                    for row in self.frame.rows(item.top_y, item.bottom_y) {
                        leader_ends[row] = leader_ends[row].min(inner);
                    }
                }
            }
        }
        for (tip, &start) in self.frame.scene.tips.iter().zip(&self.parts.names) {
            let angle = self.frame.angle(tip.y);
            let r = self.radius(tip.x);
            let wedge = self.frame.wedge(tip, r);
            if wedge > 0.0 {
                self.emit_wedge(out, tip, r, wedge);
            }
            if !shows_names {
                continue;
            }
            if style.align_tips {
                let rows = self.frame.tip_rows(tip);
                let stop = rows
                    .iter()
                    .map(|&row| leader_ends[row])
                    .fold(start, f64::min);
                let (from, to) = (r + wedge + LABEL_GAP, stop - LABEL_GAP * 0.5);
                if to - from > 2.0 {
                    let _ = writeln!(
                        out,
                        "#place(top + left, curve(stroke: (paint: {}, thickness: 0.4pt, \
                         dash: \"dotted\"), curve.move({}), curve.line({})))",
                        markup::rgba(self.base.tokens.axis, 0.6),
                        point(self.at(from, angle)),
                        point(self.at(to, angle))
                    );
                }
            }
            if tip.folded_tips.is_some() {
                self.emit_name(out, start, angle, &[LabelSpan::plain(tip_display(tip))]);
            } else {
                self.emit_name(out, start, angle, &tip.label);
            }
        }
    }

    // A folded clade widens from its node to the angles it spans.
    fn emit_wedge(&self, out: &mut String, tip: &SceneTip, r: f64, wedge: f64) {
        let (top, bottom) = tip.wedge_span();
        let (from, to) = (self.frame.angle(top), self.frame.angle(bottom));
        let mut path = format!(
            "curve.move({}), curve.line({})",
            point(self.at(r, self.frame.angle(tip.y))),
            point(self.at(r + wedge, from))
        );
        self.arc(&mut path, r + wedge, from, to);
        let _ = writeln!(
            out,
            "#place(top + left, curve(fill: {}, stroke: none, {path}, curve.close()))",
            markup::rgba(self.base.line, 0.35)
        );
    }

    // A name along the direction of its tip, turned around on the left half
    // so it never reads upside down.
    fn emit_name(&self, out: &mut String, start: f64, angle: f64, spans: &[LabelSpan]) {
        let size = self.parts.text_size;
        let Some(text) = self.base.label_text(spans, size) else {
            return;
        };
        let (x, y) = self.at(start, angle);
        let height = size * 1.2;
        let is_turned = angle.cos() < -1e-9;
        let content: String = spans.iter().map(|s| s.text.as_str()).collect();
        // Text widths are estimated; a little room keeps names on one line.
        let width = text_width(&content, size) * 1.2 + size * 2.0;
        let (left, turn, side) = if is_turned {
            (x - width, angle + PI, "right")
        } else {
            (x, angle, "left")
        };
        let _ = writeln!(
            out,
            "#place(top + left, dx: {}pt, dy: {}pt, rotate({:.4}rad, origin: {side} + horizon, \
             box(width: {}pt, height: {}pt, align({side} + horizon, {text}))))",
            markup::num(left),
            markup::num(y - height / 2.0),
            turn,
            markup::num(width),
            markup::num(height),
        );
    }

    fn emit_silhouettes(&self, out: &mut String) {
        let mut drawings = Drawings::default();
        for (item, d) in self
            .frame
            .scene
            .silhouettes
            .iter()
            .zip(&self.parts.drawings)
        {
            if d.height <= 0.0 || !self.base.shows_text(d.height) {
                continue;
            }
            let image = drawings.image(out, item, d.width, d.height);
            let _ = writeln!(
                out,
                "#place(top + left, dx: {}pt, dy: {}pt, {image})",
                markup::num(self.middle.0 + d.x - d.width / 2.0),
                markup::num(self.middle.1 + d.y - d.height / 2.0),
            );
        }
    }
}

fn point((x, y): (f64, f64)) -> String {
    format!("({}pt, {}pt)", markup::num(x), markup::num(y))
}

#[cfg(test)]
mod test {
    use super::*;
    use crate::core::tree::figure::{TreeFigure, TreeFigureShape};
    use crate::core::tree::recipe::{CladeMark, CladeMarkKind};
    use crate::core::tree::shape::{TreeShape, shape_layout};
    use crate::core::tree::view::{TreeScale, TreeView};
    use crate::parser::tree::parse_tree_str;
    use segul_plot::typst::silhouette::Silhouette;

    const NEWICK: &str = "(((Aaa:1,Bbb:1)90:1,Ccc:2)80:1,((Ddd:1,Eee:1)70:1,(Fff:2,Ggg:1):1):1);";

    fn view() -> TreeView {
        TreeView::new(parse_tree_str(NEWICK).unwrap())
    }

    fn silhouette(tips: &[&str], side: SilhouetteSide, size: u16, each_tip: bool) -> CladeMark {
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 2 1">
<path d="M0 0h2v1z" fill="#000000"/></svg>"##;
        CladeMark {
            tips: tips.iter().map(|t| t.to_string()).collect(),
            kind: CladeMarkKind::Silhouette {
                silhouette: Silhouette::new("Rattus", svg).unwrap(),
                side,
                size,
                flip: false,
                align_to: CladeMarkAlign::Clade,
                opacity: 100,
                each_tip,
            },
            color: Rgb::new(0xD9, 0x5F, 0x02),
        }
    }

    fn scene(marks: &[CladeMark]) -> TreeScene {
        let view = view();
        let mut scene = TreeScene::from_view(&view, TreeScale::Length);
        scene.add_clade_marks(&view, TreeScale::Length, marks);
        scene
    }

    fn style(open_angle: f64) -> TreeFigureStyle {
        TreeFigureStyle {
            shape: TreeFigureShape::Circular { open_angle },
            ..TreeFigureStyle::default()
        }
    }

    // Corners of every drawing and end of every name lie on the page.
    fn assert_on_page(circle: &Circle) {
        let (width, _) = circle.size();
        let bottom = circle.base.bottom.unwrap();
        for d in &circle.parts.drawings {
            let (x, y) = (circle.middle.0 + d.x, circle.middle.1 + d.y);
            assert!(x - d.width / 2.0 >= -1e-6 && x + d.width / 2.0 <= width + 1e-6);
            assert!(y - d.height / 2.0 >= -1e-6 && y + d.height / 2.0 <= bottom + 1e-6);
        }
        for (tip, start) in circle.frame.scene.tips.iter().zip(&circle.parts.names) {
            let end = start + text_width(&tip_display(tip), circle.parts.text_size);
            let (x, y) = circle.at(end, circle.frame.angle(tip.y));
            assert!((0.0..=width).contains(&x) && (0.0..=bottom).contains(&y));
        }
    }

    #[test]
    fn test_places_nodes_as_viewers_do() {
        let scene = scene(&[]);
        for open_angle in [360.0, 200.0] {
            let style = style(open_angle);
            let circle = Circle::new(&scene, &style, open_angle);
            let shape =
                shape_layout(&view(), TreeScale::Length, TreeShape::Circular, open_angle).unwrap();
            let tips: Vec<_> = shape.points.iter().filter(|p| p.is_leaf).collect();
            assert_eq!(tips.len(), scene.tips.len());
            for (tip, point) in scene.tips.iter().zip(tips) {
                assert!((circle.frame.angle(tip.y) - point.angle).abs() < 1e-9);
                let r = circle.radius(tip.x);
                assert!((r - point.depth * circle.per_unit).abs() < 1e-9);
            }
        }
    }

    #[test]
    fn test_fits_the_width() {
        let marks = [
            silhouette(&["Aaa", "Bbb"], SilhouetteSide::Before, 300, false),
            silhouette(&["Ddd", "Eee"], SilhouetteSide::After, 300, false),
            silhouette(&["Fff", "Ggg"], SilhouetteSide::Above, 200, false),
            silhouette(
                &["Aaa", "Bbb", "Ccc", "Ddd", "Eee", "Fff", "Ggg"],
                SilhouetteSide::After,
                100,
                true,
            ),
        ];
        let scene = scene(&marks);
        for (open_angle, align_tips) in
            [(360.0, false), (360.0, true), (180.0, false), (90.0, true)]
        {
            let style = TreeFigureStyle {
                width_pt: Some(500.0),
                align_tips,
                ..style(open_angle)
            };
            let circle = Circle::new(&scene, &style, open_angle);
            assert_eq!(circle.size().0, 500.0);
            assert!(circle.parts.bounds.width() > 470.0);
            assert_on_page(&circle);
            let natural = TreeFigureStyle {
                width_pt: None,
                ..style
            };
            assert_on_page(&Circle::new(&scene, &natural, open_angle));
        }
        // Half a circle takes half the height.
        let plain = self::scene(&[]);
        let size = |open_angle| {
            let style = TreeFigureStyle {
                width_pt: Some(400.0),
                ..style(open_angle)
            };
            Circle::new(&plain, &style, open_angle).size().1
        };
        assert!(size(180.0) < size(360.0) * 0.75);
    }

    #[test]
    fn test_names_shrink_to_fit() {
        let names: Vec<String> = (0..300).map(|i| format!("T{i}:1")).collect();
        let tree = parse_tree_str(&format!("({});", names.join(","))).unwrap();
        let scene = TreeScene::from_view(&TreeView::new(tree), TreeScale::Length);
        let fixed = TreeFigureStyle {
            width_pt: Some(300.0),
            ..style(360.0)
        };
        let circle = Circle::new(&scene, &fixed, 360.0);
        let room = circle.frame.step * circle.parts.radius;
        assert!(circle.parts.text_size < fixed.tip_size_pt);
        assert!(circle.parts.text_size <= room);
        // Free to grow, it leaves a row for each name.
        let free = style(360.0);
        let circle = Circle::new(&scene, &free, 360.0);
        assert_eq!(circle.parts.text_size, free.tip_size_pt);
        assert!((circle.frame.step * circle.parts.radius - free.row_pt).abs() < 1e-6);
    }

    #[test]
    fn test_silhouettes_clear_names_and_tips() {
        let tips = ["Aaa", "Bbb", "Ccc"];
        let marks = [
            silhouette(&tips, SilhouetteSide::Before, 100, true),
            silhouette(&["Ddd", "Eee"], SilhouetteSide::After, 200, false),
            silhouette(&["Eee"], SilhouetteSide::After, 200, false),
        ];
        let scene = scene(&marks);
        for align_tips in [false, true] {
            let style = TreeFigureStyle {
                align_tips,
                ..style(360.0)
            };
            let circle = Circle::new(&scene, &style, 360.0);
            let parts = &circle.parts;
            for i in 0..3 {
                let (tip, d) = (&scene.tips[i], &parts.drawings[i]);
                let angle = circle.frame.angle(tip.y);
                let inner = d.x.hypot(d.y) - reach(angle, (d.width, d.height));
                assert!(inner > circle.radius(tip.x));
                assert!(d.outer() < parts.names[i]);
            }
            let end = |i: usize| {
                parts.names[i] + text_width(&tip_display(&scene.tips[i]), parts.text_size)
            };
            for d in &parts.drawings[3..] {
                let inner = d.x.hypot(d.y) - d.width.hypot(d.height) / 2.0;
                assert!(d.x.hypot(d.y) > end(3).max(end(4)), "{inner}");
            }
            // Two drawings on the same rows sit one past the other.
            let far = |d: &Drawing| d.x.hypot(d.y);
            assert!((far(&parts.drawings[3]) - far(&parts.drawings[4])).abs() > style.row_pt);
        }
    }

    #[test]
    fn test_source_parts() {
        let mut view = view();
        let a = view.find_tips("Aaa")[0];
        let ab = view.tree().parent(a).unwrap();
        view.toggle_fold(ab);
        for keeps_rows in [false, true] {
            view.set_keeps_folded_rows(keeps_rows);
            let mut scene = TreeScene::from_view(&view, TreeScale::Length);
            scene.add_clade_marks(
                &view,
                TreeScale::Length,
                &[
                    silhouette(&["Aaa"], SilhouetteSide::Before, 100, true),
                    CladeMark {
                        kind: CladeMarkKind::Branches,
                        ..silhouette(&["Ddd", "Eee"], SilhouetteSide::Node, 100, false)
                    },
                ],
            );
            let style = TreeFigureStyle {
                title: Some("Round tree".to_string()),
                axis_label: Some("Changes".to_string()),
                ..style(360.0)
            };
            let source = TreeFigure::new(&scene, &style).to_typst();
            for part in ["Round tree", "Changes", "2 tips", "\"Ccc\"", "curve.cubic("] {
                assert!(source.contains(part), "{part}");
            }
            assert_eq!(source.matches("#let segul-tree() = block(").count(), 1);
            assert_eq!(source.matches("rotate(").count(), scene.tips.len());
            // Node values and highlights are left out.
            assert!(!source.contains("\"80\"") && !source.contains("#D95F02\"), thickness"));
            let ruler = TreeFigureStyle {
                axis: TreeAxisKind::Ruler,
                ..style
            };
            let (_, short) = TreeFigure::new(&scene, &ruler).size_pt();
            assert!(short < TreeFigure::new(&scene, &style_with_bar(&ruler)).size_pt().1);
        }
    }

    fn style_with_bar(style: &TreeFigureStyle) -> TreeFigureStyle {
        TreeFigureStyle {
            axis: TreeAxisKind::ScaleBar,
            ..style.clone()
        }
    }

    #[cfg(feature = "plot")]
    #[test]
    fn test_render() {
        use segul_plot::fonts::PlotFonts;
        use segul_plot::spec::PlotFormat;
        use segul_plot::typst::TypstPdfStandard;

        let mut fonts = PlotFonts::new();
        fonts.add_system_fonts();
        if fonts.is_empty() {
            return;
        }
        let scene = scene(&[
            silhouette(&["Aaa", "Bbb", "Ccc"], SilhouetteSide::Before, 100, true),
            silhouette(&["Ddd", "Eee"], SilhouetteSide::After, 300, false),
            silhouette(&["Fff", "Ggg"], SilhouetteSide::Below, 150, false),
            silhouette(&["Aaa", "Bbb"], SilhouetteSide::Node, 100, false),
        ]);
        for open_angle in [360.0, 180.0] {
            let style = style(open_angle);
            let figure = TreeFigure::new(&scene, &style);
            for format in [PlotFormat::Pdf, PlotFormat::Svg, PlotFormat::Png] {
                let bytes = figure
                    .render_bytes(&format, &fonts, TypstPdfStandard::Default, 2.0)
                    .unwrap();
                assert!(!bytes.is_empty());
                if let Some(dir) = std::env::var_os("SEGUL_TEST_RENDERS") {
                    let name = format!("circle-{open_angle}.{format:?}").to_lowercase();
                    std::fs::write(std::path::Path::new(&dir).join(name), &bytes).unwrap();
                }
            }
        }
    }
}
