//! Draws the help, menus, and legend over the tree.

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, Paragraph, Wrap};
use segul_core::core::tree::support::SupportClass;
use segul_core::core::tree::view::{LayerValue, TreeScale};
use segul_core::timescale::band::RankSelection;

use super::super::app::{
    App, SCALE_MENU, ScaleBarAlign, ScaleBarLabel, ScaleMenuItem, length_decimals,
};
use super::super::symbols::{SYMBOL_MENU, SymbolMenuItem, support_source_label};
use super::super::timescale::{MENU, MenuItem};
use super::super::units::BarValues;
use super::{SWATCH, TreePalette};
use crate::cli::view::{centered, count, truncate};

// Keys for Windows and Linux, keys for macOS, and the action. macOS
// terminals do not pass Command to programs, so the Mac keys use Option and
// fn instead.
pub(super) const HELP: &[(&str, &str, &str)] = &[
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
        "Previous / next / select file",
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

pub(super) fn render_help(frame: &mut Frame, area: Rect) {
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

pub(super) fn render_files(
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
pub(super) fn render_timescale_menu(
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
pub(super) fn render_scale_bar_menu(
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
pub(super) fn render_legend(frame: &mut Frame, canvas: Rect, app: &App, palette: &TreePalette) {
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

pub(super) fn render_symbols_menu(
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
pub(super) fn wrapped_line_count(text: &str, width: usize) -> usize {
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
