//! Geologic timescale bands under dated trees.
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};
use std::thread;

use segul_core::timescale::band::{AgeScale, AgeUnit, RankSelection};
use segul_core::timescale::theme::{ChartColors, TimescaleTheme};
use segul_core::timescale::update::{self, UpdateOutcome};
use segul_core::timescale::{ChartMode, LoadedChart, Rank};

/// Entries in the timescale menu, in order.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum MenuItem {
    Show,
    Shading,
    Theme,
    Unit,
    TipAge,
    Auto,
    Rank(Rank),
}

pub(super) const MENU: [MenuItem; 13] = [
    MenuItem::Show,
    MenuItem::Shading,
    MenuItem::Theme,
    MenuItem::Unit,
    MenuItem::TipAge,
    MenuItem::Auto,
    MenuItem::Rank(Rank::SuperEon),
    MenuItem::Rank(Rank::Eon),
    MenuItem::Rank(Rank::Era),
    MenuItem::Rank(Rank::Period),
    MenuItem::Rank(Rank::SubPeriod),
    MenuItem::Rank(Rank::Epoch),
    MenuItem::Rank(Rank::Age),
];

/// Timescale settings and the loaded chart.
pub(super) struct TimescaleState {
    /// `None` when the timescale is turned off.
    pub(super) chart: Option<LoadedChart>,
    pub(super) show: bool,
    /// Faint columns behind the tree for the finest band.
    pub(super) shading: bool,
    pub(super) theme: TimescaleTheme,
    pub(super) colors: Option<ChartColors>,
    pub(super) ranks: RankSelection,
    pub(super) age: AgeScale,
    // Folder of the downloaded chart, for auto updates.
    cache_dir: Option<PathBuf>,
    updater: Option<Receiver<anyhow::Result<UpdateOutcome>>>,
}

impl TimescaleState {
    pub(super) fn off() -> Self {
        Self {
            chart: None,
            show: false,
            shading: false,
            theme: TimescaleTheme::default(),
            colors: None,
            ranks: RankSelection::Auto,
            age: AgeScale::default(),
            cache_dir: None,
            updater: None,
        }
    }

    pub(super) fn new(
        chart: LoadedChart,
        theme: TimescaleTheme,
        ranks: RankSelection,
        age: AgeScale,
        cache_dir: Option<PathBuf>,
    ) -> Self {
        let colors = ChartColors::new(&chart.chart, theme);
        Self {
            chart: Some(chart),
            show: true,
            shading: false,
            theme,
            colors: Some(colors),
            ranks,
            age,
            cache_dir,
            updater: None,
        }
    }

    pub(super) fn is_loaded(&self) -> bool {
        self.chart.is_some()
    }

    /// Short version note for the status bar, such as `ICS v2026-06.9`.
    pub(super) fn version_note(&self) -> Option<String> {
        self.chart
            .as_ref()
            .map(|c| format!("ICS {}", c.chart.source.release))
    }

    pub(super) fn set_theme(&mut self, theme: TimescaleTheme) {
        self.theme = theme;
        self.colors = self
            .chart
            .as_ref()
            .map(|c| ChartColors::new(&c.chart, theme));
    }

    pub(super) fn cycle_unit(&mut self) {
        let units = AgeUnit::all();
        let index = units.iter().position(|u| *u == self.age.unit).unwrap_or(0);
        self.age.unit = units[(index + 1) % units.len()];
    }

    /// Checks ICS for a newer chart in the background, at most once a week.
    pub(super) fn start_update(&mut self) {
        let Some(cache_dir) = self.cache_dir.clone() else {
            return;
        };
        if !update::is_check_due(&cache_dir) {
            return;
        }
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let _ = tx.send(update::update_cache_blocking(&cache_dir, false));
        });
        self.updater = Some(rx);
    }

    pub(super) fn is_updating(&self) -> bool {
        self.updater.is_some()
    }

    /// Switches to a newly downloaded chart. Returns a note for the status bar.
    pub(super) fn poll_update(&mut self) -> Option<String> {
        let rx = self.updater.as_ref()?;
        let result = match rx.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return None,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.updater = None;
                return None;
            }
        };
        self.updater = None;
        match result {
            Ok(UpdateOutcome::Updated { release, .. }) => {
                let loaded = segul_core::timescale::resolve_chart(
                    &ChartMode::Auto,
                    self.cache_dir.as_deref(),
                );
                if let Ok(loaded) = loaded {
                    self.colors = Some(ChartColors::new(&loaded.chart, self.theme));
                    self.chart = Some(loaded);
                }
                Some(format!("Timescale updated to {release}"))
            }
            // Offline or up to date: keep the current chart quietly.
            Ok(UpdateOutcome::UpToDate { .. }) | Err(_) => None,
        }
    }
}
