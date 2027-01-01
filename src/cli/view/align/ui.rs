//! Draws the viewer, laid out like the SEGUI alignment viewer: toolbar,
//! overview, legend, names and residue grid, then the status bar.

use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, Paragraph, Wrap};

use crate::cli::view::{centered, count, truncate};
use crate::core::align::view::{CodonFrame, NO_CODON, WindowStat, is_gap};

use super::app::{App, Mode, Overlay, OverviewMode, Prompt, SIDEBAR_LINES, SidebarTab};
use super::palette::{ColorMode, Palette, Translation};
use super::trim::{TrimPanel, TrimRow};

const MIN_WIDTH: u16 = 40;
const MIN_HEIGHT: u16 = 10;
// Rows of residues sampled by the overview; two per terminal row.
const OVERVIEW_ROWS: usize = 4;
// Terminal rows of the missing-data map, at most; two taxon bins each.
const MISSING_LINES: usize = 6;
// Bar heights in eighths of a cell.
const BARS: [char; 9] = [' ', '▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
const SIDEBAR_WIDTH: u16 = 24;
const TRIM_WIDTH: u16 = 38;
// Columns between ruler labels, at least.
const RULER_GAP: usize = 8;
// Partition suggestions shown above the go-to prompt, at most.
const GOTO_MATCHES: usize = 8;
const RULER_STEPS: [usize; 13] = [1, 2, 5, 10, 20, 50, 100, 200, 500, 1000, 2000, 5000, 10000];

pub(super) fn render(frame: &mut Frame, app: &mut App, palette: &Palette) {
    let area = frame.area();
    if area.width < MIN_WIDTH || area.height < MIN_HEIGHT {
        let note = format!("Enlarge the terminal to at least {MIN_WIDTH}x{MIN_HEIGHT}");
        frame.render_widget(Paragraph::new(note).wrap(Wrap { trim: true }), area);
        return;
    }
    let show_overview = area.height >= 16;
    let show_totals = area.height >= 20 && app.overview.is_site_graph();
    let [toolbar, overview, legend, totals, main, status] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(if show_overview {
            overview_height(app, area.height)
        } else {
            0
        }),
        Constraint::Length(1),
        Constraint::Length(if show_totals { 1 } else { 0 }),
        Constraint::Min(3),
        Constraint::Length(1),
    ])
    .areas(area);

    // The trim panel takes the place of the sidebar.
    let is_trimming = app.trim_panel().is_some();
    let [sidebar, names, divider, grid] = Layout::horizontal([
        Constraint::Length(match app.show_sidebar {
            _ if is_trimming => TRIM_WIDTH.min(main.width / 2),
            true => SIDEBAR_WIDTH,
            false => 0,
        }),
        Constraint::Length(app.name_width.min(main.width / 3)),
        Constraint::Length(1),
        Constraint::Min(1),
    ])
    .areas(main);
    // The grid column starts with the partition track, when there is one,
    // and the ruler.
    let track_height = if app.partitions.is_some() { 1 } else { 0 };
    let [track, ruler, cells] = Layout::vertical([
        Constraint::Length(track_height),
        Constraint::Length(1),
        Constraint::Min(1),
    ])
    .areas(grid);
    let [track_header, names_header, name_rows] = Layout::vertical([
        Constraint::Length(track_height),
        Constraint::Length(1),
        Constraint::Min(1),
    ])
    .areas(names);

    app.grid_rows = cells.height as usize;
    app.grid_cols = cells.width as usize;
    app.clamp_scroll();
    app.areas.grid = cells;
    app.areas.names = name_rows;
    app.areas.divider = divider;
    app.areas.overview = overview;
    app.areas.track = track;
    app.areas.sidebar = if app.show_sidebar && !is_trimming {
        sidebar_block().inner(sidebar)
    } else {
        Rect::default()
    };

    render_toolbar(frame, toolbar, app);
    let key = if show_overview {
        render_overview(frame.buffer_mut(), overview, app, palette)
    } else {
        None
    };
    render_legend(frame, legend, palette, app.translation.is_on(), key);
    if show_totals {
        frame.render_widget(totals_line(app), totals);
    }
    if let Some(panel) = app.trim_panel() {
        render_trim_panel(frame, sidebar, panel, palette);
    } else if app.show_sidebar {
        render_sidebar(frame, sidebar, app, palette);
    }
    let header = format!("Taxa ({})", count(app.view.rows()));
    frame.render_widget(Span::from(header).dim(), names_header);
    render_names(frame.buffer_mut(), name_rows, app, palette);
    render_divider(frame.buffer_mut(), divider);
    if let Some(partitions) = &app.partitions {
        let header = format!("Partitions ({})", count(partitions.len()));
        frame.render_widget(Span::from(header).dim(), track_header);
        render_track(frame.buffer_mut(), track, app, palette);
    }
    render_ruler(frame.buffer_mut(), ruler, app, palette);
    render_grid(frame.buffer_mut(), cells, app, palette);
    render_status(frame, status, app, palette);

    match &app.overlay {
        Overlay::Help => render_help(frame, area, app.mode),
        Overlay::Files { query, index } => render_files(frame, area, app, query, *index, palette),
        Overlay::GoTo { input, index } => {
            render_goto_matches(frame, status, app, input, *index, palette)
        }
        _ => (),
    }
}

fn render_toolbar(frame: &mut Frame, area: Rect, app: &App) {
    let view = &app.view;
    let name = app
        .path()
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut summary = format!(
        "{} taxa · {} sites · {}",
        count(view.rows()),
        count(view.length()),
        if view.is_dna() { "DNA" } else { "Amino acid" }
    );
    if !view.is_aligned() {
        summary.push_str(" · unaligned");
    }
    let start = app.window() * app.window_size;
    let window_end = (start + app.window_size).min(view.length());
    let mut spans = vec![Span::from(name).bold()];
    if app.view.is_edited() {
        spans.push(Span::from(" •").bold());
    }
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
    if app.mode == Mode::Edit {
        spans.push(Span::from("  Edit ").reversed().bold());
    }
    spans.extend([
        Span::from("  "),
        Span::from(summary),
        Span::from("  │ ").dim(),
        Span::from(app.color.label()),
        Span::from(if app.letters { " · Letters" } else { "" }),
        Span::from(if app.translation.is_on() {
            let table = if app.table == "1" {
                String::new()
            } else {
                format!(" · table {}", app.table)
            };
            format!(
                " · {} · F{}{}",
                app.translation.label(),
                app.frame + 1,
                table
            )
        } else {
            String::new()
        }),
        Span::from(format!(" · Zoom {}", app.zoom)),
        Span::from("  │ ").dim(),
        Span::from(format!(
            "Window {}–{} ({} of {})",
            count(start + 1),
            count(window_end),
            count(app.window() + 1),
            count(app.window_count()),
        )),
    ]);
    frame.render_widget(Line::from(spans), area);
}

