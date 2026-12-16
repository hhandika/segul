//! Draws the help and other popups of the reads viewer.

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, Paragraph, Wrap};

use super::super::super::ui::{centered, truncate};
use super::super::app::App;
use super::{Colors, DOT};

pub(super) const HELP: &[(&str, &str)] = &[
    ("Tab / Shift+Tab", "Next or previous tab"),
    ("1 to 8", "Go to a tab"),
    ("Alt+↑↓ or [ ]", "Previous or next sample in the list"),
    ("Up / Down", "Move in a table, or step through samples"),
    ("PgUp / PgDn", "Move a page"),
    ("Left / Right", "Choose a metric or column"),
    ("v", "Switch the summary: bars, table, heatmap"),
    ("s", "Sort by the column"),
    ("c", "Checks of the open sample and their ranges"),
    ("x", "Choose samples to compare"),
    ("b", "Show many samples as a band or heatmap"),
    ("r", "Toggle absolute (bp) vs relative (0-100%) position"),
    ("n / p", "Next or previous chart when one fits"),
    ("l", "Show or hide the sample list"),
    ("/", "Filter samples by name"),
    ("o / O", "Sort the sample list, reverse it"),
    ("y", "Copy the selected sequence"),
    ("? or F1", "This help"),
    ("q or Esc", "Quit"),
];

pub(super) fn render_help(frame: &mut Frame, area: Rect) {
    let width = 66.min(area.width);
    let height = (HELP.len() as u16 + 2).min(area.height);
    let popup = centered(area, width, height);
    let lines: Vec<Line> = HELP
        .iter()
        .map(|(keys, action)| {
            Line::from(vec![
                Span::from(format!(" {:18}", keys)).bold(),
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

/// Each check of the open sample with the range of every status, the
/// sample's own range marked, and what the chosen check measures.
pub(super) fn render_checks_popup(
    frame: &mut Frame,
    area: Rect,
    app: &App,
    row: usize,
    colors: &Colors,
) {
    let sample = app.open_sample();
    let width = 92.min(area.width);
    let height = (sample.checks.len() as u16 + 7).min(area.height);
    let popup = centered(area, width, height);
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .title(format!(" Checks for {} ", sample.name()))
        .title_bottom(Line::from(" ↑↓ check · Esc close ").right_aligned());
    let inner = block.inner(popup);
    frame.render_widget(Clear, popup);
    frame.render_widget(block, popup);
    let [table, about] = Layout::vertical([
        Constraint::Length(sample.checks.len() as u16 + 1),
        Constraint::Min(1),
    ])
    .areas(inner);
    let mut lines = vec![
        Line::from(format!(
            " {:18}{:>8}  {:20}{:20}{:20}",
            "Check", "Value", "Pass", "Warn", "Fail"
        ))
        .bold(),
    ];
    for (i, check) in sample.checks.iter().enumerate() {
        let name = Span::from(format!(" {:16}", check.name));
        let mut spans = vec![
            Span::from(format!(" {DOT}")).fg(colors.status(check.status)),
            if i == row {
                name.add_modifier(Modifier::REVERSED)
            } else {
                name
            },
            Span::from(format!("{:>8}  ", check.value_text())),
        ];
        for (status, range) in check.rule.ranges() {
            let text = format!("{:20}", truncate(&range, 19));
            spans.push(if status == check.status {
                Span::from(text).fg(colors.status(status)).bold()
            } else {
                Span::from(text).dim()
            });
        }
        lines.push(Line::from(spans));
    }
    frame.render_widget(Paragraph::new(lines), table);
    if let Some(check) = sample.checks.get(row) {
        let text = vec![
            Line::from(""),
            Line::from(format!(
                " {}: {} ({})",
                check.name,
                check.value_text(),
                check.status.label().to_lowercase()
            ))
            .bold(),
            Line::from(format!(" {}", check.rule.description)),
        ];
        frame.render_widget(Paragraph::new(text).wrap(Wrap { trim: false }), about);
    }
}

/// Every sample with a check box, for the samples overlaid on charts.
pub(super) fn render_compare_popup(
    frame: &mut Frame,
    area: Rect,
    app: &App,
    row: usize,
    colors: &Colors,
) {
    let width = 50.min(area.width);
    let height = (app.samples.len() as u16 + 2).min(area.height);
    let popup = centered(area, width, height);
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .title(format!(
            " Compared: {} of {} samples ",
            app.compared.len(),
            app.samples.len()
        ))
        .title_bottom(Line::from(" Space toggle · a all · n none · Esc ").right_aligned());
    let inner = block.inner(popup);
    let offset = row.saturating_sub((inner.height as usize).saturating_sub(1));
    let lines: Vec<Line> = app
        .samples
        .iter()
        .enumerate()
        .skip(offset)
        .take(inner.height as usize)
        .map(|(i, sample)| {
            let check = if app.compared.contains(&i) {
                "[x]"
            } else {
                "[ ]"
            };
            let line = Line::from(vec![
                Span::from(format!(" {check} ")),
                Span::from(DOT).fg(colors.series_at(i)),
                Span::from(format!(" {}", sample.name())),
            ]);
            if i == row {
                line.add_modifier(Modifier::REVERSED)
            } else {
                line
            }
        })
        .collect();
    frame.render_widget(Clear, popup);
    frame.render_widget(Paragraph::new(lines).block(block), popup);
}
