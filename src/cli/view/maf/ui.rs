//! Draws the MAF viewer, laid out like the SEGUI block browser: toolbar,
//! overview of blocks, legend, block list, residue grid and notes, then
//! the status bar.

use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, Paragraph, Wrap};
use segul_core::core::maf::view::{MafBlockSummary, MafContext, MafEmptyRow};

use crate::cli::view::align::palette::{ColorMode, Palette};
use crate::cli::view::{centered, count, thousands, truncate};

use super::app::{App, Overlay, OverviewMeasure, SIDEBAR_LINES};

const MIN_WIDTH: u16 = 40;
const MIN_HEIGHT: u16 = 12;
// Bar heights in eighths of a cell.
const BARS: [char; 9] = [' ', '▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
// Terminal rows of overview bars, above the axis.
const OVERVIEW_BAR_ROWS: u16 = 2;
const SIDEBAR_WIDTH: u16 = 28;
// Lines of block notes under the grid, at most.
const NOTE_LINES: usize = 4;
const RULER_GAP: usize = 6;
const RULER_STEPS: [usize; 10] = [1, 2, 5, 10, 20, 50, 100, 200, 500, 1000];

pub(super) fn render(frame: &mut Frame, app: &mut App, palette: &Palette) {
    let area = frame.area();
    if area.width < MIN_WIDTH || area.height < MIN_HEIGHT {
        let note = format!("Enlarge the terminal to at least {MIN_WIDTH}x{MIN_HEIGHT}");
        frame.render_widget(Paragraph::new(note).wrap(Wrap { trim: true }), area);
        return;
    }
    let show_overview = area.height >= 18;
    let [toolbar, overview, legend, main, status] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(if show_overview {
            OVERVIEW_BAR_ROWS + 1
        } else {
            0
        }),
        Constraint::Length(1),
        Constraint::Min(4),
        Constraint::Length(1),
    ])
    .areas(area);
    let [sidebar, content] = Layout::horizontal([
        Constraint::Length(if app.show_sidebar { SIDEBAR_WIDTH } else { 0 }),
        Constraint::Min(1),
    ])
    .areas(main);
    let notes = notes(app);
    let note_height = notes.len().min(NOTE_LINES).min(content.height as usize / 3) as u16;
    let [header, grid_area, notes_area] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(2),
        Constraint::Length(note_height),
    ])
    .areas(content);
    let [names, divider, grid] = Layout::horizontal([
        Constraint::Length(app.name_width.min(grid_area.width / 3)),
        Constraint::Length(1),
        Constraint::Min(1),
    ])
    .areas(grid_area);
    let [names_header, name_rows] =
        Layout::vertical([Constraint::Length(1), Constraint::Min(1)]).areas(names);
    let [ruler, cells] = Layout::vertical([Constraint::Length(1), Constraint::Min(1)]).areas(grid);

    app.grid_rows = cells.height as usize;
    app.grid_cols = cells.width as usize;
    app.clamp_scroll();
    app.areas.grid = cells;
    app.areas.names = name_rows;
    app.areas.divider = divider;
    let bars = Rect::new(overview.x, overview.y, overview.width, OVERVIEW_BAR_ROWS);
    app.areas.overview = if show_overview { bars } else { Rect::default() };
    let list = sidebar_block().inner(sidebar);
    app.areas.sidebar = if app.show_sidebar {
        list
    } else {
        Rect::default()
    };
    app.sidebar_shown = (list.height as usize / SIDEBAR_LINES).max(1);

    render_toolbar(frame, toolbar, app);
    if show_overview {
        render_overview(frame.buffer_mut(), overview, app, palette);
    }
    render_legend(frame, legend, app, palette);
    if app.show_sidebar {
        render_sidebar(frame, sidebar, app, palette);
    }
    render_block_header(frame, header, app);
    let title = format!("Sequences ({})", count(app.block.rows.len()));
    frame.render_widget(Span::from(title).dim(), names_header);
    render_names(frame.buffer_mut(), name_rows, app, palette);
    render_divider(frame.buffer_mut(), divider);
    render_ruler(frame.buffer_mut(), ruler, app);
    render_grid(frame.buffer_mut(), cells, app, palette);
    let note_lines: Vec<Line> = notes
        .into_iter()
        .take(note_height as usize)
        .map(|n| Line::from(truncate(&n, notes_area.width as usize)).dim())
        .collect();
    frame.render_widget(Paragraph::new(note_lines), notes_area);
    render_status(frame, status, app, palette);
    if app.overlay == Overlay::Help {
        render_help(frame, area);
    }
}