// Terminal rows of the overview, including the line marking the sites in
// view. The missing-data map grows with the taxa, up to MISSING_LINES.
fn overview_height(app: &App, height: u16) -> u16 {
    match app.overview {
        OverviewMode::Missing => {
            let lines = app.view.rows().div_ceil(2).min(MISSING_LINES);
            lines.min(height as usize / 4).max(1) as u16 + 1
        }
        _ => 3,
    }
}

// The overview graph for the mode, then a line marking the sites in view.
// Returns the key to the graph for the legend line, if it needs one.
fn render_overview(
    buf: &mut Buffer,
    area: Rect,
    app: &mut App,
    palette: &Palette,
) -> Option<Line<'static>> {
    let graph = Rect {
        height: area.height.saturating_sub(1),
        ..area
    };
    let key = match app.overview {
        OverviewMode::Residues => {
            render_residue_overview(buf, graph, app, palette);
            None
        }
        OverviewMode::Occupancy => Some(render_occupancy(buf, graph, app, palette)),
        OverviewMode::Variable => Some(render_variable(buf, graph, app, palette)),
        OverviewMode::Entropy => Some(render_entropy(buf, graph, app, palette)),
        OverviewMode::Gc => Some(render_gc(buf, graph, app, palette)),
        OverviewMode::Ambiguous => Some(render_ambiguous(buf, graph, app, palette)),
        OverviewMode::Missing => Some(render_missing(buf, graph, app, palette)),
        OverviewMode::Stops => Some(render_stops(buf, graph, app, palette)),
    };
    render_view_marker(buf, area, app, palette);
    key
}

// Two terminal rows of half-block cells, each showing two sampled rows.
fn render_residue_overview(buf: &mut Buffer, area: Rect, app: &App, palette: &Palette) {
    let view = &app.view;
    let width = area.width as usize;
    let rows = view.rows();
    let picked: Vec<usize> = (0..OVERVIEW_ROWS.min(rows))
        .map(|i| i * rows / OVERVIEW_ROWS.min(rows))
        .collect();
    let sample = view.sample(&picked, width);
    let color_at = |row: usize, x: usize| -> Color {
        match sample.get(row * width + x) {
            Some(&code) if code != 0 => palette.residue(code),
            _ => Color::Reset,
        }
    };
    for line in 0..area.height.min(2) as usize {
        for x in 0..width {
            let top = color_at(line * 2, x);
            let bottom = if line * 2 + 1 < picked.len() {
                color_at(line * 2 + 1, x)
            } else {
                Color::Reset
            };
            buf[(area.x + x as u16, area.y + line as u16)]
                .set_char('▀')
                .set_fg(top)
                .set_bg(bottom);
        }
    }
}

// Share of taxa with data at each column, as bars two rows tall.
fn render_occupancy(
    buf: &mut Buffer,
    area: Rect,
    app: &mut App,
    palette: &Palette,
) -> Line<'static> {
    let width = area.width as usize;
    let occupancy: Vec<f64> = app
        .site_profile(width)
        .iter()
        .map(|s| 1.0 - s.gap_fraction)
        .collect();
    let at = |x: usize| occupancy.get(x * occupancy.len() / width.max(1)).copied();
    for x in 0..width {
        let value = at(x).unwrap_or(0.0);
        draw_bar(buf, area, x, area.height, value, palette.accent);
    }
    let (min, max) = occupancy
        .iter()
        .fold((f64::MAX, 0.0f64), |(lo, hi), &v| (lo.min(v), hi.max(v)));
    let mean = occupancy.iter().sum::<f64>() / occupancy.len().max(1) as f64;
    let summary = if occupancy.is_empty() {
        String::from(" none")
    } else {
        format!(
            " {:.0}–{:.0}%, mean {:.0}%",
            min * 100.0,
            max * 100.0,
            mean * 100.0
        )
    };
    Line::from(vec![
        Span::from("  ").bg(palette.accent),
        Span::from(" Taxa with data"),
        Span::from(summary).dim(),
    ])
}

// Variable sites in the top row and informative sites in the bottom row,
// both scaled to the most variable column.
fn render_variable(
    buf: &mut Buffer,
    area: Rect,
    app: &mut App,
    palette: &Palette,
) -> Line<'static> {
    let width = area.width as usize;
    let profile = app.site_profile(width);
    let bins = profile.len();
    let scale = profile
        .iter()
        .map(|s| s.variable_fraction)
        .fold(0.0f64, f64::max);
    let values: Vec<(f64, f64)> = profile
        .iter()
        .map(|s| (s.variable_fraction, s.informative_fraction))
        .collect();
    let half = area.height / 2;
    let top = Rect {
        height: half,
        ..area
    };
    let bottom = Rect {
        y: area.y + half,
        height: area.height - half,
        ..area
    };
    for x in 0..width {
        let Some(&(variable, informative)) = values.get(x * bins / width.max(1)) else {
            continue;
        };
        let share = |v: f64| if scale > 0.0 { v / scale } else { 0.0 };
        draw_bar(buf, top, x, top.height, share(variable), palette.accent);
        draw_bar(
            buf,
            bottom,
            x,
            bottom.height,
            share(informative),
            palette.tertiary,
        );
    }
    Line::from(vec![
        Span::from("  ").bg(palette.accent),
        Span::from(" Variable  "),
        Span::from("  ").bg(palette.tertiary),
        Span::from(" Informative"),
        Span::from(format!(" ≤{:.0}%", scale * 100.0)).dim(),
    ])
}

// Mean entropy at each column, scaled to the highest.
fn render_entropy(buf: &mut Buffer, area: Rect, app: &mut App, palette: &Palette) -> Line<'static> {
    let profile = app.site_profile(area.width as usize);
    let values: Vec<Option<f64>> = profile.iter().map(|s| Some(s.mean_entropy)).collect();
    let (min, max) = value_range(&values);
    render_values(buf, area, &values, max, palette.accent);
    let mean = app.totals().mean_entropy;
    value_key(
        palette.accent,
        " Entropy",
        format!(" {min:.2}–{max:.2}, mean {mean:.2} bits"),
    )
}

// Share of G and C at each column. Columns without bases stay empty.
fn render_gc(buf: &mut Buffer, area: Rect, app: &mut App, palette: &Palette) -> Line<'static> {
    let profile = app.site_profile(area.width as usize);
    let values: Vec<Option<f64>> = profile.iter().map(|s| s.gc_fraction).collect();
    let (min, max) = value_range(&values);
    render_values(buf, area, &values, 1.0, palette.accent);
    let summary = match app.totals().gc_fraction {
        Some(mean) => format!(
            " {:.0}–{:.0}%, mean {:.0}%",
            min * 100.0,
            max * 100.0,
            mean * 100.0
        ),
        None => String::from(" none"),
    };
    value_key(palette.accent, " GC content", summary)
}

