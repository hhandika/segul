//! Draws the read report viewer: toolbar, tabs, the open sample, the
//! sample list, the charts or tables of the open tab, then the status bar.

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Wrap};
use segul_core::color::residue::{ResiduePalette, ResidueScheme};
use segul_core::color::ui::ChartTokens;
use segul_core::color::{Palette, Rgb, Theme};
use segul_core::helper::types::DataType;
use segul_core::stats::fastq::qc::QcStatus;

use super::super::ui::accent;
use super::app::{App, Popup, SummaryView, Tab};
use super::metric::compact;
use crate::cli::view::align::palette::{is_truecolor, to_color};
use crate::cli::view::thousands;

mod compare;
mod popups;
mod sections;
mod summary;

use popups::{render_checks_popup, render_compare_popup, render_help};
use sections::{render_cohort, render_sections, render_sequences};
use summary::{render_list, render_summary};

const MIN_WIDTH: u16 = 50;
const MIN_HEIGHT: u16 = 14;
/// Width of the sample list, and the narrowest screen that shows it.
const LIST_WIDTH: u16 = 32;
const LIST_MIN_SCREEN: u16 = 96;
/// Shortest chart block; shorter stacks show one chart at a time.
const MIN_SECTION_HEIGHT: u16 = 9;
const NAME_WIDTH: [usize; 2] = [6, 28];
const SEPARATOR: &str = "│";
const HEAT: &str = "█";
const DOT: &str = "●";
/// FastQC quality zones: poor below 20, reasonable below 28.
const POOR_QUALITY: f64 = 20.0;
const GOOD_QUALITY: f64 = 28.0;

/// Terminal colors of statuses, series, and bases for the theme.
struct Colors {
    pass: Color,
    warn: Color,
    fail: Color,
    open: Color,
    outlier: Color,
    axis: Color,
    series: Vec<Color>,
    /// A, C, G, T, and N.
    bases: [Color; 5],
}

impl Colors {
    fn new(theme: Theme) -> Self {
        let truecolor = is_truecolor();
        let tokens = ChartTokens::new(&theme);
        let line = |rgb: Rgb| to_color(tokens.line(rgb), truecolor);
        // Deep cells of the other theme read as lines on this background.
        let other = match theme {
            Theme::Dark => Theme::Light,
            Theme::Light => Theme::Dark,
        };
        let residues = ResiduePalette::new(&ResidueScheme::Clustal, &other, &DataType::Dna);
        let base = |code: u8| line(residues.residue(code));
        let status = tokens.status;
        Self {
            pass: line(status.pass),
            warn: line(status.warn),
            fail: line(status.fail),
            open: line(status.open),
            outlier: line(status.outlier),
            axis: to_color(tokens.axis, truecolor),
            series: Palette::OkabeIto.colors(8).into_iter().map(line).collect(),
            bases: [
                base(b'A'),
                base(b'C'),
                base(b'G'),
                base(b'T'),
                to_color(tokens.axis, truecolor),
            ],
        }
    }

    fn status(&self, status: QcStatus) -> Color {
        match status {
            QcStatus::Pass => self.pass,
            QcStatus::Warn => self.warn,
            QcStatus::Fail => self.fail,
        }
    }

    fn series_at(&self, index: usize) -> Color {
        self.series[index % self.series.len()]
    }
}

pub(super) fn render(frame: &mut Frame, app: &mut App) {
    let area = frame.area();
    if area.width < MIN_WIDTH || area.height < MIN_HEIGHT {
        let note = format!("Enlarge the terminal to at least {MIN_WIDTH}x{MIN_HEIGHT}");
        frame.render_widget(Paragraph::new(note).wrap(Wrap { trim: true }), area);
        return;
    }
    let colors = Colors::new(app.theme);
    let [toolbar, tabs, sample, main, status] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(5),
        Constraint::Length(1),
    ])
    .areas(area);
    render_toolbar(frame, toolbar, app, &colors);
    render_tabs(frame, tabs, app);
    render_sample_bar(frame, sample, app, &colors);
    let shows_list = app.show_list && app.samples.len() > 1 && area.width >= LIST_MIN_SCREEN;
    let content = if shows_list {
        let [list, content] =
            Layout::horizontal([Constraint::Length(LIST_WIDTH), Constraint::Min(10)]).areas(main);
        render_list(frame, list, app, &colors);
        content
    } else {
        main
    };
    match app.tab {
        Tab::Summary => render_summary(frame, content, app, &colors),
        Tab::Overrepresented => render_sequences(frame, content, app),
        Tab::Cohort => render_cohort(frame, content, app, &colors),
        _ => render_sections(frame, content, app, &colors),
    }
    render_status(frame, status, app);
    match app.popup {
        Some(Popup::Help) => render_help(frame, area),
        Some(Popup::Checks(row)) => render_checks_popup(frame, area, app, row, &colors),
        Some(Popup::Compare(row)) => render_compare_popup(frame, area, app, row, &colors),
        None => (),
    }
}