fn render_toolbar(frame: &mut Frame, area: Rect, app: &App) {
    let view = &app.view;
    let name = view
        .path()
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let reference = match view.reference() {
        Some(reference) => format!("reference {reference}"),
        None => format!("{} references", count(view.references().len())),
    };
    let summary = format!(
        "{} blocks · {} species · {}",
        count(view.block_count()),
        count(view.species().len()),
        reference
    );
    let spans = vec![
        Span::from(name).bold(),
        Span::from("  "),
        Span::from(summary),
        Span::from("  │ ").dim(),
        Span::from(app.color.label()),
        Span::from(if app.letters { " · Letters" } else { "" }),
        Span::from(if app.hide_reference_gaps {
            " · Reference gaps hidden"
        } else {
            ""
        }),
        Span::from(format!(" · Zoom {}", app.zoom)),
        Span::from("  │ ").dim(),
        Span::from(format!(
            "Block {} of {}",
            count(app.index() + 1),
            count(view.block_count())
        )),
    ];
    frame.render_widget(Line::from(spans), area);
}

// Bars of block score, sequences, coverage, density, gaps, inversions, or
// species presence, the current block marked, then an axis of reference
// positions or block numbers.
fn render_overview(buf: &mut Buffer, area: Rect, app: &mut App, palette: &Palette) {
    let width = area.width as usize;
    let measure = app.measure;
    app.ensure_overview(width);
    let rows = OVERVIEW_BAR_ROWS as usize;
    if measure == OverviewMeasure::Species {
        app.ensure_species_grid(rows * 2, width);
    }
    let current = app.current_bin();
    let max_seq = app
        .view
        .max_sequences()
        .max(app.view.species().len())
        .max(1) as f64;
    let reference = app.view.reference().map(str::to_string);
    let block_count = app.view.block_count();
    let Some(overview) = app.overview_ref() else {
        return;
    };

    if measure == OverviewMeasure::Species {
        if let Some((row_bins, col_bins, grid)) = app.species_grid_ref() {
            for row in 0..rows {
                for x in 0..width {
                    let col = x * col_bins / width.max(1);
                    let top_bin = row * 2;
                    let bot_bin = row * 2 + 1;
                    let fg = if top_bin < row_bins {
                        palette.data_share(grid[top_bin * col_bins + col])
                    } else {
                        Color::Reset
                    };
                    let bg = if bot_bin < row_bins {
                        palette.data_share(grid[bot_bin * col_bins + col])
                    } else {
                        Color::Reset
                    };
                    let cell = &mut buf[(area.x + x as u16, area.y + row as u16)];
                    if Some(x) == current {
                        cell.set_char('┃').set_fg(palette.accent).set_bg(bg);
                    } else {
                        cell.set_char('▀').set_fg(fg).set_bg(bg);
                    }
                }
            }
        }
    } else {
        let min_score = overview.min_score.unwrap_or(0.0);
        let max_score = overview.max_score.unwrap_or(0.0);
        let has_negative = min_score < 0.0;
        let score_span = (max_score - min_score).max(0.0);

        let value = |bin: &segul_core::core::maf::view::MafOverviewBin| match measure {
            OverviewMeasure::Score => {
                let Some(score) = bin.max_score else {
                    return 0.0;
                };
                if has_negative {
                    if score_span > 0.0 {
                        (score - min_score) / score_span
                    } else {
                        1.0
                    }
                } else {
                    score.max(0.0)
                }
            }
            OverviewMeasure::Sequences => bin.max_sequences as f64,
            OverviewMeasure::Coverage => bin.aligned_bases as f64,
            OverviewMeasure::Density => bin.block_count as f64,
            OverviewMeasure::Gaps => bin.gap_fraction,
            OverviewMeasure::Inversions => {
                bin.reverse_blocks as f64 / bin.block_count.max(1) as f64
            }
            OverviewMeasure::Species => 0.0,
        };
        let top = match measure {
            OverviewMeasure::Score => {
                if has_negative {
                    1.0
                } else {
                    overview.bins.iter().map(value).fold(0.0, f64::max)
                }
            }
            OverviewMeasure::Sequences => max_seq,
            OverviewMeasure::Coverage | OverviewMeasure::Density => {
                overview.bins.iter().map(value).fold(0.0, f64::max)
            }
            OverviewMeasure::Gaps | OverviewMeasure::Inversions => 1.0,
            OverviewMeasure::Species => 1.0,
        };
        let eighths = rows * 8;
        for (x, bin) in overview.bins.iter().enumerate() {
            let is_current = Some(x) == current;
            if bin.block_count == 0 && !is_current {
                continue;
            }
            // Files without scores draw every block at full height.
            let share = if top > 0.0 { value(bin) / top } else { 1.0 };
            let mut filled = ((share * eighths as f64).round() as usize).clamp(1, eighths);
            let color = if is_current {
                filled = eighths;
                palette.accent
            } else {
                palette.mono
            };
            for row in 0..rows {
                let from_bottom = rows - 1 - row;
                let level = filled.saturating_sub(from_bottom * 8).min(8);
                if level == 0 {
                    continue;
                }
                buf[(area.x + x as u16, area.y + row as u16)]
                    .set_char(BARS[level])
                    .set_fg(color);
            }
        }
    }
    let axis_y = area.y + OVERVIEW_BAR_ROWS;
    let (left, middle, right) = if overview.is_by_position {
        let reference = reference.as_deref().unwrap_or_default();
        (
            format!("{}:{}", reference, thousands(overview.start as i128 + 1)),
            thousands(((overview.start + overview.end) / 2) as i128),
            thousands(overview.end as i128),
        )
    } else {
        (
            String::from("Block 1"),
            String::from("file order"),
            format!("Block {}", count(block_count)),
        )
    };
    let style = Style::new().dim();
    buf.set_stringn(area.x, axis_y, &left, width, style);
    let middle_x = (width / 2).saturating_sub(middle.chars().count() / 2);
    if middle_x > left.chars().count() + 1 {
        buf.set_stringn(
            area.x + middle_x as u16,
            axis_y,
            &middle,
            width - middle_x,
            style,
        );
    }
    let right_x = width.saturating_sub(right.chars().count());
    if right_x > middle_x + middle.chars().count() + 1 {
        buf.set_stringn(
            area.x + right_x as u16,
            axis_y,
            &right,
            width - right_x,
            style,
        );
    }
}

