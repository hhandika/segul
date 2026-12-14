//! Draws the viewer, laid out like the alignment viewer: toolbar, overview,
//! layer bar, sidebar and tree canvas, then the status bar.
//!
//! The canvas is drawn in passes: branches, then layer labels, then tip
//! names. Only the rows in view are drawn.

use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::{Constraint, Layout, Position, Rect};
use ratatui::style::{Color, Style, Stylize};
use ratatui::symbols::Marker;
use ratatui::text::{Line, Span};
use ratatui::widgets::canvas::{Canvas as Plot, Line as PlotLine};
use ratatui::widgets::{Block, BorderType, Clear, Paragraph, Widget, Wrap};
use segul_core::color::residue::{ResiduePalette, ResidueScheme};
use segul_core::color::{Colormap, Rgb, Theme, blend};
use segul_core::core::tree::compare::{CladeStatus, LinkStatus};
use segul_core::core::tree::overview::{OverviewKind, OverviewPlot, overview_plot};
use segul_core::core::tree::support::{SupportClass, is_support_label};
use segul_core::core::tree::tip_label::TipSpan;
use segul_core::core::tree::view::{LayerValue, TreeScale};
use segul_core::helper::types::DataType;
use segul_core::parser::tree::{NodeId, Rootedness};
use segul_core::timescale::Rank;
use segul_core::timescale::band::fit_label;

use crate::cli::view::align::palette::{is_truecolor, to_color};
use crate::cli::view::{centered, count, truncate};

use segul_core::timescale::band::RankSelection;

use super::app::{
    App, Overlay, SCALE_MENU, ScaleBarAlign, ScaleBarLabel, ScaleMenuItem, SidebarTab,
    length_decimals, nice_step,
};
use super::compare::CompareView;
use super::symbols::{SYMBOL_MENU, SymbolMenuItem, support_source_label};
use super::timescale::{MENU, MenuItem};
use super::units::BarValues;

const MIN_WIDTH: u16 = 40;
const MIN_HEIGHT: u16 = 10;
const SIDEBAR_WIDTH: u16 = 24;
// Columns between ruler labels, at least.
const RULER_GAP: usize = 10;
// Bar heights for the overview, in eighths of a cell.
const BARS: [char; 9] = [' ', '▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
// Cells in the branch color swatch on the layer bar.
const SWATCH: usize = 5;
// Columns between two trees side by side, at least.
const MIN_GUTTER: u16 = 8;

// Line directions in a canvas cell.
const UP: u8 = 1;
const DOWN: u8 = 2;
const LEFT: u8 = 4;
const RIGHT: u8 = 8;

/// Colors for the tree viewer.
pub(super) struct TreePalette {
    accent: Color,
    tertiary: Color,
    // Background of node bars, such as 95% HPD intervals.
    bar: Color,
    // Clades the other tree groups differently, and lines to where it
    // puts them.
    conflict: Color,
    // Clades the other tree leaves unresolved.
    unresolved: Color,
    // Lines between linked tips.
    link: Color,
    colormap: Colormap,
    is_truecolor: bool,
    // Assumed terminal background, for timescale shading.
    background: Rgb,
}

impl TreePalette {
    /// The shared accent for `theme`. Terminals without 24-bit color get
    /// ANSI cyan on dark themes, which every terminal theme keeps readable.
    pub(super) fn new(theme: Theme, colormap: Colormap) -> Self {
        let is_truecolor = is_truecolor();
        let source = ResiduePalette::new(&ResidueScheme::Clustal, &theme, &DataType::Dna);
        let accent = match (theme, is_truecolor) {
            (Theme::Dark, false) => Color::Cyan,
            _ => to_color(source.accent, is_truecolor),
        };
        let background = match theme {
            Theme::Dark => Rgb::new(0x1E, 0x1E, 0x1E),
            Theme::Light => Rgb::WHITE,
        };
        Self {
            accent,
            tertiary: to_color(source.tertiary, is_truecolor),
            bar: to_color(source.gap, is_truecolor),
            conflict: match is_truecolor {
                true => Color::Rgb(0xE6, 0x61, 0x00),
                false => Color::LightRed,
            },
            unresolved: match is_truecolor {
                true => Color::Rgb(0x8C, 0x8C, 0x8C),
                false => Color::DarkGray,
            },
            link: match (theme, is_truecolor) {
                (_, false) => Color::Gray,
                (Theme::Dark, true) => Color::Rgb(0x6E, 0x76, 0x81),
                (Theme::Light, true) => Color::Rgb(0xA0, 0xA6, 0xAE),
            },
            colormap,
            is_truecolor,
            background,
        }
    }

    fn rgb(&self, color: Rgb) -> Color {
        to_color(color, self.is_truecolor)
    }

    // A timescale color faded into the background, for shading behind the tree.
    fn shade(&self, color: Rgb) -> Color {
        let alpha = if self.background == Rgb::WHITE {
            0.4
        } else {
            0.22
        };
        self.rgb(blend(color, self.background, alpha))
    }

    fn colormap_at(&self, t: f64) -> Color {
        to_color(self.colormap.at(t.clamp(0.0, 1.0)), self.is_truecolor)
    }
}

pub(super) fn render(frame: &mut Frame, app: &mut App, palette: &TreePalette) {
    let area = frame.area();
    if area.width < MIN_WIDTH || area.height < MIN_HEIGHT {
        let note = format!("Enlarge the terminal to at least {MIN_WIDTH}x{MIN_HEIGHT}");
        frame.render_widget(Paragraph::new(note).wrap(Wrap { trim: true }), area);
        return;
    }
    let show_overview = area.height >= 16;
    let [toolbar, overview, layer_bar, main, status] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(if show_overview { 3 } else { 0 }),
        Constraint::Length(1),
        Constraint::Min(3),
        Constraint::Length(1),
    ])
    .areas(area);
    let [sidebar, tree_area] = Layout::horizontal([
        Constraint::Length(if app.show_sidebar { SIDEBAR_WIDTH } else { 0 }),
        Constraint::Min(1),
    ])
    .areas(main);
    // Side by side, the axis parts follow one tree only, so they are hidden.
    let is_tangle = app.is_tangle();
    let top_ruler = app.top_ruler && !is_tangle;
    let bottom_ruler = app.bottom_ruler && !is_tangle;
    let show_scale_bar = app.show_scale_bar && !is_tangle;
    // Rulers above and below the tree, and the scale bar above or below
    // them: one line with its length on the right, two with the length
    // above or below.
    let bar_height = match (show_scale_bar, app.scale_bar_label) {
        (false, _) => 0,
        (true, ScaleBarLabel::Right) => 1,
        (true, _) => 2,
    };
    let (bar_above, bar_below) = if app.scale_bar_top {
        (bar_height, 0)
    } else {
        (0, bar_height)
    };
    // Timescale rows depend only on the width, so find them before the layout.
    app.canvas_cols = tree_area.width as usize;
    let band_ranks = if is_tangle {
        Vec::new()
    } else {
        app.timescale_ranks()
    };
    let band_height = (band_ranks.len() as u16).min(tree_area.height.saturating_sub(3) / 2);
    let [bar_top, ruler_top, canvas, ruler_bottom, bands, bar_bottom] = Layout::vertical([
        Constraint::Length(bar_above),
        Constraint::Length(u16::from(top_ruler)),
        Constraint::Min(1),
        Constraint::Length(u16::from(bottom_ruler)),
        Constraint::Length(band_height),
        Constraint::Length(bar_below),
    ])
    .areas(tree_area);
    let band_ranks = &band_ranks[band_ranks.len() - band_height as usize..];
    let scale_bar = if app.scale_bar_top {
        bar_top
    } else {
        bar_bottom
    };
    let split = split_compare(app, canvas);
    let canvas = split.focus;

    prepare_canvas(app, canvas);
    app.areas.canvas = canvas;
    app.areas.mirrored = app.is_mirrored();
    app.areas.other = split.other.unwrap_or_default();
    app.areas.overview = overview;
    app.areas.sidebar = if app.show_sidebar {
        sidebar_block().inner(sidebar)
    } else {
        Rect::default()
    };

    render_toolbar(frame, toolbar, app);
    if show_overview {
        render_overview(frame.buffer_mut(), overview, app, palette);
    }
    render_layer_bar(frame.buffer_mut(), layer_bar, app, palette);
    if let Some(summary) = app.compare_summary() {
        render_compare_summary(frame.buffer_mut(), layer_bar, &summary, palette);
    }
    if app.show_sidebar {
        render_sidebar(frame, sidebar, app, palette);
    }
    if top_ruler {
        render_ruler(frame.buffer_mut(), ruler_top, app, Edge::Top);
    }
    if bottom_ruler {
        render_ruler(frame.buffer_mut(), ruler_bottom, app, Edge::Bottom);
    }
    if show_scale_bar {
        render_scale_bar(frame.buffer_mut(), scale_bar, app);
    }
    let shading = if app.timescale.shading {
        band_ranks.last().copied()
    } else {
        None
    };
    let mirrored = app.areas.mirrored;
    render_side(frame.buffer_mut(), canvas, app, palette, shading, mirrored);
    if let (Some(other), Some(gutter)) = (split.other, split.gutter) {
        render_tangle(frame.buffer_mut(), canvas, other, gutter, app, palette);
    } else if let Some(gutter) = split.gutter {
        render_conflict_links(frame.buffer_mut(), gutter, app, palette);
    }
    if app.symbols.show_legend && !is_tangle {
        render_legend(frame, canvas, app, palette);
    }
    render_bands(frame.buffer_mut(), bands, app, palette, band_ranks);
    render_status(frame, status, app, palette);

    match &app.overlay {
        Overlay::Help => render_help(frame, area),
        Overlay::Files { query, index } => render_files(frame, area, app, query, *index, palette),
        Overlay::Timescale(index) => render_timescale_menu(frame, area, app, *index, palette),
        Overlay::ScaleBar(index) => render_scale_bar_menu(frame, area, app, *index, palette),
        Overlay::Symbols(index) => render_symbols_menu(frame, area, app, *index, palette),
        _ => (),
    }
}
// How the two trees compare, at the right end of the layer bar.
fn render_compare_summary(buf: &mut Buffer, area: Rect, summary: &str, palette: &TreePalette) {
    let text = format!(" {summary} ");
    let len = text.chars().count().min(area.width as usize);
    let x = area.x + area.width - len as u16;
    buf.set_stringn(x, area.y, &text, len, Style::new().fg(palette.accent));
}

