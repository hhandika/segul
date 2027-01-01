//! Trim panel of edit mode: try trimming criteria on the open alignment and
//! see which sites go before removing them.

use std::path::Path;

use crossterm::event::{KeyCode, KeyEvent};
use segul_core::report::spec::AlignTrimCriterion;
use segul_core::report::stats::TrimSiteStats;

use crate::cli::view::count;
use crate::core::align::trim::{SiteRecord, TrimOptions, TrimPlan, site_stats};

use super::app::{App, Overlay};

// Step of the percentages changed with the arrow keys.
const PERCENT_STEP: u8 = 5;
const MIN_SHARED_STATES: usize = 2;
const MAX_SHARED_STATES: usize = 20;

/// Lines of the panel, criteria first, in the order of `segul align trim`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum TrimRow {
    MissingData,
    AutoGap,
    ParsInf,
    Singletons,
    Entropy,
    Codon,
    EndsOnly,
    MinBlock,
}

impl TrimRow {
    pub(super) const ALL: [Self; 8] = [
        Self::MissingData,
        Self::AutoGap,
        Self::ParsInf,
        Self::Singletons,
        Self::Entropy,
        Self::Codon,
        Self::EndsOnly,
        Self::MinBlock,
    ];

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::MissingData => "Missing data",
            Self::AutoGap => "Gap cutoff",
            Self::ParsInf => "Informative",
            Self::Singletons => "No singletons",
            Self::Entropy => "Entropy",
            Self::Codon => "Whole codons",
            Self::EndsOnly => "Ends only",
            Self::MinBlock => "Shortest block",
        }
    }
}

/// Choices in the panel, kept after it closes.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct TrimSettings {
    enabled: [bool; TrimRow::ALL.len()],
    missing_percent: u8,
    entropy_percent: u8,
    shared_states: usize,
    min_block: usize,
}

impl Default for TrimSettings {
    fn default() -> Self {
        let mut settings = Self {
            enabled: [false; TrimRow::ALL.len()],
            missing_percent: 50,
            entropy_percent: 50,
            shared_states: MIN_SHARED_STATES,
            min_block: 10,
        };
        settings.enabled[TrimRow::MissingData as usize] = true;
        settings
    }
}

impl TrimSettings {
    pub(super) fn is_on(&self, row: TrimRow) -> bool {
        self.enabled[row as usize]
    }

    /// Value shown next to a line, for lines that have one.
    pub(super) fn value(&self, row: TrimRow) -> String {
        match row {
            TrimRow::MissingData => format!("≤ {}%", self.missing_percent),
            TrimRow::Entropy => format!("≤ {}", share(self.entropy_percent)),
            TrimRow::ParsInf => format!("≥ {} states", self.shared_states),
            TrimRow::MinBlock => format!("≥ {} sites", self.min_block),
            _ => String::new(),
        }
    }

    pub(super) fn options(&self) -> TrimOptions {
        let criteria = TrimRow::ALL
            .into_iter()
            .filter(|&row| self.is_on(row))
            .filter_map(|row| match row {
                TrimRow::MissingData => Some(AlignTrimCriterion::MissingData {
                    max_missing: share(self.missing_percent),
                }),
                TrimRow::AutoGap => Some(AlignTrimCriterion::AutoGap),
                TrimRow::ParsInf => Some(AlignTrimCriterion::ParsInf {
                    min_pars_inf: self.shared_states,
                }),
                TrimRow::Singletons => Some(AlignTrimCriterion::Singletons),
                TrimRow::Entropy => Some(AlignTrimCriterion::Entropy {
                    max_entropy: share(self.entropy_percent),
                    window: 0,
                }),
                TrimRow::Codon | TrimRow::EndsOnly | TrimRow::MinBlock => None,
            })
            .collect();
        TrimOptions {
            criteria,
            codon: self.is_on(TrimRow::Codon),
            ends_only: self.is_on(TrimRow::EndsOnly),
            min_block: self.is_on(TrimRow::MinBlock).then_some(self.min_block),
            save_removed: false,
        }
    }