fn render_legend(frame: &mut Frame, area: Rect, app: &App, palette: &Palette) {
    let mut spans = Vec::new();
    let mut push = |label: &'static str, color: Color| {
        spans.push(Span::from("  ").bg(color));
        spans.push(Span::from(format!(" {label}  ")));
    };
    for &(label, color) in &palette.legend {
        push(label, color);
    }
    push("Gap", palette.gap);
    push("Other", palette.fallback);
    let residues = Line::from(spans);
    let key = Line::from(vec![
        Span::from("Overview: ").dim(),
        Span::from(app.measure.label()),
        Span::from(" (F5) ").dim(),
    ]);
    if residues.width() + key.width() < area.width as usize {
        frame.render_widget(key.right_aligned(), area);
    }
    frame.render_widget(residues, area);
}

fn sidebar_block() -> Block<'static> {
    Block::bordered().border_type(BorderType::Rounded)
}

fn render_sidebar(frame: &mut Frame, area: Rect, app: &mut App, palette: &Palette) {
    let block = sidebar_block().title(" Blocks ");
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let first = app.sidebar_first();
    let species = app.view.species().len().max(1);
    let width = inner.width as usize;
    let bar_width = width.saturating_sub(1);
    let mut lines = Vec::with_capacity(app.sidebar_shown * SIDEBAR_LINES);
    for index in first..(first + app.sidebar_shown).min(app.view.block_count()) {
        let Some(summary) = app.view.block_summary(index) else {
            break;
        };
        let is_current = index == app.index();
        let marker = if is_current { "▌" } else { " " };
        let title = format!(
            "{marker}Block {} · {}",
            count(index + 1),
            score_label(summary.score)
        );
        let title = Line::from(truncate(&title, width));
        lines.push(if is_current {
            title.fg(palette.accent).bold()
        } else {
            title
        });
        let range = range_label(&summary, app.view.reference().is_none());
        lines.push(Line::from(truncate(&format!(" {range}"), width)).dim());
        let denom = app.view.max_sequences().max(species);
        let label = if summary.sequence_count <= species {
            format!(" {}/{}", summary.sequence_count, species)
        } else {
            format!(" {} seqs", summary.sequence_count)
        };
        let room = bar_width.saturating_sub(label.chars().count());
        let filled = (summary.sequence_count * room).div_ceil(denom).min(room);
        lines.push(Line::from(vec![
            Span::from(" "),
            Span::from("█".repeat(filled)).fg(palette.tertiary),
            Span::from("░".repeat(room - filled)).dim(),
            Span::from(label).dim(),
        ]));
    }
    frame.render_widget(Paragraph::new(lines), inner);
}

