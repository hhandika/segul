//! Draws the rows of the tree, with its axis and scale bar.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Style;
use segul_core::core::tree::compare::CladeStatus;
use segul_core::core::tree::tip_label::TipSpan;
use segul_core::core::tree::view::TreeScale;
use segul_core::parser::tree::NodeId;
use segul_core::timescale::Rank;
use segul_core::timescale::band::fit_label;

use super::super::app::{App, Overlay, ScaleBarAlign, ScaleBarLabel, length_decimals, nice_step};
use super::{DOWN, LEFT, RIGHT, RULER_GAP, TreePalette, UP};
use crate::cli::view::count;

/// Which side of the canvas a ruler sits on.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Edge {
    Top,
    Bottom,
}

// Branch length scale with round steps, ticks pointing at the canvas. Node
// heights count ages back from the tips. For cladograms, a note on the top
// ruler only.
pub(super) fn render_ruler(buf: &mut Buffer, area: Rect, app: &App, edge: Edge) {
    let width = area.width as usize;
    if app.scale == TreeScale::Cladogram {
        if edge == Edge::Top {
            buf.set_stringn(area.x, area.y, "Cladogram", width, Style::new().dim());
        }
        return;
    }
    let tick_mark = match edge {
        Edge::Top => '╵',
        Edge::Bottom => '╷',
    };
    // Labels that fit without touching the one before.
    let mut labels = Vec::new();
    let mut free_from = 0isize;
    for (col, label) in axis_ticks(app, width) {
        if col >= free_from {
            let label = format!("{tick_mark}{label}");
            free_from = col + label.chars().count() as isize + 1;
            labels.push((col, label));
        }
    }
    // The unit follows the last label, on the top ruler or on the bottom
    // one when it is alone. Labels near the edge make room for it.
    let shows_unit = edge == Edge::Top || !app.top_ruler;
    let mut unit = app.axis_unit_text().filter(|_| shows_unit);
    if let Some(text) = &unit {
        let unit_width = text.chars().count() as isize + 1;
        while let Some((col, label)) = labels.last() {
            if col + label.chars().count() as isize + unit_width <= width as isize {
                break;
            }
            labels.pop();
        }
        if labels.is_empty() && unit_width > width as isize {
            unit = None;
        }
    }
    let style = Style::new().dim();
    for (col, label) in &labels {
        let room = width - *col as usize;
        buf.set_stringn(area.x + *col as u16, area.y, label, room, style);
    }
    if let Some(unit) = unit {
        let x = labels
            .last()
            .map_or(0, |(col, label)| *col as usize + label.chars().count() + 1);
        let room = width.saturating_sub(x);
        buf.set_stringn(area.x + x as u16, area.y, unit, room, style.italic());
    }
}

// Columns and labels of round axis steps within `width` columns. Node
// heights count ages back from the tips. Cladograms have none.
pub(super) fn axis_ticks(app: &App, width: usize) -> Vec<(isize, String)> {
    if app.scale == TreeScale::Cladogram {
        return Vec::new();
    }
    let (lo, hi) = app.x_bounds();
    let usable = app.virtual_cols().saturating_sub(2).max(1) as f64;
    let per_col = (hi - lo) / usable;
    if per_col <= 0.0 || !per_col.is_finite() {
        return Vec::new();
    }
    let step = nice_step(per_col * RULER_GAP as f64);
    let decimals = app
        .axis_decimals
        .unwrap_or_else(|| (-step.log10().floor()).max(0.0) as usize);
    // Values shown on the axis and the position each one sits at.
    let is_age = app.scale == TreeScale::Height;
    let (from, to) = if is_age {
        (app.view.age_at(hi), app.view.age_at(lo))
    } else {
        (lo, hi)
    };
    let mut ticks = Vec::new();
    let mut tick = (from / step).ceil() * step;
    while tick <= to + step * 1e-9 {
        let x = if is_age { app.view.age_at(tick) } else { tick };
        let col = app.column(x);
        if (0..width as isize).contains(&col) {
            // Rounding can leave -0.0 at the tips.
            let value = if tick.abs() < step * 1e-9 { 0.0 } else { tick };
            ticks.push((col, format!("{value:.decimals$}")));
        }
        tick += step;
    }
    ticks.sort_by_key(|&(col, _)| col);
    ticks
}