    /// Options of `segul align trim` that do the same.
    pub(super) fn arguments(&self) -> String {
        let arguments: Vec<String> = TrimRow::ALL
            .into_iter()
            .filter(|&row| self.is_on(row))
            .map(|row| match row {
                TrimRow::MissingData => {
                    format!("--missing-data {}", share(self.missing_percent))
                }
                TrimRow::AutoGap => String::from("--auto-gap"),
                TrimRow::ParsInf => format!("--pinf {}", self.shared_states),
                TrimRow::Singletons => String::from("--remove-singletons"),
                TrimRow::Entropy => format!("--entropy {}", share(self.entropy_percent)),
                TrimRow::Codon => String::from("--codon"),
                TrimRow::EndsOnly => String::from("--ends-only"),
                TrimRow::MinBlock => format!("--min-block {}", self.min_block),
            })
            .collect();
        arguments.join(" ")
    }

    fn toggle(&mut self, row: TrimRow) {
        let is_on = !self.is_on(row);
        self.enabled[row as usize] = is_on;
        // These two exclude each other.
        match row {
            TrimRow::EndsOnly if is_on => self.enabled[TrimRow::MinBlock as usize] = false,
            TrimRow::MinBlock if is_on => self.enabled[TrimRow::EndsOnly as usize] = false,
            _ => (),
        }
    }

    // Changes the value of a line by one step, and turns the line on.
    fn step(&mut self, row: TrimRow, up: bool) {
        let percent = |value: u8| match up {
            true => (value + PERCENT_STEP).min(100),
            false => value.saturating_sub(PERCENT_STEP),
        };
        let number = |value: usize| {
            if up {
                value + 1
            } else {
                value.saturating_sub(1)
            }
        };
        match row {
            TrimRow::MissingData => self.missing_percent = percent(self.missing_percent),
            TrimRow::Entropy => self.entropy_percent = percent(self.entropy_percent),
            TrimRow::ParsInf => {
                self.shared_states =
                    number(self.shared_states).clamp(MIN_SHARED_STATES, MAX_SHARED_STATES);
            }
            TrimRow::MinBlock => self.min_block = number(self.min_block).max(1),
            _ => return,
        }
        if !self.is_on(row) {
            self.toggle(row);
        }
    }
}

/// The open trim panel and what it would remove.
#[derive(Debug, PartialEq)]
pub(super) struct TrimPanel {
    pub(super) index: usize,
    pub(super) settings: TrimSettings,
    /// Sites to remove, or why nothing can be removed.
    pub(super) plan: Result<TrimPlan, String>,
    pub(super) before: TrimSiteStats,
    pub(super) after: TrimSiteStats,
    sites: Vec<SiteRecord>,
    // Partitions that each start a new reading frame.
    codon_blocks: Vec<(usize, usize)>,
    ntax: usize,
    is_dna: bool,
}

impl TrimPanel {
    fn update(&mut self) {
        self.plan = self
            .settings
            .options()
            .plan(&self.sites, self.ntax, self.is_dna, &self.codon_blocks)
            .map_err(|e| e.to_string());
        self.after = match &self.plan {
            Ok(plan) => plan.stats_after(&self.sites, self.ntax, self.is_dna),
            Err(_) => self.before.clone(),
        };
    }
}