fn render_block_header(frame: &mut Frame, area: Rect, app: &App) {
    let Some(summary) = app.view.block_summary(app.index()) else {
        return;
    };
    let species = app.view.species().len();
    let seq_text = if summary.sequence_count <= species {
        format!(
            "{} of {} species",
            count(summary.sequence_count),
            count(species)
        )
    } else {
        format!("{} sequences", count(summary.sequence_count))
    };
    let line = Line::from(vec![
        Span::from(format!(" Block {}", count(app.index() + 1))).bold(),
        Span::from(format!(
            "  {} · score {} · {} columns · {}",
            range_label(&summary, true),
            score_label(summary.score),
            count(summary.columns),
            seq_text
        ))
        .dim(),
    ]);
    frame.render_widget(line, area);
}

fn render_names(buf: &mut Buffer, area: Rect, app: &App, palette: &Palette) {
    let width = area.width as usize;
    for y in 0..area.height as usize {
        let row = app.top_row + y;
        let Some(sequence) = app.block.rows.get(row) else {
            break;
        };
        let mut style = Style::new();
        if row == app.row {
            style = style.bold().fg(palette.accent);
        }
        let name = truncate(&sequence.source, width);
        let line = format!("{name:width$}");
        buf.set_stringn(area.x, area.y + y as u16, line, width, style);
    }
}

fn render_divider(buf: &mut Buffer, area: Rect) {
    for y in area.top()..area.bottom() {
        buf[(area.x, y)].set_char('│').set_style(Style::new().dim());
    }
}

// Column numbers of the block, which skip hidden reference gaps.
fn render_ruler(buf: &mut Buffer, area: Rect, app: &App) {
    let gap = RULER_GAP.max(count(app.block.columns).chars().count() + 2);
    let step = RULER_STEPS
        .iter()
        .copied()
        .find(|s| s * app.zoom >= gap)
        .unwrap_or(1000);
    let mut free_from = 0usize;
    for i in 0..app.visible_columns() {
        let column = app.columns[app.left_column + i];
        let x = i * app.zoom;
        let position = column + 1;
        if (position.is_multiple_of(step) || column == 0) && x >= free_from {
            let label = format!("╵{}", count(position));
            let room = area.width as usize - x;
            buf.set_stringn(area.x + x as u16, area.y, &label, room, Style::new().dim());
            free_from = x + label.chars().count() + 1;
        }
    }
}