// Share of ambiguity codes at each column, scaled to the highest.
fn render_ambiguous(
    buf: &mut Buffer,
    area: Rect,
    app: &mut App,
    palette: &Palette,
) -> Line<'static> {
    let profile = app.site_profile(area.width as usize);
    let values: Vec<Option<f64>> = profile.iter().map(|s| Some(s.ambiguous_fraction)).collect();
    let (min, max) = value_range(&values);
    render_values(buf, area, &values, max, palette.accent);
    let mean = app.totals().ambiguous_fraction;
    value_key(
        palette.accent,
        " Ambiguous",
        format!(
            " {:.1}–{:.1}%, mean {:.1}%",
            min * 100.0,
            max * 100.0,
            mean * 100.0
        ),
    )
}

// Bars as tall as `area`, full at `scale`.
fn render_values(buf: &mut Buffer, area: Rect, values: &[Option<f64>], scale: f64, color: Color) {
    let width = area.width as usize;
    for x in 0..width {
        if let Some(&Some(value)) = values.get(x * values.len() / width.max(1)) {
            let share = if scale > 0.0 { value / scale } else { 0.0 };
            draw_bar(buf, area, x, area.height, share, color);
        }
    }
}

// Lowest and highest value, or zeros when there are none.
fn value_range(values: &[Option<f64>]) -> (f64, f64) {
    values
        .iter()
        .flatten()
        .fold(None, |range, &v| match range {
            None => Some((v, v)),
            Some((min, max)) => Some((v.min(min), v.max(max))),
        })
        .unwrap_or_default()
}

fn value_key(color: Color, label: &'static str, summary: String) -> Line<'static> {
    Line::from(vec![
        Span::from("  ").bg(color),
        Span::from(label),
        Span::from(summary).dim(),
    ])
}

// Statistics of the whole alignment, below the site graphs.
fn totals_line(app: &mut App) -> Line<'static> {
    let totals = app.totals();
    let percent = |label: &str, value: f64| format!("{label} {:.1}%", value * 100.0);
    let mut parts = vec![
        percent("Missing", totals.gap_fraction),
        percent("Variable", totals.variable_fraction),
        percent("Informative", totals.informative_fraction),
        percent("Complete", totals.complete_fraction),
    ];
    if let Some(gc) = totals.gc_fraction {
        parts.push(percent("GC", gc));
    }
    parts.push(percent("Ambiguous", totals.ambiguous_fraction));
    parts.push(format!("Entropy {:.2} bits", totals.mean_entropy));
    Line::from(parts.join(" · ")).dim()
}

// Share of cells with data, two taxon bins per terminal row.
fn render_missing(buf: &mut Buffer, area: Rect, app: &App, palette: &Palette) -> Line<'static> {
    let width = area.width as usize;
    let lines = area.height as usize;
    let grid = app.view.occupancy_grid(lines * 2, width);
    let row_bins = app.view.rows().min(lines * 2);
    let site_bins = grid.len().checked_div(row_bins).unwrap_or(0);
    let color_at = |bin: usize, x: usize| -> Color {
        if bin >= row_bins || site_bins == 0 {
            return Color::Reset;
        }
        let share = grid[bin * site_bins + x * site_bins / width.max(1)];
        palette.data_share(share)
    };
    for line in 0..lines {
        for x in 0..width {
            buf[(area.x + x as u16, area.y + line as u16)]
                .set_char('▀')
                .set_fg(color_at(line * 2, x))
                .set_bg(color_at(line * 2 + 1, x));
        }
    }
    let mut spans = vec![Span::from("No data ")];
    spans.extend(
        palette
            .data_steps
            .iter()
            .map(|&color| Span::from(" ").bg(color)),
    );
    spans.push(Span::from(" All data"));
    spans.push(
        Span::from(format!(
            " · {} taxa per row",
            count(app.view.rows().div_ceil(lines * 2).max(1))
        ))
        .dim(),
    );
    Line::from(spans)
}

// Stop codons in the current frame at each column, scaled to the most.
fn render_stops(buf: &mut Buffer, area: Rect, app: &mut App, palette: &Palette) -> Line<'static> {
    if !app.view.is_dna() {
        return Line::from(" Stop codons need DNA").dim();
    }
    let width = area.width as usize;
    let profile = app.stop_profile(width).to_vec();
    let bins = profile.len();
    let most = profile.iter().copied().max().unwrap_or(0);
    for x in 0..width {
        let Some(&stops) = profile.get(x * bins / width.max(1)) else {
            continue;
        };
        let share = if most > 0 {
            stops as f64 / most as f64
        } else {
            0.0
        };
        draw_bar(buf, area, x, area.height, share, palette.stop);
    }
    let total = app.stop_summary().total;
    Line::from(vec![
        Span::from("  ").bg(palette.stop),
        Span::from(" Stop codons"),
        Span::from(format!(" {} in frame {}", count(total), app.frame + 1)).dim(),
    ])
}

// A bar from the bottom of `area` at column `x`, `value` (0 to 1) of
// `rows` rows tall, in eighths. Any data shows at least one eighth.
fn draw_bar(buf: &mut Buffer, area: Rect, x: usize, rows: u16, value: f64, color: Color) {
    let eighths = rows as usize * 8;
    let mut filled = (value.clamp(0.0, 1.0) * eighths as f64).round() as usize;
    if value > 0.0 {
        filled = filled.max(1);
    }
    for row in 0..rows as usize {
        let level = filled.saturating_sub(row * 8).min(8);
        let y = area.y + rows - 1 - row as u16;
        buf[(area.x + x as u16, y)]
            .set_char(BARS[level])
            .set_fg(color);
    }
}

// The bottom line of the overview, marking the sites in view.
fn render_view_marker(buf: &mut Buffer, area: Rect, app: &App, palette: &Palette) {
    let width = area.width as usize;
    let length = app.view.length().max(1);
    let from = app.left_site * width / length;
    let to = ((app.left_site + app.grid_sites()) * width).div_ceil(length);
    let y = area.bottom().saturating_sub(1);
    let plan = app.trim_panel().and_then(|panel| panel.plan.as_ref().ok());
    for x in 0..width {
        let in_view = x >= from && x < to.max(from + 1);
        let cell = &mut buf[(area.x + x as u16, y)];
        // Share of sites here that the open trim panel removes.
        let start = x * length / width;
        let end = ((x + 1) * length / width).clamp(start + 1, length.max(start + 1));
        let removed = plan.map_or(0, |plan| {
            end - start - (plan.kept_before(end) - plan.kept_before(start))
        });
        if removed > 0 {
            let bar = (removed * (BARS.len() - 1)).div_ceil(end - start);
            cell.set_char(BARS[bar]).set_fg(palette.stop);
            if !in_view {
                cell.modifier.insert(Modifier::DIM);
            }
        } else if in_view {
            cell.set_char('━').set_fg(palette.accent);
        } else {
            cell.set_char('─').set_style(Style::new().dim());
        }
    }
}

