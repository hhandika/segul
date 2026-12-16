//! Draws two trees side by side.

use ratatui::buffer::Buffer;
use ratatui::layout::{Constraint, Layout, Position, Rect};
use ratatui::style::{Color, Style};
use ratatui::symbols::Marker;
use ratatui::widgets::Widget;
use ratatui::widgets::canvas::{Canvas as Plot, Line as PlotLine};
use segul_core::core::tree::compare::LinkStatus;
use segul_core::timescale::Rank;

use super::super::app::App;
use super::super::compare::CompareView;
use super::canvas::{put_text, render_canvas};
use super::{MIN_GUTTER, TreePalette, is_within, node_line, prepare_canvas};
use crate::cli::view::count;

// How the two trees compare, at the right end of the layer bar.
pub(super) fn render_compare_summary(
    buf: &mut Buffer,
    area: Rect,
    summary: &str,
    palette: &TreePalette,
) {
    let text = format!(" {summary} ");
    let len = text.chars().count().min(area.width as usize);
    let x = area.x + area.width - len as u16;
    buf.set_stringn(x, area.y, &text, len, Style::new().fg(palette.accent));
}

// Areas for two trees: the focused one, the other one when side by side,
// and the strip between them, or beside one tree for conflict links.
pub(super) struct CompareSplit {
    pub(super) focus: Rect,
    pub(super) other: Option<Rect>,
    pub(super) gutter: Option<Rect>,
}

pub(super) fn split_compare(app: &App, canvas: Rect) -> CompareSplit {
    match app.compare_view() {
        Some(CompareView::Tangle) => {
            let gutter = (canvas.width / 5).max(MIN_GUTTER);
            let [left, gutter, right] = Layout::horizontal([
                Constraint::Fill(1),
                Constraint::Length(gutter),
                Constraint::Fill(1),
            ])
            .areas(canvas);
            let (focus, other) = if app.is_mirrored() {
                (right, left)
            } else {
                (left, right)
            };
            CompareSplit {
                focus,
                other: Some(other),
                gutter: Some(gutter),
            }
        }
        Some(CompareView::Conflict) if !app.conflict_links().is_empty() => {
            let lanes = app.conflict_links().len() as u16;
            let gutter = (lanes * 2 + 2).min(canvas.width / 4).max(MIN_GUTTER / 2);
            let [focus, gutter] =
                Layout::horizontal([Constraint::Fill(1), Constraint::Length(gutter)]).areas(canvas);
            CompareSplit {
                focus,
                other: None,
                gutter: Some(gutter),
            }
        }
        _ => CompareSplit {
            focus: canvas,
            other: None,
            gutter: None,
        },
    }
}

// Draws the focused tree, mirrored with the root on the right when asked.
// A mirrored tree is drawn unmirrored off screen and flipped, then its
// names are written facing the tips.
pub(super) fn render_side(
    buf: &mut Buffer,
    area: Rect,
    app: &App,
    palette: &TreePalette,
    shading: Option<Rank>,
    mirrored: bool,
) {
    if !mirrored {
        render_canvas(buf, area, app, palette, shading, false);
        return;
    }
    let mut scratch = Buffer::empty(Rect::new(0, 0, area.width, area.height));
    let scratch_area = scratch.area;
    render_canvas(&mut scratch, scratch_area, app, palette, None, true);
    for y in 0..area.height {
        for x in 0..area.width {
            let cell = &scratch[(x, y)];
            let target = &mut buf[(area.x + area.width - 1 - x, area.y + y)];
            *target = cell.clone();
            if let Some(c) = cell.symbol().chars().next() {
                target.set_char(mirror_char(c));
            }
        }
    }
    render_mirrored_names(buf, area, app, palette);
}