fn render_grid(buf: &mut Buffer, area: Rect, app: &App, palette: &Palette) {
    let zoom = app.zoom;
    let columns = app.visible_columns();
    let rows = (area.height as usize).min(app.block.rows.len().saturating_sub(app.top_row));
    let reference = app.block.rows.first().map(|r| r.text.as_slice());
    let letter_at = zoom / 2;
    let cursor_column = app.block_column();
    for y in 0..rows {
        let row = app.top_row + y;
        let text = &app.block.rows[row].text;
        for i in 0..columns {
            let column = app.columns[app.left_column + i];
            let code = text.get(column).copied().unwrap_or(b' ');
            let reference = reference.and_then(|r| r.get(column)).copied();
            let (mut bg, mut fg, mut letter) = cell_style(app, palette, code, row, reference);
            if !app.letters && letter != '.' {
                letter = ' ';
            }
            if Some(column) == cursor_column && row != app.row {
                bg = palette.wash(bg, 0.18);
            }
            let is_cursor = row == app.row && Some(column) == cursor_column;
            if is_cursor {
                (bg, fg) = (fg, bg);
            }
            for dx in 0..zoom {
                let x = area.x + (i * zoom + dx) as u16;
                let cell = &mut buf[(x, area.y + y as u16)];
                cell.set_char(if dx == letter_at { letter } else { ' ' })
                    .set_bg(bg)
                    .set_fg(fg);
                if is_cursor {
                    cell.modifier.insert(Modifier::BOLD);
                }
            }
        }
    }
}

// Background, foreground, and letter of one base. Soft-masked lowercase
// bases keep their case but take the colors of uppercase ones.
fn cell_style(
    app: &App,
    palette: &Palette,
    code: u8,
    row: usize,
    reference: Option<u8>,
) -> (Color, Color, char) {
    if code == 0 || code == b' ' {
        return (Color::Reset, Color::Reset, ' ');
    }
    let upper = code.to_ascii_uppercase();
    let is_gap = code == b'-' || code == b'.';
    let letter = code as char;
    match app.color {
        ColorMode::Mono if is_gap => (palette.gap, palette.on_residue, letter),
        ColorMode::Mono => (palette.mono, palette.on_residue, letter),
        // The reference itself stays in full color.
        ColorMode::Reference
            if row > 0 && !is_gap && reference.map(|r| r.to_ascii_uppercase()) == Some(upper) =>
        {
            (palette.identity, palette.on_identity, '.')
        }
        _ => (palette.residue(upper), palette.on_residue, letter),
    }
}

fn render_status(frame: &mut Frame, area: Rect, app: &App, palette: &Palette) {
    let left = match (&app.overlay, &app.message) {
        (Overlay::GoTo(input), _) => Line::from(vec![
            Span::from(" Go to: ").fg(palette.accent),
            Span::from(format!("{input}▏")),
            Span::from("  #block · position · sequence:position").dim(),
        ]),
        (_, Some(message)) => Line::from(format!(" {message}")).fg(palette.accent),
        _ => Line::from(cursor_status(app)),
    };
    let right = Line::from(vec![
        Span::from("[ ] Blocks · Ctrl+G Go to · ").dim(),
        Span::from("? Help ").dim(),
    ])
    .right_aligned();
    if left.width() + right.width() < area.width as usize {
        frame.render_widget(right, area);
    }
    frame.render_widget(left, area);
}

// The sequence, its own position, and the base under the cursor.
fn cursor_status(app: &App) -> String {
    let (Some(sequence), Some(column)) = (app.block.rows.get(app.row), app.block_column()) else {
        return String::from(" Empty block");
    };
    let code = sequence.text.get(column).copied().unwrap_or(b' ');
    let position = match sequence.position_at(column) {
        Some(position) => format!(
            "{} ({})",
            thousands(position as i128),
            if sequence.is_reverse { "−" } else { "+" }
        ),
        None => String::from("gap"),
    };
    format!(
        " {} · {} · column {} · {}",
        sequence.source,
        position,
        count(column + 1),
        code as char
    )
}