// A bar of a round length about a fifth of the tree wide, with or without
// end marks, and its length on the right or centered above or below.
pub(super) fn render_scale_bar(buf: &mut Buffer, area: Rect, app: &App) {
    let width = area.width as usize;
    if app.scale == TreeScale::Cladogram {
        buf.set_stringn(area.x, area.y, "Cladogram", width, Style::new().dim());
        return;
    }
    let (Some(per_col), Some(length)) = (app.bar_units_per_col(), app.scale_bar_length()) else {
        return;
    };
    // Columns between the bar's ends, as between axis ticks of the same
    // length, so the bar spans one more character than that.
    let span = ((length / per_col).round() as usize).max(1);
    let cols = span + 1;
    let decimals = app
        .scale_bar_decimals
        .unwrap_or_else(|| length_decimals(length));
    let bar = if app.scale_bar_ends {
        format!("├{}┤", "─".repeat(cols - 2))
    } else {
        "─".repeat(cols)
    };
    let approx = if app.is_scale_bar_approximate() {
        "≈"
    } else {
        ""
    };
    let unit = app
        .scale_bar_unit_text()
        .map(|u| format!(" {u}"))
        .unwrap_or_default();
    let label = format!("{approx}{length:.decimals$}{unit}");
    let style = Style::new().dim();
    let drawn = match app.scale_bar_label {
        ScaleBarLabel::Right => cols + 1 + label.chars().count(),
        _ => cols.max(label.chars().count()),
    };
    // One column from the edges, like the root stub.
    let start = match app.scale_bar_align {
        ScaleBarAlign::Left => 1,
        ScaleBarAlign::Center => width.saturating_sub(drawn) / 2,
        ScaleBarAlign::Right => width.saturating_sub(drawn + 1),
    };
    let x = area.x + start as u16;
    let room = width.saturating_sub(start);
    match app.scale_bar_label {
        ScaleBarLabel::Right => {
            buf.set_stringn(x, area.y, format!("{bar} {label}"), room, style);
        }
        ScaleBarLabel::Above | ScaleBarLabel::Below => {
            let (label_y, bar_y) = if app.scale_bar_label == ScaleBarLabel::Above {
                (area.y, area.y + 1)
            } else {
                (area.y + 1, area.y)
            };
            let offset = cols.saturating_sub(label.chars().count()) / 2;
            buf.set_stringn(x, bar_y, &bar, room, style);
            buf.set_stringn(
                x + offset as u16,
                label_y,
                &label,
                room.saturating_sub(offset),
                style,
            );
        }
    }
}

pub(super) struct Canvas {
    pub(super) width: usize,
    pub(super) height: usize,
    pub(super) lines: Vec<u8>,
    pub(super) styles: Vec<Style>,
}

impl Canvas {
    pub(super) fn new(width: usize, height: usize) -> Self {
        Self {
            width,
            height,
            lines: vec![0; width * height],
            styles: vec![Style::new(); width * height],
        }
    }

    pub(super) fn add(&mut self, col: isize, y: usize, line: u8, style: Style) {
        if col < 0 || col as usize >= self.width || y >= self.height {
            return;
        }
        let i = y * self.width + col as usize;
        self.lines[i] |= line;
        self.styles[i] = style;
    }

