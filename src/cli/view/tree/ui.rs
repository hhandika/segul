//! Draws the viewer, laid out like the alignment viewer: toolbar, overview,
//! layer bar, sidebar and tree canvas, then the status bar.
//!
//! The canvas is drawn in passes: branches, then layer labels, then tip
//! names. Only the rows in view are drawn.

use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Paragraph, Wrap};
use segul_core::color::residue::{ResiduePalette, ResidueScheme};
use segul_core::color::{Colormap, Rgb, Theme, blend};
use segul_core::core::tree::support::{SupportClass, is_support_label};
use segul_core::core::tree::view::TreeScale;
use segul_core::helper::types::DataType;
use segul_core::parser::tree::{NodeId, Rootedness};

use crate::cli::view::align::palette::{is_truecolor, to_color};
use crate::cli::view::{count, truncate};

use super::app::{App, Overlay, ScaleBarLabel, SidebarTab};

mod canvas;
mod compare;
mod menus;
mod overview;

use canvas::{Edge, render_bands, render_ruler, render_scale_bar};
use compare::{
    render_compare_summary, render_conflict_links, render_side, render_tangle, split_compare,
};
use menus::{
    render_files, render_help, render_legend, render_scale_bar_menu, render_symbols_menu,
    render_timescale_menu,
};
use overview::render_overview;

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

#[cfg(test)]
mod test {
    use super::super::app::{ScaleBarAlign, nice_step};
    use super::super::units::BarValues;
    use super::canvas::line_char;
    use super::*;
    use segul_core::core::tree::overview::OverviewKind;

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