// `e` lines, then `i` lines, as plain sentences.
fn notes(app: &App) -> Vec<String> {
    let block = &app.block;
    let mut notes: Vec<String> = block.empty_rows.iter().map(empty_row_note).collect();
    notes.extend(block.contexts.iter().map(context_note));
    notes
}

fn empty_row_note(row: &MafEmptyRow) -> String {
    let size = if row.size > 0 {
        format!(", {} bp", thousands(row.size as i128))
    } else {
        String::new()
    };
    format!(
        " {} · not in this block · {}{}",
        row.source,
        status_label(&row.status),
        size
    )
}

fn context_note(context: &MafContext) -> String {
    let side = |status: &str, bases: u64| {
        if bases > 0 {
            format!("{} ({} bp)", status_label(status), thousands(bases as i128))
        } else {
            status_label(status).to_string()
        }
    };
    format!(
        " {}: before {} · after {}",
        context.source,
        side(&context.left_status, context.left_count),
        side(&context.right_status, context.right_count)
    )
}

// What an `i` or `e` status letter means.
fn status_label(status: &str) -> &str {
    match status {
        "C" => "contiguous",
        "I" => "bases between blocks",
        "N" => "first block of the sequence",
        "n" => "first block, bridging a gap",
        "M" => "missing data",
        "T" => "tandem duplication",
        other => other,
    }
}

// One-based, inclusive range, such as `hg38.chr22:16,050,113–16,050,231 +`,
// or `hg38.chr22:16,050,112 (0 bp) +` when empty.
fn range_label(summary: &MafBlockSummary, with_reference: bool) -> String {
    let reference = if with_reference {
        format!("{}:", summary.reference)
    } else {
        String::new()
    };
    let strand = if summary.is_reverse { "−" } else { "+" };
    if summary.start >= summary.end {
        return format!(
            "{}{} (0 bp) {strand}",
            reference,
            thousands(summary.start as i128)
        );
    }
    format!(
        "{}{}–{} {strand}",
        reference,
        thousands(summary.start as i128 + 1),
        thousands(summary.end as i128),
    )
}

fn score_label(score: Option<f64>) -> String {
    let Some(score) = score else {
        return String::from("no score");
    };
    // Up to two decimals, without trailing zeros, and commas in the
    // whole part: `27,901.4`.
    let text = format!("{:.2}", score.abs());
    let text = text.trim_end_matches('0').trim_end_matches('.');
    let (whole, decimals) = text.split_once('.').unwrap_or((text, ""));
    let whole = whole.parse::<i128>().map_or(whole.to_string(), thousands);
    let sign = if score < 0.0 { "-" } else { "" };
    match decimals {
        "" => format!("{sign}{whole}"),
        decimals => format!("{sign}{whole}.{decimals}"),
    }
}

// Keys for Windows and Linux, keys for macOS, and the action.
const HELP: &[(&str, &str, &str)] = &[
    ("←↑→↓", "←↑→↓", "Move"),
    ("Ctrl+← / →", "Option+← / →", "Jump 10 columns"),
    ("Home / End", "fn+← / →", "Block start / end"),
    ("PgUp / PgDn", "Option+↑ / ↓", "Page sequences"),
    ("[ / ], Ctrl+PgUp / PgDn", "[ / ]", "Previous / next block"),
    ("Ctrl+Home / End", "Ctrl+fn+← / →", "First / last block"),
    (
        "Ctrl+G",
        "Ctrl+G",
        "Go to #block, position, or sequence:position",
    ),
    ("+ / - / Ctrl+0", "+ / - / Ctrl+0", "Zoom in / out / reset"),
    ("F2 or Ctrl+K C", "Ctrl+K C", "Cycle color mode"),
    ("F4 or Ctrl+K L", "Ctrl+K L", "Toggle letters"),
    ("F5 or Ctrl+K O", "Ctrl+K O", "Cycle overview measure"),
    ("F6 or Ctrl+K H", "Ctrl+K H", "Hide or show reference gaps"),
    ("Ctrl+B", "Ctrl+B", "Toggle block list"),
    ("< / >", "< / >", "Narrow / widen names"),
    (
        "Mouse",
        "Mouse",
        "Click overview or list · wheel rows · Shift columns",
    ),
    (
        "F1 or ? / Ctrl+Q or Esc",
        "? / Ctrl+Q or Esc",
        "Show this help / quit",
    ),
];