    pub(super) fn draw(&self, buf: &mut Buffer, area: Rect, is_heavy: bool) {
        for y in 0..self.height {
            for x in 0..self.width {
                let i = y * self.width + x;
                let c = if is_heavy {
                    heavy_line_char(self.lines[i])
                } else {
                    line_char(self.lines[i])
                };
                if let Some(c) = c {
                    buf[(area.x + x as u16, area.y + y as u16)]
                        .set_char(c)
                        .set_style(self.styles[i]);
                }
            }
        }
    }
}

pub(super) fn line_char(lines: u8) -> Option<char> {
    let c = match lines {
        0 => return None,
        l if l == UP | DOWN || l == UP || l == DOWN => '│',
        l if l == DOWN | RIGHT => '┌',
        l if l == UP | RIGHT => '└',
        l if l == DOWN | LEFT => '┐',
        l if l == UP | LEFT => '┘',
        l if l == UP | DOWN | RIGHT => '├',
        l if l == UP | DOWN | LEFT => '┤',
        l if l == LEFT | RIGHT | DOWN => '┬',
        l if l == LEFT | RIGHT | UP => '┴',
        l if l == UP | DOWN | LEFT | RIGHT => '┼',
        _ => '─',
    };
    Some(c)
}

// `line_char` drawn with heavy lines, for thick branches.
pub(super) fn heavy_line_char(lines: u8) -> Option<char> {
    let c = match line_char(lines)? {
        '│' => '┃',
        '┌' => '┏',
        '└' => '┗',
        '┐' => '┓',
        '┘' => '┛',
        '├' => '┣',
        '┤' => '┫',
        '┬' => '┳',
        '┴' => '┻',
        '┼' => '╋',
        _ => '━',
    };
    Some(c)
}

// One row per rank, coarse to fine, with each interval in its color and
// its name shortened to fit.
pub(super) fn render_bands(
    buf: &mut Buffer,
    area: Rect,
    app: &App,
    palette: &TreePalette,
    ranks: &[Rank],
) {
    let Some(colors) = &app.timescale.colors else {
        return;
    };
    let width = area.width as usize;
    for (row, rank) in ranks.iter().enumerate() {
        let y = area.y + row as u16;
        let cells: Vec<Option<(&str, &str)>> = (0..width)
            .map(|col| app.interval_at_col(col, *rank))
            .collect();
        let mut start = 0;
        while start < width {
            let id = cells[start].map(|c| c.0);
            let end = (start..width)
                .find(|&col| cells[col].map(|c| c.0) != id)
                .unwrap_or(width);
            if let (Some((_, name)), Some(color)) = (cells[start], id.and_then(|id| colors.get(id)))
            {
                let style = Style::new()
                    .bg(palette.rgb(color.fill))
                    .fg(palette.rgb(color.text));
                for col in start..end {
                    buf[(area.x + col as u16, y)].set_char(' ').set_style(style);
                }
                // Leave a space around the name when there is room.
                let run = end - start;
                let room = if run > 2 { run - 1 } else { run };
                let label = fit_label(name, room);
                let offset = (run - label.chars().count()) / 2;
                buf.set_stringn(area.x + (start + offset) as u16, y, &label, run, style);
            }
            start = end;
        }
    }
}