// Residue colors on the left and the overview key on the right.
fn render_legend(
    frame: &mut Frame,
    area: Rect,
    palette: &Palette,
    is_translated: bool,
    key: Option<Line<'static>>,
) {
    let mut spans = Vec::new();
    let mut push = |label: &'static str, color: Color| {
        spans.push(Span::from("  ").bg(color));
        spans.push(Span::from(format!(" {label}  ")));
    };
    let groups = if is_translated {
        &palette.amino_legend
    } else {
        &palette.legend
    };
    for &(label, color) in groups {
        push(label, color);
    }
    if is_translated {
        push("Stop", palette.stop);
    }
    push("Gap", palette.gap);
    push("Other", palette.fallback);
    let residues = Line::from(spans);
    match key {
        Some(key) if residues.width() + key.width() < area.width as usize => {
            frame.render_widget(key.right_aligned(), area);
            frame.render_widget(residues, area);
        }
        // The overview key wins when both do not fit.
        Some(key) => frame.render_widget(key, area),
        None => frame.render_widget(residues, area),
    }
}

fn sidebar_block() -> Block<'static> {
    Block::bordered().border_type(BorderType::Rounded)
}

// Criteria to trim by, what they remove, and the same options for the command.
fn render_trim_panel(frame: &mut Frame, area: Rect, panel: &TrimPanel, palette: &Palette) {
    let block = sidebar_block()
        .title(" Trim sites ")
        .title_bottom(Line::from(" Space ←→ · Enter trim · Esc ").right_aligned());
    let mut lines: Vec<Line> = TrimRow::ALL
        .into_iter()
        .enumerate()
        .map(|(i, row)| {
            let mark = if panel.settings.is_on(row) { "x" } else { " " };
            let line = Line::from(format!(
                " [{mark}] {:<15}{}",
                row.label(),
                panel.settings.value(row)
            ));
            if i == panel.index {
                line.fg(palette.accent).bold().reversed()
            } else if panel.settings.is_on(row) {
                line
            } else {
                line.dim()
            }
        })
        .collect();
    lines.push(Line::default());
    match &panel.plan {
        Ok(plan) => {
            let change = |label: &str, before: String, after: String| {
                Line::from(vec![
                    Span::from(format!(" {label:<13}")).dim(),
                    Span::from(format!("{before} → {after}")),
                ])
            };
            let (before, after) = (&panel.before, &panel.after);
            let percent = |share: f64| format!("{:.1}%", 100.0 * share);
            lines.push(change(
                "Sites",
                count(plan.length),
                count(plan.kept_sites()),
            ));
            lines.push(change(
                "Informative",
                count(before.informative),
                count(after.informative),
            ));
            if plan.kept_sites() > 0 {
                lines.push(change(
                    "Missing data",
                    percent(before.prop_missing()),
                    percent(after.prop_missing()),
                ));
            } else {
                lines.push(Line::from(" No sites left").fg(palette.stop));
            }
            lines.push(Line::default());
            lines.push(Line::from(format!(" {}", panel.settings.arguments())).dim());
            lines.push(Line::from(" c copies the command").dim());
        }
        Err(message) => lines.push(Line::from(format!(" {message}")).fg(palette.stop)),
    }
    frame.render_widget(
        Paragraph::new(lines)
            .block(block)
            .wrap(Wrap { trim: false }),
        area,
    );
}

fn render_sidebar(frame: &mut Frame, area: Rect, app: &App, palette: &Palette) {
    let is_partitions = app.partitions.is_some() && app.sidebar_tab == SidebarTab::Partitions;
    let title = match &app.partitions {
        Some(_) => {
            let tab = |label: &'static str, active: bool| {
                if active {
                    Span::from(label).fg(palette.accent).bold()
                } else {
                    Span::from(label).dim()
                }
            };
            Line::from(vec![
                Span::from(" "),
                tab("Windows", !is_partitions),
                Span::from(" · ").dim(),
                tab("Partitions", is_partitions),
                Span::from(" "),
            ])
        }
        None => Line::from(" Windows "),
    };
    let block = sidebar_block().title(title);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let shown = (inner.height as usize / SIDEBAR_LINES).max(1);
    let first = app.sidebar_first(shown);
    let entries: Vec<(String, bool, WindowStat)> = match &app.partitions {
        Some(track) if is_partitions => {
            let current = app.block();
            track
                .blocks
                .iter()
                .enumerate()
                .skip(first)
                .take(shown)
                .map(|(i, b)| {
                    let label = format!("{} · {}", b.name, count(b.end - b.start));
                    (
                        label,
                        Some(i) == current,
                        app.view.range_stats(b.start, b.end),
                    )
                })
                .collect()
        }
        _ => app
            .view
            .window_stats(app.window_size, first, shown)
            .into_iter()
            .enumerate()
            .map(|(i, stat)| {
                let label = format!("{}–{}", count(stat.start + 1), count(stat.end));
                (label, first + i == app.window(), stat)
            })
            .collect(),
    };
    let bar_width = inner.width.saturating_sub(1) as usize;
    let mut lines = Vec::with_capacity(entries.len() * SIDEBAR_LINES);
    for (label, is_current, stat) in entries {
        let marker = if is_current { "▌" } else { " " };
        let label = truncate(&format!("{marker}{label}"), inner.width as usize);
        lines.push(if is_current {
            Line::from(label).fg(palette.accent).bold()
        } else {
            Line::from(label)
        });
        lines.push(
            Line::from(truncate(
                &format!(
                    " Gap {:.0}% Var {:.0}% PI {:.0}%",
                    stat.gap_fraction * 100.0,
                    stat.variable_fraction * 100.0,
                    stat.informative_fraction * 100.0
                ),
                inner.width as usize,
            ))
            .dim(),
        );
        let filled = (stat.variable_fraction * bar_width as f64).round() as usize;
        lines.push(Line::from(vec![
            Span::from(" "),
            Span::from("█".repeat(filled)).fg(palette.tertiary),
            Span::from("░".repeat(bar_width - filled)).dim(),
        ]));
    }
    frame.render_widget(Paragraph::new(lines), inner);
}

// Partition bands in alternating colors, each named where it fits.
fn render_track(buf: &mut Buffer, area: Rect, app: &App, palette: &Palette) {
    let Some(track) = &app.partitions else {
        return;
    };
    let zoom = app.zoom;
    let sites = (area.width as usize / zoom).min(app.site_range().1 - app.left_site);
    let (start, end) = (app.left_site, app.left_site + sites);
    let current = app.block();
    let first = track.blocks.partition_point(|b| b.end <= start);
    for (offset, block) in track.blocks_in(start, end).iter().enumerate() {
        let index = first + offset;
        let bg = if index.is_multiple_of(2) {
            palette.mono
        } else {
            palette.gap
        };
        let mut style = Style::new().bg(bg).fg(palette.on_residue);
        if Some(index) == current {
            style = style.bold();
        }
        let from = (block.start.max(start) - start) * zoom;
        let to = (block.end.min(end) - start) * zoom;
        let width = to - from;
        let mut label = String::from(if Some(index) == current { "▸" } else { "" });
        label.push_str(&block.name);
        let text = format!("{:width$}", truncate(&label, width), width = width);
        buf.set_stringn(area.x + from as u16, area.y, text, width, style);
    }
}