// Tip names right-aligned before the tips of a mirrored tree.
pub(super) fn render_mirrored_names(
    buf: &mut Buffer,
    area: Rect,
    app: &App,
    palette: &TreePalette,
) {
    let view = &app.view;
    let tree = view.tree();
    let layout = app.lines();
    let first = app.top_row;
    let top = layout.row(first);
    let rows = layout.rows_in(first, area.height as usize);
    let width = area.width as isize;
    for row in first..(first + rows).min(view.row_count()) {
        let node = view.row_node(row);
        let y = layout.row(row) - top;
        if y >= area.height as usize {
            break;
        }
        let tip_col = width - 1 - app.column(view.x(node, app.scale));
        let mut style = Style::new();
        if app.bold_names {
            style = style.bold();
        }
        if app.is_selected && node == app.cursor {
            style = style.fg(palette.accent).bold();
        }
        let is_tip = tree.is_leaf(node);
        let mut text = String::new();
        if is_tip && app.show_tip_names {
            text = app
                .tip_format
                .display(view.label(node).unwrap_or(""))
                .into_owned();
        } else if !is_tip {
            let label = view.label(node).unwrap_or("").trim();
            if !label.is_empty() {
                text.push_str(label);
            }
        }
        if view.is_folded(node) {
            style = style.fg(palette.accent);
            let tips = format!("[+{} tips] ◂", count(view.tips_below(node)));
            text = if text.is_empty() {
                tips
            } else {
                format!("{text} {tips}")
            };
        }
        if text.is_empty() {
            continue;
        }
        let start = tip_col - 1 - text.chars().count() as isize;
        put_text(buf, area, start, y, &text, style);
    }
}

// Box lines with left and right swapped, for mirrored trees.
pub(super) fn mirror_char(c: char) -> char {
    match c {
        '├' => '┤',
        '┤' => '├',
        '┌' => '┐',
        '┐' => '┌',
        '└' => '┘',
        '┘' => '└',
        '┣' => '┫',
        '┫' => '┣',
        '┏' => '┓',
        '┓' => '┏',
        '┗' => '┛',
        '┛' => '┗',
        '▸' => '◂',
        '◂' => '▸',
        other => other,
    }
}