impl App<'_> {
    /// Opens the trim panel on the alignment as it is now.
    pub(super) fn start_trim(&mut self) {
        let sites = match self.view.site_records() {
            Ok(sites) => sites,
            Err(e) => {
                self.message = Some(e.to_string());
                return;
            }
        };
        let (ntax, is_dna) = (self.view.rows(), self.view.is_dna());
        let before = site_stats(&sites, ntax, is_dna);
        let mut panel = TrimPanel {
            index: 0,
            settings: self.trim_settings.clone(),
            plan: Err(String::new()),
            after: before.clone(),
            before,
            sites,
            codon_blocks: self
                .partitions
                .iter()
                .flat_map(|track| track.blocks.iter().map(|b| (b.start, b.end)))
                .collect(),
            ntax,
            is_dna,
        };
        panel.update();
        self.site_mark = None;
        self.overlay = Overlay::Trim(Box::new(panel));
    }

    pub(super) fn trim_panel(&self) -> Option<&TrimPanel> {
        match &self.overlay {
            Overlay::Trim(panel) => Some(panel),
            _ => None,
        }
    }

    pub(super) fn handle_trim_key(&mut self, key: KeyEvent) {
        let Overlay::Trim(panel) = &mut self.overlay else {
            return;
        };
        let rows = TrimRow::ALL.len();
        let row = TrimRow::ALL[panel.index];
        match key.code {
            KeyCode::Esc => self.overlay = Overlay::None,
            KeyCode::Enter => self.apply_trim(),
            KeyCode::Up => panel.index = (panel.index + rows - 1) % rows,
            KeyCode::Down => panel.index = (panel.index + 1) % rows,
            KeyCode::Char(' ') => {
                panel.settings.toggle(row);
                panel.update();
            }
            KeyCode::Left | KeyCode::Right => {
                panel.settings.step(row, key.code == KeyCode::Right);
                panel.update();
            }
            KeyCode::Char('c') => {
                let arguments = panel.settings.arguments();
                self.clipboard = Some(self.trim_command(&arguments));
                self.message = Some(String::from("Copied the command"));
            }
            // Look around with the panel open.
            KeyCode::Char('[' | ']' | '{' | '}')
            | KeyCode::PageUp
            | KeyCode::PageDown
            | KeyCode::Home
            | KeyCode::End => self.handle_view_key(key),
            _ => (),
        }
        if let Overlay::Trim(panel) = &self.overlay {
            self.trim_settings = panel.settings.clone();
        }
    }

    fn apply_trim(&mut self) {
        let Overlay::Trim(panel) = &self.overlay else {
            return;
        };
        let Ok(plan) = &panel.plan else {
            return;
        };
        if plan.removed.is_empty() {
            self.message = Some(String::from("No sites to remove"));
            return;
        }
        let site = plan.kept_before(self.site);
        let options = panel.settings.options();
        match self.view.apply_trim_with(plan, &options) {
            Ok(removed) => {
                self.overlay = Overlay::None;
                self.site = site;
                self.after_edit(format!("Trimmed {} sites", count(removed)));
            }
            Err(e) => self.message = Some(e.to_string()),
        }
    }

    // The command that trims every open file the same way.
    fn trim_command(&self, arguments: &str) -> String {
        let parent = self.path().parent();
        let is_one_folder = self.files.iter().all(|f| f.parent() == parent);
        let input = match parent {
            Some(dir) if self.files.len() > 1 && is_one_folder => {
                let dir = if dir.as_os_str().is_empty() {
                    Path::new(".")
                } else {
                    dir
                };
                format!("-d {}", quoted(dir))
            }
            _ => format!("-i {}", quoted(self.path())),
        };
        let datatype = if self.view.is_dna() {
            ""
        } else {
            " --datatype aa"
        };
        format!("segul align trim {input}{datatype} {arguments}")
    }
}

fn share(percent: u8) -> f64 {
    f64::from(percent) / 100.0
}

// Path for a command line, in quotes when it needs them.
fn quoted(path: &Path) -> String {
    let path = path.display().to_string();
    let is_plain = |c: char| c.is_alphanumeric() || "/\\._-:+".contains(c);
    if path.chars().all(is_plain) {
        path
    } else if cfg!(windows) {
        format!("\"{path}\"")
    } else {
        format!("'{}'", path.replace('\'', r"'\''"))
    }
}

#[cfg(test)]
mod test {
    use std::fs;
    use std::path::PathBuf;

    use crossterm::event::KeyModifiers;
    use tempfile::TempDir;

    use super::*;
    use crate::core::align::trim::{AlignmentTrimming, TrimmingParameters};
    use crate::core::align::view::AlignmentView;
    use crate::helper::types::{DataType, InputFmt, OutputFmt};

    fn press(app: &mut App, code: KeyCode) {
        app.handle_key(KeyEvent::new(code, KeyModifiers::NONE));
    }