fn render_names(buf: &mut Buffer, area: Rect, app: &App, palette: &Palette) {
    let matches = match &app.overlay {
        Overlay::Find(_) => app.find_matches(&app.find_query),
        _ => Vec::new(),
    };
    let width = area.width as usize;
    for y in 0..area.height as usize {
        let row = app.top_row + y;
        if row >= app.view.rows() {
            break;
        }
        let mut style = Style::new();
        if app.selected.contains(&row) {
            style = style.bg(palette.wash(palette.gap, 0.35));
        }
        if row == app.row {
            style = style.bold().fg(palette.accent);
        }
        if matches.binary_search(&row).is_ok() {
            style = style.underlined();
        }
        let name = truncate(app.view.name(row), width);
        let line = format!("{:width$}", name, width = width);
        buf.set_stringn(area.x, area.y + y as u16, line, width, style);
    }
}

fn render_divider(buf: &mut Buffer, area: Rect) {
    for y in area.top()..area.bottom() {
        buf[(area.x, y)].set_char('│').set_style(Style::new().dim());
    }
}

fn render_ruler(buf: &mut Buffer, area: Rect, app: &App, palette: &Palette) {
    // Room for the widest label, its tick, and a space.
    let gap = RULER_GAP.max(count(app.view.length()).chars().count() + 2);
    let step = RULER_STEPS
        .iter()
        .copied()
        .find(|s| s * app.zoom >= gap)
        .unwrap_or(*RULER_STEPS.last().unwrap_or(&1));
    let sites = (area.width as usize / app.zoom).min(app.site_range().1 - app.left_site);
    if let Some((start, end)) = app.marked_sites() {
        let from = start.max(app.left_site) - app.left_site;
        let to = end.min(app.left_site + sites).saturating_sub(app.left_site);
        for x in from * app.zoom..to * app.zoom {
            buf[(area.x + x as u16, area.y)].set_bg(palette.accent);
        }
    }
    let mut free_from = 0usize;
    for i in 0..sites {
        let site = app.left_site + i;
        let x = i * app.zoom;
        // Labels drawn before take precedence over boundary marks. Partition
        // starts replace window marks when the alignment has partitions.
        let is_boundary = match &app.partitions {
            Some(track) => track
                .blocks
                .binary_search_by_key(&site, |b| b.start)
                .is_ok(),
            None => site.is_multiple_of(app.window_size),
        };
        if site > 0 && is_boundary && x >= free_from {
            buf[(area.x + x as u16, area.y)]
                .set_char('┃')
                .set_fg(palette.tertiary);
            free_from = free_from.max(x + 1);
        }
        let position = site + 1;
        if (position.is_multiple_of(step) || site == 0) && x >= free_from {
            let label = format!("╵{}", count(position));
            let room = area.width as usize - x;
            buf.set_stringn(area.x + x as u16, area.y, &label, room, Style::new().dim());
            free_from = x + label.chars().count() + 1;
        }
    }
}

fn render_grid(buf: &mut Buffer, area: Rect, app: &App, palette: &Palette) {
    let view = &app.view;
    let zoom = app.zoom;
    let sites = (area.width as usize / zoom).min(app.site_range().1 - app.left_site);
    let rows = (area.height as usize).min(view.rows().saturating_sub(app.top_row));
    let tile = view.tile(app.top_row, rows, app.left_site, sites);
    let reference = match app.color {
        ColorMode::Reference => view.tile(0, 1, app.left_site, sites),
        _ => vec![0; sites],
    };
    let letter_at = zoom / 2;
    let codons = app.translation.is_on().then(|| {
        let frame = app.codon_frame();
        let tile = view.codon_tile(app.top_row, rows, app.left_site, sites, &frame);
        let reference = match app.color {
            ColorMode::Reference => view.codon_tile(0, 1, app.left_site, sites, &frame).codes,
            _ => vec![0; sites],
        };
        (tile, reference)
    });
    let starts: Vec<usize> = match &app.partitions {
        Some(track) => track
            .blocks_in(app.left_site, app.left_site + sites)
            .iter()
            .map(|b| b.start)
            .filter(|&s| s > 0)
            .collect(),
        None => Vec::new(),
    };
    let marked = app.marked_sites().unwrap_or((0, 0));
    let plan = app.trim_panel().and_then(|panel| panel.plan.as_ref().ok());
    let removed: Vec<bool> = (app.left_site..app.left_site + sites)
        .map(|site| plan.is_some_and(|plan| plan.reason_at(site).is_some()))
        .collect();
    for y in 0..rows {
        let row = app.top_row + y;
        let is_selected = app.selected.contains(&row);
        for i in 0..sites {
            let code = tile[y * sites + i];
            let site = app.left_site + i;
            let (mut bg, mut fg, mut letter) = match &codons {
                Some((tile, codon_reference)) => codon_style(
                    app,
                    palette,
                    CodonCell {
                        base: code,
                        amino: tile.codes[y * sites + i],
                        phase: tile.phases[i],
                        reference: codon_reference[i],
                        row,
                    },
                ),
                None => cell_style(app, palette, code, row, &reference[i..=i]),
            };
            if code == 0 {
                letter = ' ';
            }
            if removed[i] && code != 0 {
                (bg, fg) = (Color::Reset, palette.stop);
            }
            if is_selected || (marked.0..marked.1).contains(&site) {
                bg = palette.wash(bg, 0.25);
            }
            if site == app.site && row != app.row {
                bg = palette.wash(bg, 0.18);
            }
            if !app.letters && letter != '.' {
                letter = ' ';
            }
            let is_cursor = row == app.row && site == app.site;
            if is_cursor {
                (bg, fg) = (fg, bg);
            }
            let is_start = starts.binary_search(&site).is_ok();
            for dx in 0..zoom {
                let x = area.x + (i * zoom + dx) as u16;
                let cell = &mut buf[(x, area.y + y as u16)];
                cell.set_char(if dx == letter_at { letter } else { ' ' })
                    .set_bg(bg)
                    .set_fg(fg);
                // Zoomed cells have room left of the letter for a boundary.
                if is_start && dx == 0 && dx != letter_at {
                    cell.set_char('▏').set_fg(palette.tertiary);
                }
                if is_cursor {
                    cell.modifier.insert(Modifier::BOLD);
                }
                if removed[i] {
                    cell.modifier.insert(Modifier::DIM | Modifier::CROSSED_OUT);
                }
            }
        }
    }
}