// Areas for two trees: the focused one, the other one when side by side,
// and the strip between them, or beside one tree for conflict links.
struct CompareSplit {
    focus: Rect,
    other: Option<Rect>,
    gutter: Option<Rect>,
}

fn split_compare(app: &App, canvas: Rect) -> CompareSplit {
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

// Sizes the view to `canvas` and keeps the scroll inside it.
fn prepare_canvas(app: &mut App, canvas: Rect) {
    app.refresh_bar_extent();
    app.refresh_lines();
    app.canvas_lines = canvas.height as usize;
    app.canvas_cols = canvas.width as usize;
    app.clamp_scroll();
    app.canvas_rows = app
        .lines()
        .rows_in(app.top_row, canvas.height as usize)
        .max(1);
}

// Draws the focused tree, mirrored with the root on the right when asked.
// A mirrored tree is drawn unmirrored off screen and flipped, then its
// names are written facing the tips.
fn render_side(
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
fn render_mirrored_names(buf: &mut Buffer, area: Rect, app: &App, palette: &TreePalette) {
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
fn mirror_char(c: char) -> char {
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

// Line of `node` on the canvas, or of the folded clade hiding it, from the
// top of the view.
fn node_line(app: &App, node: NodeId) -> Option<f64> {
    let layout = app.lines();
    let top = layout.row(app.top_row) as f64;
    let tree = app.view.tree();
    let mut current = Some(node);
    while let Some(id) = current {
        if let Some(line) = layout.node(id) {
            return Some(line as f64 - top);
        }
        current = tree.parent(id);
    }
    None
}

// Whether `node` is `ancestor` or inside its clade.
fn is_within(app: &App, node: NodeId, ancestor: NodeId) -> bool {
    let tree = app.view.tree();
    let mut current = Some(node);
    while let Some(id) = current {
        if id == ancestor {
            return true;
        }
        current = tree.parent(id);
    }
    false
}

// The other tree beside the focused one, and lines between linked tips.
// Links from the selected clade are drawn last, in the accent color.
fn render_tangle(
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
fn draw_leader(buf: &mut Buffer, area: Rect, line: f64, color: Color, is_left: bool) {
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
fn render_conflict_links(buf: &mut Buffer, gutter: Rect, app: &App, palette: &TreePalette) {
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

fn render_toolbar(frame: &mut Frame, area: Rect, app: &App) {
    let view = &app.view;
    let name = app
        .path()
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut summary = format!("{} tips", count(view.tip_count()));
    match view.rootedness() {
        Rootedness::Rooted => summary.push_str(" · rooted"),
        Rootedness::Unrooted => summary.push_str(" · unrooted"),
        Rootedness::Unknown => (),
    }
    if view.is_rerooted() {
        summary.push_str(" · rerooted");
    }
    if view.is_collapsed() {
        summary.push_str(&format!(" · {} collapsed", count(view.collapsed_count())));
    }
    if !view.has_lengths() {
        summary.push_str(" · no lengths");
    }
    if view.tree().is_network() {
        summary.push_str(" · network");
    }
    let mut spans = vec![Span::from(name).bold()];
    if app.files.len() > 1 {
        spans.push(
            Span::from(format!(
                " ({}/{})",
                count(app.file_index + 1),
                count(app.files.len())
            ))
            .dim(),
        );
    }
    let total = app.tree_count.map_or_else(|| String::from("?"), count);
    let mut tree = format!("Tree {} of {}", count(app.tree_index + 1), total);
    if let Some(tree_name) = &view.tree().metadata.name {
        tree.push_str(&format!(" · {tree_name}"));
    }
    spans.extend([
        Span::from("  "),
        Span::from(summary),
        Span::from("  │ ").dim(),
        Span::from(match app.scale {
            TreeScale::Length => "Lengths",
            TreeScale::Height => "Heights",
            TreeScale::Cladogram => "Cladogram",
        }),
        Span::from(format!(" · Zoom {}×", app.zoom)),
        Span::from("  │ ").dim(),
        Span::from(tree),
    ]);
    frame.render_widget(Line::from(spans), area);
}

// Mean tip distance from the root for runs of rows, as bars two cells tall,
// then a line marking the rows in view.
fn render_overview(buf: &mut Buffer, area: Rect, app: &mut App, palette: &TreePalette) {
    let width = area.width as usize;
    let mode = app.overview_mode;
    let aligns = mode.aligns_with(app.scale);
    // Plots along the tree get a bar per column of the zoomed tree, so they
    // stay sharp when zoomed. The others fit the strip, less the y-axis.
    let y_axis = if mode == OverviewKind::Profile {
        String::new()
    } else {
        overview_y_axis(app, mode)
    };
    let bins = if aligns {
        app.virtual_cols().max(width)
    } else {
        width.saturating_sub(y_axis.chars().count() + 2).max(1)
    };
    let is_fresh = matches!(
        &app.overview,
        Some((w, v, m, _)) if *w == bins && *v == app.layout_version && *m == mode
    );
    if !is_fresh {
        let strip = overview_plot(&app.view, mode, bins, app.scale);
        app.overview = Some((bins, app.layout_version, mode, strip));
    }
    let Some((_, _, _, strip)) = &app.overview else {
        return;
    };
    let draw = |buf: &mut Buffer, x: usize, value: f64, is_profile: bool| {
        // The profile shows every run of rows, at least one eighth.
        let level = (value * 16.0).round() as usize;
        let level = if is_profile {
            level.clamp(1, 16)
        } else {
            level.min(16)
        };
        let top = if level > 8 { BARS[level - 8] } else { ' ' };
        let bottom = BARS[level.min(8)];
        let col = area.x + x as u16;
        buf[(col, area.y)].set_char(top).set_fg(palette.tertiary);
        buf[(col, area.y + 1)]
            .set_char(bottom)
            .set_fg(palette.tertiary);
    };
    // Where the y-axis goes: after the tips for plots along the tree, at
    // the end of the bars otherwise.
    let axis_x = if aligns {
        let offset = app.areas.canvas.x as isize - area.x as isize;
        let span = strip.hi - strip.lo;
        for x in 0..width {
            let col = x as isize - offset;
            if col < 0 {
                continue;
            }
            let at = app.x_at(col as f64);
            if span <= 0.0 || at < strip.lo || at > strip.hi {
                continue;
            }
            let bin = (((at - strip.lo) / span) * bins as f64) as usize;
            draw(buf, x, strip.bars[bin.min(bins - 1)], false);
        }
        (offset + app.column(strip.hi) + 1).clamp(0, width as isize) as usize
    } else {
        for (x, &value) in strip.bars.iter().enumerate().take(width) {
            draw(buf, x, value, mode == OverviewKind::Profile);
        }
        strip.bars.len().min(width)
    };
    if mode != OverviewKind::Profile {
        render_y_axis(buf, area, axis_x, strip, &y_axis);
        render_overview_labels(
            buf,
            Rect {
                y: area.y + 2,
                height: 1,
                ..area
            },
            app,
            strip,
            aligns,
        );
        return;
    }
    let rows = app.view.row_count().max(1);
    let from = app.top_row * width / rows;
    let to = ((app.top_row + app.canvas_rows).min(rows) * width).div_ceil(rows);
    let y = area.y + 2;
    for x in 0..width {
        let cell = &mut buf[(area.x + x as u16, y)];
        if x >= from && x < to.max(from + 1) {
            cell.set_char('━').set_fg(palette.accent);
        } else {
            cell.set_char('─').set_style(Style::new().dim());
        }
    }
}

// The y-axis title for `mode`, as wide as the label it draws, so the strip
// can keep room for it.
fn overview_y_axis(app: &App, mode: OverviewKind) -> String {
    match &app.overview {
        Some((_, _, m, strip)) if *m == mode => y_axis_title(strip),
        // Room for a typical title until the plot is made.
        _ => String::from("000 Branches"),
    }
}

fn y_axis_title(strip: &OverviewPlot) -> String {
    let scale = if strip.y_log { ", log" } else { "" };
    format!("{} {}{scale}", format_axis_value(strip.y_hi), strip.y_label)
}

// The y-axis beside the bars at column `x`: the top value and title on the
// top line, 0 on the bottom line.
fn render_y_axis(buf: &mut Buffer, area: Rect, x: usize, strip: &OverviewPlot, title: &str) {
    let width = area.width as usize;
    let full = if strip.y_label.is_empty() {
        title.to_string()
    } else {
        y_axis_title(strip)
    };
    let value = format_axis_value(strip.y_hi);
    let fits = |text: &str| x + 1 + text.chars().count() <= width;
    // The title after the tips when it fits, else the top value alone, else
    // the title kept in view when the tips are past the right edge.
    let (x, title) = if fits(&full) {
        (x, full)
    } else if fits(&value) {
        (x, value)
    } else {
        (x.min(width.saturating_sub(full.chars().count() + 1)), full)
    };
    let style = Style::new().dim();
    let room = width.saturating_sub(x);
    // Clears bars under the axis when it is kept in view.
    for col in x..width {
        for y in [area.y, area.y + 1] {
            buf[(area.x + col as u16, y)]
                .set_char(' ')
                .set_style(Style::new());
        }
    }
    buf.set_stringn(area.x + x as u16, area.y, format!("┤{title}"), room, style);
    buf.set_stringn(area.x + x as u16, area.y + 1, "┤0", room, style);
}

// Whole numbers for counts, a few significant digits for densities.
fn format_axis_value(value: f64) -> String {
    if value >= 10.0 || value == value.round() {
        format!("{value:.0}")
    } else if value >= 1.0 {
        format!("{value:.1}")
    } else {
        let digits = (-value.log10().floor()) as usize + 1;
        format!("{value:.digits$}")
    }
}

// The plot's name in the middle, with its range at both ends unless it
// lines up with the tree, whose rulers show the positions.
fn render_overview_labels(
    buf: &mut Buffer,
    area: Rect,
    app: &App,
    strip: &OverviewPlot,
    aligns: bool,
) {
    let width = area.width as usize;
    let style = Style::new().dim();
    let mode = app.overview_mode;
    let title = if strip.note.is_empty() {
        mode.name().to_string()
    } else {
        format!("{} · {}", mode.name(), strip.note)
    };
    if aligns {
        let title = truncate(&title, width);
        let start = width.saturating_sub(title.chars().count()) / 2;
        buf.set_stringn(area.x + start as u16, area.y, &title, width, style);
        return;
    }
    let (lo, hi) = (strip.lo, strip.hi);
    let format = |v: f64| {
        let digits = if v.abs() >= 100.0 {
            0
        } else if v.abs() >= 1.0 {
            2
        } else {
            3
        };
        format!("{v:.digits$}")
    };
    let plot_width = strip.bars.len().min(width);
    let (left, right) = (format(lo), format(hi));
    buf.set_stringn(area.x, area.y, &left, plot_width, style);
    let right_x = plot_width.saturating_sub(right.chars().count());
    buf.set_stringn(
        area.x + right_x as u16,
        area.y,
        &right,
        plot_width - right_x,
        style,
    );
    let room = plot_width.saturating_sub(left.chars().count() + right.chars().count() + 2);
    let title = truncate(&title, room);
    let start = plot_width.saturating_sub(title.chars().count()) / 2;
    buf.set_stringn(area.x + start as u16, area.y, &title, room, style);
}

// Each layer with its number and whether it is shown, then the layer
// coloring the branches. Remembers where each entry is for clicks.
fn render_layer_bar(buf: &mut Buffer, area: Rect, app: &mut App, palette: &TreePalette) {
    app.areas.layers.clear();
    let right = area.x + area.width;
    let mut x = area.x;
    let put = |buf: &mut Buffer, x: &mut u16, text: &str, style: Style| {
        let room = right.saturating_sub(*x) as usize;
        let (end, _) = buf.set_stringn(*x, area.y, text, room, style);
        *x = end;
    };
    put(buf, &mut x, "Values ", Style::new().dim());
    for (i, slot) in app.layers.slots.iter().enumerate() {
        let start = x;
        let mark = if slot.visible { '■' } else { '□' };
        let number = if i < 9 {
            format!(" {}", i + 1)
        } else {
            String::from(" ")
        };
        put(buf, &mut x, &number, Style::new().dim());
        let style = if slot.visible {
            Style::new().fg(palette.accent)
        } else {
            Style::new().dim()
        };
        put(buf, &mut x, &format!("{mark}{} ", slot.layer.name()), style);
        if x > start {
            let hit = Rect::new(start, area.y, x - start, 1);
            app.areas.layers.push((hit, i));
        }
    }
    if let Some(name) = app.layers.bar_name()
        && app.scale != TreeScale::Cladogram
    {
        put(buf, &mut x, &format!(" │ Bars {name}"), Style::new().dim());
    }
    if app.symbols.is_active() {
        let scheme = app.symbols.scheme().label();
        put(
            buf,
            &mut x,
            &format!(" │ Symbols {scheme}"),
            Style::new().dim(),
        );
    }
    if let Some(name) = app.layers.color_name() {
        put(
            buf,
            &mut x,
            &format!(" │ Color {name} "),
            Style::new().dim(),
        );
        for i in 0..SWATCH {
            let color = palette.colormap_at(i as f64 / (SWATCH - 1) as f64);
            put(buf, &mut x, "█", Style::new().fg(color));
        }
    }
}

fn sidebar_block() -> Block<'static> {
    Block::bordered().border_type(BorderType::Rounded)
}

fn render_sidebar(frame: &mut Frame, area: Rect, app: &App, palette: &TreePalette) {
    let is_clades = app.sidebar_tab == SidebarTab::Clades;
    let tab = |label: &'static str, active: bool| {
        if active {
            Span::from(label).fg(palette.accent).bold()
        } else {
            Span::from(label).dim()
        }
    };
    let title = Line::from(vec![
        Span::from(" "),
        tab("Trees", !is_clades),
        Span::from(" · ").dim(),
        tab("Clades", is_clades),
        Span::from(" "),
    ]);
    let block = sidebar_block().title(title);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let shown = inner.height as usize;
    let first = app.sidebar_first(shown);
    let width = inner.width as usize;
    let entries: Vec<(String, bool)> = if is_clades {
        app.clades
            .iter()
            .skip(first)
            .take(shown)
            .map(|&id| {
                let label = app.view.label(id).unwrap_or("");
                let tips = count(app.view.tips_below(id));
                (format!("{label} · {tips}"), id == app.cursor)
            })
            .collect()
    } else {
        (first..(first + shown).min(app.sidebar_count()))
            .map(|i| {
                let mut label = format!("Tree {}", count(i + 1));
                if i == app.tree_index
                    && let Some(name) = &app.view.tree().metadata.name
                {
                    label.push_str(&format!(" · {name}"));
                }
                (label, i == app.tree_index)
            })
            .collect()
    };
    let mut lines: Vec<Line> = entries
        .into_iter()
        .map(|(label, is_current)| {
            let marker = if is_current { "▌" } else { " " };
            let text = truncate(&format!("{marker}{label}"), width);
            if is_current {
                Line::from(text).fg(palette.accent).bold()
            } else {
                Line::from(text)
            }
        })
        .collect();
    if is_clades && app.clades.is_empty() {
        lines.push(Line::from(" No named clades").dim());
    } else if !is_clades && app.is_counting() && lines.len() < shown {
        lines.push(Line::from(" Counting trees…").dim());
    }
    frame.render_widget(Paragraph::new(lines), inner);
}

/// Which side of the canvas a ruler sits on.
#[derive(Clone, Copy, PartialEq)]
enum Edge {
    Top,
    Bottom,
}

// Branch length scale with round steps, ticks pointing at the canvas. Node
// heights count ages back from the tips. For cladograms, a note on the top
// ruler only.
fn render_ruler(buf: &mut Buffer, area: Rect, app: &App, edge: Edge) {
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
fn axis_ticks(app: &App, width: usize) -> Vec<(isize, String)> {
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
fn render_scale_bar(buf: &mut Buffer, area: Rect, app: &App) {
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

struct Canvas {
    width: usize,
    height: usize,
    lines: Vec<u8>,
    styles: Vec<Style>,
}

impl Canvas {
    fn new(width: usize, height: usize) -> Self {
        Self {
            width,
            height,
            lines: vec![0; width * height],
            styles: vec![Style::new(); width * height],
        }
    }

    fn add(&mut self, col: isize, y: usize, line: u8, style: Style) {
        if col < 0 || col as usize >= self.width || y >= self.height {
            return;
        }
        let i = y * self.width + col as usize;
        self.lines[i] |= line;
        self.styles[i] = style;
    }

    fn draw(&self, buf: &mut Buffer, area: Rect, is_heavy: bool) {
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

fn line_char(lines: u8) -> Option<char> {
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
fn heavy_line_char(lines: u8) -> Option<char> {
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
fn render_bands(buf: &mut Buffer, area: Rect, app: &App, palette: &TreePalette, ranks: &[Rank]) {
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

fn render_canvas(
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
fn put_text(buf: &mut Buffer, area: Rect, col: isize, y: usize, text: &str, style: Style) -> isize {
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

fn render_status(frame: &mut Frame, area: Rect, app: &App, palette: &TreePalette) {
    let left = match &app.overlay {
        Overlay::Find(input) => {
            let matches = app.view.find_tips(input);
            let at = matches.iter().position(|&m| m == app.cursor);
            let found = match (matches.len(), at) {
                (0, _) if !input.is_empty() => String::from("  No results"),
                (0, _) => String::new(),
                (n, Some(i)) => format!("  {} of {}", count(i + 1), count(n)),
                (n, None) => format!("  {} matches", count(n)),
            };
            Line::from(vec![
                Span::from(" Find tip: ").fg(palette.accent),
                Span::from(format!("{input}▏")),
                Span::from(found).dim(),
                Span::from("  Enter next · Shift+Enter previous · Esc close").dim(),
            ])
        }
        Overlay::Replace(form) => {
            let field = |text: &str, is_active: bool| {
                if is_active {
                    Span::from(format!("{text}▏"))
                } else {
                    Span::from(text.to_string()).dim()
                }
            };
            let toggles = format!(
                "  Ctrl+R regex {} · Ctrl+A all {} · Tab switch · Enter apply · Esc cancel",
                if form.is_regex { "on" } else { "off" },
                if form.is_all { "on" } else { "off" },
            );
            let mut spans = vec![
                Span::from(" Find: ").fg(palette.accent),
                field(&form.find, !form.is_replace_field),
                Span::from("  Replace: ").fg(palette.accent),
                field(&form.replace, form.is_replace_field),
            ];
            match &app.message {
                Some(message) => spans.push(Span::from(format!("  {message}")).fg(palette.accent)),
                None => spans.push(Span::from(toggles).dim()),
            }
            Line::from(spans)
        }
        Overlay::ItalicPattern(input) => {
            let mut spans = vec![
                Span::from(" Italic regex: ").fg(palette.accent),
                Span::from(format!("{input}▏")),
            ];
            match &app.message {
                Some(message) => spans.push(Span::from(format!("  {message}")).fg(palette.accent)),
                None => spans.push(Span::from("  Enter apply · Esc italic off").dim()),
            }
            Line::from(spans)
        }
        Overlay::UnitText { is_axis, input } => {
            let what = if *is_axis { "Axis" } else { "Scale bar" };
            Line::from(vec![
                Span::from(format!(" {what} unit: ")).fg(palette.accent),
                Span::from(format!("{input}▏")),
                Span::from("  Enter apply · empty for auto · Esc cancel").dim(),
            ])
        }
        Overlay::Text { field, input } => {
            let mut spans = vec![
                Span::from(field.prompt()).fg(palette.accent),
                Span::from(format!("{input}▏")),
            ];
            match &app.message {
                Some(message) => spans.push(Span::from(format!("  {message}")).fg(palette.accent)),
                None => spans.push(
                    Span::from(format!(
                        "  Enter apply · {} · Esc cancel",
                        field.empty_note()
                    ))
                    .dim(),
                ),
            }
            Line::from(spans)
        }
        Overlay::CutoffText(input) | Overlay::CollapseText(input) => {
            let prompt = if matches!(app.overlay, Overlay::CollapseText(_)) {
                " Collapse branches below: "
            } else {
                " Support cutoffs (weak,strong): "
            };
            let mut spans = vec![
                Span::from(prompt).fg(palette.accent),
                Span::from(format!("{input}▏")),
            ];
            match &app.message {
                Some(message) => spans.push(Span::from(format!("  {message}")).fg(palette.accent)),
                None => spans.push(Span::from("  Enter apply · Esc cancel").dim()),
            }
            Line::from(spans)
        }
        _ => match &app.message {
            Some(message) => Line::from(format!(" {message}")).fg(palette.accent),
            None => Line::from(cursor_status(app)),
        },
    };
    let mut right = Vec::new();
    if let Some(note) = app.timescale.version_note() {
        right.push(Span::from(format!("Ctrl+G {note} · ")).dim());
    }
    if app.files.len() > 1 {
        right.push(Span::from("Ctrl+P Files · ").dim());
    }
    right.push(Span::from("? Help ").dim());
    frame.render_widget(left, area);
    frame.render_widget(Line::from(right).right_aligned(), area);
}

fn cursor_status(app: &App) -> String {
    if !app.is_selected {
        return String::from(" Click a node or press an arrow key to select");
    }
    let view = &app.view;
    let tree = view.tree();
    let node = app.cursor;
    let mut parts = Vec::new();
    let label = view.label(node).filter(|l| !l.is_empty());
    if tree.is_leaf(node) {
        parts.push(label.unwrap_or("Unnamed tip").to_string());
    } else {
        let kind = if tree.is_root(node) { "Root" } else { "Clade" };
        // Support labels, such as 82.1/99, are listed below as values.
        match label.filter(|l| !is_support_label(l)) {
            Some(name) => parts.push(format!("{kind} {name}")),
            None => parts.push(kind.to_string()),
        }
        let mut tips = format!("{} tips", count(view.tips_below(node)));
        if view.is_folded(node) {
            tips.push_str(" (folded)");
        }
        parts.push(tips);
    }
    if let Some(info) = tree.hybrid_info(node) {
        parts.push(format!("hybrid {}", info.tag));
    }
    parts.extend(app.layers.describe(tree, node, app.label_decimals));
    match app.symbols.class(tree, node) {
        Some(SupportClass::Strong) => parts.push(String::from("strong support")),
        Some(SupportClass::Weak) => parts.push(String::from("weak support")),
        None => (),
    }
    format!(" {}", parts.join(" · "))
}

// Keys for Windows and Linux, keys for macOS, and the action. macOS
// terminals do not pass Command to programs, so the Mac keys use Option and
// fn instead.
const HELP: &[(&str, &str, &str)] = &[
    ("↑ / ↓", "↑ / ↓", "Previous / next row"),
    ("← / →", "← / →", "Parent / first child"),
    (
        "Space or Enter, *",
        "Space or Return, *",
        "Fold clade, unfold all",
    ),
    (
        "PgUp / PgDn, Home / End",
        "Option+↑ / ↓, fn+← / →",
        "Page rows, first / last row",
    ),
    ("Shift+← / →", "Shift+← / →", "Scroll sideways"),
    (
        "+ / - / 0, Ctrl+wheel",
        "+ / - / 0, Option+wheel",
        "Zoom in / out / fit",
    ),
    (
        "r R Ctrl+R, ^K R M O, t",
        "r R Ctrl+R, ^K R M O, t",
        "Root on branch, midpoint, original; rotate",
    ),
    (
        "[ / ], Tab x u w b l k",
        "[ / ], Tab x u w b l k",
        "Next tree; 2 trees: switch, view, untangle, swap, root both, sync, colors",
    ),
    (
        "Ctrl+F, F3",
        "Ctrl+F, fn+F3",
        "Find tip; Enter or F3 next, Shift back",
    ),
    (
        "1 to 9, Ctrl+G",
        "1 to 9, Ctrl+G",
        "Show or hide a value, geologic timescale",
    ),
    ("F2 or Ctrl+K C", "Ctrl+K C", "Color branches by a value"),
    (
        "F4 or Ctrl+K S",
        "Ctrl+K S",
        "Lengths, node heights, or cladogram",
    ),
    (
        "F5 / F6, Ctrl+K B / Y",
        "Ctrl+K B / Y",
        "Node bars; symbols, collapse, value names",
    ),
    (
        "Ctrl+B, Ctrl+K T",
        "Ctrl+B, Ctrl+K T",
        "Toggle sidebar / switch its list",
    ),
    (
        "< / >, Ctrl+C",
        "< / >, Ctrl+C",
        "Narrow / widen names, copy subtree",
    ),
    (
        "Ctrl+K H / W / G / K",
        "Ctrl+K H / W / G / K",
        "Row spacing, heavy lines, grid lines, legend",
    ),
    (
        "Ctrl+K A L E P V J + - 0",
        "Ctrl+K A L E P V J + - 0",
        "Rulers; scale bar menu, ends, label, place, length",
    ),
    (
        "Ctrl+K [ ] / Z / D / . ,",
        "Ctrl+K [ ] / Z / D / . ,",
        "Tree width, ladderize, overview, decimals",
    ),
    (
        "Ctrl+K F U I N X, Q",
        "Ctrl+K F U I N X, Q",
        "Name replace, spaces, italic, bold, align; labels",
    ),
    (
        "Ctrl+PgUp / PgDn, Ctrl+P",
        "Ctrl+fn+↑ / ↓, Ctrl+P",
        "Previous / next / pick file",
    ),
    (
        "Mouse",
        "Mouse",
        "Click branch · click again folds · wheel scrolls",
    ),
    (
        "F1 or ?, Esc, Ctrl+Q",
        "?, Esc, Ctrl+Q",
        "Help; Esc clears selection, then Quit",
    ),
];

fn render_help(frame: &mut Frame, area: Rect) {
    let width = 78.min(area.width);
    let height = (HELP.len() as u16 + 2).min(area.height);
    let popup = centered(area, width, height);
    let lines: Vec<Line> = HELP
        .iter()
        .map(|(keys, mac_keys, action)| {
            let keys = if cfg!(target_os = "macos") {
                mac_keys
            } else {
                keys
            };
            Line::from(vec![
                Span::from(format!(" {:25}", keys)).bold(),
                Span::from(*action),
            ])
        })
        .collect();
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .title(" Keyboard shortcuts ")
        .title_bottom(Line::from(" Esc close ").right_aligned());
    frame.render_widget(Clear, popup);
    frame.render_widget(Paragraph::new(lines).block(block), popup);
}

fn render_files(
    frame: &mut Frame,
    area: Rect,
    app: &App,
    query: &str,
    index: usize,
    palette: &TreePalette,
) {
    let width = 78.min(area.width);
    let height = 16.min(area.height);
    let popup = centered(area, width, height);
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .title(format!(" Open file ({}) ", count(app.files.len())))
        .title_bottom(
            Line::from(" Type to filter · ↑↓ choose · Enter open · Esc close ").right_aligned(),
        );
    let inner = block.inner(popup);
    frame.render_widget(Clear, popup);
    frame.render_widget(block, popup);
    let [input, list] = Layout::vertical([Constraint::Length(1), Constraint::Min(1)]).areas(inner);
    frame.render_widget(
        Line::from(vec![
            Span::from("> ").fg(palette.accent),
            Span::from(format!("{query}▏")),
        ]),
        input,
    );
    let matches = app.matching_files(query);
    let shown = list.height as usize;
    let at = matches.iter().position(|&i| i == index).unwrap_or(0);
    let first = at.saturating_sub(shown.saturating_sub(1));
    let lines: Vec<Line> = matches
        .iter()
        .skip(first)
        .take(shown)
        .map(|&i| {
            let path = app.files[i].display().to_string();
            let line = Line::from(format!(" {}", truncate(&path, list.width as usize - 1)));
            if i == index {
                line.fg(palette.accent).bold().reversed()
            } else if i == app.file_index {
                line.bold()
            } else {
                line
            }
        })
        .collect();
    frame.render_widget(Paragraph::new(lines), list);
}

// Timescale settings, then the chart version, license, and citation.
fn render_timescale_menu(
    frame: &mut Frame,
    area: Rect,
    app: &App,
    index: usize,
    palette: &TreePalette,
) {
    let Some(loaded) = &app.timescale.chart else {
        return;
    };
    let timescale = &app.timescale;
    let chart = &loaded.chart;
    let check = |on: bool| if on { "[x]" } else { "[ ]" };
    let entry = |item: &MenuItem| -> String {
        match item {
            MenuItem::Show => format!("{} Show bands", check(timescale.show)),
            MenuItem::Shading => format!("{} Shade behind the tree", check(timescale.shading)),
            MenuItem::Theme => format!("    Colors: {}", timescale.theme.label()),
            MenuItem::Unit => format!("    Node ages in: {}", timescale.age.unit.label()),
            MenuItem::TipAge => format!(
                "    Youngest tip age: {} Ma…",
                LayerValue::Number(timescale.age.tip_age_ma).format(None)
            ),
            MenuItem::Auto => format!(
                "{} Divisions: auto",
                check(timescale.ranks == RankSelection::Auto)
            ),
            MenuItem::Rank(rank) => format!(
                "  {} {}",
                check(timescale.ranks.contains(*rank)),
                rank.label()
            ),
        }
    };
    let width = 78.min(area.width);
    let inner_width = width.saturating_sub(2) as usize;
    let mut lines: Vec<Line> = MENU
        .iter()
        .enumerate()
        .map(|(i, item)| {
            let line = Line::from(format!(" {}", entry(item)));
            if i == index {
                line.fg(palette.accent).bold().reversed()
            } else {
                line
            }
        })
        .collect();
    lines.push(Line::from(""));
    let source = &chart.source;
    lines.push(Line::from(vec![
        Span::from(format!(" {} v{}", source.name, source.chart_version)).bold(),
        Span::from(format!(" ({}, {})", source.release, loaded.origin)).dim(),
    ]));
    lines.push(Line::from(format!(
        " {} · {} · retrieved {}",
        source.publisher, source.license, source.retrieved
    )));
    let citation_text = format!(" Cite: {}", chart.cite());
    let citation_height = wrapped_line_count(&citation_text, inner_width) as u16;
    let citation = Paragraph::new(citation_text).wrap(Wrap { trim: true });
    let height = (lines.len() as u16 + citation_height + 2).min(area.height);
    let popup = centered(area, width, height);
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .title(" Geologic timescale ")
        .title_bottom(
            Line::from(" ↑↓ choose · Space change · Y copy citation · Esc close ").right_aligned(),
        );
    let inner = block.inner(popup);
    frame.render_widget(Clear, popup);
    frame.render_widget(block, popup);
    let [menu, cite] =
        Layout::vertical([Constraint::Length(lines.len() as u16), Constraint::Min(1)]).areas(inner);
    frame.render_widget(Paragraph::new(lines), menu);
    frame.render_widget(citation, cite);
}

// Scale bar and axis settings, each with its current value.
fn render_scale_bar_menu(
    frame: &mut Frame,
    area: Rect,
    app: &App,
    index: usize,
    palette: &TreePalette,
) {
    let check = |on: bool| if on { "[x]" } else { "[ ]" };
    let length = match (app.scale_bar_length, app.scale_bar_length()) {
        (_, None) => String::from("none for cladograms"),
        (Some(length), _) => format!("{length:.*}", length_decimals(length)),
        (None, Some(length)) => format!("auto ({length:.*})", length_decimals(length)),
    };
    let values = match app.scale_bar_values_in_use() {
        BarValues::MatchTree => format!(
            "match tree ({})",
            BarValues::drawn(app.scale, &app.view).label()
        ),
        values => values.label().to_string(),
    };
    let entry = |item: &ScaleMenuItem| -> String {
        match item {
            ScaleMenuItem::Show => format!("{} Show scale bar", check(app.show_scale_bar)),
            ScaleMenuItem::Values => format!("    Measures: {values}"),
            ScaleMenuItem::Unit => format!(
                "    Unit: {}",
                app.scale_bar_unit.label(app.scale_bar_auto_unit())
            ),
            ScaleMenuItem::CustomUnit => String::from("    Custom unit…"),
            ScaleMenuItem::AxisUnit => format!(
                "    Axis unit: {}",
                app.axis_unit.label(app.axis_auto_unit())
            ),
            ScaleMenuItem::CustomAxisUnit => String::from("    Custom axis unit…"),
            ScaleMenuItem::Length => format!("    Length: {length}"),
            ScaleMenuItem::Decimals => format!(
                "    Decimals: {}",
                app.scale_bar_decimals
                    .map_or(String::from("auto"), |d| d.to_string())
            ),
            ScaleMenuItem::Label => format!(
                "    Label: {}",
                match app.scale_bar_label {
                    ScaleBarLabel::Right => "right",
                    ScaleBarLabel::Above => "above",
                    ScaleBarLabel::Below => "below",
                }
            ),
            ScaleMenuItem::Place => format!(
                "    Place: {}",
                if app.scale_bar_top {
                    "above the tree"
                } else {
                    "below the tree"
                }
            ),
            ScaleMenuItem::Align => format!(
                "    Align: {}",
                match app.scale_bar_align {
                    ScaleBarAlign::Left => "left",
                    ScaleBarAlign::Center => "center",
                    ScaleBarAlign::Right => "right",
                }
            ),
            ScaleMenuItem::Ends => format!("{} End marks", check(app.scale_bar_ends)),
        }
    };
    let mut lines: Vec<Line> = SCALE_MENU
        .iter()
        .enumerate()
        .map(|(i, item)| {
            let line = Line::from(format!(" {}", entry(item)));
            if i == index {
                line.fg(palette.accent).bold().reversed()
            } else {
                line
            }
        })
        .collect();
    if app.is_scale_bar_approximate() {
        lines.push(Line::from(""));
        lines.push(Line::from(" ≈ Scaled by tree depth; differs from the axis").dim());
    }
    let width = 56.min(area.width);
    let height = (lines.len() as u16 + 2).min(area.height);
    let popup = centered(area, width, height);
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .title(" Scale bar ")
        .title_bottom(
            Line::from(" ↑↓ choose · ←→ change · 0 auto length · Esc close ").right_aligned(),
        );
    let inner = block.inner(popup);
    frame.render_widget(Clear, popup);
    frame.render_widget(block, popup);
    frame.render_widget(Paragraph::new(lines), inner);
}

// Key to the node symbols, branch colors, and node bars in use, boxed in a
// corner of the canvas. Skipped when nothing is in use or it does not fit.
fn render_legend(frame: &mut Frame, canvas: Rect, app: &App, palette: &TreePalette) {
    let mut lines: Vec<Line> = Vec::new();
    if app.symbols.is_active() {
        let scheme = app.symbols.scheme();
        let mut spans = Vec::new();
        for (class, text) in scheme.cutoff_text() {
            spans.push(Span::from(app.symbols.shape.glyph(class).to_string()));
            spans.push(Span::from(format!(" {text}  ")));
        }
        // Labels with several values name the one used, such as UFboot.
        let used = if app.symbols.part_names().len() > 1 {
            app.symbols.part_name()
        } else {
            scheme.label().to_string()
        };
        spans.push(Span::from(used).dim());
        lines.push(Line::from(spans));
    }
    if let Some((name, lo, hi)) = app.layers.color_range() {
        let mut spans = vec![
            Span::from(format!("{name} ")).dim(),
            Span::from(format!(
                "{} ",
                LayerValue::Number(lo).format(app.label_decimals)
            )),
        ];
        for i in 0..SWATCH {
            let color = palette.colormap_at(i as f64 / (SWATCH - 1) as f64);
            spans.push(Span::from("█").fg(color));
        }
        spans.push(Span::from(format!(
            " {}",
            LayerValue::Number(hi).format(app.label_decimals)
        )));
        lines.push(Line::from(spans));
    }
    if let Some(name) = app.layers.bar_name()
        && app.scale != TreeScale::Cladogram
    {
        lines.push(Line::from(vec![
            Span::from("  ").bg(palette.bar),
            Span::from(format!(" {name}")),
        ]));
    }
    if app.view.is_collapsed() {
        lines.push(Line::from(vec![
            Span::from("Collapsed < ").dim(),
            Span::from(app.symbols.collapse_label()),
        ]));
    }
    if lines.is_empty() {
        return;
    }
    let width = lines.iter().map(Line::width).max().unwrap_or(0) as u16 + 4;
    let height = lines.len() as u16 + 2;
    if width > canvas.width || height > canvas.height {
        return;
    }
    let corner = app.symbols.legend_corner;
    let x = if corner.is_left() {
        canvas.x
    } else {
        canvas.x + canvas.width - width
    };
    let y = if corner.is_top() {
        canvas.y
    } else {
        canvas.y + canvas.height - height
    };
    let popup = Rect::new(x, y, width, height);
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::new().dim())
        .padding(ratatui::widgets::Padding::horizontal(1));
    frame.render_widget(Clear, popup);
    frame.render_widget(Paragraph::new(lines).block(block), popup);
}

fn render_symbols_menu(
    frame: &mut Frame,
    area: Rect,
    app: &App,
    index: usize,
    palette: &TreePalette,
) {
    let symbols = &app.symbols;
    let check = |on: bool| if on { "[x]" } else { "[ ]" };
    let (weak, strong) = symbols.cutoffs();
    let number = |v: f64| LayerValue::Number(v).format(None);
    let entry = |item: &SymbolMenuItem| -> String {
        match item {
            SymbolMenuItem::Show => format!("{} Show symbols", check(symbols.show)),
            SymbolMenuItem::Source => {
                format!(
                    "    Support from: {}",
                    support_source_label(&app.support_source)
                )
            }
            SymbolMenuItem::Scheme => format!("    Scheme: {}", symbols.scheme().label()),
            SymbolMenuItem::Value => format!("    Value: {}", symbols.part_name()),
            SymbolMenuItem::ValueNames => {
                format!("    Value names: {}…", symbols.part_names().join("/"))
            }
            SymbolMenuItem::Weak => format!("    Weak from: {}", number(weak)),
            SymbolMenuItem::Strong => format!("    Strong from: {}", number(strong)),
            SymbolMenuItem::Custom => String::from("    Custom cutoffs…"),
            SymbolMenuItem::Shape => {
                let filled = symbols.shape.glyph(SupportClass::Strong);
                let open = symbols.shape.glyph(SupportClass::Weak);
                format!("    Shape: {} {filled} {open}", symbols.shape.label())
            }
            SymbolMenuItem::Legend => format!("{} Show legend", check(symbols.show_legend)),
            SymbolMenuItem::Corner => {
                format!("    Legend place: {}", symbols.legend_corner.label())
            }
            SymbolMenuItem::Collapse => {
                format!("{} Collapse weak branches", check(symbols.collapse))
            }
            SymbolMenuItem::CollapseBelow => {
                format!("    Collapse below: {}", symbols.collapse_label())
            }
        }
    };
    let mut lines: Vec<Line> = SYMBOL_MENU
        .iter()
        .enumerate()
        .map(|(i, item)| {
            let line = Line::from(format!(" {}", entry(item)));
            if i == index {
                line.fg(palette.accent).bold().reversed()
            } else {
                line
            }
        })
        .collect();
    lines.push(Line::from(""));
    let note = if symbols.has_support() {
        " Filled: strong · open: weak · none below weak"
    } else {
        " No support values in this tree"
    };
    lines.push(Line::from(note).dim());
    if symbols.part_names().len() > 1 {
        let values = symbols.part_names().join("/");
        lines.push(Line::from(format!(" Values: {values}")).dim());
    }
    let width = 56.min(area.width);
    let height = (lines.len() as u16 + 2).min(area.height);
    let popup = centered(area, width, height);
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .title(" Node support ")
        .title_bottom(Line::from(" ↑↓ choose · ←→ change · Esc close ").right_aligned());
    let inner = block.inner(popup);
    frame.render_widget(Clear, popup);
    frame.render_widget(block, popup);
    frame.render_widget(Paragraph::new(lines), inner);
}

// Lines `text` takes when wrapped at word boundaries to `width` columns.
fn wrapped_line_count(text: &str, width: usize) -> usize {
    let width = width.max(1);
    let mut lines = 1;
    let mut used = 0;
    for word in text.split_whitespace() {
        let len = word.chars().count();
        if used > 0 && used + 1 + len > width {
            lines += 1 + len.saturating_sub(1) / width;
            used = len % width;
        } else {
            used += len + usize::from(used > 0);
        }
    }
    lines
}

#[cfg(test)]
mod test {
    use super::*;

    use std::path::PathBuf;

    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use segul_core::core::tree::tip_label::{ItalicRule, TipFormat, TipRename};
    use segul_core::core::tree::view::{TreeView, read_tree_at};
    use segul_core::parser::tree::TreeFmt;

    use segul_core::core::tree::support::SupportScheme;

    use crate::cli::view::tree::units::UnitChoice;

    fn app(files: &[PathBuf]) -> App<'_> {
        let tree = read_tree_at(&files[0], TreeFmt::Auto, 0).expect("Failed reading fixture");
        App::new(files, TreeFmt::Auto, TreeView::new(tree))
    }

    fn palette() -> TreePalette {
        TreePalette::new(Theme::Dark, Colormap::Viridis)
    }

    fn screen(app: &mut App, palette: &TreePalette) -> String {
        let mut terminal =
            Terminal::new(TestBackend::new(80, 24)).expect("Failed creating terminal");
        terminal
            .draw(|frame| render(frame, app, palette))
            .expect("Failed drawing");
        let buffer = terminal.backend().buffer();
        (0..buffer.area.height)
            .map(|y| {
                (0..buffer.area.width)
                    .map(|x| buffer[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn test_render() {
        let files = [PathBuf::from("tests/files/trees/simple.nwk")];
        let mut app = app(&files);
        let palette = palette();
        let text = screen(&mut app, &palette);
        assert!(text.contains("simple.nwk"));
        assert!(text.contains("5 tips"));
        assert!(text.contains("Values  1■Support  2□Lengths"));
        assert!(text.contains(" Taxon_A"));
        assert!(text.contains(" Taxon_E"));
        // Support values sit on their branches, and every clade joins its
        // children midway along the line linking them, even with two tips.
        let lines: Vec<&str> = text.lines().collect();
        let joint = lines.iter().position(|l| l.contains("98┤")).unwrap();
        assert!(lines[joint - 1].contains("┌─") && lines[joint - 1].contains("Taxon_A"));
        assert!(lines[joint + 1].contains("└─") && lines[joint + 1].contains("Taxon_B"));
        let root = lines.iter().position(|l| l.contains("─┤")).unwrap();
        assert_eq!(root, joint + 2, "{text}");
        assert!(text.contains("85┼"));
        assert!(!text.contains('┴') && !text.contains('┬'), "{text}");
        // A ruler above the tree and a scale bar below, not a second ruler.
        assert!(text.contains("╵0.0"));
        assert!(!text.contains("╷0.0"));
        assert!(text.contains("Taxon_A · Lengths 0.12"));
        assert!(text.contains("? Help"));

        app.view.root_on(app.cursor).expect("Failed rerooting");
        let text = screen(&mut app, &palette);
        assert!(text.contains("rerooted"));

        app.show_sidebar = true;
        let text = screen(&mut app, &palette);
        assert!(text.contains("Trees · Clades"));
        assert!(text.contains("▌Tree 1"));

        // The whole help fits a standard 80x24 terminal.
        app.overlay = Overlay::Help;
        let text = screen(&mut app, &palette);
        assert!(text.contains("Keyboard shortcuts"));
        assert!(text.contains("Quit"));
    }

    #[test]
    fn test_render_two_trees() {
        use super::super::compare::{CompareState, CompareView, TreeSlot};

        let files = [PathBuf::from("tests/files/trees/compare_left.nwk")];
        let other = [PathBuf::from("tests/files/trees/compare_right.nwk")];
        let mut app = app(&files);
        let tree = read_tree_at(&other[0], TreeFmt::Auto, 0).expect("Failed reading fixture");
        let slot = TreeSlot::new(
            &other,
            TreeFmt::Auto,
            TreeView::new(tree),
            &app.tip_format,
            app.row_lines,
        );
        app.set_compare(CompareState::new(slot, None, CompareView::Tangle, true));
        let palette = palette();
        let text = screen(&mut app, &palette);
        assert!(text.contains("Side by side"), "{text}");
        assert!(text.contains("RF 4/6"), "{text}");
        // The right tree is mirrored: names come before the tips, and its
        // clades open to the left.
        let half = |needle: &str| {
            let row = text
                .lines()
                .find(|l| l.contains(needle))
                .expect("Failed finding F");
            let at = row.find(needle).expect("Failed finding F");
            row[..at].chars().count() * 2 < row.chars().count()
        };
        assert!(half("─ F"), "{text}");
        assert!(!half("F ─"), "{text}");
        assert!(text.contains('├') && text.contains('┤'), "{text}");

        app.cycle_compare_view();
        let text = screen(&mut app, &palette);
        assert!(text.contains("Conflicts"), "{text}");
        assert!(text.contains('◂'), "{text}");
    }

    #[test]
    fn test_render_tip_names() {
        let files = [PathBuf::from("tests/files/trees/simple.nwk")];
        let mut app = app(&files);
        let palette = palette();
        app.tip_format = TipFormat::new(
            TipRename::Replace(String::from("Taxon"), String::from("Rattus")),
            true,
            ItalicRule::GenusSpecies,
        )
        .expect("Failed making tip format");
        let text = screen(&mut app, &palette);
        assert!(text.contains(" Rattus A"));
        assert!(!text.contains("Taxon_B"));
        // The cursor status keeps the name in the file.
        assert!(text.contains("Taxon_A · Lengths"));

        // Aligned names share a column after leaders.
        app.align_tips = true;
        let text = screen(&mut app, &palette);
        let columns: Vec<usize> = ["Rattus A", "Rattus B", "Rattus E"]
            .iter()
            .map(|name| {
                let line = text.lines().find(|l| l.contains(name)).expect("Name drawn");
                line[..line.find(name).expect("Name drawn")].chars().count()
            })
            .collect();
        assert!(columns.windows(2).all(|w| w[0] == w[1]));
        assert!(text.contains("┄ Rattus"));

        // A folded clade shows its label as written, not renamed.
        app.align_tips = false;
        app.tip_format = TipFormat::new(
            TipRename::Replace(String::from("98"), String::from("zz")),
            false,
            ItalicRule::Off,
        )
        .expect("Failed making tip format");
        let clade = app
            .view
            .tree()
            .parent(app.cursor)
            .expect("Tip has a parent");
        app.view.toggle_fold(clade);
        app.layout_version += 1;
        let text = screen(&mut app, &palette);
        assert!(text.contains("▸ [+2 tips] 98"), "{text}");
        assert!(!text.contains("zz"));

        // Hidden names leave the tips unlabeled.
        app.show_tip_names = false;
        let text = screen(&mut app, &palette);
        assert!(!text.contains("Taxon_C"), "{text}");
    }

    #[test]
    fn test_render_fold_and_layers() {
        let files = [PathBuf::from("tests/files/trees/simple.nwk")];
        let mut app = app(&files);
        let palette = palette();
        app.toggle_fold();
        let text = screen(&mut app, &palette);
        assert!(text.contains("▸ [+2 tips] 98"));
        assert!(text.contains("Clade · 2 tips (folded) · Support 98"));

        app.layers.toggle(0);
        app.layers.toggle(1);
        let text = screen(&mut app, &palette);
        assert!(!text.contains("85┼"));
        assert!(text.contains("Taxon_C  0.1"));
    }

    #[test]
    fn test_render_large_tree() {
        let files = [PathBuf::from("tests/files/trees/caterpillar.nwk")];
        let mut app = app(&files);
        let palette = palette();
        app.move_row(1500);
        let text = screen(&mut app, &palette);
        assert!(text.contains("2,000 tips"));
        assert!(text.contains(" t1501"));
        assert!(text.contains('┤') || text.contains('├'));
    }

    #[test]
    fn test_render_files() {
        let files = [
            PathBuf::from("tests/files/trees/simple.nwk"),
            PathBuf::from("tests/files/trees/multi.nwk"),
        ];
        let mut app = app(&files);
        let palette = palette();
        let text = screen(&mut app, &palette);
        assert!(text.contains("(1/2)"));
        assert!(text.contains("Ctrl+P Files"));
        app.overlay = Overlay::Files {
            query: String::new(),
            index: 0,
        };
        let text = screen(&mut app, &palette);
        assert!(text.contains("Open file (2)"));
    }

    fn with_timescale(app: &mut App, ranks: &str) {
        let chart =
            segul_core::timescale::resolve_chart(&segul_core::timescale::ChartMode::Bundled, None)
                .unwrap();
        app.timescale = super::super::timescale::TimescaleState::new(
            chart,
            Default::default(),
            ranks.parse().unwrap(),
            Default::default(),
            None,
        );
    }

    #[test]
    fn test_render_timescale_bands() {
        let files = [PathBuf::from("tests/files/trees/time_tree.nwk")];
        let mut app = app(&files);
        with_timescale(&mut app, "epoch");
        let palette = palette();
        let text = screen(&mut app, &palette);
        assert!(text.contains("Pleistocene"), "{text}");
        assert!(text.contains("Ctrl+G ICS v"), "{text}");

        app.timescale.show = false;
        assert!(!screen(&mut app, &palette).contains("Pleistocene"));
    }

    #[test]
    fn test_timescale_menu() {
        let files = [PathBuf::from("tests/files/trees/time_tree.nwk")];
        let mut app = app(&files);
        with_timescale(&mut app, "auto");
        app.overlay = Overlay::Timescale(0);
        let text = screen(&mut app, &palette());
        assert!(text.contains("Geologic timescale"), "{text}");
        assert!(text.contains("Age (stage)"), "{text}");
        assert!(text.contains("Cite:"), "{text}");
    }

    #[test]
    fn test_scale_bar_matches_axis() {
        let files = [PathBuf::from("tests/files/trees/time_tree.nwk")];
        let mut app = app(&files);
        let palette = palette();
        app.scale_bar_ends = true;
        app.scale_bar_label = ScaleBarLabel::Right;
        app.scale_bar_length = Some(1.0);
        let text = screen(&mut app, &palette);
        let lines: Vec<Vec<char>> = text.lines().map(|l| l.chars().collect()).collect();
        let ruler = lines.iter().find(|l| l.contains(&'╵')).unwrap();
        let ticks: Vec<usize> = (0..ruler.len()).filter(|&i| ruler[i] == '╵').collect();
        // Ticks every 0.5, so a bar of 1 spans two steps between its ends.
        let step = ticks[1] - ticks[0];
        let bar = lines.iter().find(|l| l.contains(&'├')).unwrap();
        let from = bar.iter().position(|&c| c == '├').unwrap();
        let to = bar.iter().position(|&c| c == '┤').unwrap();
        assert_eq!(to - from, 2 * step, "{text}");
        // Units: ages on the axis, a duration on the bar.
        assert!(text.contains("╵0.0 Ma"), "{text}");
        assert!(text.contains("┤ 1 Myr"), "{text}");

        app.scale_bar_unit = UnitChoice::Custom(String::from("generations"));
        app.axis_unit = UnitChoice::None;
        let text = screen(&mut app, &palette);
        assert!(text.contains("┤ 1 generations"), "{text}");
        assert!(!text.contains(" Ma"), "{text}");

        app.overlay = Overlay::ScaleBar(0);
        let text = screen(&mut app, &palette);
        assert!(
            text.contains("Measures: match tree (node heights)"),
            "{text}"
        );
        assert!(text.contains("Unit: generations (custom)"), "{text}");
    }

    #[test]
    fn test_scale_bar_other_values() {
        // Median heights are 0.9 of the heights, so the bar is drawn 1/0.9
        // as long and marked as approximate.
        let tree = segul_core::parser::tree::parse_tree_str(
            "((A:1,B:1)[&height=1,height_median=0.9]:2,C:3)[&height=3,height_median=2.7];",
        )
        .unwrap();
        let files = [PathBuf::from("tests/files/trees/time_tree.nwk")];
        let mut app = App::new(&files, TreeFmt::Auto, TreeView::new(tree));
        let palette = palette();
        app.scale_bar_label = ScaleBarLabel::Right;
        app.scale_bar_length = Some(1.0);
        app.scale_bar_ends = true;
        app.scale_bar_values = BarValues::HeightMedians;
        let text = screen(&mut app, &palette);
        assert!(text.contains("┤ ≈1 Myr"), "{text}");
        let lines: Vec<Vec<char>> = text.lines().map(|l| l.chars().collect()).collect();
        let ruler = lines.iter().find(|l| l.contains(&'╵')).unwrap();
        let ticks: Vec<usize> = (0..ruler.len()).filter(|&i| ruler[i] == '╵').collect();
        let step = (ticks[1] - ticks[0]) as f64;
        let bar = lines.iter().find(|l| l.contains(&'├')).unwrap();
        let span = (bar.iter().position(|&c| c == '┤').unwrap()
            - bar.iter().position(|&c| c == '├').unwrap()) as f64;
        assert!((span - 2.0 * step / 0.9).abs() <= 1.0, "{text}");
    }

    #[test]
    fn test_overview_lines_up_with_tree() {
        let files = [PathBuf::from("tests/files/trees/time_tree.nwk")];
        let mut app = app(&files);
        app.overview_mode = OverviewKind::Lineages;
        let palette = palette();
        screen(&mut app, &palette);
        let text = screen(&mut app, &palette);
        // Short names leave no room for the title after the tips.
        assert!(text.contains("┤3"), "{text}");
        assert!(text.contains("┤0"), "{text}");
        // The y-axis sits right after the tips: in the column after the
        // youngest tip, which the ruler labels 0.
        let lines: Vec<&str> = text.lines().collect();
        let axis = lines[1].chars().position(|c| c == '┤').unwrap();
        let tip = app.areas.canvas.x as isize + app.column(app.view.x_range(app.scale).1);
        assert_eq!(axis as isize, tip + 1, "{text}");

        app.overview_mode = OverviewKind::NodeAges;
        let text = screen(&mut app, &palette);
        assert!(text.contains("Node age density"), "{text}");
    }

    #[test]
    fn test_render_time_tree() {
        let files = [PathBuf::from("tests/files/trees/time_tree.nwk")];
        let mut app = app(&files);
        let palette = palette();
        // Show heights as labels; every tip is at 0, so tips leave it off.
        let height = app
            .layers
            .slots
            .iter()
            .position(|s| s.layer.name() == "height")
            .unwrap();
        app.layers.toggle(height);
        let text = screen(&mut app, &palette);
        assert!(text.contains("Heights"));
        assert!(text.contains("│ Bars he"));
        // Ages count back from the tips: the root is 3, the tips 0.
        assert!(text.contains("╵3.0"));
        assert!(text.contains("╵0.0"));
        assert!(text.contains(" A\n") || text.contains(" A "));
        assert!(!text.contains("A  0"));

        // Bar cells take the bar background on the clade's row.
        let mut terminal =
            Terminal::new(TestBackend::new(80, 24)).expect("Failed creating terminal");
        terminal
            .draw(|frame| render(frame, &mut app, &palette))
            .expect("Failed drawing");
        let buffer = terminal.backend().buffer();
        let barred = (0..buffer.area.height)
            .flat_map(|y| (0..buffer.area.width).map(move |x| (x, y)))
            .filter(|&pos| buffer[pos].bg == palette.bar)
            .count();
        assert!(barred > 0);
    }

    #[test]
    fn test_render_styles() {
        let files = [PathBuf::from("tests/files/trees/simple.nwk")];
        let mut app = app(&files);
        let palette = palette();

        // Two lines per row put a line between tips, where their clade
        // joins, midway along the line linking them.
        app.row_lines = 2;
        app.is_heavy = true;
        let text = screen(&mut app, &palette);
        let lines: Vec<&str> = text.lines().collect();
        let joint = lines.iter().position(|l| l.contains("98┫")).unwrap();
        assert!(lines[joint - 1].contains("┏━") && lines[joint - 1].contains("Taxon_A"));
        assert!(lines[joint + 1].contains("┗━") && lines[joint + 1].contains("Taxon_B"));
        assert!(!text.contains("98┻"), "{text}");

        app.row_lines = 1;
        app.is_heavy = false;
        app.show_grid = true;
        let text = screen(&mut app, &palette);
        assert!(text.contains('┊'));

        // Rulers and a scale bar together.
        app.show_grid = false;
        (app.top_ruler, app.bottom_ruler) = (true, true);
        app.show_scale_bar = true;
        app.scale_bar_label = ScaleBarLabel::Right;
        app.scale_bar_align = ScaleBarAlign::Left;
        app.scale_bar_ends = true;
        app.axis_decimals = Some(2);
        app.scale_bar_decimals = Some(2);
        let text = screen(&mut app, &palette);
        assert!(text.contains("╵0.00") && text.contains("╷0.00"));
        assert!(text.contains(" ├─"));
        assert!(text.contains("┤ 0.20"));

        // No rulers, no end marks, the length centered above the bar.
        (app.top_ruler, app.bottom_ruler) = (false, false);
        app.scale_bar_ends = false;
        app.scale_bar_label = ScaleBarLabel::Above;
        let text = screen(&mut app, &palette);
        assert!(!text.contains("╵0.00"));
        let lines: Vec<&str> = text.lines().collect();
        let bar = lines
            .iter()
            .position(|l| l.starts_with(" ───"))
            .expect("Failed finding the scale bar");
        let label = lines[bar - 1];
        let bar_cols = lines[bar].trim_end().chars().count() - 1;
        let label_col = label.find("0.20").unwrap();
        // The length sits over the middle of the bar.
        assert!((label_col as isize - (1 + (bar_cols - 4) / 2) as isize).abs() <= 1);
        app.scale_bar_label = ScaleBarLabel::Below;
        let text = screen(&mut app, &palette);
        let lines: Vec<&str> = text.lines().collect();
        let bar = lines.iter().position(|l| l.starts_with(" ───")).unwrap();
        assert!(lines[bar + 1].contains("0.20"));

        (app.top_ruler, app.bottom_ruler) = (true, true);
        app.show_scale_bar = false;
        app.label_decimals = Some(1);
        let text = screen(&mut app, &palette);
        assert!(text.contains("98.0┤"));
        assert!(text.contains("╵0.00"));
    }

    #[test]
    fn test_render_scale_bar_place() {
        let files = [PathBuf::from("tests/files/trees/simple.nwk")];
        let mut app = app(&files);
        let palette = palette();
        app.show_scale_bar = true;
        app.scale_bar_ends = true;
        (app.top_ruler, app.bottom_ruler) = (false, false);
        app.scale_bar_top = true;
        app.scale_bar_align = ScaleBarAlign::Right;
        let text = screen(&mut app, &palette);
        let lines: Vec<&str> = text.lines().collect();
        let bar = lines.iter().position(|l| l.contains("├─")).unwrap();
        let tip = lines.iter().position(|l| l.contains("Taxon_A")).unwrap();
        // Above the tree, ending one column from the right edge.
        assert!(bar < tip);
        let row: Vec<char> = lines[bar].chars().collect();
        assert_eq!(row[row.len() - 1], ' ');
        assert_ne!(row[row.len() - 2], ' ');
    }

    #[test]
    fn test_render_overview_modes() {
        let files = [PathBuf::from("tests/files/trees/simple.nwk")];
        let mut app = app(&files);
        let palette = palette();
        app.overview_mode = OverviewKind::Support;
        let text = screen(&mut app, &palette);
        assert!(text.contains("Support · 0% below 70"));
        assert!(text.contains("85.0") && text.contains("98.0"));
        app.overview_mode = OverviewKind::Lineages;
        let text = screen(&mut app, &palette);
        assert!(text.contains("Lineages through time"));
        // The view marker only shows for the row profile.
        assert!(!text.contains('━'));
    }

    #[test]
    fn test_render_without_selection() {
        let files = [PathBuf::from("tests/files/trees/simple.nwk")];
        let mut app = app(&files);
        let palette = palette();
        app.is_selected = false;
        let mut terminal =
            Terminal::new(TestBackend::new(80, 24)).expect("Failed creating terminal");
        terminal
            .draw(|frame| render(frame, &mut app, &palette))
            .expect("Failed drawing");
        let buffer = terminal.backend().buffer();
        let text = screen(&mut app, &palette);
        assert!(text.contains("Click a node or press an arrow key to select"));
        // No branch or name takes the accent color.
        let accented = (0..buffer.area.height)
            .flat_map(|y| (0..buffer.area.width).map(move |x| (x, y)))
            .filter(|&(x, y)| y > 5 && y < 22 && buffer[(x, y)].fg == palette.accent)
            .count();
        assert_eq!(accented, 0);
    }

    #[test]
    fn test_line_chars() {
        assert_eq!(line_char(UP | DOWN | LEFT), Some('┤'));
        assert_eq!(line_char(DOWN | RIGHT), Some('┌'));
        assert_eq!(line_char(LEFT), Some('─'));
        assert_eq!(line_char(0), None);
        assert_eq!(nice_step(0.07), 0.1);
        assert_eq!(nice_step(0.3), 0.5);
    }

    #[test]
    fn test_render_node_symbols() {
        let files = [PathBuf::from("tests/files/trees/support.nwk")];
        let mut app = app(&files);
        let palette = palette();
        let text = screen(&mut app, &palette);
        assert!(!text.contains('●') && !text.contains('○'));

        app.symbols.show = true;
        app.symbols
            .set_scheme(SupportScheme::AlrtUfBoot, app.view.tree());
        let text = screen(&mut app, &palette);
        // One strong clade, two weak ones, and none for 60/50.
        assert_eq!(text.matches('●').count(), 1, "{text}");
        assert_eq!(text.matches('○').count(), 2, "{text}");
        assert!(text.contains("Symbols SH-aLRT/UFboot"));

        app.symbols.show_legend = true;
        let text = screen(&mut app, &palette);
        assert!(
            text.contains("● ≥80/≥95  ○ one of both  SH-aLRT/UFboot"),
            "{text}"
        );
        let legend = text
            .lines()
            .position(|l| l.contains("one of both"))
            .unwrap();
        // Bottom left of the canvas by default.
        assert!(
            text.lines().nth(legend).unwrap().starts_with("│ ●"),
            "{text}"
        );

        app.layers.cycle_color(app.view.tree());
        let text = screen(&mut app, &palette);
        // Support values are layers now, so color starts with SH-aLRT.
        assert!(text.contains("SH-aLRT 60 █████ 90"), "{text}");
        assert!(text.contains("90/99●"), "{text}");
        assert!(!text.contains("Clade 90/99"), "{text}");

        app.overlay = Overlay::Symbols(0);
        let text = screen(&mut app, &palette);
        assert!(text.contains("Node support"));
        assert!(text.contains("[x] Show symbols"));
        assert!(text.contains("Strong from: 95"));
    }

    #[test]
    fn test_render_iqtree_values() {
        let files = [PathBuf::from("tests/files/trees/iqtree_abayes.nwk")];
        let mut app = app(&files);
        let palette = palette();
        let text = screen(&mut app, &palette);
        assert!(text.contains("1■SH-aLRT  2■aBayes  3■UFboot"), "{text}");
        assert!(text.contains("82.1/0.97/99┤"), "{text}");
        app.symbols.show = true;
        app.symbols.show_legend = true;
        app.symbols
            .set_scheme(SupportScheme::Posterior, app.view.tree());
        let text = screen(&mut app, &palette);
        // Posterior cutoffs read aBayes: 0.97 twice, 0.61, and 0.3.
        assert_eq!(text.matches('●').count(), 3, "{text}");
        assert!(text.contains("● ≥0.95  ○ 0.5–0.95  aBayes"), "{text}");

        let files = [PathBuf::from("tests/files/trees/iqtree_concordance.nwk")];
        let mut concordance = self::app(&files);
        concordance.set_support_names(vec![String::new(), String::from("gene CF")]);
        let text = screen(&mut concordance, &palette);
        assert!(text.contains("1■Support  2■gene CF  3■sCF"), "{text}");
        concordance.overlay = Overlay::Symbols(0);
        let text = screen(&mut concordance, &palette);
        assert!(text.contains("Values: Support/gene CF/sCF"), "{text}");
    }
}