pub(super) fn render_canvas(
    buf: &mut Buffer,
    area: Rect,
    app: &App,
    palette: &TreePalette,
    shading: Option<Rank>,
    mirrored: bool,
) {
    let view = &app.view;
    let tree = view.tree();
    let first = app.top_row;
    let layout = app.lines();
    let top = layout.row(first);
    let rows = layout.rows_in(first, area.height as usize);
    let width = area.width as usize;
    let lines = layout.total().saturating_sub(top).min(area.height as usize);
    // Canvas line of a node, from the top of the view.
    let line_of = |node| layout.node(node).map_or(-1, |l| l as isize - top as isize);
    let mut canvas = Canvas::new(width, lines);
    // Nodes of the rows in view and one row past it, with their ancestors.
    let nodes = layout.nodes_near(view, first, first + rows + 1);
    let style_of = |node| {
        let mut style = match app.layers.color_at(tree, node) {
            Some(t) => Style::new().fg(palette.colormap_at(t)),
            None => Style::new(),
        };
        match app.compare_status(node) {
            Some(CladeStatus::Conflict) => style = style.fg(palette.conflict),
            Some(CladeStatus::Unresolved) => style = style.fg(palette.unresolved),
            _ => (),
        }
        if app.is_selected && node == app.cursor {
            style = style.fg(palette.accent).bold();
        }
        style
    };

    // Timescale shading, behind everything.
    if let (Some(rank), Some(colors)) = (shading, &app.timescale.colors) {
        for col in 0..width {
            let Some(color) = app
                .interval_at_col(col, rank)
                .and_then(|(id, _)| colors.get(id))
            else {
                continue;
            };
            let bg = palette.shade(color.fill);
            for y in 0..lines {
                buf[(area.x + col as u16, area.y + y as u16)].set_bg(bg);
            }
        }
    }

    // Grid lines at the axis steps, behind everything.
    if app.show_grid {
        for (col, _) in axis_ticks(app, width) {
            for y in 0..lines {
                buf[(area.x + col as u16, area.y + y as u16)]
                    .set_char('┊')
                    .set_style(Style::new().dim());
            }
        }
    }

    // Node bars, such as 95% HPD intervals, behind the branches.
    for &node in &nodes {
        let line = line_of(node);
        if !(0..lines as isize).contains(&line) {
            continue;
        }
        let Some((name, range)) = app.layers.bar_at(tree, node) else {
            continue;
        };
        let Some((from, to)) = view.interval_x(node, name, range, app.scale) else {
            continue;
        };
        let y = area.y + line as u16;
        for col in app.column(from).max(0)..=app.column(to).min(width as isize - 1) {
            buf[(area.x + col as u16, y)].set_bg(palette.bar);
        }
    }

    // Branches and connectors.
    for &node in &nodes {
        let style = style_of(node);
        let x = view.x(node, app.scale);
        // The line joining the clade's children, whose lines may lie
        // outside the view.
        if let Some((top_line, bottom_line)) = layout.children(view, node) {
            let (top_line, bottom_line) = (
                top_line as isize - top as isize,
                bottom_line as isize - top as isize,
            );
            let col = app.column(x);
            for y in top_line.max(0)..=bottom_line.min(lines as isize - 1) {
                let mut line_bits = 0;
                if y > top_line {
                    line_bits |= UP;
                }
                if y < bottom_line {
                    line_bits |= DOWN;
                }
                canvas.add(col, y as usize, line_bits, style);
            }
        }
        let line = line_of(node);
        if !(0..lines as isize).contains(&line) {
            continue;
        }
        let end = app.column(x);
        // The root gets a one-column stub.
        let start = match tree.parent(node) {
            Some(parent) => app.column(view.x(parent, app.scale)),
            None => end - 1,
        };
        for col in start.max(0)..=end.min(width as isize - 1) {
            let mut line_bits = 0;
            if col > start {
                line_bits |= LEFT;
            }
            if col < end {
                line_bits |= RIGHT;
            }
            if line_bits != 0 {
                canvas.add(col, line as usize, line_bits, style);
            }
        }
    }
    canvas.draw(buf, area, app.is_heavy);

    // Support symbols on internal nodes, over the joints.
    if app.symbols.is_active() {
        for &node in &nodes {
            let line = line_of(node);
            if !(0..lines as isize).contains(&line) {
                continue;
            }
            let Some(glyph) = app.symbols.glyph(tree, node) else {
                continue;
            };
            let col = app.column(view.x(node, app.scale));
            put_text(
                buf,
                area,
                col,
                line as usize,
                &glyph.to_string(),
                style_of(node),
            );
        }
    }

    // Layer values on internal branches, right before the node, when they
    // fit on the branch.
    let label_style = Style::new().fg(palette.tertiary);
    // Mirrored trees get their names and values written afterwards.
    if mirrored {
        return;
    }
    let branch_nodes: &[NodeId] = if app.show_branch_labels { &nodes } else { &[] };
    for &node in branch_nodes {
        let Some(parent) = tree.parent(node) else {
            continue;
        };
        if tree.is_leaf(node) {
            continue;
        }
        let line = line_of(node);
        if !(0..lines as isize).contains(&line) {
            continue;
        }
        let (from, to) = (view.x(parent, app.scale), view.x(node, app.scale));
        let Some(text) = app.layers.labels(tree, node, app.label_decimals) else {
            continue;
        };
        let (start, end) = (app.column(from), app.column(to));
        let len = text.chars().count() as isize;
        if end - start > len {
            put_text(buf, area, end - len, line as usize, &text, label_style);
        }
    }

    // Tip names and folded clades.
    let matches = match &app.overlay {
        Overlay::Find(_) => view.find_tips(&app.find_query),
        _ => Vec::new(),
    };
    // Aligned names start after the farthest tip.
    let aligned_col = app
        .align_tips
        .then(|| app.column(view.x_range(app.scale).1) + 1);
    let leader_style = Style::new().dim();
    for row in first..first + rows {
        let node = view.row_node(row);
        let y = layout.row(row) - top;
        let mut col = app.column(view.x(node, app.scale)) + 1;
        if let Some(aligned) = aligned_col {
            while col < aligned {
                col = put_text(buf, area, col, y, "┄", leader_style);
            }
        }
        let label = view.label(node).unwrap_or("");
        let mut name_style = Style::new();
        if app.bold_names {
            name_style = name_style.bold();
        }
        if app.is_selected && node == app.cursor {
            name_style = name_style.fg(palette.accent).bold();
        }
        if matches.contains(&node) {
            name_style = name_style.underlined();
        }
        if view.is_folded(node) {
            name_style = name_style.fg(palette.accent);
            let tips = format!("▸ [+{} tips]", count(view.tips_below(node)));
            col = put_text(buf, area, col, y, &tips, name_style);
        }
        let is_tip = tree.is_leaf(node);
        if is_tip && !app.show_tip_names {
            // A dot still marks tips that match a search.
            if matches.contains(&node) {
                put_text(buf, area, col, y, "●", Style::new().fg(palette.accent));
            }
            continue;
        }
        // Tip formatting is for tip names; a folded clade shows its label,
        // a name or support value, as written.
        let spans = if is_tip {
            app.tip_format.spans(label)
        } else if label.trim().is_empty() {
            Vec::new()
        } else {
            vec![TipSpan {
                text: label.to_string(),
                is_italic: false,
            }]
        };
        if !spans.is_empty() {
            col = put_text(buf, area, col, y, " ", name_style);
        }
        for span in &spans {
            let style = if span.is_italic {
                name_style.italic()
            } else {
                name_style
            };
            col = put_text(buf, area, col, y, &span.text, style);
        }
        if is_tip
            && app.show_branch_labels
            && let Some(values) = app.layers.labels(tree, node, app.label_decimals)
        {
            col = put_text(buf, area, col, y, "  ", Style::new());
            put_text(buf, area, col, y, &values, label_style);
        }
    }
}

// Writes `text` at canvas column `col` (which may be left of the canvas),
// clipped to the canvas, and returns the column after it.
pub(super) fn put_text(
    buf: &mut Buffer,
    area: Rect,
    col: isize,
    y: usize,
    text: &str,
    style: Style,
) -> isize {
    let width = area.width as isize;
    for (x, c) in (col..).zip(text.chars()) {
        if x >= width {
            break;
        }
        if x >= 0 {
            buf[(area.x + x as u16, area.y + y as u16)]
                .set_char(c)
                .set_style(style);
        }
    }
    col + text.chars().count() as isize
}