// Background, foreground, and letter of one residue.
fn cell_style(
    app: &App,
    palette: &Palette,
    code: u8,
    row: usize,
    reference: &[u8],
) -> (Color, Color, char) {
    if code == 0 {
        return (Color::Reset, Color::Reset, ' ');
    }
    let letter = code as char;
    match app.color {
        ColorMode::Mono if is_gap(code) => (palette.gap, palette.on_residue, letter),
        ColorMode::Mono => (palette.mono, palette.on_residue, letter),
        // The first row itself stays in full color.
        ColorMode::Reference if row > 0 && !is_gap(code) && reference == [code] => {
            (palette.identity, palette.on_identity, '.')
        }
        _ => (palette.residue(code), palette.on_residue, letter),
    }
}

// A site of translated DNA: its base, the amino acid of its codon, its
// position in the codon, and the first row's amino acid there.
struct CodonCell {
    base: u8,
    amino: u8,
    phase: u8,
    reference: u8,
    row: usize,
}

// Background, foreground, and letter of a site of translated DNA. Amino
// acids show once per codon, on its middle site.
fn codon_style(app: &App, palette: &Palette, cell: CodonCell) -> (Color, Color, char) {
    if cell.base == 0 {
        return (Color::Reset, Color::Reset, ' ');
    }
    let letter = match app.translation {
        Translation::Amino if cell.phase == 1 && cell.amino != NO_CODON => cell.amino as char,
        Translation::Amino => ' ',
        _ => cell.base as char,
    };
    if cell.amino == b'*' {
        return (palette.stop, palette.on_stop, letter);
    }
    let is_gap = is_gap(cell.amino) || cell.amino == NO_CODON;
    match app.color {
        ColorMode::Mono if is_gap => (palette.gap, palette.on_residue, letter),
        ColorMode::Mono => (palette.mono, palette.on_residue, letter),
        // Synonymous changes read as equal to the first row.
        ColorMode::Reference if cell.row > 0 && !is_gap && cell.reference == cell.amino => {
            let letter = if letter == ' ' { ' ' } else { '.' };
            (palette.identity, palette.on_identity, letter)
        }
        _ => (palette.amino(cell.amino), palette.on_residue, letter),
    }
}

fn render_status(frame: &mut Frame, area: Rect, app: &App, palette: &Palette) {
    let left = match &app.overlay {
        Overlay::GoTo { input, .. } => Line::from(vec![
            Span::from(" Go to: ").fg(palette.accent),
            Span::from(format!("{input}▏")),
            Span::from(if app.partitions.is_some() {
                "  site · partition · partition:site · taxon"
            } else {
                "  site · taxon · taxon:site"
            })
            .dim(),
        ]),
        Overlay::Find(input) => {
            let matches = app.find_matches(input);
            let at = matches.iter().position(|&r| r == app.row);
            let count = match (matches.len(), at) {
                (0, _) if !input.is_empty() => String::from("  No results"),
                (0, _) => String::new(),
                (n, Some(i)) => format!("  {} of {}", count(i + 1), count(n)),
                (n, None) => format!("  {} matches", count(n)),
            };
            Line::from(vec![
                Span::from(" Find taxon: ").fg(palette.accent),
                Span::from(format!("{input}▏")),
                Span::from(count).dim(),
                Span::from("  Enter next · Shift+Enter previous · Esc close").dim(),
            ])
        }
        Overlay::Rename(input) => Line::from(vec![
            Span::from(" Rename: ").fg(palette.accent),
            Span::from(format!("{input}▏")),
            Span::from("  Enter rename · Esc cancel").dim(),
        ]),
        Overlay::SaveAs(input) => Line::from(vec![
            Span::from(" Save as: ").fg(palette.accent),
            Span::from(format!("{input}▏")),
            Span::from("  .fas · .nex · .phy").dim(),
        ]),
        Overlay::Confirm(prompt) => {
            let question = match prompt {
                Prompt::Save => format!(" Save over {}?", app.path().display()),
                Prompt::Quit | Prompt::Open(_) => String::from(" Discard unsaved edits?"),
            };
            Line::from(vec![
                Span::from(question).fg(palette.accent),
                Span::from("  y yes · n no").dim(),
            ])
        }
        _ => match &app.message {
            Some(message) => Line::from(format!(" {message}")).fg(palette.accent),
            None => Line::from(cursor_status(app)),
        },
    };
    let mut right = Vec::new();
    if let Some((start, end)) = app.marked_sites() {
        right.push(Span::from(format!(
            "{} sites marked · ",
            count(end - start)
        )));
    }
    if !app.selected.is_empty() {
        right.push(Span::from(format!(
            "{} selected · ",
            count(app.selected.len())
        )));
    }
    if app.files.len() > 1 {
        right.push(Span::from("Ctrl+P Files · ").dim());
    }
    right.push(Span::from("? Help ").dim());
    let right = Line::from(right).right_aligned();
    frame.render_widget(left, area);
    frame.render_widget(right, area);
}

fn cursor_status(app: &App) -> String {
    let view = &app.view;
    if view.rows() == 0 {
        return String::from(" No sequences");
    }
    let residue = view.residue(app.row, app.site);
    let position = match (residue, view.ungapped_position(app.row, app.site)) {
        (None, _) => String::from("past end"),
        (_, Some(p)) => format!("ungapped {}", count(p)),
        (_, None) => String::from("gap"),
    };
    let residue = residue.map(|c| (c as char).to_string()).unwrap_or_default();
    let mut status = format!(
        " {} · site {} · {} · {}",
        view.name(app.row),
        count(app.site + 1),
        position,
        residue
    );
    if app.translation.is_on() {
        status.push_str(&codon_status(app, &app.codon_frame()));
    }
    if let (Some(track), Some(index)) = (&app.partitions, app.block()) {
        let block = &track.blocks[index];
        // Name the exact subset when several share the block.
        let name = match track.partition_at(app.site) {
            Some(p) if block.partitions.len() > 1 => &track.partitions[p].gene,
            _ => &block.name,
        };
        status.push_str(&format!(
            " · {} ({}/{}) site {} of {}",
            name,
            count(index + 1),
            count(track.len()),
            count(app.site - block.start + 1),
            count(block.end - block.start)
        ));
    }
    status
}

// The codon under the cursor and its amino acid.
fn codon_status(app: &App, frame: &CodonFrame) -> String {
    let view = &app.view;
    if app.site >= view.row_len(app.row) {
        return String::new();
    }
    if frame.codon_start(app.site, view.length()).is_none() {
        return String::from(" · no codon");
    }
    let Some((bases, amino)) = view.translate_at(app.row, app.site, frame) else {
        return String::from(" · incomplete");
    };
    let bases: String = bases.iter().map(|&b| char::from(b)).collect();
    let name = match amino {
        b'*' => String::from("* stop"),
        b'!' => String::from("! broken"),
        0 | NO_CODON => String::from("incomplete"),
        code => (code as char).to_string(),
    };
    format!(" · codon {bases} → {name}")
}

