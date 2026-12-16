//! The scale bar, axis units, and timescale of the tree viewer.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use segul_core::core::tree::view::TreeScale;
use segul_core::timescale::Rank;

use super::super::timescale::{MENU, MenuItem};
use super::super::units::{BarValues, UnitChoice, age_symbol, duration_symbol};
use super::{
    App, MIN_BAND_COLUMNS, Overlay, SCALE_MENU, ScaleBarAlign, ScaleBarLabel, ScaleMenuItem,
    TextField, decimals_note, length_decimals, next_decimals, next_round, nice_step, number_text,
    on_off, step_cycle,
};

impl<'a> App<'a> {
    pub(super) fn open_timescale(&mut self) {
        if !self.timescale.is_loaded() {
            self.message = Some(String::from("Timescale is off"));
            return;
        }
        self.overlay = Overlay::Timescale(0);
        if !self.view.has_heights() {
            self.message = Some(String::from("Timescale bands need a dated tree"));
        } else if self.scale != TreeScale::Height {
            self.message = Some(String::from(
                "Timescale bands show with node ages (Ctrl+K S)",
            ));
        }
    }

    pub(super) fn handle_timescale_key(&mut self, key: KeyEvent) {
        let Overlay::Timescale(index) = self.overlay else {
            return;
        };
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => self.overlay = Overlay::None,
            KeyCode::Char('g') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.overlay = Overlay::None
            }
            KeyCode::Up => self.overlay = Overlay::Timescale(index.saturating_sub(1)),
            KeyCode::Down => self.overlay = Overlay::Timescale((index + 1).min(MENU.len() - 1)),
            KeyCode::Char(' ') | KeyCode::Enter | KeyCode::Left | KeyCode::Right => {
                self.apply_timescale_item(MENU[index])
            }
            KeyCode::Char('y' | 'Y' | 'c' | 'C') => self.copy_citation(),
            _ => (),
        }
    }

    pub(super) fn apply_timescale_item(&mut self, item: MenuItem) {
        let timescale = &mut self.timescale;
        match item {
            MenuItem::TipAge => {
                self.overlay = Overlay::Text {
                    field: TextField::TipAge,
                    input: number_text(timescale.age.tip_age_ma),
                }
            }
            MenuItem::Show => timescale.show = !timescale.show,
            MenuItem::Shading => timescale.shading = !timescale.shading,
            MenuItem::Theme => timescale.set_theme(timescale.theme.next()),
            MenuItem::Unit => timescale.cycle_unit(),
            MenuItem::Auto => timescale.ranks = segul_core::timescale::band::RankSelection::Auto,
            MenuItem::Rank(rank) => timescale.ranks.toggle(rank),
        }
    }

    pub(super) fn handle_scale_bar_key(&mut self, key: KeyEvent) {
        let Overlay::ScaleBar(index) = self.overlay else {
            return;
        };
        let item = SCALE_MENU[index];
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => self.overlay = Overlay::None,
            KeyCode::Up => self.overlay = Overlay::ScaleBar(index.saturating_sub(1)),
            KeyCode::Down => {
                self.overlay = Overlay::ScaleBar((index + 1).min(SCALE_MENU.len() - 1))
            }
            // ← and → step the length; Enter types one.
            KeyCode::Enter if item == ScaleMenuItem::Length => {
                let input = match self.scale_bar_length {
                    Some(length) => number_text(length),
                    None => String::new(),
                };
                self.overlay = Overlay::Text {
                    field: TextField::BarLength,
                    input,
                };
            }
            KeyCode::Char(' ') | KeyCode::Enter | KeyCode::Right => {
                self.apply_scale_item(item, true)
            }
            KeyCode::Left => self.apply_scale_item(item, false),
            KeyCode::Char('+' | '=') => self.step_scale_bar(true),
            KeyCode::Char('-' | '_') => self.step_scale_bar(false),
            KeyCode::Char('0') => self.reset_scale_bar_length(),
            _ => (),
        }
    }

    /// Changes a scale bar setting; `forward` is false for ← in the menu,
    /// which shortens the bar.
    pub(in crate::cli::view::tree) fn apply_scale_item(
        &mut self,
        item: ScaleMenuItem,
        forward: bool,
    ) {
        match item {
            ScaleMenuItem::Show => {
                self.show_scale_bar = !self.show_scale_bar;
                self.message = Some(on_off("Scale bar", self.show_scale_bar));
            }
            ScaleMenuItem::Values => {
                let view = &self.view;
                self.scale_bar_values =
                    step_cycle(self.scale_bar_values, forward, |v| v.next(view));
                // A length set in the old values means something else now.
                self.scale_bar_length = None;
                self.message = Some(format!(
                    "Scale bar measures {}",
                    self.scale_bar_values.label()
                ));
            }
            ScaleMenuItem::Unit => {
                let unit = std::mem::take(&mut self.scale_bar_unit);
                self.scale_bar_unit = step_cycle(unit, forward, UnitChoice::next);
                self.message = Some(format!(
                    "Scale bar unit: {}",
                    self.scale_bar_unit.label(self.scale_bar_auto_unit())
                ));
            }
            ScaleMenuItem::AxisUnit => {
                let unit = std::mem::take(&mut self.axis_unit);
                self.axis_unit = step_cycle(unit, forward, UnitChoice::next);
                self.message = Some(format!(
                    "Axis unit: {}",
                    self.axis_unit.label(self.axis_auto_unit())
                ));
            }
            ScaleMenuItem::CustomUnit => {
                self.overlay = Overlay::UnitText {
                    is_axis: false,
                    input: self.scale_bar_unit.custom_text(),
                }
            }
            ScaleMenuItem::CustomAxisUnit => {
                self.overlay = Overlay::UnitText {
                    is_axis: true,
                    input: self.axis_unit.custom_text(),
                }
            }
            ScaleMenuItem::Length => self.step_scale_bar(forward),
            ScaleMenuItem::Decimals => {
                self.scale_bar_decimals =
                    step_cycle(self.scale_bar_decimals, forward, |d| next_decimals(*d));
                self.message = Some(decimals_note("Scale bar", self.scale_bar_decimals));
            }
            ScaleMenuItem::Label => self.cycle_scale_bar_label(forward),
            ScaleMenuItem::Place => {
                self.scale_bar_top = !self.scale_bar_top;
                self.message = Some(String::from(if self.scale_bar_top {
                    "Scale bar above the tree"
                } else {
                    "Scale bar below the tree"
                }));
            }
            ScaleMenuItem::Align => {
                self.scale_bar_align = step_cycle(self.scale_bar_align, forward, |a| match a {
                    ScaleBarAlign::Left => ScaleBarAlign::Center,
                    ScaleBarAlign::Center => ScaleBarAlign::Right,
                    ScaleBarAlign::Right => ScaleBarAlign::Left,
                });
                self.message = Some(format!(
                    "Scale bar on the {}",
                    match self.scale_bar_align {
                        ScaleBarAlign::Left => "left",
                        ScaleBarAlign::Center => "center",
                        ScaleBarAlign::Right => "right",
                    }
                ));
            }
            ScaleMenuItem::Ends => {
                self.scale_bar_ends = !self.scale_bar_ends;
                self.message = Some(on_off("Scale bar end marks", self.scale_bar_ends));
            }
        }
    }

    // Typing a custom unit; Enter saves it, an empty one goes back to
    // auto, and Esc returns to the menu unchanged.
    pub(super) fn handle_unit_text_key(&mut self, key: KeyEvent) {
        let Overlay::UnitText { is_axis, input } = &mut self.overlay else {
            return;
        };
        let is_axis = *is_axis;
        let item = if is_axis {
            ScaleMenuItem::CustomAxisUnit
        } else {
            ScaleMenuItem::CustomUnit
        };
        let menu = Overlay::ScaleBar(SCALE_MENU.iter().position(|i| *i == item).unwrap_or(0));
        match key.code {
            KeyCode::Esc => self.overlay = menu,
            KeyCode::Enter => {
                let unit = UnitChoice::parse(input);
                let auto = if is_axis {
                    self.axis_auto_unit()
                } else {
                    self.scale_bar_auto_unit()
                };
                let label = unit.label(auto);
                if is_axis {
                    self.axis_unit = unit;
                    self.message = Some(format!("Axis unit: {label}"));
                } else {
                    self.scale_bar_unit = unit;
                    self.message = Some(format!("Scale bar unit: {label}"));
                }
                self.overlay = menu;
            }
            KeyCode::Backspace => {
                input.pop();
            }
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => input.push(c),
            _ => (),
        }
    }

    /// Values the scale bar measures now: the chosen ones, or the tree's
    /// own when this tree lacks them.
    pub(in crate::cli::view::tree) fn scale_bar_values_in_use(&self) -> BarValues {
        match self.scale_bar_values.ratio(self.scale, &self.view) {
            Some(_) => self.scale_bar_values,
            None => BarValues::MatchTree,
        }
    }

    /// Scale bar values per drawn unit; 1 when the bar matches the tree.
    pub(super) fn scale_bar_ratio(&self) -> f64 {
        self.scale_bar_values
            .ratio(self.scale, &self.view)
            .filter(|r| r.is_finite() && *r > 0.0)
            .unwrap_or(1.0)
    }

    /// Whether the scale bar measures other values than the axis, so its
    /// length is only approximate.
    pub(in crate::cli::view::tree) fn is_scale_bar_approximate(&self) -> bool {
        (self.scale_bar_ratio() - 1.0).abs() > 1e-9
    }

    /// Time units for dated trees, whose branch lengths are times too.
    pub(in crate::cli::view::tree) fn scale_bar_auto_unit(&self) -> Option<&'static str> {
        self.view
            .has_heights()
            .then(|| duration_symbol(self.timescale.age.unit))
    }

    /// Ages for dated trees drawn by node age, durations for dated trees
    /// drawn by length, and none for undated trees.
    pub(in crate::cli::view::tree) fn axis_auto_unit(&self) -> Option<&'static str> {
        if !self.view.has_heights() {
            return None;
        }
        let unit = self.timescale.age.unit;
        Some(match self.scale {
            TreeScale::Height => age_symbol(unit),
            _ => duration_symbol(unit),
        })
    }

    pub(in crate::cli::view::tree) fn scale_bar_unit_text(&self) -> Option<String> {
        self.scale_bar_unit.resolve(self.scale_bar_auto_unit())
    }

    pub(in crate::cli::view::tree) fn axis_unit_text(&self) -> Option<String> {
        if self.scale == TreeScale::Cladogram {
            return None;
        }
        self.axis_unit.resolve(self.axis_auto_unit())
    }

    pub(super) fn reset_scale_bar_length(&mut self) {
        self.scale_bar_length = None;
        self.message = Some(String::from("Scale bar length: auto"));
    }

    pub(super) fn copy_citation(&mut self) {
        if let Some(loaded) = &self.timescale.chart {
            self.clipboard = Some(loaded.chart.cite());
            self.message = Some(String::from("Copied timescale citation"));
        }
    }

    /// Whether timescale bands are drawn: a chart is loaded and shown, and
    /// the tree is drawn by node age.
    pub(in crate::cli::view::tree) fn timescale_active(&self) -> bool {
        self.timescale.is_loaded()
            && self.timescale.show
            && self.scale == TreeScale::Height
            && self.view.has_heights()
    }

    /// Position across at canvas column `col`; the inverse of [`Self::column`].
    pub(in crate::cli::view::tree) fn x_at(&self, col: f64) -> f64 {
        let (lo, hi) = self.x_bounds();
        let usable = self.virtual_cols().saturating_sub(2).max(1) as f64;
        lo + (col + self.left_col as f64 - 1.0) / usable * (hi - lo)
    }

    /// Age in Ma at canvas column `col`, or `None` past the youngest tip.
    pub(in crate::cli::view::tree) fn age_ma_at(&self, col: usize) -> Option<f64> {
        let (lo, hi) = self.x_bounds();
        let usable = self.virtual_cols().saturating_sub(2).max(1) as f64;
        let age = self.view.age_at(self.x_at(col as f64));
        // Half a column of slack, so the tips' column still gets a band.
        let slack = (hi - lo) / usable / 2.0;
        (age >= -slack).then(|| self.timescale.age.to_ma(age.max(0.0)))
    }

    /// Ranks drawn as band rows, coarse to fine. Empty when bands are off.
    pub(in crate::cli::view::tree) fn timescale_ranks(&self) -> Vec<Rank> {
        let Some(loaded) = self
            .timescale
            .chart
            .as_ref()
            .filter(|_| self.timescale_active())
        else {
            return Vec::new();
        };
        let ages: Vec<f64> = (0..self.canvas_cols)
            .filter_map(|col| self.age_ma_at(col))
            .collect();
        let young = ages.iter().copied().fold(f64::INFINITY, f64::min);
        let old = ages.iter().copied().fold(0.0, f64::max);
        if ages.is_empty() {
            return Vec::new();
        }
        self.timescale.ranks.resolve(
            &loaded.chart,
            young,
            old,
            ages.len() as f64,
            MIN_BAND_COLUMNS,
        )
    }

    /// Interval id and name of `rank` at canvas column `col`.
    pub(in crate::cli::view::tree) fn interval_at_col(
        &self,
        col: usize,
        rank: Rank,
    ) -> Option<(&str, &str)> {
        let chart = &self.timescale.chart.as_ref()?.chart;
        let age = self.age_ma_at(col)?;
        chart
            .interval_at(rank, age)
            .map(|i| (i.id.as_str(), i.name.as_str()))
    }

    /// Tree units per canvas column at the current zoom, or `None` for
    /// cladograms and trees without a width.
    pub(in crate::cli::view::tree) fn units_per_col(&self) -> Option<f64> {
        if self.scale == TreeScale::Cladogram {
            return None;
        }
        let (lo, hi) = self.x_bounds();
        let usable = self.virtual_cols().saturating_sub(2).max(1) as f64;
        let per_col = (hi - lo) / usable;
        (per_col > 0.0 && per_col.is_finite()).then_some(per_col)
    }

    /// Scale bar values per canvas column, or `None` for cladograms.
    pub(in crate::cli::view::tree) fn bar_units_per_col(&self) -> Option<f64> {
        Some(self.units_per_col()? * self.scale_bar_ratio())
    }

    /// Scale bar length in its own values: the one set, or a round length
    /// about a fifth of the tree wide.
    pub(in crate::cli::view::tree) fn scale_bar_length(&self) -> Option<f64> {
        let per_col = self.bar_units_per_col()?;
        Some(
            self.scale_bar_length
                .unwrap_or_else(|| nice_step(per_col * self.tree_cols() as f64 / 5.0)),
        )
    }

    // Steps the scale bar length through round 1, 2, and 5 lengths.
    pub(super) fn step_scale_bar(&mut self, longer: bool) {
        let Some(length) = self.scale_bar_length() else {
            self.message = Some(String::from("Cladograms have no scale bar"));
            return;
        };
        let next = next_round(length, longer);
        self.scale_bar_length = Some(next);
        self.show_scale_bar = true;
        let unit = self
            .scale_bar_unit_text()
            .map(|u| format!(" {u}"))
            .unwrap_or_default();
        self.message = Some(format!(
            "Scale bar length: {next:.*}{unit}",
            length_decimals(next)
        ));
    }

    // Length right of the scale bar, centered above it, or below it.
    // Top ruler, then rulers above and below, then none.
    pub(super) fn cycle_rulers(&mut self) {
        (self.top_ruler, self.bottom_ruler) = match (self.top_ruler, self.bottom_ruler) {
            (true, false) => (true, true),
            (true, true) => (false, false),
            _ => (true, false),
        };
        self.message = Some(String::from(match (self.top_ruler, self.bottom_ruler) {
            (true, false) => "Ruler above the tree",
            (true, true) => "Rulers above and below the tree",
            _ => "Rulers off",
        }));
    }

    pub(super) fn cycle_scale_bar_label(&mut self, forward: bool) {
        self.scale_bar_label = step_cycle(self.scale_bar_label, forward, |l| match l {
            ScaleBarLabel::Right => ScaleBarLabel::Above,
            ScaleBarLabel::Above => ScaleBarLabel::Below,
            ScaleBarLabel::Below => ScaleBarLabel::Right,
        });
        self.message = Some(String::from(match self.scale_bar_label {
            ScaleBarLabel::Right => "Scale bar length on the right",
            ScaleBarLabel::Above => "Scale bar length above",
            ScaleBarLabel::Below => "Scale bar length below",
        }));
    }
}