fn render_toolbar(frame: &mut Frame, area: Rect, app: &App, colors: &Colors) {
    let reads: u64 = app.samples.iter().map(|s| s.metrics().read_count).sum();
    let count = |status: QcStatus| app.samples.iter().filter(|s| s.status == status).count();
    let mut spans = vec![
        Span::from(format!(" {}", app.file_name)).bold(),
        Span::from("  Read summary"),
        Span::from(" · ").dim(),
        Span::from(format!(
            "{} samples · {} reads",
            thousands(app.samples.len() as i128),
            thousands(reads as i128)
        )),
    ];
    for status in [QcStatus::Pass, QcStatus::Warn, QcStatus::Fail] {
        spans.push(Span::from(" · ").dim());
        spans.push(Span::from(DOT).fg(colors.status(status)));
        spans.push(Span::from(format!(
            " {} {}",
            count(status),
            status.label().to_lowercase()
        )));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

fn render_tabs(frame: &mut Frame, area: Rect, app: &App) {
    let mut spans = vec![Span::from(" ")];
    for (index, tab) in Tab::ALL.iter().enumerate() {
        let text = format!(" {} {} ", index + 1, tab.label());
        spans.push(if *tab == app.tab {
            Span::from(text).add_modifier(Modifier::REVERSED | Modifier::BOLD)
        } else {
            Span::from(text)
        });
        spans.push(Span::from(" "));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

fn render_sample_bar(frame: &mut Frame, area: Rect, app: &App, colors: &Colors) {
    let sample = app.open_sample();
    let place = match app.view.iter().position(|&i| i == app.open) {
        Some(p) => format!("{} of {} listed", p + 1, app.view.len()),
        None => String::from("not listed"),
    };
    let line = Line::from(vec![
        Span::from(" "),
        Span::from(DOT).fg(colors.status(sample.status)),
        Span::from(format!(" {}", sample.name())).bold(),
        Span::from(format!("  {}", sample.status.label())).fg(colors.status(sample.status)),
        Span::from(format!(" · {}", sample.profile.label())).dim(),
        Span::from(format!(" · {place}")),
        Span::from(" · Alt+↑↓ or [ ] sample").dim(),
    ]);
    frame.render_widget(Paragraph::new(line), area);
}

fn render_status(frame: &mut Frame, area: Rect, app: &App) {
    let left = if app.filtering {
        Line::from(vec![
            Span::from(" Filter: ").fg(accent()),
            Span::from(format!("{}▏", app.query)),
            Span::from("  Enter keep · Esc clear").dim(),
        ])
    } else if let Some(message) = &app.message {
        Line::from(format!(" {message}")).fg(accent())
    } else {
        let hint = match app.tab {
            Tab::Summary if app.summary_view == SummaryView::Bars => {
                " ↑↓ sample · ← → metric · v view · c checks"
            }
            Tab::Summary => " ↑↓ sample · ← → column · s sort · v view · c checks",
            Tab::Overrepresented => " ↑↓ sequence · ← → column · s sort · y copy",
            _ if app.is_overlay() => " ↑↓ sample · x compare · Tab next tab",
            _ => " ↑↓ sample · b band or heatmap · Tab next tab",
        };
        match (app.tab, app.sequence_rows().get(app.sequence_row)) {
            (Tab::Overrepresented, Some(&row)) => Line::from(format!(
                " {}",
                app.open_sample().report.overrepresented[row].sequence
            )),
            _ => Line::from(hint).dim(),
        }
    };
    let [left_area, right_area] =
        Layout::horizontal([Constraint::Min(1), Constraint::Length(10)]).areas(area);
    frame.render_widget(Paragraph::new(left), left_area);
    frame.render_widget(
        Paragraph::new(Line::from("? Help ").right_aligned()).dim(),
        right_area,
    );
}

/// [area] less a column on each side, for wrapped text.
fn inset(area: Rect) -> Rect {
    Rect {
        x: area.x + 1,
        width: area.width.saturating_sub(2),
        ..area
    }
}

fn placeholder(frame: &mut Frame, area: Rect, text: &str) {
    frame.render_widget(
        Paragraph::new(text).dim().wrap(Wrap { trim: true }),
        inset(area),
    );
}

/// [count] out of [total], in percent.
fn share(count: u64, total: u64) -> f64 {
    if total == 0 {
        0.0
    } else {
        100.0 * count as f64 / total as f64
    }
}

fn to_f64(counts: &[u64]) -> Vec<f64> {
    counts.iter().map(|&c| c as f64).collect()
}

/// A tick label: counts shortened, whole numbers plain, others with a
/// decimal.
fn axis_number(value: f64) -> String {
    if value.abs() >= 1000.0 {
        compact(value)
    } else if value.fract() == 0.0 {
        format!("{value:.0}")
    } else {
        format!("{value:.1}")
    }
}

fn name_width<'a>(names: impl Iterator<Item = &'a str>) -> usize {
    names
        .map(|n| n.chars().count())
        .max()
        .unwrap_or(0)
        .max("Sample".len())
        .clamp(NAME_WIDTH[0], NAME_WIDTH[1])
}

#[cfg(test)]
mod test {
    use super::*;

    use std::path::Path;

    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use segul_core::color::Colormap;
    use segul_core::stats::fastq::report::ReadReport;

    use super::super::metric::samples_with_reads;

    fn app() -> App {
        let report = ReadReport::from_path(Path::new("tests/files/plot/read-report.json"))
            .expect("Failed reading fixture");
        App::new(
            samples_with_reads(report),
            String::from("read-report.json"),
            Theme::Dark,
            Colormap::Viridis,
        )
    }

    fn screen(app: &mut App, width: u16, height: u16) -> String {
        let mut terminal =
            Terminal::new(TestBackend::new(width, height)).expect("Failed creating terminal");
        terminal
            .draw(|frame| render(frame, app))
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

    fn press(app: &mut App, code: KeyCode) {
        app.handle_key(KeyEvent::new(code, KeyModifiers::NONE));
    }

    #[test]
    fn test_render_summary() {
        let mut app = app();
        // Samples without reads are left out.
        assert_eq!(app.samples.len(), 2);
        let text = screen(&mut app, 120, 30);
        assert!(text.contains("read-report.json"));
        assert!(text.contains("2 samples · 4 reads"));
        for tab in Tab::ALL {
            assert!(text.contains(tab.label()));
        }
        assert!(text.contains("Samples (2)"));
        assert!(text.contains("Checks for read_1"));
        assert!(text.contains("Q30 bases:"));
        press(&mut app, KeyCode::Char('v'));
        let text = screen(&mut app, 120, 30);
        assert!(text.contains("Status"));
        assert!(text.contains("Mean Q"));
        press(&mut app, KeyCode::Char('v'));
        let text = screen(&mut app, 120, 30);
        assert!(text.contains("scaled per column"));
        press(&mut app, KeyCode::Char('c'));
        let text = screen(&mut app, 120, 30);
        assert!(text.contains("Checks for read_1"));
        assert!(text.contains("80% or higher"));
        press(&mut app, KeyCode::Esc);
        press(&mut app, KeyCode::Char('?'));
        assert!(screen(&mut app, 120, 30).contains("Keyboard shortcuts"));
    }

    #[test]
    fn test_render_tabs() {
        let mut app = app();
        press(&mut app, KeyCode::Char('2'));
        let text = screen(&mut app, 120, 40);
        assert!(text.contains("Per-base quality: read_1"));
        assert!(text.contains("Per-read quality"));
        // Too short for both charts, so one shows at a time.
        let text = screen(&mut app, 120, 20);
        assert!(text.contains("1 of 2, n p"));
        press(&mut app, KeyCode::Char('n'));
        assert!(screen(&mut app, 120, 20).contains("Per-read quality"));
        press(&mut app, KeyCode::Char('3'));
        let text = screen(&mut app, 120, 50);
        assert!(text.contains("GC content: read_1"));
        assert!(text.contains("Base composition"));
        assert!(text.contains("N content"));
        press(&mut app, KeyCode::Char('5'));
        assert!(screen(&mut app, 120, 30).contains("repeat another read"));
        press(&mut app, KeyCode::Char('6'));
        let text = screen(&mut app, 120, 30);
        assert!(text.contains("Adapter content: read_1"));
        assert!(text.contains("No adapters found."));
        assert!(!text.contains("Nextera"));
        press(&mut app, KeyCode::Char('7'));
        assert!(screen(&mut app, 120, 30).contains("No overrepresented sequences."));
        press(&mut app, KeyCode::Char(']'));
        assert!(screen(&mut app, 120, 30).contains("Overrepresented sequences: read_2"));
    }

    #[test]
    fn test_render_detected_adapters_only() {
        let mut app = app();
        let report = &mut app.samples[0].report;
        let positions = report.positions.len();
        assert!(positions > 0);
        report.adapters[1].cumulative_pct = vec![25.0; positions];
        press(&mut app, KeyCode::Char('6'));
        let text = screen(&mut app, 120, 30);
        assert!(text.contains("Nextera"));
        assert!(!text.contains("Illumina Universal"));
        assert!(!text.contains("PolyG"));
        assert!(!text.contains("No adapters found."));
    }

    #[test]
    fn test_render_many_samples() {
        let names: Vec<String> = (1..=12).map(|i| format!("s{i}")).collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let mut samples = super::super::metric::test::samples(&names, &[10; 12], &[90.0; 12]);
        for (i, sample) in samples.iter_mut().enumerate() {
            sample.report.read_quality_distribution = vec![0, i as u64, 10];
        }
        samples[11].report.read_quality_distribution = vec![50, 0, 0];
        let mut app = App::new(
            samples,
            String::from("read-report.json"),
            Theme::Light,
            Colormap::Viridis,
        );
        press(&mut app, KeyCode::Char('2'));
        let text = screen(&mut app, 120, 40);
        assert!(text.contains("b band or heatmap"));
        assert!(text.contains("Outliers"));
        assert!(text.contains("Reads (%)"));
        press(&mut app, KeyCode::Char('b'));
        let text = screen(&mut app, 120, 40);
        assert!(text.contains("as a row"));
        assert!(text.contains(HEAT));
    }

    #[test]
    fn test_render_cohort_and_relative_toggle() {
        let r1 = segul_core::stats::fastq::FastqAnalyzer::new(
            std::path::Path::new("tests/files/raw/read_1.fastq"),
            segul_core::helper::types::PhredOffset::Auto,
            true,
            1,
        )
        .analyze()
        .unwrap();
        let r2 = segul_core::stats::fastq::FastqAnalyzer::new(
            std::path::Path::new("tests/files/raw/read_2.fastq"),
            segul_core::helper::types::PhredOffset::Auto,
            true,
            1,
        )
        .analyze()
        .unwrap();
        let report = segul_core::stats::fastq::report::ReadReport::from_samples(
            vec![r1, r2],
            segul_core::stats::fastq::qc::QcProfile::Amplicon,
        );
        let qc_profile = report.qc_profile;
        let pairs = report.pairs.clone();
        let cohort = report.cohort.clone();
        let samples = super::super::metric::samples_with_reads(report);
        let mut app = App::new(
            samples,
            String::from("read-report.json"),
            Theme::Dark,
            Colormap::Viridis,
        )
        .with_report_meta(qc_profile, pairs, cohort);
        press(&mut app, KeyCode::Char('2'));
        press(&mut app, KeyCode::Char('r'));
        let text = screen(&mut app, 120, 40);
        assert!(text.contains("Relative-position quality: read_1"));
        assert!(text.contains("Expected errors per read: read_1"));
        press(&mut app, KeyCode::Char('4'));
        let text = screen(&mut app, 120, 40);
        assert!(text.contains("Quality by read length: read_1"));
        press(&mut app, KeyCode::Char('8'));
        let text = screen(&mut app, 120, 30);
        assert!(text.contains("Cohort depth balance"));
        assert!(text.contains("Paired-end R1/R2 consistency"));
        assert!(text.contains("Amplicon / Capture"));
    }

    #[test]
    fn test_axis_number() {
        assert_eq!(axis_number(4_100_000.0), "4.1M");
        assert_eq!(axis_number(28.0), "28");
        assert_eq!(axis_number(0.25), "0.2");
    }
}