// Keys for Windows and Linux, keys for macOS, and the action. macOS
// terminals do not pass Command to programs, and Control+arrows switch
// spaces, so the Mac keys use Option and fn instead.
const HELP: &[(&str, &str, &str)] = &[
    ("←↑→↓", "←↑→↓", "Move"),
    ("Ctrl+← / →", "Option+← / →", "Jump 10 sites"),
    ("Home / End", "fn+← / →", "Row start / end"),
    ("Ctrl+Home / End", "Ctrl+fn+← / →", "First / last taxon"),
    ("PgUp / PgDn", "Option+↑ / ↓", "Page rows"),
    ("Alt+PgUp / PgDn", "Option+Shift+← / →", "Page sites"),
    (
        "[ / ], { / }",
        "[ / ], { / }",
        "Previous / next window, partition",
    ),
    (
        "Ctrl+G",
        "Ctrl+G",
        "Go to site, partition, partition:site, or taxon",
    ),
    (
        "Ctrl+F, F3",
        "Ctrl+F, fn+F3",
        "Find taxon; Enter or F3 next, Shift back",
    ),
    ("+ / - / Ctrl+0", "+ / - / Ctrl+0", "Zoom in / out / reset"),
    ("F2 or Ctrl+K C", "Ctrl+K C", "Cycle color mode"),
    ("F4 or Ctrl+K L", "Ctrl+K L", "Toggle letters"),
    ("F5 or Ctrl+K O", "Ctrl+K O", "Cycle overview"),
    (
        "Ctrl+K A / R, ( / )",
        "Ctrl+K A / R, ( / )",
        "Translate / frame, previous / next stop",
    ),
    (
        "Ctrl+B, Ctrl+K T",
        "Ctrl+B, Ctrl+K T",
        "Toggle sidebar / switch its list",
    ),
    ("< / >", "< / >", "Narrow / widen names"),
    (
        "Space, Shift+↑↓, Ctrl+A",
        "Space, Shift+↑↓, Ctrl+A",
        "Select row / extend / all",
    ),
    (
        "Ctrl+C / Ctrl+S",
        "Ctrl+C / Ctrl+S",
        "Copy / save selected as FASTA",
    ),
    (
        "Ctrl+PgUp / PgDn, Ctrl+P",
        "Ctrl+fn+↑ / ↓, Ctrl+P",
        "Previous / next / select file",
    ),
    ("Mouse", "Mouse", "Wheel rows · Shift sites · Ctrl zoom"),
    ("Ctrl+K E", "Ctrl+K E", "Edit mode"),
    (
        "F1 or ? / Ctrl+Q or Esc",
        "? / Ctrl+Q or Esc",
        "Show this help / quit",
    ),
];

// Keys of edit mode, which also takes the keys above that it does not
// replace.
const EDIT_HELP: &[(&str, &str, &str)] = &[
    (
        "←↑→↓, Ctrl+G, Ctrl+F",
        "←↑→↓, Ctrl+G, Ctrl+F",
        "Move, go to, find",
    ),
    (
        "Space, Shift+↑↓, Ctrl+A",
        "Space, Shift+↑↓, Ctrl+A",
        "Select taxon / extend / all",
    ),
    ("x or Delete", "x or fn+Delete", "Delete selected taxa"),
    ("n", "n", "Rename taxon"),
    ("Alt+↑ / ↓", "Option+↑ / ↓", "Move selected taxa"),
    (
        "v, then move",
        "v, then move",
        "Mark sites; v or Esc clears",
    ),
    ("X or Shift+Delete", "X", "Delete marked sites"),
    ("Ctrl+K P", "Ctrl+K P", "Trim sites with a preview"),
    ("Ctrl+K G", "Ctrl+K G", "Trim gap-only sites"),
    ("u or Ctrl+Z", "u or Ctrl+Z", "Undo"),
    ("U or Ctrl+Y", "U or Ctrl+Y", "Redo"),
    ("Ctrl+S", "Ctrl+S", "Save over the file"),
    ("Ctrl+K W", "Ctrl+K W", "Save as .fas, .nex, or .phy"),
    ("Ctrl+K E", "Ctrl+K E", "View mode"),
    ("F1 or ? / Ctrl+Q", "? / Ctrl+Q", "Show this help / quit"),
];