// The other tree beside the focused one, and lines between linked tips.
// Links from the selected clade are drawn last, in the accent color.
pub(super) fn render_tangle(
    buf: &mut Buffer,
    focus: Rect,
    other: Rect,
    gutter: Rect,
    app: &mut App,
    palette: &TreePalette,
) {
    let focus_mirrored = app.areas.mirrored;
    let focused: Vec<(Option<f64>, bool)> = app
        .tip_links()
        .iter()
        .map(|&(tip, _)| {
            let selected = app.is_selected && is_within(app, tip, app.cursor);
            (node_line(app, tip), selected)
        })
        .collect();
    let status = app.tip_link_status();
    // The other tree follows the focused one as it scrolls.
    let fraction = app.scrolls_together().then(|| app.scroll_fraction());
    let others = app
        .with_other(|app| {
            prepare_canvas(app, other);
            if let Some(fraction) = fraction {
                app.set_scroll_fraction(fraction);
                prepare_canvas(app, other);
            }
            render_side(buf, other, app, palette, None, !focus_mirrored);
            app.tip_links()
                .iter()
                .map(|&(tip, _)| node_line(app, tip))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    // Sizes go back to the focused tree, for keys and clicks.
    prepare_canvas(app, focus);

    let height = gutter.height as f64;
    let mut lines: Vec<(f64, f64, bool, Color)> = focused
        .iter()
        .zip(&others)
        .enumerate()
        .filter_map(|(i, (&(a, selected), &b))| {
            let color = match status.get(i) {
                Some(LinkStatus::Moved) => palette.conflict,
                _ => palette.link,
            };
            Some((a?, b?, selected, color))
        })
        .filter(|&(a, b, _, _)| !(a < 0.0 && b < 0.0 || a >= height && b >= height))
        .map(|(a, b, selected, color)| {
            // The left tree's tip is always at x = 0.
            if focus_mirrored {
                (b, a, selected, color)
            } else {
                (a, b, selected, color)
            }
        })
        .collect();
    lines.sort_by_key(|&(_, _, selected, _)| selected);
    let accent = palette.accent;
    let (left, right) = if focus_mirrored {
        (other, focus)
    } else {
        (focus, other)
    };
    // Leaders through the blank cells after each name reach the tips.
    for &(a, b, selected, color) in &lines {
        let color = if selected { accent } else { color };
        draw_leader(buf, left, a, color, true);
        draw_leader(buf, right, b, color, false);
    }
    Plot::default()
        .marker(Marker::Braille)
        .x_bounds([0.0, 1.0])
        .y_bounds([0.0, height])
        .paint(|ctx| {
            for &(a, b, selected, color) in &lines {
                ctx.draw(&PlotLine {
                    x1: 0.0,
                    y1: height - a - 0.5,
                    x2: 1.0,
                    y2: height - b - 0.5,
                    color: if selected { accent } else { color },
                });
            }
        })
        .render(gutter, buf);
}

// A line from the gutter edge of `area` along row `line`, through blank
// cells up to the tip's name: leftward from the right edge for the left
// tree, rightward from the left edge for the right tree.
pub(super) fn draw_leader(buf: &mut Buffer, area: Rect, line: f64, color: Color, is_left: bool) {
    if line < 0.0 || line >= area.height as f64 || area.width == 0 {
        return;
    }
    let y = area.y + line.round() as u16;
    let columns: Box<dyn Iterator<Item = u16>> = if is_left {
        Box::new((area.x..area.right()).rev())
    } else {
        Box::new(area.x..area.right())
    };
    for x in columns {
        let Some(cell) = buf.cell_mut(Position::new(x, y)) else {
            break;
        };
        if cell.symbol() != " " {
            break;
        }
        cell.set_symbol("─").set_fg(color);
    }
}

// Lines from each moved clade to where the other tree puts it, in lanes
// beside the tree so they do not overlap.
pub(super) fn render_conflict_links(
    buf: &mut Buffer,
    gutter: Rect,
    app: &App,
    palette: &TreePalette,
) {
    let height = gutter.height as isize;
    let mut spans: Vec<(isize, isize)> = app
        .conflict_links()
        .iter()
        .filter_map(|link| {
            let from = node_line(app, link.from)?.round() as isize;
            let to = node_line(app, link.to)?.round() as isize;
            (from != to).then_some((from, to))
        })
        .collect();
    // Short lines take the inner lanes.
    spans.sort_by_key(|&(a, b)| (a - b).abs());
    let mut lanes: Vec<Vec<(isize, isize)>> = Vec::new();
    let style = Style::new().fg(palette.conflict);
    for (from, to) in spans {
        let (lo, hi) = (from.min(to), from.max(to));
        if hi < 0 || lo >= height {
            continue;
        }
        let lane = match lanes
            .iter()
            .position(|used| used.iter().all(|&(a, b)| hi < a || lo > b))
        {
            Some(lane) => lane,
            None => {
                lanes.push(Vec::new());
                lanes.len() - 1
            }
        };
        lanes[lane].push((lo, hi));
        let col = 1 + 2 * lane as isize;
        if col >= gutter.width as isize {
            continue;
        }
        let mut put = |x: isize, y: isize, c: char| {
            if (0..height).contains(&y) && (0..gutter.width as isize).contains(&x) {
                buf[(gutter.x + x as u16, gutter.y + y as u16)]
                    .set_char(c)
                    .set_style(style);
            }
        };
        for y in lo + 1..hi {
            put(col, y, '│');
        }
        for x in 0..col {
            put(x, from, '─');
            put(x, to, '─');
        }
        put(0, to, '◂');
        put(col, lo, '╮');
        put(col, hi, '╯');
    }
}