    fn open_panel(app: &mut App) {
        for c in ['k', 'p'] {
            app.handle_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL));
        }
    }

    fn app<'a>(files: &'a [PathBuf], datatype: &'a DataType) -> App<'a> {
        let view = AlignmentView::open(&files[0], &InputFmt::Auto, datatype)
            .expect("Failed opening fixture");
        let mut app = App::new(files, &InputFmt::Auto, datatype, view, 100, "1", 0);
        app.toggle_mode();
        app
    }

    #[test]
    fn test_preview_matches_trim() {
        let files = [PathBuf::from("tests/files/gappy/gene_1.nex")];
        for rows in [
            vec![TrimRow::MissingData],
            vec![TrimRow::AutoGap],
            vec![TrimRow::Singletons, TrimRow::MinBlock],
            vec![TrimRow::Entropy, TrimRow::EndsOnly],
        ] {
            let mut app = app(&files, &DataType::Dna);
            app.trim_settings.enabled = [false; 8];
            rows.iter().for_each(|&row| app.trim_settings.toggle(row));
            app.trim_settings.missing_percent = 0;
            app.trim_settings.min_block = 2;
            let options = app.trim_settings.options();

            let dir = TempDir::with_prefix("tui-trim").expect("Failed creating a temp dir");
            AlignmentTrimming::new(
                &files,
                &InputFmt::Auto,
                &DataType::Dna,
                dir.path(),
                &OutputFmt::Nexus,
                &TrimmingParameters::None,
            )
            .with_options(options)
            .trim_with_report()
            .expect("Failed trimming");

            open_panel(&mut app);
            let original = app.view.fasta(&[0, 1]);
            press(&mut app, KeyCode::Enter);
            let output = dir.path().join("trimmed_alignments").join("gene_1.nex");
            if !output.exists() {
                assert!(app.trim_panel().is_some(), "{rows:?}");
                continue;
            }
            let trimmed = AlignmentView::open(&output, &InputFmt::Auto, &DataType::Dna)
                .expect("Failed opening the trimmed alignment");
            let all: Vec<usize> = (0..trimmed.rows()).collect();
            assert_eq!(app.view.fasta(&all), trimmed.fasta(&all), "{rows:?}");
            if app.view.is_edited() {
                press(&mut app, KeyCode::Char('u'));
                assert_eq!(app.view.fasta(&[0, 1]), original);
                assert!(!app.view.is_edited());
            }
        }
    }

    #[test]
    fn test_panel_keys() {
        let files = [PathBuf::from("tests/files/gappy/gene_1.nex")];
        let mut app = app(&files, &DataType::Dna);
        open_panel(&mut app);
        press(&mut app, KeyCode::Left);
        assert_eq!(app.trim_settings.arguments(), "--missing-data 0.45");
        press(&mut app, KeyCode::Up);
        press(&mut app, KeyCode::Right);
        assert!(app.trim_settings.is_on(TrimRow::MinBlock));
        press(&mut app, KeyCode::Up);
        press(&mut app, KeyCode::Char(' '));
        assert_eq!(
            app.trim_settings.arguments(),
            "--missing-data 0.45 --ends-only"
        );
        press(&mut app, KeyCode::Char('c'));
        assert_eq!(
            app.clipboard.as_deref(),
            Some(
                "segul align trim -i tests/files/gappy/gene_1.nex \
                 --missing-data 0.45 --ends-only"
            )
        );
        press(&mut app, KeyCode::Esc);
        assert_eq!(app.overlay, Overlay::None);
        assert!(!app.view.is_edited());
    }

    #[test]
    fn test_trim_everything_is_refused() {
        let dir = TempDir::with_prefix("tui-trim").expect("Failed creating a temp dir");
        let files = [dir.path().join("gaps.fas")];
        fs::write(&files[0], ">a\nA--\n>b\n--C\n").expect("Failed writing a file");
        let mut app = app(&files, &DataType::Dna);
        app.trim_settings.missing_percent = 0;
        open_panel(&mut app);
        press(&mut app, KeyCode::Enter);
        assert!(app.trim_panel().is_some());
        assert_eq!(app.view.length(), 3);
    }

    #[test]
    fn test_unaligned_is_refused() {
        let dir = TempDir::with_prefix("tui-trim").expect("Failed creating a temp dir");
        let files = [dir.path().join("loose.fas")];
        fs::write(&files[0], ">a\nACGT\n>b\nAC\n").expect("Failed writing a file");
        let mut app = app(&files, &DataType::Dna);
        open_panel(&mut app);
        assert!(app.trim_panel().is_none());
        assert!(app.message.is_some());
    }

    #[test]
    fn test_quoted() {
        assert_eq!(quoted(Path::new("a/b-1.fas")), "a/b-1.fas");
        if cfg!(unix) {
            assert_eq!(quoted(Path::new("my $x")), "'my $x'");
        }
    }
}