fn render_help(frame: &mut Frame, area: Rect, mode: Mode) {
    let (rows, title) = match mode {
        Mode::View => (HELP, " Keyboard shortcuts "),
        Mode::Edit => (EDIT_HELP, " Edit shortcuts "),
    };
    let width = 78.min(area.width);
    let height = (rows.len() as u16 + 2).min(area.height);
    let popup = centered(area, width, height);
    let lines: Vec<Line> = rows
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
        .title(title)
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
    palette: &Palette,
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

// Partitions matching the go-to text, in a box just above the status bar.
fn render_goto_matches(
    frame: &mut Frame,
    status: Rect,
    app: &App,
    input: &str,
    index: Option<usize>,
    palette: &Palette,
) {
    let Some(track) = &app.partitions else {
        return;
    };
    let matches = app.goto_matches(input);
    if matches.is_empty() {
        return;
    }
    let shown = matches
        .len()
        .min(GOTO_MATCHES)
        .min((status.y as usize).saturating_sub(2));
    let width = 60.min(status.width);
    let height = shown as u16 + 2;
    let popup = Rect::new(status.x, status.y.saturating_sub(height), width, height);
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .title(format!(" Partitions ({}) ", count(matches.len())))
        .title_bottom(Line::from(" ↑↓ choose · Tab fill · Enter go ").right_aligned());
    let inner = block.inner(popup);
    frame.render_widget(Clear, popup);
    frame.render_widget(block, popup);
    // Keep the picked match in view.
    let first = index.map_or(0, |i| i.saturating_sub(shown.saturating_sub(1)));
    let name_width = (inner.width as usize).saturating_sub(26).max(8);
    let lines: Vec<Line> = matches
        .iter()
        .enumerate()
        .skip(first)
        .take(shown)
        .map(|(i, &b)| {
            let block = &track.blocks[b];
            let range = format!("{}–{}", count(block.start + 1), count(block.end));
            let sites = format!("{} sites", count(block.end - block.start));
            let name = truncate(&block.name, name_width);
            let line = Line::from(format!(" {name:name_width$} {range:>13} {sites:>9}"));
            if Some(i) == index {
                line.fg(palette.accent).bold().reversed()
            } else {
                line
            }
        })
        .collect();
    frame.render_widget(Paragraph::new(lines), inner);
}

#[cfg(test)]
mod test {
    use super::*;

    use std::path::PathBuf;

    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    use crate::core::align::view::AlignmentView;
    use crate::helper::types::{DataType, InputFmt};

    use segul_core::color::residue::ResidueScheme;

    use super::super::palette::Theme;

    fn screen(app: &mut App, palette: &Palette) -> String {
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
        let files = [PathBuf::from("tests/files/simple.fas")];
        let view = AlignmentView::open(&files[0], &InputFmt::Auto, &DataType::Ignore)
            .expect("Failed opening fixture");
        let mut app = App::new(
            &files,
            &InputFmt::Auto,
            &DataType::Ignore,
            view,
            1000,
            "1",
            0,
        );
        let palette = Palette::new(ResidueScheme::Clustal, Theme::Dark, true, true);
        let text = screen(&mut app, &palette);
        assert!(text.contains("simple.fas"));
        assert!(text.contains("2 taxa · 6 sites · DNA"));
        assert!(text.contains("ABCD"));
        assert!(text.contains("AGTATG"));
        assert!(text.contains("ABCD · site 1 · ungapped 1 · A"));
        assert!(text.contains("? Help"));

        app.show_sidebar = true;
        let text = screen(&mut app, &palette);
        assert!(text.contains("Windows"));

        // The whole help fits a standard 80x24 terminal.
        app.overlay = Overlay::Help;
        let text = screen(&mut app, &palette);
        assert!(text.contains("Keyboard shortcuts"));
        assert!(text.contains("help / quit"));
        assert!(text.contains("Edit mode"));

        app.mode = Mode::Edit;
        app.view.delete_rows(&[1]).expect("Failed deleting a row");
        app.site_mark = Some(0);
        let text = screen(&mut app, &palette);
        assert!(text.contains("Edit shortcuts"));
        assert!(text.contains("Trim gap-only sites"));

        app.site_mark = None;
        app.start_trim();
        let text = screen(&mut app, &palette);
        assert!(text.contains("Trim sites"));
        assert!(text.contains("[x] Missing data   ≤ 50%"));
        assert!(text.contains("Sites        6 → 6"));
        assert!(text.contains("--missing-data 0.5"));
        assert!(text.contains("c copies the command"));

        app.site_mark = Some(0);
        app.overlay = Overlay::Confirm(Prompt::Quit);
        let text = screen(&mut app, &palette);
        assert!(text.contains("simple.fas •"));
        assert!(text.contains(" Edit "));
        assert!(text.contains("Discard unsaved edits?"));
        assert!(text.contains("1 sites marked"));
    }

    #[test]
    fn test_render_overview_modes() {
        let files = [PathBuf::from("tests/files/view/concat_charset.nex")];
        let view = AlignmentView::open(&files[0], &InputFmt::Auto, &DataType::Ignore)
            .expect("Failed opening fixture");
        let mut app = App::new(
            &files,
            &InputFmt::Auto,
            &DataType::Ignore,
            view,
            1000,
            "1",
            0,
        );
        let palette = Palette::new(ResidueScheme::Clustal, Theme::Dark, true, true);
        app.overview = OverviewMode::Occupancy;
        let text = screen(&mut app, &palette);
        assert!(text.contains("Taxa with data"));
        assert!(text.contains('█'));

        app.overview = OverviewMode::Variable;
        let text = screen(&mut app, &palette);
        assert!(text.contains("Informative"));

        for (mode, label) in [
            (OverviewMode::Entropy, " bits"),
            (OverviewMode::Gc, "GC content"),
            (OverviewMode::Ambiguous, "Ambiguous 0.0–0.0%"),
        ] {
            app.overview = mode;
            let text = screen(&mut app, &palette);
            assert!(text.contains(label), "{label} missing in {text}");
            assert!(text.contains("Complete "));
        }

        app.overview = OverviewMode::Missing;
        let text = screen(&mut app, &palette);
        assert!(!text.contains("Complete "));
        assert!(text.contains("All data"));
        // Every taxon has its own half row, so the map grows to fit them.
        let rows = app.view.rows().div_ceil(2) as u16;
        assert_eq!(app.areas.overview.height, rows.min(6) + 1);
    }

    #[test]
    fn test_render_partitions() {
        let files = [PathBuf::from("tests/files/view/concat_charset.nex")];
        let view = AlignmentView::open(&files[0], &InputFmt::Auto, &DataType::Ignore)
            .expect("Failed opening fixture");
        let mut app = App::new(
            &files,
            &InputFmt::Auto,
            &DataType::Ignore,
            view,
            1000,
            "1",
            0,
        );
        let palette = Palette::new(ResidueScheme::Clustal, Theme::Dark, true, true);
        let text = screen(&mut app, &palette);
        assert!(text.contains("Partitions (3)"));
        // Five-site bands fit only part of each name.
        assert!(text.contains("▸loc…locu…locu…"));
        assert!(text.contains("locus1 (1/3) site 1 of 5"));

        app.show_sidebar = true;
        let text = screen(&mut app, &palette);
        assert!(text.contains("Windows · Partitions"));
        assert!(text.contains("▌locus1 · 5"));

        app.overlay = Overlay::GoTo {
            input: String::from("loc"),
            index: Some(1),
        };
        let text = screen(&mut app, &palette);
        assert!(text.contains("Go to: loc"));
        assert!(text.contains("6–10"));
        assert!(text.contains("Enter go"));
    }

    #[test]
    fn test_render_translation() {
        let files = [PathBuf::from("tests/files/codons.fas")];
        let view = AlignmentView::open(&files[0], &InputFmt::Auto, &DataType::Ignore)
            .expect("Failed opening fixture");
        let mut app = App::new(
            &files,
            &InputFmt::Auto,
            &DataType::Ignore,
            view,
            1000,
            "1",
            0,
        );
        let palette = Palette::new(ResidueScheme::Clustal, Theme::Dark, true, true);
        app.translation = Translation::Amino;
        let text = screen(&mut app, &palette);
        assert!(text.contains(" M  K  L  W "));
        assert!(text.contains(" M  *  L  W "));
        assert!(text.contains("Amino acids · F1"));
        assert!(text.contains("codon ATG → M"));
        assert!(text.contains("Hydrophobic"));

        app.translation = Translation::ColorByAmino;
        let text = screen(&mut app, &palette);
        assert!(text.contains("ATGTAACTGTGG"));

        app.overview = OverviewMode::Stops;
        let text = screen(&mut app, &palette);
        assert!(text.contains("Stop codons 1 in frame 1"));
    }

    #[test]
    fn test_render_files() {
        let files = [
            PathBuf::from("tests/files/simple.fas"),
            PathBuf::from("tests/files/simple_aa.fas"),
        ];
        let view = AlignmentView::open(&files[0], &InputFmt::Auto, &DataType::Ignore)
            .expect("Failed opening fixture");
        let mut app = App::new(
            &files,
            &InputFmt::Auto,
            &DataType::Ignore,
            view,
            1000,
            "1",
            0,
        );
        let palette = Palette::new(ResidueScheme::Clustal, Theme::Dark, true, true);
        let text = screen(&mut app, &palette);
        assert!(text.contains("(1/2)"));
        assert!(text.contains("Ctrl+P Files"));

        app.overlay = Overlay::Files {
            query: String::new(),
            index: 0,
        };
        let text = screen(&mut app, &palette);
        assert!(text.contains("Open file (2)"));
        assert!(text.contains("Enter open"));
    }
}