fn render_help(frame: &mut Frame, area: Rect) {
    let width = 80.min(area.width);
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
                Span::from(format!(" {keys:25}")).bold(),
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

#[cfg(test)]
mod test {
    use std::path::Path;

    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use segul_core::color::residue::ResidueScheme;
    use segul_core::core::maf::view::MafView;

    use super::*;
    use crate::cli::view::align::palette::Theme;

    fn screen(app: &mut App) -> String {
        let palette = Palette::new(ResidueScheme::default(), Theme::Dark, true, true);
        let mut terminal =
            Terminal::new(TestBackend::new(100, 24)).expect("Failed creating terminal");
        terminal
            .draw(|frame| render(frame, app, &palette))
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
        let view = MafView::open(Path::new("tests/files/maf/simple.maf")).unwrap();
        let mut app = App::new(view).unwrap();
        let text = screen(&mut app);
        assert!(text.contains("3 blocks · 5 species · reference hg18.chr7"));
        assert!(text.contains("Block 1 of 3"));
        assert!(text.contains("Block 2 · 5,062"));
        assert!(text.contains("panTro1.chr6"));
        assert!(text.contains("AAA-GGGAATG"));
        assert!(text.contains("hg18.chr7 · 27,578,829 (+) · column 1 · A"));
        app.overlay = Overlay::Help;
        assert!(screen(&mut app).contains("Keyboard shortcuts"));
    }

    #[test]
    fn test_labels() {
        assert_eq!(score_label(Some(23262.0)), "23,262");
        assert_eq!(score_label(Some(-4.25)), "-4.25");
        assert_eq!(score_label(Some(26910.2)), "26,910.2");
        assert_eq!(score_label(Some(-150.0)), "-150");
        assert_eq!(score_label(None), "no score");
        let summary = MafBlockSummary {
            index: 0,
            score: None,
            reference: String::from("hg38.chr22"),
            start: 16050112,
            end: 16050231,
            is_reverse: false,
            sequence_count: 6,
            columns: 120,
        };
        assert_eq!(
            range_label(&summary, true),
            "hg38.chr22:16,050,113–16,050,231 +"
        );
        assert_eq!(range_label(&summary, false), "16,050,113–16,050,231 +");
        let row = MafEmptyRow {
            source: String::from("mm39.chr10"),
            species: String::from("mm39"),
            start: 0,
            size: 1204,
            is_reverse: false,
            source_size: 10,
            status: String::from("I"),
        };
        assert_eq!(
            empty_row_note(&row),
            " mm39.chr10 · not in this block · bases between blocks, 1,204 bp"
        );
        let zero = MafBlockSummary {
            start: 100,
            end: 100,
            ..summary
        };
        assert_eq!(range_label(&zero, true), "hg38.chr22:100 (0 bp) +");
    }

    #[test]
    fn test_render_all_overview_measures() {
        let view = MafView::open(Path::new("tests/files/maf/simple.maf")).unwrap();
        let mut app = App::new(view).unwrap();
        for measure in [
            OverviewMeasure::Score,
            OverviewMeasure::Sequences,
            OverviewMeasure::Coverage,
            OverviewMeasure::Density,
            OverviewMeasure::Gaps,
            OverviewMeasure::Inversions,
            OverviewMeasure::Species,
        ] {
            app.measure = measure;
            let text = screen(&mut app);
            assert!(text.contains(measure.label()));
        }
    }
}
