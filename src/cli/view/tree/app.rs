//! Viewer state and key bindings.
//!
//! Key bindings follow the alignment viewer. Drawing lives in `ui`; this
//! module only changes state, so it can be tested without a terminal.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::thread;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::{Position, Rect};
use segul_core::core::tree::overview::{OverviewKind, OverviewPlot, overview_kinds};
use segul_core::core::tree::support::{SupportScheme, SupportSource, support_sources};
use segul_core::core::tree::tip_label::{ItalicRule, TipFormat, TipRename};
use segul_core::core::tree::view::{
    Ladder, LayerValue, TreeScale, TreeView, count_trees, read_tree_at,
};
use segul_core::parser::tree::{NodeId, TreeFmt};
use segul_core::timescale::Rank;

use super::compare::CompareState;
use super::layers::Layers;
use super::lines::LineLayout;
use super::symbols::{SYMBOL_MENU, SymbolMenuItem, SymbolState, support_source_label};
use super::timescale::{MENU, MenuItem, TimescaleState};
use super::units::{BarValues, UnitChoice, age_symbol, duration_symbol};

/// Columns per unit of tree width, as multiples of the screen width.
pub(super) const ZOOM_LEVELS: [usize; 7] = [1, 2, 4, 8, 16, 32, 64];
const JUMP_COLUMNS: usize = 10;
/// Columns a click may land from a node and still pick it.
const CLICK_COLUMNS: isize = 2;
const MIN_NAME_WIDTH: u16 = 6;
const MAX_NAME_WIDTH: u16 = 60;
/// Columns each timescale interval needs, on average, for auto divisions.
const MIN_BAND_COLUMNS: f64 = 6.0;

/// Popups and prompts over the tree.
#[derive(Debug, PartialEq)]
pub(super) enum Overlay {
    None,
    Find(String),
    Files {
        query: String,
        index: usize,
    },
    Help,
    /// Find and replace in tip names.
    Replace(ReplaceForm),
    /// Regex for italic text in tip names.
    ItalicPattern(String),
    /// Timescale settings and citation, with the chosen entry.
    Timescale(usize),
    /// Scale bar and axis settings, with the chosen entry.
    ScaleBar(usize),
    /// Custom unit for the scale bar or, with `is_axis`, the axis.
    UnitText {
        is_axis: bool,
        input: String,
    },
    /// Node support symbol and legend settings, with the chosen entry.
    Symbols(usize),
    /// Custom support cutoffs, typed as `WEAK,STRONG`.
    CutoffText(String),
    /// Cutoff to collapse weak branches below.
    CollapseText(String),
    /// A value typed for a menu entry.
    Text {
        field: TextField,
        input: String,
    },
}

/// Menu entries set by typing a value.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum TextField {
    /// Age of the youngest tip in Ma.
    TipAge,
    /// Names of the values in support labels, comma separated.
    ValueNames,
    /// Scale bar length in tree units.
    BarLength,
}

impl TextField {
    /// Prompt shown before the typed text.
    pub(super) fn prompt(&self) -> &'static str {
        match self {
            Self::TipAge => " Youngest tip age (Ma): ",
            Self::ValueNames => " Value names (comma separated): ",
            Self::BarLength => " Scale bar length: ",
        }
    }

    /// What an empty entry does.
    pub(super) fn empty_note(&self) -> &'static str {
        match self {
            Self::TipAge => "empty for 0",
            Self::ValueNames => "empty for guessed names",
            Self::BarLength => "empty for auto",
        }
    }

    // The menu the prompt was opened from, at its entry.
    fn menu(&self) -> Overlay {
        let at = |found: Option<usize>| found.unwrap_or(0);
        match self {
            Self::TipAge => {
                Overlay::Timescale(at(MENU.iter().position(|i| *i == MenuItem::TipAge)))
            }
            Self::ValueNames => Overlay::Symbols(at(SYMBOL_MENU
                .iter()
                .position(|i| *i == SymbolMenuItem::ValueNames))),
            Self::BarLength => Overlay::ScaleBar(at(SCALE_MENU
                .iter()
                .position(|i| *i == ScaleMenuItem::Length))),
        }
    }
}

/// Find and replace prompt for tip names, applied as it is typed.
#[derive(Debug, PartialEq)]
pub(super) struct ReplaceForm {
    pub(super) find: String,
    pub(super) replace: String,
    /// Typing goes to the replace field instead of the find field.
    pub(super) is_replace_field: bool,
    pub(super) is_regex: bool,
    /// Regex replaces all matches, not only the first.
    pub(super) is_all: bool,
    // Rename to go back to on Esc.
    previous: TipRename,
}

impl ReplaceForm {
    fn from_rename(rename: &TipRename) -> Self {
        let (find, replace, is_regex, is_all) = match rename {
            TipRename::None => (String::new(), String::new(), false, true),
            TipRename::Remove(find) => (find.clone(), String::new(), false, true),
            TipRename::Replace(find, to) => (find.clone(), to.clone(), false, true),
            TipRename::RemoveRegex(find, all) => (find.clone(), String::new(), true, *all),
            TipRename::ReplaceRegex(find, to, all) => (find.clone(), to.clone(), true, *all),
        };
        Self {
            find,
            replace,
            is_replace_field: false,
            is_regex,
            is_all,
            previous: rename.clone(),
        }
    }

    /// The rename the fields describe; an empty find clears it.
    pub(super) fn rename(&self) -> TipRename {
        let find = self.find.clone();
        let to = self.replace.clone();
        match (self.find.is_empty(), self.is_regex, to.is_empty()) {
            (true, _, _) => TipRename::None,
            (_, true, true) => TipRename::RemoveRegex(find, self.is_all),
            (_, true, false) => TipRename::ReplaceRegex(find, to, self.is_all),
            (_, false, true) => TipRename::Remove(find),
            (_, false, false) => TipRename::Replace(find, to),
        }
    }
}

/// Where the scale bar shows its length.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum ScaleBarLabel {
    Right,
    Above,
    Below,
}

/// Where the scale bar sits across the view.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum ScaleBarAlign {
    Left,
    Center,
    Right,
}

/// Entries in the scale bar menu, in order.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum ScaleMenuItem {
    Show,
    Values,
    Unit,
    CustomUnit,
    AxisUnit,
    CustomAxisUnit,
    Length,
    Decimals,
    Label,
    Place,
    Align,
    Ends,
}

pub(super) const SCALE_MENU: [ScaleMenuItem; 12] = [
    ScaleMenuItem::Show,
    ScaleMenuItem::Values,
    ScaleMenuItem::Unit,
    ScaleMenuItem::CustomUnit,
    ScaleMenuItem::AxisUnit,
    ScaleMenuItem::CustomAxisUnit,
    ScaleMenuItem::Length,
    ScaleMenuItem::Decimals,
    ScaleMenuItem::Label,
    ScaleMenuItem::Place,
    ScaleMenuItem::Align,
    ScaleMenuItem::Ends,
];

/// Tree width steps, as shares of the fitted width.
const WIDTH_MIN: f64 = 0.5;
const WIDTH_MAX: f64 = 3.0;
const WIDTH_STEP: f64 = 0.25;

/// Canvas lines per row, at most.
const MAX_ROW_LINES: usize = 3;
/// Most decimals the settings cycle through.
const MAX_DECIMALS: usize = 6;

/// What the sidebar lists.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum SidebarTab {
    Trees,
    Clades,
}

/// Screen areas from the last draw, used to place mouse clicks.
#[derive(Debug, Default, Clone)]
pub(super) struct Areas {
    pub(super) canvas: Rect,
    pub(super) overview: Rect,
    /// Inside of the sidebar border.
    pub(super) sidebar: Rect,
    /// Layer bar entries and the slot each toggles.
    pub(super) layers: Vec<(Rect, usize)>,
    /// The canvas is drawn mirrored, with the root on the right.
    pub(super) mirrored: bool,
    /// Canvas of the other tree when two are side by side.
    pub(super) other: Rect,
}

pub(super) struct App<'a> {
    pub(super) files: &'a [PathBuf],
    pub(super) file_index: usize,
    input_fmt: TreeFmt,
    pub(super) view: TreeView,
    pub(super) layers: Layers,
    /// Zero-based tree in the file.
    pub(super) tree_index: usize,
    /// Trees in the file, once counted.
    pub(super) tree_count: Option<usize>,
    pub(super) counter: Option<Receiver<usize>>,
    /// Named clades, for the sidebar.
    pub(super) clades: Vec<NodeId>,
    pub(super) cursor: NodeId,
    /// Whether the cursor node is selected and drawn highlighted. Clearing
    /// keeps the cursor, so the next move starts from it.
    pub(super) is_selected: bool,
    pub(super) top_row: usize,
    pub(super) left_col: usize,
    pub(super) zoom: usize,
    pub(super) scale: TreeScale,
    /// Canvas lines per row, to spread the tips apart.
    pub(super) row_lines: usize,
    /// Draw branches with heavy lines.
    pub(super) is_heavy: bool,
    /// Axis parts, each shown or hidden: rulers above and below the tree,
    /// faint lines through the tree at each step, and a scale bar.
    pub(super) top_ruler: bool,
    pub(super) bottom_ruler: bool,
    pub(super) show_grid: bool,
    pub(super) show_scale_bar: bool,
    /// Draw end marks on the scale bar.
    pub(super) scale_bar_ends: bool,
    pub(super) scale_bar_label: ScaleBarLabel,
    /// Scale bar above the tree instead of below it.
    pub(super) scale_bar_top: bool,
    pub(super) scale_bar_align: ScaleBarAlign,
    /// Scale bar length in its own values; `None` picks a round one.
    pub(super) scale_bar_length: Option<f64>,
    /// Values the scale bar measures, apart from the axis.
    pub(super) scale_bar_values: BarValues,
    pub(super) scale_bar_unit: UnitChoice,
    pub(super) axis_unit: UnitChoice,
    /// Decimals of the scale bar length; `None` picks them.
    pub(super) scale_bar_decimals: Option<usize>,
    /// Decimals of layer values and of axis labels; `None` picks them.
    pub(super) label_decimals: Option<usize>,
    pub(super) axis_decimals: Option<usize>,
    /// How tip names are renamed and styled for display.
    pub(super) tip_format: TipFormat,
    pub(super) bold_names: bool,
    /// Tip names line up after the farthest tip, with leaders.
    pub(super) align_tips: bool,
    /// Tip names are drawn; off leaves the tree the whole canvas.
    pub(super) show_tip_names: bool,
    /// Layer values are drawn on branches and after tips.
    pub(super) show_branch_labels: bool,
    // Last italic pattern, to edit again.
    italic_pattern: String,
    pub(super) show_sidebar: bool,
    pub(super) sidebar_tab: SidebarTab,
    /// Columns for tip names: the longest name, until resized.
    pub(super) name_width: u16,
    // Whether the names were resized, so new trees keep that width.
    pub(super) is_name_width_set: bool,
    pub(super) overlay: Overlay,
    /// Last search, kept for F3 after the prompt closes.
    pub(super) find_query: String,
    /// A short note shown in the status bar until the next key.
    pub(super) message: Option<String>,
    // Waiting for the second key of a Ctrl+K chord.
    is_chord: bool,
    /// Newick text to send to the terminal clipboard.
    pub(super) clipboard: Option<String>,
    pub(super) should_quit: bool,
    /// Rows and columns of the canvas in the last draw.
    pub(super) canvas_rows: usize,
    pub(super) canvas_lines: usize,
    pub(super) canvas_cols: usize,
    /// Changes whenever rows change, so cached drawings can be refreshed.
    pub(super) layout_version: u64,
    // Whether a clade was rotated since the tree was last ladderized.
    pub(super) is_rotated: bool,
    /// Changes whenever the tree itself changes: rerooted, collapsed, or
    /// another tree opened.
    pub(super) tree_generation: u64,
    // Canvas lines of rows and nodes, with the layout version and spacing
    // they were made for.
    pub(super) line_layout: LineLayout,
    pub(super) line_key: (u64, usize),
    /// Overview strip with the width, layout version, and mode it was made
    /// for.
    pub(super) overview: Option<(usize, u64, OverviewKind, OverviewPlot)>,
    pub(super) overview_mode: OverviewKind,
    /// Tree width as a share of the fitted width, times the zoom.
    pub(super) width_factor: f64,
    // Positions node bars reach, with what they were found for.
    pub(super) bar_extent: Option<(f64, f64)>,
    pub(super) bar_extent_key: Option<(Option<String>, TreeScale, u64)>,
    pub(super) areas: Areas,
    /// Geologic timescale bands for dated trees.
    pub(super) timescale: TimescaleState,
    /// Node support symbols and the legend, with names for the values in
    /// support labels.
    pub(super) symbols: SymbolState,
    /// Where support is read from, kept for every tree opened.
    pub(super) support_source: SupportSource,
    /// A second tree to compare with, if any.
    pub(super) compare: Option<CompareState<'a>>,
}

impl<'a> App<'a> {
    pub(super) fn new(files: &'a [PathBuf], input_fmt: TreeFmt, view: TreeView) -> Self {
        let layers = Layers::for_tree(view.tree(), None, &[]);
        let symbols = SymbolState::new(view.tree());
        let scale = default_scale(&view);
        let tip_format = TipFormat::default();
        let name_width = fit_name_width(&view, &tip_format);
        let line_layout = LineLayout::new(&view, 1);
        let mut app = Self {
            files,
            file_index: 0,
            input_fmt,
            layers,
            tree_index: 0,
            tree_count: None,
            counter: None,
            clades: view.named_clades(),
            cursor: view.row_node(0),
            is_selected: true,
            view,
            top_row: 0,
            left_col: 0,
            zoom: ZOOM_LEVELS[0],
            scale,
            row_lines: 1,
            is_heavy: false,
            top_ruler: true,
            bottom_ruler: false,
            show_grid: false,
            show_scale_bar: true,
            scale_bar_ends: false,
            scale_bar_label: ScaleBarLabel::Below,
            scale_bar_length: None,
            scale_bar_values: BarValues::MatchTree,
            scale_bar_unit: UnitChoice::Auto,
            axis_unit: UnitChoice::Auto,
            scale_bar_decimals: None,
            scale_bar_top: false,
            scale_bar_align: ScaleBarAlign::Center,
            label_decimals: None,
            axis_decimals: None,
            tip_format,
            bold_names: false,
            align_tips: false,
            show_tip_names: true,
            show_branch_labels: true,
            italic_pattern: String::new(),
            show_sidebar: false,
            sidebar_tab: SidebarTab::Trees,
            name_width,
            is_name_width_set: false,
            overlay: Overlay::None,
            find_query: String::new(),
            message: None,
            is_chord: false,
            clipboard: None,
            should_quit: false,
            canvas_rows: 1,
            canvas_lines: 1,
            canvas_cols: 1,
            layout_version: 0,
            is_rotated: false,
            tree_generation: 0,
            line_layout,
            line_key: (0, 1),
            overview: None,
            overview_mode: OverviewKind::Profile,
            width_factor: 1.0,
            bar_extent: None,
            bar_extent_key: None,
            areas: Areas::default(),
            timescale: TimescaleState::off(),
            symbols,
            support_source: SupportSource::Auto,
            compare: None,
        };
        app.count_trees();
        app
    }

    pub(super) fn path(&self) -> &Path {
        &self.files[self.file_index]
    }

    /// Whether trees are still being counted or the timescale checked.
    pub(super) fn is_busy(&self) -> bool {
        self.is_counting()
            || self.timescale.is_updating()
            || self
                .compare
                .as_ref()
                .is_some_and(|c| c.other.counter.is_some())
    }

    /// Whether trees in the file are still being counted.
    pub(super) fn is_counting(&self) -> bool {
        self.counter.is_some()
    }

    /// Picks up the tree count and timescale update when they finish.
    pub(super) fn poll_count(&mut self) {
        if let Some(note) = self.timescale.poll_update() {
            self.message = Some(note);
        }
        poll_counter(&mut self.counter, &mut self.tree_count);
        if let Some(compare) = &mut self.compare {
            let other = &mut compare.other;
            poll_counter(&mut other.counter, &mut other.tree_count);
        }
    }

    // Counts trees on another thread, so large files open at once.
    fn count_trees(&mut self) {
        self.tree_count = None;
        self.counter = Some(spawn_count(self.path(), self.input_fmt));
    }

    /// Canvas columns for branches; tip names use the rest, up to half the
    /// canvas.
    pub(super) fn tree_cols(&self) -> usize {
        // Hidden names keep a little room for find markers.
        let width = if self.show_tip_names {
            self.name_width
        } else {
            2
        };
        let names = (width as usize).min(self.canvas_cols / 2);
        self.canvas_cols.saturating_sub(names).max(4)
    }

    /// Width of the whole tree in columns at the current zoom.
    pub(super) fn virtual_cols(&self) -> usize {
        ((self.tree_cols() * self.zoom) as f64 * self.width_factor).round() as usize
    }

    /// Smallest and largest position across, widened to node bars that
    /// reach past the tree, such as a root HPD older than the root.
    pub(super) fn x_bounds(&self) -> (f64, f64) {
        let (lo, hi) = self.view.x_range(self.scale);
        match self.bar_extent {
            Some((from, to)) if self.scale != TreeScale::Cladogram => (lo.min(from), hi.max(to)),
            _ => (lo, hi),
        }
    }

    /// Finds how far node bars reach when the bar layer, scale, or layout
    /// changed since the last time.
    pub(super) fn refresh_bar_extent(&mut self) {
        let key = (
            self.layers.bar_name().map(str::to_string),
            self.scale,
            self.layout_version,
        );
        if self.bar_extent_key.as_ref() == Some(&key) {
            return;
        }
        self.bar_extent = self
            .layers
            .bar_layer()
            .and_then(|layer| self.view.interval_extent(layer, self.scale));
        self.bar_extent_key = Some(key);
    }

    /// Screen column of position `x`, before scrolling. Column 0 holds the
    /// root stub.
    pub(super) fn column(&self, x: f64) -> isize {
        let (lo, hi) = self.x_bounds();
        let span = hi - lo;
        let usable = self.virtual_cols().saturating_sub(2) as f64;
        let fraction = if span > 0.0 { (x - lo) / span } else { 1.0 };
        1 + (fraction * usable).round() as isize - self.left_col as isize
    }

    /// Lays out canvas lines again when rows or their spacing changed.
    pub(super) fn refresh_lines(&mut self) {
        let key = (self.layout_version, self.row_lines);
        if self.line_key != key {
            self.line_layout = LineLayout::new(&self.view, self.row_lines);
            self.line_key = key;
        }
    }

    /// Canvas lines of rows and nodes, as of the last refresh.
    pub(super) fn lines(&self) -> &LineLayout {
        &self.line_layout
    }

    pub(super) fn cursor_row(&self) -> usize {
        self.view.row_of(self.cursor).unwrap_or(0)
    }

    /// Files whose names contain the picker query, as indices into `files`.
    pub(super) fn matching_files(&self, query: &str) -> Vec<usize> {
        let query = query.to_lowercase();
        self.files
            .iter()
            .enumerate()
            .filter(|(_, f)| f.to_string_lossy().to_lowercase().contains(&query))
            .map(|(i, _)| i)
            .collect()
    }

    /// Entries in the sidebar list.
    pub(super) fn sidebar_count(&self) -> usize {
        match self.sidebar_tab {
            SidebarTab::Trees => self.tree_count.unwrap_or(self.tree_index + 1),
            SidebarTab::Clades => self.clades.len(),
        }
    }

    /// First sidebar entry shown, keeping the current one in view.
    pub(super) fn sidebar_first(&self, shown: usize) -> usize {
        let current = match self.sidebar_tab {
            SidebarTab::Trees => self.tree_index,
            SidebarTab::Clades => self
                .clades
                .iter()
                .position(|&c| c == self.cursor)
                .unwrap_or(0),
        };
        current
            .saturating_sub(shown / 2)
            .min(self.sidebar_count().saturating_sub(shown))
    }

    pub(super) fn handle_key(&mut self, key: KeyEvent) {
        self.message = None;
        self.handle_key_inner(key);
        self.sync_compare();
    }

    fn handle_key_inner(&mut self, key: KeyEvent) {
        match self.overlay {
            Overlay::None => self.handle_view_key(key),
            Overlay::Help => {
                if matches!(key.code, KeyCode::Esc | KeyCode::F(1) | KeyCode::Enter)
                    || is_ctrl(&key, 'q')
                {
                    self.overlay = Overlay::None;
                }
            }
            Overlay::Find(_) => self.handle_find_key(key),
            Overlay::Files { .. } => self.handle_files_key(key),
            Overlay::Replace(_) => self.handle_replace_key(key),
            Overlay::ItalicPattern(_) => self.handle_italic_key(key),
            Overlay::Timescale(_) => self.handle_timescale_key(key),
            Overlay::ScaleBar(_) => self.handle_scale_bar_key(key),
            Overlay::UnitText { .. } => self.handle_unit_text_key(key),
            Overlay::Symbols(_) => self.handle_symbols_key(key),
            Overlay::CutoffText(_) => self.handle_cutoff_text_key(key),
            Overlay::CollapseText(_) => self.handle_collapse_text_key(key),
            Overlay::Text { .. } => self.handle_text_key(key),
        }
    }

    // Typing a value for a menu entry; Enter applies it, and Esc returns
    // to the menu unchanged.
    fn handle_text_key(&mut self, key: KeyEvent) {
        let Overlay::Text { field, input } = &mut self.overlay else {
            return;
        };
        let field = *field;
        match key.code {
            KeyCode::Esc => self.overlay = field.menu(),
            KeyCode::Enter => {
                let text = input.trim().to_string();
                match self.apply_text(field, &text) {
                    Ok(note) => {
                        self.overlay = field.menu();
                        self.message = Some(note);
                    }
                    Err(e) => self.message = Some(e),
                }
            }
            KeyCode::Backspace => {
                input.pop();
            }
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => input.push(c),
            _ => (),
        }
    }

    // Applies a typed value, returning a note, or why it was refused.
    fn apply_text(&mut self, field: TextField, text: &str) -> Result<String, String> {
        match field {
            TextField::TipAge => {
                let age = if text.is_empty() {
                    0.0
                } else {
                    parse_number(text)
                        .filter(|v| *v >= 0.0)
                        .ok_or_else(|| format!("Enter an age of 0 or more, not \"{text}\""))?
                };
                self.timescale.age.tip_age_ma = age;
                self.layout_version += 1;
                Ok(format!("Youngest tip age: {} Ma", number_text(age)))
            }
            TextField::ValueNames => {
                if self.symbols.part_names().len() < 2 {
                    return Err(String::from("Support labels hold one value"));
                }
                let names: Vec<String> = if text.is_empty() {
                    Vec::new()
                } else {
                    text.split(',').map(|n| n.trim().to_string()).collect()
                };
                self.set_support_names(names);
                Ok(format!("Values: {}", self.symbols.part_names().join(", ")))
            }
            TextField::BarLength => {
                if text.is_empty() {
                    self.reset_scale_bar_length();
                    return Ok(String::from("Scale bar length: auto"));
                }
                let length = parse_number(text)
                    .filter(|v| *v > 0.0)
                    .ok_or_else(|| format!("Enter a length above 0, not \"{text}\""))?;
                self.scale_bar_length = Some(length);
                self.show_scale_bar = true;
                Ok(format!("Scale bar length: {}", number_text(length)))
            }
        }
    }

    fn handle_view_key(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        if self.is_chord {
            self.is_chord = false;
            match key.code {
                KeyCode::Char('b' | 'B') => self.cycle_bar(),
                KeyCode::Char('a' | 'A') => self.cycle_rulers(),
                KeyCode::Char('g' | 'G') => {
                    self.show_grid = !self.show_grid;
                    self.message = Some(on_off("Grid lines", self.show_grid));
                }
                KeyCode::Char('l' | 'L') => self.overlay = Overlay::ScaleBar(0),
                KeyCode::Char('e' | 'E') => self.apply_scale_item(ScaleMenuItem::Ends, true),
                KeyCode::Char('p' | 'P') => self.apply_scale_item(ScaleMenuItem::Label, true),
                KeyCode::Char('v' | 'V') => self.apply_scale_item(ScaleMenuItem::Place, true),
                KeyCode::Char('j' | 'J') => self.apply_scale_item(ScaleMenuItem::Align, true),
                KeyCode::Char('+' | '=') => self.step_scale_bar(true),
                KeyCode::Char('-' | '_') => self.step_scale_bar(false),
                KeyCode::Char('0') => self.reset_scale_bar_length(),
                KeyCode::Char('h' | 'H') => self.cycle_row_lines(),
                KeyCode::Char('[') => self.step_width(-1.0),
                KeyCode::Char(']') => self.step_width(1.0),
                KeyCode::Char('z' | 'Z') => self.cycle_ladder(),
                KeyCode::Char('d' | 'D') => self.cycle_overview(),
                KeyCode::Char('w' | 'W') => self.toggle_heavy(),
                KeyCode::Char('.') => {
                    self.label_decimals = next_decimals(self.label_decimals);
                    self.message = Some(decimals_note("Value", self.label_decimals));
                }
                KeyCode::Char(',') => {
                    self.axis_decimals = next_decimals(self.axis_decimals);
                    self.message = Some(decimals_note("Axis", self.axis_decimals));
                }
                KeyCode::Char('c' | 'C') => self.cycle_color(),
                KeyCode::Char('y' | 'Y') => self.overlay = Overlay::Symbols(0),
                KeyCode::Char('k' | 'K') => self.apply_symbol_item(SymbolMenuItem::Legend, true),
                KeyCode::Char('m' | 'M') => self.root_at_midpoint(),
                KeyCode::Char('o' | 'O') => self.restore_root(),
                KeyCode::Char('r' | 'R') => self.root_on_cursor(),
                KeyCode::Char('s' | 'S') => self.toggle_scale(),
                KeyCode::Char('t' | 'T') => self.toggle_sidebar_tab(),
                KeyCode::Char('q' | 'Q') => self.cycle_labels(),
                KeyCode::Char('x' | 'X') => {
                    self.align_tips = !self.align_tips;
                    self.message = Some(on_off("Aligned names", self.align_tips));
                }
                KeyCode::Char('n' | 'N') => {
                    self.bold_names = !self.bold_names;
                    self.message = Some(on_off("Bold names", self.bold_names));
                }
                KeyCode::Char('u' | 'U') => {
                    let spaces = !self.tip_format.spaces();
                    let rename = self.tip_format.rename().clone();
                    let italic = self.tip_format.italic().clone();
                    self.message = Some(match self.set_tip_format(rename, spaces, italic) {
                        Ok(()) => on_off("Underscores as spaces", spaces),
                        Err(e) => e,
                    });
                }
                KeyCode::Char('i' | 'I') => self.cycle_italic(),
                KeyCode::Char('f' | 'F') => {
                    self.overlay =
                        Overlay::Replace(ReplaceForm::from_rename(self.tip_format.rename()));
                }
                _ => self.message = Some(String::from("Unknown chord")),
            }
            return;
        }
        let page = self.canvas_rows.saturating_sub(1).max(1) as isize;
        match key.code {
            // Esc clears the selection first, then quits.
            KeyCode::Esc if self.is_selected => self.clear_selection(),
            KeyCode::Esc => self.should_quit = true,
            KeyCode::Char('q') if ctrl => self.should_quit = true,
            KeyCode::Char('k') if ctrl => {
                self.is_chord = true;
                self.message = Some(String::from(
                    "Ctrl+K: C color · B bars · Y symbols · K legend · S scale · H rows · W lines · Q labels · Z ladder · D overview · [ ] width · A G L E P V J + - 0 axis · . , decimals · F I U N X names · T list · R M O root · Ctrl+G timescale",
                ));
            }
            KeyCode::Char('f') if ctrl => self.overlay = Overlay::Find(String::new()),
            KeyCode::Char('g') if ctrl => self.open_timescale(),
            KeyCode::Char('p') if ctrl => {
                self.overlay = Overlay::Files {
                    query: String::new(),
                    index: self.file_index,
                }
            }
            KeyCode::Char('b') if ctrl => self.show_sidebar = !self.show_sidebar,
            KeyCode::Char('c') if ctrl => self.copy_subtree(),
            KeyCode::Char('r') if ctrl => self.restore_root(),
            KeyCode::Char('0') => self.fit(),
            KeyCode::Char('=' | '+') => self.zoom_by(1, None),
            KeyCode::Char('-' | '_') => self.zoom_by(-1, None),
            KeyCode::Char('r') => self.root_on_cursor(),
            KeyCode::Char('R') => self.root_at_midpoint(),
            KeyCode::Char('t') => self.rotate_cursor(),
            KeyCode::Tab => self.switch_side(),
            KeyCode::Char('x') if !ctrl => self.cycle_compare_view(),
            KeyCode::Char('u') if !ctrl => self.toggle_untangle(),
            KeyCode::Char('w') if !ctrl => self.swap_trees(),
            KeyCode::Char('b') if !ctrl => self.toggle_root_both(),
            KeyCode::Char('l') if !ctrl => self.toggle_scroll_together(),
            KeyCode::Char('k') if !ctrl => self.cycle_link_colors(),
            KeyCode::Char(' ') | KeyCode::Enter => self.toggle_fold(),
            KeyCode::Char('*') => self.unfold_all(),
            KeyCode::Char('[') => self.step_tree(-1),
            KeyCode::Char(']') => self.step_tree(1),
            KeyCode::Char('<' | ',') => self.resize_names(-2),
            KeyCode::Char('>' | '.') => self.resize_names(2),
            KeyCode::Char(c @ '1'..='9') => self.toggle_layer(c as usize - '1' as usize),
            KeyCode::Char('?') | KeyCode::F(1) => self.overlay = Overlay::Help,
            KeyCode::F(2) => self.cycle_color(),
            KeyCode::F(3) if shift => self.find_next(false),
            KeyCode::F(3) => self.find_next(true),
            KeyCode::F(4) => self.toggle_scale(),
            KeyCode::F(5) => self.cycle_bar(),
            KeyCode::F(6) => self.overlay = Overlay::Symbols(0),
            KeyCode::Left if ctrl && shift => self.resize_names(-2),
            KeyCode::Right if ctrl && shift => self.resize_names(2),
            // Ctrl or Option with arrows, or Shift, scroll sideways.
            KeyCode::Left if ctrl || alt || shift => self.scroll_cols(-(JUMP_COLUMNS as isize)),
            KeyCode::Right if ctrl || alt || shift => self.scroll_cols(JUMP_COLUMNS as isize),
            KeyCode::Left => self.go_parent(),
            KeyCode::Right => self.go_child(),
            // Option+↑ and Option+↓, for Mac keyboards without page keys.
            KeyCode::Up if alt => self.move_row(-page),
            KeyCode::Down if alt => self.move_row(page),
            KeyCode::Up => self.move_row(-1),
            KeyCode::Down => self.move_row(1),
            KeyCode::Home => self.set_cursor(self.view.row_node(0)),
            KeyCode::End => {
                self.set_cursor(self.view.row_node(self.view.row_count().saturating_sub(1)))
            }
            KeyCode::PageUp if ctrl => self.step_file(-1),
            KeyCode::PageDown if ctrl => self.step_file(1),
            KeyCode::PageUp => self.move_row(-page),
            KeyCode::PageDown => self.move_row(page),
            _ => (),
        }
    }

    fn open_timescale(&mut self) {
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

    fn handle_timescale_key(&mut self, key: KeyEvent) {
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

    fn apply_timescale_item(&mut self, item: MenuItem) {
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

    fn handle_scale_bar_key(&mut self, key: KeyEvent) {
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
    pub(super) fn apply_scale_item(&mut self, item: ScaleMenuItem, forward: bool) {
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
    fn handle_unit_text_key(&mut self, key: KeyEvent) {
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

    fn handle_symbols_key(&mut self, key: KeyEvent) {
        let Overlay::Symbols(index) = self.overlay else {
            return;
        };
        let item = SYMBOL_MENU[index];
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') | KeyCode::F(6) => self.overlay = Overlay::None,
            KeyCode::Up => self.overlay = Overlay::Symbols(index.saturating_sub(1)),
            KeyCode::Down => {
                self.overlay = Overlay::Symbols((index + 1).min(SYMBOL_MENU.len() - 1))
            }
            KeyCode::Enter if item == SymbolMenuItem::CollapseBelow => {
                let cutoff = LayerValue::Number(self.symbols.collapse_cutoff()).format(None);
                self.overlay = Overlay::CollapseText(cutoff);
            }
            KeyCode::Char(' ') | KeyCode::Enter | KeyCode::Right => {
                self.apply_symbol_item(item, true)
            }
            KeyCode::Left => self.apply_symbol_item(item, false),
            _ => (),
        }
    }

    /// Changes a node symbol or legend setting; `forward` is false for ←
    /// in the menu, which steps back.
    pub(super) fn apply_symbol_item(&mut self, item: SymbolMenuItem, forward: bool) {
        if item == SymbolMenuItem::Source {
            self.cycle_support_source(forward);
            return;
        }
        // Support values are read before weak branches are collapsed.
        let tree = self.view.source_tree();
        let symbols = &mut self.symbols;
        match item {
            SymbolMenuItem::Show => {
                symbols.show = !symbols.show;
                self.message = Some(on_off("Node symbols", symbols.show));
            }
            SymbolMenuItem::Scheme => {
                symbols.cycle_scheme(forward, tree);
                self.message = Some(format!("Node symbols: {}", symbols.scheme().label()));
            }
            SymbolMenuItem::Value => {
                symbols.cycle_part(forward, tree);
                self.message = Some(format!("Node symbols on {}", symbols.part_name()));
            }
            SymbolMenuItem::ValueNames => {
                self.overlay = Overlay::Text {
                    field: TextField::ValueNames,
                    input: symbols.part_names().join(", "),
                }
            }
            SymbolMenuItem::Weak | SymbolMenuItem::Strong => {
                symbols.step_cutoff(item == SymbolMenuItem::Strong, forward, tree);
                self.message = Some(format!("Node symbols: {}", symbols.scheme()));
            }
            SymbolMenuItem::Custom => {
                let (weak, strong) = symbols.cutoffs();
                let text = SupportScheme::Custom { weak, strong };
                self.overlay = Overlay::CutoffText(text.to_string());
            }
            // Handled above, before the tree is borrowed.
            SymbolMenuItem::Source => {}
            SymbolMenuItem::Shape => symbols.cycle_shape(),
            SymbolMenuItem::Legend => {
                symbols.show_legend = !symbols.show_legend;
                self.message = Some(on_off("Legend", symbols.show_legend));
            }
            SymbolMenuItem::Corner => symbols.cycle_corner(),
            SymbolMenuItem::Collapse => symbols.collapse = !symbols.collapse,
            SymbolMenuItem::CollapseBelow => symbols.step_collapse(forward),
        }
        self.apply_collapse();
        let is_collapse = matches!(
            item,
            SymbolMenuItem::Collapse | SymbolMenuItem::CollapseBelow
        );
        let wants_support = self.symbols.show && item != SymbolMenuItem::Legend
            || self.symbols.collapse && is_collapse;
        if wants_support && !self.symbols.has_support() {
            self.message = Some(String::from("No support values in this tree"));
        }
    }

    /// Reads support from the next source the tree has: Auto, node labels,
    /// then each annotation key with numbers, such as IQ-TREE `label`.
    pub(super) fn cycle_support_source(&mut self, forward: bool) {
        let mut sources = vec![SupportSource::Auto];
        sources.extend(support_sources(self.view.source_tree()));
        let count = sources.len();
        let at = sources
            .iter()
            .position(|s| *s == self.support_source)
            .unwrap_or(0);
        let next = if forward {
            (at + 1) % count
        } else {
            (at + count - 1) % count
        };
        self.set_support_source(sources.swap_remove(next));
        if self.message.is_none() {
            let label = support_source_label(&self.support_source);
            self.message = Some(format!("Support from: {label}"));
        }
    }

    /// Reads support from `source`, redrawing node symbols and values and
    /// redoing a collapse by support.
    pub(super) fn set_support_source(&mut self, source: SupportSource) {
        let cursor = self.view.source_id(self.cursor);
        self.support_source = source.clone();
        self.message = None;
        if let Err(e) = self.view.set_support_source(source) {
            self.symbols.collapse = false;
            self.message = Some(format!("{e:#}"));
        }
        self.symbols.refresh(self.view.source_tree());
        self.layers = Layers::for_tree(
            self.view.tree(),
            Some(&self.layers),
            self.symbols.support_names(),
        );
        self.clades = self.view.named_clades();
        self.tree_generation += 1;
        self.layout_version += 1;
        self.go_to_node(self.view.collapsed_id(cursor));
    }

    /// Collapses or restores weak branches to match the collapse settings,
    /// keeping the selection.
    pub(super) fn apply_collapse(&mut self) {
        let rule = self.symbols.collapse_rule();
        if self.symbols.collapse && !self.symbols.has_support() {
            self.message = Some(String::from("No support values to collapse"));
            return;
        }
        if rule.as_ref() == self.view.collapse_rule() {
            return;
        }
        let source = self.view.source_id(self.cursor);
        match self.view.set_collapse(rule.clone()) {
            Ok(count) => {
                self.clades = self.view.named_clades();
                // Collapsing rebuilds the tree, which drops rotations.
                self.tree_generation += 1;
                self.is_rotated = false;
                self.layout_version += 1;
                self.go_to_node(self.view.collapsed_id(source));
                self.message = Some(match rule {
                    Some(_) => format!(
                        "Collapsed {count} branches below {}",
                        self.symbols.collapse_label()
                    ),
                    None => String::from("Collapsed branches restored"),
                });
            }
            Err(e) => {
                self.symbols.collapse = false;
                self.message = Some(format!("{e:#}"));
            }
        }
    }

    fn handle_collapse_text_key(&mut self, key: KeyEvent) {
        let Overlay::CollapseText(input) = &mut self.overlay else {
            return;
        };
        let item = SYMBOL_MENU
            .iter()
            .position(|i| *i == SymbolMenuItem::CollapseBelow)
            .unwrap_or(0);
        match key.code {
            KeyCode::Esc => self.overlay = Overlay::Symbols(item),
            KeyCode::Enter => {
                let text = input.clone();
                match self.symbols.set_collapse_text(&text) {
                    Ok(()) => {
                        self.overlay = Overlay::Symbols(item);
                        self.apply_collapse();
                    }
                    Err(e) => self.message = Some(format!("{e:#}")),
                }
            }
            KeyCode::Backspace => {
                input.pop();
            }
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => input.push(c),
            _ => (),
        }
    }

    fn handle_cutoff_text_key(&mut self, key: KeyEvent) {
        let Overlay::CutoffText(input) = &mut self.overlay else {
            return;
        };
        let item = SYMBOL_MENU
            .iter()
            .position(|i| *i == SymbolMenuItem::Custom)
            .unwrap_or(0);
        match key.code {
            KeyCode::Esc => self.overlay = Overlay::Symbols(item),
            KeyCode::Enter => {
                let text = input.clone();
                match self.symbols.set_text(&text, self.view.source_tree()) {
                    Ok(()) => {
                        self.message = Some(format!("Node symbols: {}", self.symbols.scheme()));
                        self.overlay = Overlay::Symbols(item);
                        self.apply_collapse();
                    }
                    Err(e) => self.message = Some(format!("{e:#}")),
                }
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
    pub(super) fn scale_bar_values_in_use(&self) -> BarValues {
        match self.scale_bar_values.ratio(self.scale, &self.view) {
            Some(_) => self.scale_bar_values,
            None => BarValues::MatchTree,
        }
    }

    /// Scale bar values per drawn unit; 1 when the bar matches the tree.
    fn scale_bar_ratio(&self) -> f64 {
        self.scale_bar_values
            .ratio(self.scale, &self.view)
            .filter(|r| r.is_finite() && *r > 0.0)
            .unwrap_or(1.0)
    }

    /// Whether the scale bar measures other values than the axis, so its
    /// length is only approximate.
    pub(super) fn is_scale_bar_approximate(&self) -> bool {
        (self.scale_bar_ratio() - 1.0).abs() > 1e-9
    }

    /// Time units for dated trees, whose branch lengths are times too.
    pub(super) fn scale_bar_auto_unit(&self) -> Option<&'static str> {
        self.view
            .has_heights()
            .then(|| duration_symbol(self.timescale.age.unit))
    }

    /// Ages for dated trees drawn by node age, durations for dated trees
    /// drawn by length, and none for undated trees.
    pub(super) fn axis_auto_unit(&self) -> Option<&'static str> {
        if !self.view.has_heights() {
            return None;
        }
        let unit = self.timescale.age.unit;
        Some(match self.scale {
            TreeScale::Height => age_symbol(unit),
            _ => duration_symbol(unit),
        })
    }

    pub(super) fn scale_bar_unit_text(&self) -> Option<String> {
        self.scale_bar_unit.resolve(self.scale_bar_auto_unit())
    }

    pub(super) fn axis_unit_text(&self) -> Option<String> {
        if self.scale == TreeScale::Cladogram {
            return None;
        }
        self.axis_unit.resolve(self.axis_auto_unit())
    }

    fn reset_scale_bar_length(&mut self) {
        self.scale_bar_length = None;
        self.message = Some(String::from("Scale bar length: auto"));
    }

    fn copy_citation(&mut self) {
        if let Some(loaded) = &self.timescale.chart {
            self.clipboard = Some(loaded.chart.cite());
            self.message = Some(String::from("Copied timescale citation"));
        }
    }

    /// Whether timescale bands are drawn: a chart is loaded and shown, and
    /// the tree is drawn by node age.
    pub(super) fn timescale_active(&self) -> bool {
        self.timescale.is_loaded()
            && self.timescale.show
            && self.scale == TreeScale::Height
            && self.view.has_heights()
    }

    /// Position across at canvas column `col`; the inverse of [`Self::column`].
    pub(super) fn x_at(&self, col: f64) -> f64 {
        let (lo, hi) = self.x_bounds();
        let usable = self.virtual_cols().saturating_sub(2).max(1) as f64;
        lo + (col + self.left_col as f64 - 1.0) / usable * (hi - lo)
    }

    /// Age in Ma at canvas column `col`, or `None` past the youngest tip.
    pub(super) fn age_ma_at(&self, col: usize) -> Option<f64> {
        let (lo, hi) = self.x_bounds();
        let usable = self.virtual_cols().saturating_sub(2).max(1) as f64;
        let age = self.view.age_at(self.x_at(col as f64));
        // Half a column of slack, so the tips' column still gets a band.
        let slack = (hi - lo) / usable / 2.0;
        (age >= -slack).then(|| self.timescale.age.to_ma(age.max(0.0)))
    }

    /// Ranks drawn as band rows, coarse to fine. Empty when bands are off.
    pub(super) fn timescale_ranks(&self) -> Vec<Rank> {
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
    pub(super) fn interval_at_col(&self, col: usize, rank: Rank) -> Option<(&str, &str)> {
        let chart = &self.timescale.chart.as_ref()?.chart;
        let age = self.age_ma_at(col)?;
        chart
            .interval_at(rank, age)
            .map(|i| (i.id.as_str(), i.name.as_str()))
    }

    fn handle_find_key(&mut self, key: KeyEvent) {
        let Overlay::Find(input) = &mut self.overlay else {
            return;
        };
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        match key.code {
            KeyCode::Esc => self.overlay = Overlay::None,
            KeyCode::Enter | KeyCode::F(3) => self.find_next(!shift),
            KeyCode::Backspace => {
                input.pop();
                self.find_query = input.clone();
            }
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                input.push(c);
                self.find_query = input.clone();
                // Search as you type, from the first match.
                if let Some(&tip) = self.view.find_tips(&self.find_query).first() {
                    self.go_to_node(tip);
                }
            }
            _ => (),
        }
    }

    fn handle_replace_key(&mut self, key: KeyEvent) {
        let Overlay::Replace(form) = &mut self.overlay else {
            return;
        };
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Esc => {
                let previous = form.previous.clone();
                self.overlay = Overlay::None;
                // The previous rename was valid when it was set.
                let _ = self.apply_rename(previous);
                return;
            }
            KeyCode::Enter => {
                let rename = form.rename();
                match self.apply_rename(rename.clone()) {
                    Ok(()) => {
                        self.overlay = Overlay::None;
                        self.message = Some(String::from(if rename == TipRename::None {
                            "Names as in the file"
                        } else {
                            "Names renamed"
                        }));
                    }
                    Err(e) => self.message = Some(e),
                }
                return;
            }
            KeyCode::Tab | KeyCode::BackTab | KeyCode::Up | KeyCode::Down => {
                form.is_replace_field = !form.is_replace_field;
                return;
            }
            KeyCode::Char('r') if ctrl => form.is_regex = !form.is_regex,
            KeyCode::Char('a') if ctrl => form.is_all = !form.is_all,
            KeyCode::Backspace => {
                if form.is_replace_field {
                    form.replace.pop();
                } else {
                    form.find.pop();
                }
            }
            KeyCode::Char(c) if !ctrl => {
                if form.is_replace_field {
                    form.replace.push(c);
                } else {
                    form.find.push(c);
                }
            }
            _ => return,
        }
        // Rename as it is typed; a bad regex keeps the last good names.
        let rename = form.rename();
        if let Err(e) = self.apply_rename(rename) {
            self.message = Some(e);
        }
    }

    fn handle_italic_key(&mut self, key: KeyEvent) {
        let Overlay::ItalicPattern(input) = &mut self.overlay else {
            return;
        };
        match key.code {
            KeyCode::Esc => {
                self.overlay = Overlay::None;
                self.set_italic(ItalicRule::Off);
            }
            KeyCode::Enter => {
                let pattern = input.clone();
                let rule = if pattern.is_empty() {
                    ItalicRule::Off
                } else {
                    ItalicRule::Pattern(pattern.clone())
                };
                if self.set_italic(rule) {
                    self.italic_pattern = pattern;
                    self.overlay = Overlay::None;
                }
            }
            KeyCode::Backspace => {
                input.pop();
            }
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => input.push(c),
            _ => (),
        }
    }

    fn handle_files_key(&mut self, key: KeyEvent) {
        let matches = match &self.overlay {
            Overlay::Files { query, .. } => self.matching_files(query),
            _ => return,
        };
        let Overlay::Files { query, index } = &mut self.overlay else {
            return;
        };
        let position = matches.iter().position(|i| i == index);
        match key.code {
            KeyCode::Esc => self.overlay = Overlay::None,
            KeyCode::Up => {
                if let Some(p) = position.filter(|&p| p > 0) {
                    *index = matches[p - 1];
                } else if let Some(&last) = matches.last() {
                    *index = last;
                }
            }
            KeyCode::Down => match position {
                Some(p) if p + 1 < matches.len() => *index = matches[p + 1],
                _ => {
                    if let Some(&first) = matches.first() {
                        *index = first
                    }
                }
            },
            KeyCode::Enter => {
                let target = position.map(|_| *index).or(matches.first().copied());
                self.overlay = Overlay::None;
                if let Some(target) = target {
                    self.open_file(target);
                }
            }
            KeyCode::Backspace => {
                query.pop();
            }
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => query.push(c),
            _ => (),
        }
    }

    pub(super) fn handle_mouse(&mut self, mouse: MouseEvent) {
        self.handle_mouse_inner(mouse);
        self.sync_compare();
    }

    fn handle_mouse_inner(&mut self, mouse: MouseEvent) {
        if self.overlay != Overlay::None {
            return;
        }
        let ctrl = mouse.modifiers.contains(KeyModifiers::CONTROL);
        let alt = mouse.modifiers.contains(KeyModifiers::ALT);
        let shift = mouse.modifiers.contains(KeyModifiers::SHIFT);
        let at = Position::new(mouse.column, mouse.row);
        match mouse.kind {
            // Option+wheel too, since macOS Terminal keeps Ctrl+wheel.
            MouseEventKind::ScrollUp if ctrl || alt => self.zoom_by(1, self.canvas_col(at)),
            MouseEventKind::ScrollDown if ctrl || alt => self.zoom_by(-1, self.canvas_col(at)),
            MouseEventKind::ScrollUp if shift => self.scroll_cols(-(JUMP_COLUMNS as isize)),
            MouseEventKind::ScrollDown if shift => self.scroll_cols(JUMP_COLUMNS as isize),
            MouseEventKind::ScrollLeft => self.scroll_cols(-(JUMP_COLUMNS as isize)),
            MouseEventKind::ScrollRight => self.scroll_cols(JUMP_COLUMNS as isize),
            MouseEventKind::ScrollUp => self.scroll_rows(-3),
            MouseEventKind::ScrollDown => self.scroll_rows(3),
            MouseEventKind::Down(MouseButton::Left) => {
                if self.areas.other.contains(at) {
                    self.switch_side();
                } else if self.areas.overview.contains(at) {
                    self.jump_overview(mouse.column);
                } else if self.areas.sidebar.contains(at) {
                    self.click_sidebar(at);
                } else if self.areas.canvas.contains(at) {
                    self.click_canvas(at);
                } else if let Some(&(_, slot)) =
                    self.areas.layers.iter().find(|(area, _)| area.contains(at))
                {
                    self.toggle_layer(slot);
                }
            }
            MouseEventKind::Drag(MouseButton::Left) if self.areas.overview.contains(at) => {
                self.jump_overview(mouse.column);
            }
            _ => (),
        }
    }

    pub(super) fn move_row(&mut self, delta: isize) {
        if self.reselect() {
            return;
        }
        let last = self.view.row_count().saturating_sub(1);
        let row = offset(self.cursor_row(), delta, last);
        self.set_cursor(self.view.row_node(row));
    }

    fn go_parent(&mut self) {
        if self.reselect() {
            return;
        }
        match self.view.tree().parent(self.cursor) {
            Some(parent) => self.set_cursor(parent),
            None => self.message = Some(String::from("At the root")),
        }
    }

    // Opens a folded clade, or moves to the first child.
    fn go_child(&mut self) {
        if self.reselect() {
            return;
        }
        if self.view.is_folded(self.cursor) {
            self.toggle_fold();
        } else if let Some(child) = self.view.tree().first_child(self.cursor) {
            self.set_cursor(child);
        }
    }

    pub(super) fn set_cursor(&mut self, id: NodeId) {
        self.cursor = id;
        self.is_selected = true;
        self.scroll_to_cursor();
    }

    /// Unfolds clades hiding `id`, then moves to it and centers it.
    /// Hides the selection; the cursor stays for the next move.
    pub(super) fn clear_selection(&mut self) {
        self.is_selected = false;
        self.message = Some(String::from("Selection cleared"));
    }

    // Selects the cursor again after the selection was cleared, without
    // moving. Returns whether it did.
    fn reselect(&mut self) -> bool {
        if self.is_selected {
            return false;
        }
        self.is_selected = true;
        self.scroll_to_cursor();
        true
    }

    // Whether a node is selected for an action, with a note when not.
    fn has_selection(&mut self) -> bool {
        if !self.is_selected {
            self.message = Some(String::from("Select a node first"));
        }
        self.is_selected
    }

    pub(super) fn go_to_node(&mut self, id: NodeId) {
        if self.view.row_of(id).is_none() {
            self.view.reveal(id);
            self.layout_version += 1;
        }
        self.cursor = id;
        let row = self.cursor_row();
        self.top_row = row.saturating_sub(self.canvas_rows / 2);
        self.clamp_scroll();
        self.scroll_to_cursor();
    }

    /// Folds or unfolds the clade at the cursor. On a tip, folds its parent.
    pub(super) fn toggle_fold(&mut self) {
        if !self.has_selection() {
            return;
        }
        let tree = self.view.tree();
        let target = if tree.is_leaf(self.cursor) {
            match tree.parent(self.cursor) {
                Some(parent) => parent,
                None => return,
            }
        } else {
            self.cursor
        };
        self.view.toggle_fold(target);
        self.layout_version += 1;
        self.set_cursor(target);
        self.clamp_scroll();
    }

    fn unfold_all(&mut self) {
        self.view.unfold_all();
        self.layout_version += 1;
        self.clamp_scroll();
        self.scroll_to_cursor();
    }

    fn scroll_to_cursor(&mut self) {
        self.refresh_lines();
        let lines = self.lines();
        let line = lines
            .node(self.cursor)
            .unwrap_or_else(|| lines.row(self.cursor_row()));
        let height = self.canvas_lines.max(1);
        if line < lines.row(self.top_row) {
            self.top_row = lines.row_at(line);
        } else if line >= lines.row(self.top_row) + height {
            self.top_row = lines.first_row_from(line + 1 - height);
        }
        let col = self.column(self.view.x(self.cursor, self.scale));
        let visible = self.tree_cols() as isize;
        if col < 0 {
            self.left_col = self.left_col.saturating_sub((-col) as usize + 1);
        } else if col >= visible {
            self.left_col += (col - visible) as usize + 1;
        }
        self.clamp_scroll();
    }

    pub(super) fn clamp_scroll(&mut self) {
        self.refresh_lines();
        let last_top = self.last_top_row();
        self.top_row = self.top_row.min(last_top);
        let max_left = self.virtual_cols().saturating_sub(self.tree_cols());
        self.left_col = self.left_col.min(max_left);
    }

    // Top row when scrolled to the end: the last lines fill the view,
    // without blank space below.
    pub(super) fn last_top_row(&self) -> usize {
        let lines = self.lines();
        lines.first_row_from(lines.total().saturating_sub(self.canvas_lines.max(1)))
    }

    fn scroll_rows(&mut self, delta: isize) {
        self.top_row = self.top_row.saturating_add_signed(delta);
        self.clamp_scroll();
    }

    fn scroll_cols(&mut self, delta: isize) {
        self.left_col = self.left_col.saturating_add_signed(delta);
        self.clamp_scroll();
    }

    /// Zooms one step, keeping the tree under canvas column `anchor` in
    /// place, or the cursor when `None`.
    pub(super) fn zoom_by(&mut self, step: isize, anchor: Option<usize>) {
        let at = ZOOM_LEVELS
            .iter()
            .position(|&z| z == self.zoom)
            .unwrap_or(0);
        let next = offset(at, step, ZOOM_LEVELS.len() - 1);
        self.set_zoom(ZOOM_LEVELS[next], anchor);
    }

    fn set_zoom(&mut self, zoom: usize, anchor: Option<usize>) {
        if zoom == self.zoom {
            return;
        }
        self.rescale(anchor, |app| app.zoom = zoom);
    }

    // Changes the tree width with `change`, keeping the tree under canvas
    // column `anchor`, or the cursor, in place.
    fn rescale(&mut self, anchor: Option<usize>, change: impl FnOnce(&mut Self)) {
        let visible = self.tree_cols();
        let anchor = anchor.filter(|&a| a < visible).unwrap_or_else(|| {
            let col = self.column(self.view.x(self.cursor, self.scale));
            if (0..visible as isize).contains(&col) {
                col as usize
            } else {
                visible / 2
            }
        });
        // Virtual columns run from the root stub at 1 across `usable`.
        let old_usable = self.virtual_cols().saturating_sub(2).max(1) as f64;
        let position = (self.left_col + anchor) as f64 - 1.0;
        change(self);
        let new_usable = self.virtual_cols().saturating_sub(2).max(1) as f64;
        let moved = 1.0 + position * new_usable / old_usable;
        self.left_col = (moved.round() as isize - anchor as isize).max(0) as usize;
        self.clamp_scroll();
    }

    /// Shows the whole tree width.
    fn fit(&mut self) {
        self.zoom = ZOOM_LEVELS[0];
        self.width_factor = 1.0;
        self.left_col = 0;
        self.clamp_scroll();
    }

    // Canvas column of a mouse position on the canvas.
    fn canvas_col(&self, at: Position) -> Option<usize> {
        let canvas = self.areas.canvas;
        canvas
            .contains(at)
            .then(|| self.unmirror(at.x - canvas.x) as usize)
    }

    // Column from the left of the canvas as drawn unmirrored.
    pub(super) fn unmirror(&self, col: u16) -> u16 {
        if self.areas.mirrored {
            self.areas
                .canvas
                .width
                .saturating_sub(1)
                .saturating_sub(col)
        } else {
            col
        }
    }

    fn root_on_cursor(&mut self) {
        if !self.has_selection() {
            return;
        }
        // Found before rooting, which numbers nodes again.
        let other = if self.roots_both() {
            match self.matching_root(self.cursor) {
                Ok(node) => Some(node),
                Err(e) => {
                    self.message = Some(e);
                    return;
                }
            }
        } else {
            None
        };
        let result = self.view.root_on(self.cursor);
        self.after_root(result, "Rooted on the selected branch");
        if let Some(node) = other {
            self.root_other(|view| view.root_on(node), "Rooted both trees on the branch");
        }
    }

    // Roots the tree not in focus with `root`, then compares again.
    fn root_other(
        &mut self,
        root: impl FnOnce(&mut TreeView) -> anyhow::Result<NodeId>,
        done: &str,
    ) {
        let failed = self
            .with_other(|app| {
                let result = root(&mut app.view);
                app.after_root(result, done);
                app.message.take().filter(|m| m != done)
            })
            .flatten();
        self.sync_compare();
        self.message = Some(failed.unwrap_or_else(|| done.to_string()));
    }

    // Flips the order of the clades below the selected node.
    fn rotate_cursor(&mut self) {
        if !self.has_selection() {
            return;
        }
        if !self.view.rotate(self.cursor) {
            self.message = Some(String::from("Tips have no clades to rotate"));
            return;
        }
        self.is_rotated = true;
        self.layout_version += 1;
        self.go_to_node(self.cursor);
        self.message = Some(String::from("Rotated the selected branch"));
    }

    fn root_at_midpoint(&mut self) {
        let result = self.view.root_at_midpoint();
        self.after_root(result, "Rooted at the midpoint");
        if self.roots_both() {
            self.root_other(
                |view| view.root_at_midpoint(),
                "Rooted both at the midpoint",
            );
        }
    }

    fn restore_root(&mut self) {
        let restored = self.view.restore_root();
        if restored {
            let root = self.view.tree().root();
            self.after_root(Ok(root), "Original root restored");
        }
        if self.roots_both() {
            self.root_other(
                |view| {
                    view.restore_root();
                    Ok(view.tree().root())
                },
                "Original roots restored",
            );
        } else if !restored {
            self.message = Some(String::from("Already at the original root"));
        }
    }

    // Refreshes the layout after rooting and moves to `node`.
    fn after_root(&mut self, result: anyhow::Result<NodeId>, done: &str) {
        match result {
            Ok(node) => {
                // A rerooted tree has no node heights.
                if self.scale == TreeScale::Height && !self.view.has_heights() {
                    self.scale = default_scale(&self.view);
                }
                self.clades = self.view.named_clades();
                // Rooting lays the tree out again in its new file order.
                self.tree_generation += 1;
                self.is_rotated = false;
                self.layout_version += 1;
                self.go_to_node(node);
                self.message = Some(done.to_string());
            }
            Err(e) => self.message = Some(format!("{e:#}")),
        }
    }

    // Lengths, then node heights when the tree has them, then cladogram.
    fn toggle_scale(&mut self) {
        let has_heights = self.view.has_heights();
        if !self.view.has_lengths() && !has_heights {
            self.message = Some(String::from("The tree has no branch lengths"));
            return;
        }
        self.scale = match self.scale {
            TreeScale::Length if has_heights => TreeScale::Height,
            TreeScale::Length | TreeScale::Height => TreeScale::Cladogram,
            TreeScale::Cladogram if self.view.has_lengths() => TreeScale::Length,
            TreeScale::Cladogram => TreeScale::Height,
        };
        self.layout_version += 1;
        self.scroll_to_cursor();
    }

    fn toggle_layer(&mut self, slot: usize) {
        if !self.layers.toggle(slot) {
            self.message = Some(format!("No value {}", slot + 1));
        }
    }

    // Narrower or wider tree, in steps of a quarter of the fitted width.
    fn step_width(&mut self, steps: f64) {
        let factor = (self.width_factor + steps * WIDTH_STEP).clamp(WIDTH_MIN, WIDTH_MAX);
        if factor == self.width_factor {
            return;
        }
        self.rescale(None, |app| app.width_factor = factor);
        self.message = Some(format!("Tree width {:.0}%", factor * 100.0));
    }

    // File order, then larger clades first, then smaller first. After a
    // rotation, the first press puts the current order back.
    fn cycle_ladder(&mut self) {
        let current = self.view.ladder();
        let next = if self.is_rotated {
            current
        } else {
            match current {
                Ladder::None => Ladder::Decreasing,
                Ladder::Decreasing => Ladder::Increasing,
                Ladder::Increasing => Ladder::None,
            }
        };
        self.view.ladderize(next);
        self.layout_version += 1;
        self.go_to_node(self.cursor);
        let order = match next {
            Ladder::None => "Clades in file order",
            Ladder::Decreasing => "Larger clades first",
            Ladder::Increasing => "Smaller clades first",
        };
        self.message = Some(if self.is_rotated {
            format!("Rotations cleared; {}", order.to_lowercase())
        } else {
            order.to_string()
        });
        self.is_rotated = false;
    }

    // Tip names and branch values, then names only, values only, and none.
    fn cycle_labels(&mut self) {
        let (names, values) = match (self.show_tip_names, self.show_branch_labels) {
            (true, true) => (true, false),
            (true, false) => (false, true),
            (false, true) => (false, false),
            (false, false) => (true, true),
        };
        self.show_tip_names = names;
        self.show_branch_labels = values;
        self.layout_version += 1;
        self.scroll_to_cursor();
        self.message = Some(String::from(match (names, values) {
            (true, true) => "Tip names and branch values",
            (true, false) => "Tip names only",
            (false, true) => "Branch values only",
            (false, false) => "No labels",
        }));
    }

    /// Overview plots the tree has data for.
    pub(super) fn overview_modes(&self) -> Vec<OverviewKind> {
        overview_kinds(&self.view)
    }

    fn cycle_overview(&mut self) {
        let modes = self.overview_modes();
        let at = modes.iter().position(|&m| m == self.overview_mode);
        self.overview_mode = modes[at.map_or(0, |i| (i + 1) % modes.len())];
        self.message = Some(format!("Overview: {}", self.overview_mode.name()));
    }

    // One, two, or three lines per row.
    fn cycle_row_lines(&mut self) {
        self.row_lines = self.row_lines % MAX_ROW_LINES + 1;
        self.message = Some(format!("{} line(s) per row", self.row_lines));
        self.clamp_scroll();
        self.scroll_to_cursor();
    }

    fn toggle_heavy(&mut self) {
        self.is_heavy = !self.is_heavy;
        self.message = Some(String::from(if self.is_heavy {
            "Heavy branches"
        } else {
            "Light branches"
        }));
    }

    /// Tree units per canvas column at the current zoom, or `None` for
    /// cladograms and trees without a width.
    pub(super) fn units_per_col(&self) -> Option<f64> {
        if self.scale == TreeScale::Cladogram {
            return None;
        }
        let (lo, hi) = self.x_bounds();
        let usable = self.virtual_cols().saturating_sub(2).max(1) as f64;
        let per_col = (hi - lo) / usable;
        (per_col > 0.0 && per_col.is_finite()).then_some(per_col)
    }

    /// Scale bar values per canvas column, or `None` for cladograms.
    pub(super) fn bar_units_per_col(&self) -> Option<f64> {
        Some(self.units_per_col()? * self.scale_bar_ratio())
    }

    /// Scale bar length in its own values: the one set, or a round length
    /// about a fifth of the tree wide.
    pub(super) fn scale_bar_length(&self) -> Option<f64> {
        let per_col = self.bar_units_per_col()?;
        Some(
            self.scale_bar_length
                .unwrap_or_else(|| nice_step(per_col * self.tree_cols() as f64 / 5.0)),
        )
    }

    // Steps the scale bar length through round 1, 2, and 5 lengths.
    fn step_scale_bar(&mut self, longer: bool) {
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
    fn cycle_rulers(&mut self) {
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

    fn cycle_scale_bar_label(&mut self, forward: bool) {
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

    fn cycle_bar(&mut self) {
        self.layers.cycle_bar();
        self.message = Some(match self.layers.bar_name() {
            Some(name) => format!("Node bars show {name}"),
            None => String::from("Node bars off"),
        });
    }

    fn cycle_color(&mut self) {
        self.layers.cycle_color(self.view.tree());
        self.message = Some(match self.layers.color_name() {
            Some(name) => format!("Branches colored by {name}"),
            None => String::from("Branch colors off"),
        });
    }

    // Genus and species, with subspecies, the first two words, a pattern,
    // then off.
    fn cycle_italic(&mut self) {
        let next = match self.tip_format.italic() {
            ItalicRule::Off => ItalicRule::GenusSpecies,
            ItalicRule::GenusSpecies => ItalicRule::WithSubspecies,
            ItalicRule::WithSubspecies => ItalicRule::FirstWords(2),
            ItalicRule::FirstWords(_) => {
                self.overlay = Overlay::ItalicPattern(self.italic_pattern.clone());
                return;
            }
            ItalicRule::Pattern(_) => ItalicRule::Off,
        };
        self.set_italic(next);
    }

    // Sets the italic rule with a note. Returns whether it worked.
    fn set_italic(&mut self, italic: ItalicRule) -> bool {
        let note = match &italic {
            ItalicRule::Off => String::from("Italic names off"),
            ItalicRule::GenusSpecies => String::from("Italic genus and species"),
            ItalicRule::WithSubspecies => String::from("Italic genus, species, and subspecies"),
            ItalicRule::FirstWords(n) => format!("Italic first {n} words"),
            ItalicRule::Pattern(p) => format!("Italic text matching {p}"),
        };
        let rename = self.tip_format.rename().clone();
        let spaces = self.tip_format.spaces();
        match self.set_tip_format(rename, spaces, italic) {
            Ok(()) => {
                self.message = Some(note);
                true
            }
            Err(e) => {
                self.message = Some(e);
                false
            }
        }
    }

    fn apply_rename(&mut self, rename: TipRename) -> Result<(), String> {
        let spaces = self.tip_format.spaces();
        let italic = self.tip_format.italic().clone();
        self.set_tip_format(rename, spaces, italic)
    }

    // Replaces the tip format and refits the names. Keeps the old format
    // when a pattern is invalid.
    fn set_tip_format(
        &mut self,
        rename: TipRename,
        spaces: bool,
        italic: ItalicRule,
    ) -> Result<(), String> {
        let format = TipFormat::new(rename, spaces, italic).map_err(|e| format!("{e:#}"))?;
        self.tip_format = format;
        if !self.is_name_width_set {
            self.name_width = fit_name_width(&self.view, &self.tip_format);
            self.clamp_scroll();
        }
        Ok(())
    }

    fn toggle_sidebar_tab(&mut self) {
        self.show_sidebar = true;
        self.sidebar_tab = match self.sidebar_tab {
            SidebarTab::Trees => SidebarTab::Clades,
            SidebarTab::Clades => SidebarTab::Trees,
        };
    }

    fn resize_names(&mut self, delta: i16) {
        self.is_name_width_set = true;
        self.name_width = self
            .name_width
            .saturating_add_signed(delta)
            .clamp(MIN_NAME_WIDTH, MAX_NAME_WIDTH);
        self.clamp_scroll();
    }

    fn find_next(&mut self, forward: bool) {
        let matches = self.view.find_tips(&self.find_query);
        if matches.is_empty() {
            self.message = Some(String::from("No results"));
            return;
        }
        // Matches are in tip order, so their position marks the current one.
        let at = matches.iter().position(|&m| m == self.cursor);
        let count = matches.len();
        let next = match (at, forward) {
            (Some(i), true) => (i + 1) % count,
            (Some(i), false) => (i + count - 1) % count,
            (None, true) => 0,
            (None, false) => count - 1,
        };
        self.go_to_node(matches[next]);
    }

    fn copy_subtree(&mut self) {
        if !self.has_selection() {
            return;
        }
        let newick = self.view.subtree_newick(self.cursor);
        let tips = self.view.tips_below(self.cursor);
        self.clipboard = Some(newick);
        self.message = Some(format!("Copied subtree of {tips} tip(s) as Newick"));
    }

    // The node whose branch is nearest the click on its row. A click on a
    // branch picks the node it leads to; one on the line joining clades
    // picks their parent. Clicking the cursor again folds or unfolds it.
    fn click_canvas(&mut self, at: Position) {
        self.refresh_lines();
        let canvas = self.areas.canvas;
        let lines = self.lines();
        let line = lines.row(self.top_row) + (at.y - canvas.y) as usize;
        let row = lines.row_at(line);
        if row >= self.view.row_count() || line >= lines.total() {
            self.clear_selection();
            return;
        }
        let col = self.unmirror(at.x - canvas.x) as isize;
        let tree = self.view.tree();
        // Nodes on the clicked line, and lines joining clades across it.
        let nearest = lines
            .nodes_near(&self.view, row, row + 2)
            .into_iter()
            .flat_map(|node| {
                let x = self.view.x(node, self.scale);
                let mut hits = Vec::new();
                if lines.node(node) == Some(line) {
                    let end = self.column(x);
                    let start = tree
                        .parent(node)
                        .map_or(end - 1, |p| self.column(self.view.x(p, self.scale)));
                    // Labels follow tips, so clicks on them pick the tip.
                    let distance = if tree.is_leaf(node) && col > end {
                        0
                    } else {
                        span_distance(col, start.min(end), start.max(end))
                    };
                    hits.push((distance, (col - end).abs(), node));
                }
                if let Some((top, bottom)) = lines.children(&self.view, node)
                    && (top..=bottom).contains(&line)
                {
                    let x = self.column(x);
                    hits.push(((col - x).abs(), (col - x).abs(), node));
                }
                hits
            })
            // Ties go to the node nearest the click, so a click on a node
            // picks it rather than the branches starting there.
            .min_by_key(|&(distance, to_end, _)| (distance, to_end))
            // Clicks away from every branch clear the selection.
            .filter(|&(distance, _, _)| distance <= CLICK_COLUMNS)
            .map(|(_, _, node)| node);
        match nearest {
            Some(node) if node == self.cursor && self.is_selected => {
                if !self.view.tree().is_leaf(node) {
                    self.toggle_fold();
                }
            }
            Some(node) => self.set_cursor(node),
            None => self.clear_selection(),
        }
    }

    fn click_sidebar(&mut self, at: Position) {
        let area = self.areas.sidebar;
        let shown = area.height as usize;
        let index = self.sidebar_first(shown) + (at.y - area.y) as usize;
        if index >= self.sidebar_count() {
            return;
        }
        match self.sidebar_tab {
            SidebarTab::Trees => self.open_tree(index),
            SidebarTab::Clades => self.go_to_node(self.clades[index]),
        }
    }

    fn jump_overview(&mut self, column: u16) {
        let area = self.areas.overview;
        // Only the row profile maps across to rows.
        if area.width == 0 || self.overview_mode != OverviewKind::Profile {
            return;
        }
        let x = column.saturating_sub(area.x) as usize;
        let rows = self.view.row_count();
        let row = (x * rows / area.width as usize).min(rows.saturating_sub(1));
        self.cursor = self.view.row_node(row);
        self.is_selected = true;
        self.top_row = row.saturating_sub(self.canvas_rows / 2);
        self.clamp_scroll();
    }

    fn step_tree(&mut self, step: isize) {
        let index = self.tree_index.saturating_add_signed(step);
        if step < 0 && self.tree_index == 0 {
            self.message = Some(String::from("At the first tree"));
            return;
        }
        if self.tree_count.is_some_and(|n| index >= n) {
            self.message = Some(String::from("At the last tree"));
            return;
        }
        self.open_tree(index);
    }

    /// Opens tree `index` of the current file, keeping the view settings.
    pub(super) fn open_tree(&mut self, index: usize) {
        if index == self.tree_index {
            return;
        }
        match read_tree_at(self.path(), self.input_fmt, index) {
            Ok(tree) if tree.is_empty() => {
                self.message = Some(format!("Tree {} has no tips", index + 1));
            }
            Ok(tree) => {
                self.tree_index = index;
                self.show(TreeView::new(tree));
            }
            // Before the count is in, reading past the end is the only way
            // to find the last tree.
            Err(e) if is_past_last_tree(&e) => {
                self.message = Some(String::from("At the last tree"));
                if self.tree_count.is_none() {
                    self.tree_count = Some(self.tree_index + 1);
                }
            }
            Err(e) => self.message = Some(format!("{e:#}")),
        }
    }

    fn step_file(&mut self, step: isize) {
        if self.files.len() < 2 {
            self.message = Some(String::from("Only one file is open"));
            return;
        }
        let count = self.files.len() as isize;
        let index = (self.file_index as isize + step).rem_euclid(count) as usize;
        self.open_file(index);
    }

    /// Opens the first tree of another input file, keeping the view settings.
    pub(super) fn open_file(&mut self, index: usize) {
        if index == self.file_index {
            return;
        }
        match read_tree_at(&self.files[index], self.input_fmt, 0) {
            Ok(tree) if tree.is_empty() => {
                let name = self.files[index].display();
                self.message = Some(format!("Failed finding a tree in {name}"));
            }
            Ok(tree) => {
                self.file_index = index;
                self.tree_index = 0;
                self.show(TreeView::new(tree));
                self.count_trees();
            }
            Err(e) => self.message = Some(format!("{e:#}")),
        }
    }

    /// Names the values in support labels such as `82.1/99`; empty names
    /// keep the guessed ones.
    pub(super) fn set_support_names(&mut self, names: Vec<String>) {
        self.symbols
            .set_support_names(names, self.view.source_tree());
        self.layers = Layers::for_tree(
            self.view.tree(),
            Some(&self.layers),
            self.symbols.support_names(),
        );
    }

    fn show(&mut self, mut view: TreeView) {
        self.is_rotated = false;
        // Nothing is collapsed yet, so this cannot fail.
        let _ = view.set_support_source(self.support_source.clone());
        self.symbols.refresh(view.tree());
        if let Some(rule) = self.symbols.collapse_rule()
            && let Err(e) = view.set_collapse(Some(rule))
        {
            self.message = Some(format!("{e:#}"));
        }
        self.layers = Layers::for_tree(
            view.tree(),
            Some(&self.layers),
            self.symbols.support_names(),
        );
        if self.scale == TreeScale::Height && !view.has_heights()
            || self.scale == TreeScale::Length && !view.has_lengths()
        {
            self.scale = default_scale(&view);
        }
        self.clades = view.named_clades();
        self.cursor = view.row_node(0);
        if !self.is_name_width_set {
            self.name_width = fit_name_width(&view, &self.tip_format);
        }
        self.view = view;
        self.tree_generation += 1;
        self.top_row = 0;
        self.left_col = 0;
        self.layout_version += 1;
    }
}

// Counts trees in `path` on another thread, so large files open at once.
pub(super) fn spawn_count(path: &Path, fmt: TreeFmt) -> Receiver<usize> {
    let (tx, rx) = mpsc::channel();
    let path = path.to_path_buf();
    thread::spawn(move || {
        if let Ok(count) = count_trees(&path, fmt) {
            let _ = tx.send(count);
        }
    });
    rx
}

// Picks up a tree count once it is in.
fn poll_counter(counter: &mut Option<Receiver<usize>>, tree_count: &mut Option<usize>) {
    if let Some(rx) = counter {
        match rx.try_recv() {
            Ok(count) => {
                *tree_count = Some(count);
                *counter = None;
            }
            Err(mpsc::TryRecvError::Disconnected) => *counter = None,
            Err(mpsc::TryRecvError::Empty) => (),
        }
    }
}

// Room for the longest tip name as shown, with a space before it and one
// after.
pub(super) fn fit_name_width(view: &TreeView, format: &TipFormat) -> u16 {
    let tree = view.tree();
    let longest = tree
        .leaves()
        .filter_map(|id| tree.label(id))
        .map(|label| format.display(label).chars().count())
        .max()
        .unwrap_or(0);
    u16::try_from(longest + 2)
        .unwrap_or(MAX_NAME_WIDTH)
        .clamp(MIN_NAME_WIDTH, MAX_NAME_WIDTH)
}

// A finite number typed by the user, allowing thousands separators.
fn parse_number(text: &str) -> Option<f64> {
    text.replace(',', "")
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite())
}

// A number without trailing zeros, such as `66.5` or `0`.
fn number_text(value: f64) -> String {
    LayerValue::Number(value).format(None)
}

// The value after `value` in the cycle `next` walks, or the one before it
// when `forward` is false.
fn step_cycle<T: Clone + PartialEq>(value: T, forward: bool, next: impl Fn(&T) -> T) -> T {
    if forward {
        return next(&value);
    }
    // Cycles here are short. A value the cycle never comes back to, such
    // as a custom unit, steps forward instead.
    let mut current = value.clone();
    for _ in 0..64 {
        let following = next(&current);
        if following == value {
            return current;
        }
        current = following;
    }
    next(&value)
}

// Whether a failed read only ran past the last tree, rather than hitting
// a malformed one. `read_tree_at` reports that as "Failed finding tree".
fn is_past_last_tree(error: &anyhow::Error) -> bool {
    error.chain().count() == 1 && error.to_string().starts_with("Failed finding tree")
}

// Node ages for time trees, else branch lengths, else a cladogram.
fn default_scale(view: &TreeView) -> TreeScale {
    if view.has_heights() {
        TreeScale::Height
    } else if view.has_lengths() {
        TreeScale::Length
    } else {
        TreeScale::Cladogram
    }
}

/// Smallest of 1, 2, or 5 times a power of ten at or above `value`.
pub(super) fn nice_step(value: f64) -> f64 {
    let power = 10f64.powf(value.log10().floor());
    [1.0, 2.0, 5.0, 10.0]
        .iter()
        .map(|m| m * power)
        .find(|&s| s >= value * (1.0 - 1e-9))
        .unwrap_or(10.0 * power)
}

// The next round 1, 2, or 5 length above or below `value`.
fn next_round(value: f64, up: bool) -> f64 {
    let power = 10f64.powf(value.log10().floor());
    let steps = [0.5, 1.0, 2.0, 5.0, 10.0, 20.0];
    let mantissa = value / power;
    let found = if up {
        steps.iter().find(|&&m| m > mantissa * (1.0 + 1e-9))
    } else {
        steps.iter().rev().find(|&&m| m < mantissa * (1.0 - 1e-9))
    };
    found.copied().unwrap_or(mantissa) * power
}

/// Fewest decimals, up to `MAX_DECIMALS`, that show `value` exactly.
pub(super) fn length_decimals(value: f64) -> usize {
    (0..=MAX_DECIMALS)
        .find(|&d| {
            let scale = 10f64.powi(d as i32);
            ((value * scale).round() / scale - value).abs() < value.abs() * 1e-9 + 1e-12
        })
        .unwrap_or(MAX_DECIMALS)
}

// Auto, then 0 to `MAX_DECIMALS`, then Auto again.
fn next_decimals(current: Option<usize>) -> Option<usize> {
    match current {
        None => Some(0),
        Some(n) if n < MAX_DECIMALS => Some(n + 1),
        Some(_) => None,
    }
}

pub(super) fn on_off(what: &str, is_on: bool) -> String {
    format!("{what} {}", if is_on { "on" } else { "off" })
}

fn decimals_note(what: &str, decimals: Option<usize>) -> String {
    match decimals {
        Some(n) => format!("{what} decimals: {n}"),
        None => format!("{what} decimals: auto"),
    }
}

fn is_ctrl(key: &KeyEvent, c: char) -> bool {
    key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char(c)
}

// `value + delta`, kept within 0 and `max`.
// Columns from `col` to the span `start..=end`, or 0 inside it.
fn span_distance(col: isize, start: isize, end: isize) -> isize {
    if col < start {
        start - col
    } else if col > end {
        col - end
    } else {
        0
    }
}

fn offset(value: usize, delta: isize, max: usize) -> usize {
    value.saturating_add_signed(delta).min(max)
}

#[cfg(test)]
mod test {
    use super::*;

    use segul_core::core::tree::overview::overview_plot;
    use segul_core::parser::tree::Tree;

    const SIMPLE: &str = "tests/files/trees/simple.nwk";
    const MULTI: &str = "tests/files/trees/multi.nwk";

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn with(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, modifiers)
    }

    fn open(path: &Path) -> Tree {
        read_tree_at(path, TreeFmt::Auto, 0).expect("Failed reading fixture")
    }

    fn app(files: &[PathBuf]) -> App<'_> {
        let mut app = App::new(files, TreeFmt::Auto, TreeView::new(open(&files[0])));
        app.canvas_rows = 3;
        app.canvas_lines = 3;
        app.canvas_cols = 60;
        app
    }

    #[test]
    fn test_cycle_support_source() {
        let files = [PathBuf::from(
            "tests/files/trees/iqtree_concord.cf.tree.nex",
        )];
        let mut app = app(&files);
        assert!(app.symbols.has_support());
        // IQ-TREE `label` is the support, so it is not listed as a value.
        assert!(!app.layers.slots.iter().any(|s| s.layer.name() == "label"));
        app.cycle_support_source(true);
        assert_eq!(
            app.support_source,
            SupportSource::Annotation(String::from("gCF"))
        );
        assert_eq!(app.message.as_deref(), Some("Support from: gCF"));
        assert!(app.layers.slots.iter().any(|s| s.layer.name() == "label"));
        app.cycle_support_source(false);
        assert_eq!(app.support_source, SupportSource::Auto);
        // Each source has a row in the node symbol menu.
        assert!(SYMBOL_MENU.contains(&SymbolMenuItem::Source));
    }

    fn cursor_label(app: &App) -> String {
        app.view.label(app.cursor).unwrap_or("").to_string()
    }

    #[test]
    fn test_cursor_moves() {
        let files = [PathBuf::from(SIMPLE)];
        let mut app = app(&files);
        assert_eq!(cursor_label(&app), "Taxon_A");
        app.handle_key(key(KeyCode::Down));
        assert_eq!(cursor_label(&app), "Taxon_B");
        app.handle_key(key(KeyCode::End));
        assert_eq!(cursor_label(&app), "Taxon_E");
        // The canvas holds three rows, so the last row scrolls into view.
        assert_eq!(app.top_row, 2);
        app.handle_key(key(KeyCode::Down));
        assert_eq!(cursor_label(&app), "Taxon_E");
        app.handle_key(key(KeyCode::Left));
        assert_eq!(cursor_label(&app), "85");
        app.handle_key(key(KeyCode::Right));
        assert_eq!(cursor_label(&app), "Taxon_C");
        app.handle_key(key(KeyCode::Home));
        assert_eq!(app.top_row, 0);
    }

    #[test]
    fn test_fold() {
        let files = [PathBuf::from(SIMPLE)];
        let mut app = app(&files);
        app.handle_key(key(KeyCode::Char(' ')));
        assert_eq!(cursor_label(&app), "98");
        assert!(app.view.is_folded(app.cursor));
        assert_eq!(app.view.row_count(), 4);
        // Right opens the folded clade again.
        app.handle_key(key(KeyCode::Right));
        assert_eq!(app.view.row_count(), 5);
        app.handle_key(key(KeyCode::Enter));
        app.handle_key(key(KeyCode::Char('*')));
        assert_eq!(app.view.row_count(), 5);
    }

    #[test]
    fn test_find_reveals() {
        let files = [PathBuf::from(SIMPLE)];
        let mut app = app(&files);
        app.handle_key(key(KeyCode::Char(' ')));
        app.handle_key(with(KeyCode::Char('f'), KeyModifiers::CONTROL));
        app.handle_key(key(KeyCode::Char('b')));
        assert_eq!(cursor_label(&app), "Taxon_B");
        assert_eq!(app.view.row_count(), 5);
        app.handle_key(key(KeyCode::Esc));
        app.find_query = String::from("taxon");
        app.handle_key(key(KeyCode::F(3)));
        assert_eq!(cursor_label(&app), "Taxon_C");
        app.handle_key(with(KeyCode::F(3), KeyModifiers::SHIFT));
        assert_eq!(cursor_label(&app), "Taxon_B");
    }

    #[test]
    fn test_trees_in_file() {
        let files = [PathBuf::from(MULTI)];
        let mut app = app(&files);
        app.handle_key(key(KeyCode::Char('[')));
        assert_eq!(app.message.as_deref(), Some("At the first tree"));
        app.handle_key(key(KeyCode::Char(']')));
        app.handle_key(key(KeyCode::Char(']')));
        assert_eq!(app.tree_index, 2);
        assert_eq!(cursor_label(&app), "TaxonE");
        app.handle_key(key(KeyCode::Char(']')));
        assert_eq!(app.tree_index, 2);
        assert_eq!(app.message.as_deref(), Some("At the last tree"));
    }

    #[test]
    fn test_count_trees() {
        let files = [PathBuf::from(MULTI)];
        let mut app = app(&files);
        while app.is_busy() {
            app.poll_count();
            thread::yield_now();
        }
        assert_eq!(app.tree_count, Some(3));
        assert_eq!(app.sidebar_count(), 3);
    }

    #[test]
    fn test_switch_files() {
        let files = [PathBuf::from(SIMPLE), PathBuf::from(MULTI)];
        let mut app = app(&files);
        app.handle_key(key(KeyCode::Char('2')));
        app.handle_key(with(KeyCode::PageDown, KeyModifiers::CONTROL));
        assert_eq!(app.file_index, 1);
        assert_eq!(cursor_label(&app), "TaxonA");
        // Layer choices carry over.
        assert!(app.layers.slots[1].visible);
        app.handle_key(with(KeyCode::PageUp, KeyModifiers::CONTROL));
        assert_eq!(app.file_index, 0);
    }

    #[test]
    fn test_zoom_and_scale() {
        let files = [PathBuf::from(SIMPLE)];
        let mut app = app(&files);
        app.handle_key(key(KeyCode::Char('+')));
        assert_eq!(app.zoom, 2);
        // Names take the longest tip, Taxon_A, plus a space each side.
        assert_eq!(app.name_width, 9);
        assert_eq!(app.virtual_cols(), 102);
        app.handle_key(with(KeyCode::Char('0'), KeyModifiers::CONTROL));
        assert_eq!(app.zoom, 1);
        app.handle_key(key(KeyCode::F(4)));
        assert_eq!(app.scale, TreeScale::Cladogram);
        // Tips line up on the right in a cladogram.
        assert_eq!(app.column(app.view.x(app.cursor, app.scale)), 50);
        // `>` still widens the names.
        app.handle_key(key(KeyCode::Char('>')));
        assert_eq!(app.name_width, 11);
    }

    #[test]
    fn test_layers_and_copy() {
        let files = [PathBuf::from(SIMPLE)];
        let mut app = app(&files);
        app.handle_key(key(KeyCode::Char('9')));
        assert_eq!(app.message.as_deref(), Some("No value 9"));
        app.handle_key(key(KeyCode::F(2)));
        assert_eq!(app.message.as_deref(), Some("Branches colored by Support"));
        app.handle_key(key(KeyCode::Left));
        app.handle_key(with(KeyCode::Char('c'), KeyModifiers::CONTROL));
        assert_eq!(
            app.clipboard.as_deref(),
            Some("(Taxon_A:0.12,Taxon_B:0.34)98;")
        );
    }

    #[test]
    fn test_quit() {
        let files = [PathBuf::from(SIMPLE)];
        let mut app = app(&files);
        app.handle_key(key(KeyCode::F(1)));
        assert_eq!(app.overlay, Overlay::Help);
        app.handle_key(key(KeyCode::Esc));
        assert!(!app.should_quit);
        // Esc clears the selection first, then quits.
        app.handle_key(key(KeyCode::Esc));
        assert!(!app.is_selected && !app.should_quit);
        app.handle_key(key(KeyCode::Esc));
        assert!(app.should_quit);
    }

    #[test]
    fn test_clear_selection() {
        let files = [PathBuf::from(SIMPLE)];
        let mut app = app(&files);
        app.handle_key(key(KeyCode::Down));
        app.handle_key(key(KeyCode::Esc));
        assert!(!app.is_selected);
        app.handle_key(with(KeyCode::Char('c'), KeyModifiers::CONTROL));
        assert_eq!(app.message.as_deref(), Some("Select a node first"));
        assert_eq!(app.clipboard, None);
        // The first arrow reselects without moving.
        app.handle_key(key(KeyCode::Down));
        assert!(app.is_selected);
        assert_eq!(cursor_label(&app), "Taxon_B");
        app.handle_key(key(KeyCode::Down));
        assert_eq!(cursor_label(&app), "Taxon_C");
        // A click far from every node clears it; one on a name selects.
        app.areas.canvas = Rect::new(0, 0, 60, 3);
        app.top_row = 0;
        app.handle_mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 3,
            row: 0,
            modifiers: KeyModifiers::NONE,
        });
        assert!(!app.is_selected);
        app.handle_mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 58,
            row: 0,
            modifiers: KeyModifiers::NONE,
        });
        assert!(app.is_selected);
        assert_eq!(cursor_label(&app), "Taxon_A");
    }

    #[test]
    fn test_rotate_and_branch_clicks() {
        let files = [PathBuf::from(SIMPLE)];
        let mut app = app(&files);
        app.handle_key(key(KeyCode::Char('t')));
        assert_eq!(
            app.message.as_deref(),
            Some("Tips have no clades to rotate")
        );
        let root = app.view.tree().root();
        app.set_cursor(root);
        app.handle_key(key(KeyCode::Char('t')));
        assert_eq!(app.message.as_deref(), Some("Rotated the selected branch"));
        assert_eq!(app.view.label(app.view.row_node(0)), Some("Taxon_C"));
        app.handle_key(key(KeyCode::Char('t')));
        assert_eq!(app.view.label(app.view.row_node(0)), Some("Taxon_A"));

        // A click in the middle of a branch picks the clade it leads to.
        app.areas.canvas = Rect::new(0, 0, 60, 12);
        app.canvas_cols = 60;
        app.canvas_rows = 5;
        app.canvas_lines = 12;
        app.top_row = 0;
        app.clear_selection();
        let clade = app.view.tree().parent(app.view.row_node(0)).unwrap();
        let (from, to) = (app.column(0.0), app.column(app.view.x(clade, app.scale)));
        assert!(to - from > 4);
        let click = |app: &mut App, column: isize, row: u16| {
            app.handle_mouse(MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: column as u16,
                row,
                modifiers: KeyModifiers::NONE,
            });
        };
        app.refresh_lines();
        let line_of = |app: &App, node| app.lines().node(node).unwrap() as u16;
        // A, then the clade of A and B on its own line, then B.
        assert_eq!(line_of(&app, clade), 1);
        click(&mut app, (from + to) / 2, 1);
        assert!(app.is_selected);
        assert_eq!(app.cursor, clade);
        // The line joining the root's clades picks the root.
        click(&mut app, from, 2);
        assert_eq!(app.cursor, app.view.tree().root());
        // A click on a node picks it, not the branches starting there.
        let primates = app.view.tree().parent(app.view.row_node(3)).unwrap();
        let at = app.column(app.view.x(primates, app.scale));
        let primates_line = line_of(&app, primates);
        click(&mut app, at, primates_line);
        assert_eq!(app.cursor, primates);
        // Blank lines below the last tip pick nothing.
        click(&mut app, at, primates_line + 4);
        assert!(!app.is_selected);

        // With two lines per row, the clade still sits midway between A
        // and B, and clicks there pick it.
        app.row_lines = 2;
        app.refresh_lines();
        assert_eq!(line_of(&app, clade), 1);
        click(&mut app, (from + to) / 2, 1);
        assert_eq!(app.cursor, clade);
        click(&mut app, (from + to) / 2, 0);
        assert!(!app.is_selected);
    }

    #[test]
    fn test_zoom_keeps_anchor() {
        let files = [PathBuf::from(SIMPLE)];
        let mut app = app(&files);
        app.handle_key(key(KeyCode::End));
        let before = app.column(app.view.x(app.cursor, app.scale));
        app.handle_key(key(KeyCode::Char('+')));
        app.handle_key(key(KeyCode::Char('+')));
        assert_eq!(app.zoom, 4);
        // The cursor stays near the same screen column.
        let after = app.column(app.view.x(app.cursor, app.scale));
        assert!((after - before).abs() <= 1, "{before} -> {after}");
        assert!(app.left_col > 0);
        app.handle_key(key(KeyCode::Char('0')));
        assert_eq!((app.zoom, app.left_col), (1, 0));
    }

    #[test]
    fn test_reroot() {
        let files = [PathBuf::from(SIMPLE)];
        let mut app = app(&files);
        app.handle_key(key(KeyCode::End));
        app.handle_key(key(KeyCode::Char('r')));
        assert_eq!(cursor_label(&app), "Taxon_E");
        assert!(app.view.is_rerooted());
        let tree = app.view.tree();
        assert_eq!(tree.parent(app.cursor), Some(tree.root()));
        app.handle_key(with(KeyCode::Char('R'), KeyModifiers::SHIFT));
        assert_eq!(app.message.as_deref(), Some("Rooted at the midpoint"));
        app.handle_key(with(KeyCode::Char('r'), KeyModifiers::CONTROL));
        assert!(!app.view.is_rerooted());
        assert_eq!(app.view.label(app.view.row_node(0)), Some("Taxon_A"));
        app.handle_key(with(KeyCode::Char('r'), KeyModifiers::CONTROL));
        assert_eq!(app.message.as_deref(), Some("Already at the original root"));
        // On the root itself, the error shows in the status bar.
        app.handle_key(key(KeyCode::Char('r')));
        assert!(app.message.unwrap().contains("root"));
    }

    #[test]
    fn test_height_scale() {
        let files = [PathBuf::from("tests/files/trees/time_tree.nwk")];
        let mut app = app(&files);
        // Time trees open on node heights.
        assert_eq!(app.scale, TreeScale::Height);
        app.handle_key(key(KeyCode::F(4)));
        assert_eq!(app.scale, TreeScale::Cladogram);
        app.handle_key(key(KeyCode::F(4)));
        assert_eq!(app.scale, TreeScale::Length);
        app.handle_key(key(KeyCode::F(4)));
        assert_eq!(app.scale, TreeScale::Height);
        assert_eq!(app.layers.bar_name(), Some("height_95%_HPD"));
        app.handle_key(key(KeyCode::F(5)));
        assert_eq!(app.message.as_deref(), Some("Node bars off"));
        // Rerooting drops heights, so the scale falls back to lengths.
        app.handle_key(key(KeyCode::Char('r')));
        assert_eq!(app.scale, TreeScale::Length);
    }

    #[test]
    fn test_style_keys() {
        let files = [PathBuf::from(SIMPLE)];
        let mut app = app(&files);
        let chord = |app: &mut App, c: char| {
            app.handle_key(with(KeyCode::Char('k'), KeyModifiers::CONTROL));
            app.handle_key(key(KeyCode::Char(c)));
        };
        chord(&mut app, 'h');
        assert_eq!(app.row_lines, 2);
        chord(&mut app, 'h');
        chord(&mut app, 'h');
        assert_eq!(app.row_lines, 1);
        chord(&mut app, 'w');
        assert!(app.is_heavy);
        chord(&mut app, 'g');
        assert!(app.show_grid);
        // A top ruler and a centered scale bar with its length below.
        assert!(app.show_scale_bar && app.top_ruler && !app.bottom_ruler);
        assert_eq!(app.scale_bar_align, ScaleBarAlign::Center);
        // Ctrl+K L opens the scale bar menu; its first entry shows or hides.
        chord(&mut app, 'l');
        assert_eq!(app.overlay, Overlay::ScaleBar(0));
        app.handle_key(key(KeyCode::Char(' ')));
        assert!(!app.show_scale_bar);
        app.handle_key(key(KeyCode::Char(' ')));
        app.handle_key(key(KeyCode::Esc));
        assert_eq!(app.overlay, Overlay::None);
        chord(&mut app, 'a');
        assert!(app.top_ruler && app.bottom_ruler);
        chord(&mut app, 'a');
        assert!(!app.top_ruler && !app.bottom_ruler);
        assert_eq!(app.message.as_deref(), Some("Rulers off"));
        chord(&mut app, 'a');
        assert!(app.top_ruler && !app.bottom_ruler);
        chord(&mut app, 'e');
        assert!(app.scale_bar_ends);
        chord(&mut app, 'p');
        assert_eq!(app.scale_bar_label, ScaleBarLabel::Right);
        chord(&mut app, 'p');
        chord(&mut app, 'p');
        assert_eq!(app.scale_bar_label, ScaleBarLabel::Below);
        chord(&mut app, '.');
        assert_eq!(app.label_decimals, Some(0));
        assert_eq!(app.message.as_deref(), Some("Value decimals: 0"));
        for _ in 0..8 {
            chord(&mut app, ',');
        }
        assert_eq!(app.axis_decimals, None);
    }

    #[test]
    fn test_tip_name_keys() {
        let files = [PathBuf::from(SIMPLE)];
        let mut app = app(&files);
        let chord = |app: &mut App, c: char| {
            app.handle_key(with(KeyCode::Char('k'), KeyModifiers::CONTROL));
            app.handle_key(key(KeyCode::Char(c)));
        };
        let typed = |app: &mut App, text: &str| {
            for c in text.chars() {
                app.handle_key(key(KeyCode::Char(c)));
            }
        };
        chord(&mut app, 'x');
        assert!(app.align_tips);
        chord(&mut app, 'n');
        assert!(app.bold_names);
        assert_eq!(app.message.as_deref(), Some("Bold names on"));
        chord(&mut app, 'u');
        assert!(app.tip_format.spaces());
        assert_eq!(app.tip_format.display("Taxon_A"), "Taxon A");

        // Italic rules cycle, then ask for a pattern.
        chord(&mut app, 'i');
        assert_eq!(app.tip_format.italic(), &ItalicRule::GenusSpecies);
        chord(&mut app, 'i');
        chord(&mut app, 'i');
        assert_eq!(app.tip_format.italic(), &ItalicRule::FirstWords(2));
        chord(&mut app, 'i');
        assert_eq!(app.overlay, Overlay::ItalicPattern(String::new()));
        typed(&mut app, "[");
        app.handle_key(key(KeyCode::Enter));
        assert!(matches!(app.overlay, Overlay::ItalicPattern(_)));
        assert!(
            app.message
                .as_deref()
                .unwrap()
                .starts_with("Failed parsing")
        );
        app.handle_key(key(KeyCode::Backspace));
        typed(&mut app, "A$");
        app.handle_key(key(KeyCode::Enter));
        assert_eq!(app.overlay, Overlay::None);
        assert_eq!(
            app.tip_format.italic(),
            &ItalicRule::Pattern(String::from("A$"))
        );

        // Regex replace applies as it is typed; Esc goes back.
        chord(&mut app, 'f');
        app.handle_key(with(KeyCode::Char('r'), KeyModifiers::CONTROL));
        typed(&mut app, "^Taxon_(\\w)$");
        app.handle_key(key(KeyCode::Tab));
        typed(&mut app, "T$1");
        assert_eq!(app.tip_format.display("Taxon_A"), "TA");
        app.handle_key(key(KeyCode::Esc));
        assert_eq!(app.tip_format.rename(), &TipRename::None);

        chord(&mut app, 'f');
        typed(&mut app, "Taxon_");
        app.handle_key(key(KeyCode::Enter));
        assert_eq!(app.overlay, Overlay::None);
        assert_eq!(app.message.as_deref(), Some("Names renamed"));
        assert_eq!(app.tip_format.display("Taxon_A"), "A");
        // Search and copies keep the names in the file.
        assert_eq!(cursor_label(&app), "Taxon_A");
        assert_eq!(app.name_width, MIN_NAME_WIDTH);
    }

    #[test]
    fn test_scale_bar_length() {
        let files = [PathBuf::from(SIMPLE)];
        let mut app = app(&files);
        let auto = app.scale_bar_length().unwrap();
        app.handle_key(with(KeyCode::Char('k'), KeyModifiers::CONTROL));
        app.handle_key(key(KeyCode::Char('+')));
        assert!(app.show_scale_bar);
        let longer = app.scale_bar_length().unwrap();
        assert!(longer > auto);
        assert_eq!(next_round(0.2, true), 0.5);
        assert_eq!(next_round(0.5, true), 1.0);
        assert!((next_round(1.0, false) - 0.5).abs() < 1e-12);
        assert_eq!(length_decimals(0.25), 2);
        assert_eq!(length_decimals(2.0), 0);
        app.handle_key(with(KeyCode::Char('k'), KeyModifiers::CONTROL));
        app.handle_key(key(KeyCode::Char('0')));
        assert_eq!(app.scale_bar_length, None);
    }

    #[test]
    fn test_scroll_keeps_cursor_in_view() {
        let files = [PathBuf::from("tests/files/trees/caterpillar.nwk")];
        let mut app = app(&files);
        app.canvas_lines = 4;
        let rows = app.view.row_count();
        for row in (0..rows).chain((0..rows).rev()) {
            app.set_cursor(app.view.row_node(row));
            let lines = app.lines();
            let (top, line) = (lines.row(app.top_row), lines.row(row));
            assert!(top <= line && line < top + 4, "row {row}");
        }
        // The view never scrolls past the last line.
        app.scroll_rows(rows as isize);
        let lines = app.lines();
        assert!(lines.total() - lines.row(app.top_row) <= 4 + 1);
    }

    #[test]
    fn test_scale_bar_units() {
        let files = [PathBuf::from("tests/files/trees/time_tree.nwk")];
        let mut app = app(&files);
        // Dated trees: ages on the axis, durations on the bar.
        assert_eq!(app.scale_bar_unit_text().as_deref(), Some("Myr"));
        assert_eq!(app.axis_unit_text().as_deref(), Some("Ma"));
        app.scale = TreeScale::Length;
        assert_eq!(app.axis_unit_text().as_deref(), Some("Myr"));

        // A custom unit typed in the menu.
        let custom = SCALE_MENU
            .iter()
            .position(|i| *i == ScaleMenuItem::CustomUnit)
            .unwrap();
        app.overlay = Overlay::ScaleBar(custom);
        app.handle_key(key(KeyCode::Enter));
        for c in "gen".chars() {
            app.handle_key(key(KeyCode::Char(c)));
        }
        app.handle_key(key(KeyCode::Enter));
        assert_eq!(app.overlay, Overlay::ScaleBar(custom));
        assert_eq!(app.scale_bar_unit_text().as_deref(), Some("gen"));
        // Cycling the unit leaves the custom one.
        app.apply_scale_item(ScaleMenuItem::Unit, true);
        assert_eq!(app.scale_bar_unit, UnitChoice::Auto);

        // Undated trees have no unit unless one is picked.
        let files = [PathBuf::from(SIMPLE)];
        let mut app = self::app(&files);
        assert_eq!(app.scale_bar_unit_text(), None);
        assert_eq!(app.axis_unit_text(), None);
        app.apply_scale_item(ScaleMenuItem::Unit, true);
        app.apply_scale_item(ScaleMenuItem::Unit, true);
        assert_eq!(app.scale_bar_unit_text().as_deref(), Some("subs/site"));
        // Only branch lengths to measure, so the bar always matches.
        app.apply_scale_item(ScaleMenuItem::Values, true);
        assert_eq!(app.scale_bar_values, BarValues::Lengths);
        assert!(!app.is_scale_bar_approximate());
    }

    #[test]
    fn test_scale_bar_place() {
        let files = [PathBuf::from(SIMPLE)];
        let mut app = app(&files);
        let chord = |app: &mut App, c: char| {
            app.handle_key(with(KeyCode::Char('k'), KeyModifiers::CONTROL));
            app.handle_key(key(KeyCode::Char(c)));
        };
        chord(&mut app, 'v');
        assert!(app.scale_bar_top);
        assert_eq!(app.scale_bar_align, ScaleBarAlign::Center);
        chord(&mut app, 'j');
        assert_eq!(app.scale_bar_align, ScaleBarAlign::Right);
        assert_eq!(app.message.as_deref(), Some("Scale bar on the right"));
        chord(&mut app, 'j');
        chord(&mut app, 'j');
        assert_eq!(app.scale_bar_align, ScaleBarAlign::Center);
    }

    #[test]
    fn test_width_ladder_overview() {
        let files = [PathBuf::from(SIMPLE)];
        let mut app = app(&files);
        let chord = |app: &mut App, c: char| {
            app.handle_key(with(KeyCode::Char('k'), KeyModifiers::CONTROL));
            app.handle_key(key(KeyCode::Char(c)));
        };
        let fitted = app.virtual_cols();
        chord(&mut app, ']');
        assert_eq!(app.width_factor, 1.25);
        assert!(app.virtual_cols() > fitted);
        chord(&mut app, '[');
        chord(&mut app, '[');
        assert_eq!(app.message.as_deref(), Some("Tree width 75%"));
        app.handle_key(key(KeyCode::Char('0')));
        assert_eq!(app.width_factor, 1.0);

        // Simple: ((A,B)98,(C,D,E)85); the larger clade comes first.
        chord(&mut app, 'z');
        assert_eq!(app.view.label(app.view.row_node(0)), Some("Taxon_C"));
        chord(&mut app, 'z');
        chord(&mut app, 'z');
        assert_eq!(app.view.label(app.view.row_node(0)), Some("Taxon_A"));

        let modes = app.overview_modes();
        assert!(modes.contains(&OverviewKind::Support));
        assert!(!modes.contains(&OverviewKind::NodeAges));
        chord(&mut app, 'd');
        assert_eq!(app.overview_mode, OverviewKind::Lineages);
        let strip = overview_plot(&app.view, OverviewKind::Support, 10, app.scale);
        assert_eq!(strip.bars.len(), 10);
        assert_eq!((strip.lo, strip.hi), (85.0, 98.0));
        assert_eq!(strip.note, "0% below 70");
    }

    #[test]
    fn test_bars_widen_the_axis() {
        let files = [PathBuf::from("tests/files/trees/time_tree.nwk")];
        let mut app = app(&files);
        app.refresh_bar_extent();
        // The root's HPD reaches older than the root, left of it.
        let (lo, _) = app.x_bounds();
        assert!((lo - -0.6).abs() < 1e-9);
        assert!(app.column(lo) >= 0);
        assert!(app.column(0.0) > app.column(lo));
    }

    #[test]
    fn test_node_symbols_menu() {
        let files = [PathBuf::from("tests/files/trees/support.nwk")];
        let mut app = app(&files);
        app.handle_key(key(KeyCode::F(6)));
        assert_eq!(app.overlay, Overlay::Symbols(0));
        app.handle_key(key(KeyCode::Enter));
        assert!(app.symbols.is_active());
        // Scheme, below the support source, cycles through the presets.
        app.handle_key(key(KeyCode::Down));
        app.handle_key(key(KeyCode::Down));
        app.handle_key(key(KeyCode::Right));
        assert_eq!(app.symbols.scheme(), SupportScheme::UfBoot);
        // Stepping a cutoff makes custom cutoffs, past the value choice and
        // its names.
        for _ in 0..3 {
            app.handle_key(key(KeyCode::Down));
        }
        app.handle_key(key(KeyCode::Left));
        assert_eq!(
            app.symbols.scheme(),
            SupportScheme::Custom {
                weak: 65.0,
                strong: 95.0
            }
        );
        // Typed cutoffs apply, and crossed ones are refused.
        app.handle_key(key(KeyCode::Down));
        app.handle_key(key(KeyCode::Down));
        app.handle_key(key(KeyCode::Enter));
        assert_eq!(app.overlay, Overlay::CutoffText(String::from("65,95")));
        for _ in 0..5 {
            app.handle_key(key(KeyCode::Backspace));
        }
        for c in "80,40".chars() {
            app.handle_key(key(KeyCode::Char(c)));
        }
        app.handle_key(key(KeyCode::Enter));
        assert!(matches!(app.overlay, Overlay::CutoffText(_)));
        assert!(app.message.is_some());
        app.overlay = Overlay::CutoffText(String::from("40,80"));
        app.handle_key(key(KeyCode::Enter));
        assert_eq!(app.symbols.cutoffs(), (40.0, 80.0));
        assert!(matches!(app.overlay, Overlay::Symbols(_)));
        app.handle_key(key(KeyCode::Esc));
        assert_eq!(app.overlay, Overlay::None);

        app.handle_key(with(KeyCode::Char('k'), KeyModifiers::CONTROL));
        app.handle_key(key(KeyCode::Char('k')));
        assert!(app.symbols.show_legend);
        app.handle_key(with(KeyCode::Char('k'), KeyModifiers::CONTROL));
        app.handle_key(key(KeyCode::Char('y')));
        assert_eq!(app.overlay, Overlay::Symbols(0));
    }

    #[test]
    fn test_collapse_menu() {
        let files = [PathBuf::from("tests/files/trees/support.nwk")];
        let mut app = app(&files);
        let rows = app.view.row_count();
        let collapse = SYMBOL_MENU
            .iter()
            .position(|i| *i == SymbolMenuItem::Collapse)
            .unwrap();
        app.overlay = Overlay::Symbols(collapse);
        // On with the weak cutoff, 50, which keeps UFboot 50.
        app.handle_key(key(KeyCode::Enter));
        assert!(app.view.is_collapsed());
        assert_eq!(app.view.collapsed_count(), 0);
        app.handle_key(key(KeyCode::Down));
        app.handle_key(key(KeyCode::Right));
        assert_eq!(app.view.collapsed_count(), 1);
        assert_eq!(app.view.row_count(), rows);
        // Step the cutoff up to 85: UFboot 80 goes too.
        for _ in 0..6 {
            app.handle_key(key(KeyCode::Right));
        }
        assert_eq!(app.symbols.collapse_cutoff(), 85.0);
        assert_eq!(app.view.collapsed_count(), 2);
        // Typed cutoffs apply.
        app.handle_key(key(KeyCode::Enter));
        assert_eq!(app.overlay, Overlay::CollapseText(String::from("85")));
        app.handle_key(key(KeyCode::Backspace));
        app.handle_key(key(KeyCode::Backspace));
        for c in "97".chars() {
            app.handle_key(key(KeyCode::Char(c)));
        }
        app.handle_key(key(KeyCode::Enter));
        assert_eq!(app.view.collapsed_count(), 3);
        // Rooting keeps the collapse.
        app.overlay = Overlay::None;
        app.root_at_midpoint();
        assert!(app.view.is_collapsed());
        app.restore_root();
        assert_eq!(app.view.collapsed_count(), 3);
        // Off restores every branch.
        app.overlay = Overlay::Symbols(collapse);
        app.handle_key(key(KeyCode::Enter));
        assert!(!app.view.is_collapsed());
    }

    #[test]
    fn test_malformed_tree_is_not_the_end() {
        // Kept out of tests/files, where batch tests read every tree.
        let dir = tempfile::tempdir().expect("Failed making a temp dir");
        let path = dir.path().join("malformed_second.nwk");
        std::fs::write(
            &path,
            "((A:0.1,B:0.2):0.3,C:0.4);\n((A:0.1,B:0.2:0.3,C:0.4;\n",
        )
        .expect("Failed writing tree");
        let files = [path];
        let mut app = app(&files);
        app.open_tree(1);
        assert_eq!(app.tree_index, 0);
        let message = app.message.clone().unwrap_or_default();
        assert_ne!(message, "At the last tree");
        assert!(!message.is_empty());

        // Past the last tree of a good file is still the end.
        let files = [PathBuf::from(SIMPLE)];
        let mut simple = self::app(&files);
        simple.open_tree(1);
        assert_eq!(simple.message.as_deref(), Some("At the last tree"));
        assert_eq!(simple.tree_count, Some(1));
    }

    #[test]
    fn test_scale_menu_steps_back() {
        let files = [PathBuf::from(SIMPLE)];
        let mut app = app(&files);
        let at = |item| SCALE_MENU.iter().position(|i| *i == item).unwrap();
        app.overlay = Overlay::ScaleBar(at(ScaleMenuItem::Align));
        assert_eq!(app.scale_bar_align, ScaleBarAlign::Center);
        app.handle_key(key(KeyCode::Left));
        assert_eq!(app.scale_bar_align, ScaleBarAlign::Left);
        app.handle_key(key(KeyCode::Right));
        assert_eq!(app.scale_bar_align, ScaleBarAlign::Center);
        app.overlay = Overlay::ScaleBar(at(ScaleMenuItem::Label));
        app.handle_key(key(KeyCode::Left));
        assert_eq!(app.scale_bar_label, ScaleBarLabel::Above);
        app.overlay = Overlay::ScaleBar(at(ScaleMenuItem::Decimals));
        app.handle_key(key(KeyCode::Left));
        assert_eq!(app.scale_bar_decimals, Some(MAX_DECIMALS));
        app.overlay = Overlay::ScaleBar(at(ScaleMenuItem::Unit));
        app.handle_key(key(KeyCode::Left));
        assert_eq!(app.scale_bar_unit, UnitChoice::Preset("ka"));
    }

    #[test]
    fn test_label_toggles() {
        let files = [PathBuf::from(SIMPLE)];
        let mut app = app(&files);
        let chord = |app: &mut App| {
            app.handle_key(with(KeyCode::Char('k'), KeyModifiers::CONTROL));
            app.handle_key(key(KeyCode::Char('q')));
        };
        let with_names = app.tree_cols();
        chord(&mut app);
        assert!(app.show_tip_names && !app.show_branch_labels);
        chord(&mut app);
        assert!(!app.show_tip_names && app.show_branch_labels);
        // Hidden names give the tree more room.
        assert!(app.tree_cols() > with_names);
        chord(&mut app);
        assert_eq!(app.message.as_deref(), Some("No labels"));
        chord(&mut app);
        assert!(app.show_tip_names && app.show_branch_labels);
    }

    #[test]
    fn test_ladder_clears_rotations() {
        // Simple: ((A,B)98,(C,D,E)85).
        let files = [PathBuf::from(SIMPLE)];
        let mut app = app(&files);
        let chord = |app: &mut App, c: char| {
            app.handle_key(with(KeyCode::Char('k'), KeyModifiers::CONTROL));
            app.handle_key(key(KeyCode::Char(c)));
        };
        let first = |app: &App| app.view.label(app.view.row_node(0)).map(str::to_string);
        app.go_to_node(app.view.tree().root());
        app.handle_key(key(KeyCode::Char('t')));
        assert_eq!(first(&app).as_deref(), Some("Taxon_C"));
        // The first press puts file order back, dropping the rotation.
        chord(&mut app, 'z');
        assert_eq!(app.view.ladder(), Ladder::None);
        assert_eq!(first(&app).as_deref(), Some("Taxon_A"));
        assert!(
            app.message
                .as_deref()
                .is_some_and(|m| m.starts_with("Rotations cleared"))
        );
        chord(&mut app, 'z');
        assert_eq!(app.view.ladder(), Ladder::Decreasing);
    }

    #[test]
    fn test_zoom_to_64() {
        let files = [PathBuf::from(SIMPLE)];
        let mut app = app(&files);
        for _ in 0..ZOOM_LEVELS.len() {
            app.handle_key(key(KeyCode::Char('+')));
        }
        assert_eq!(app.zoom, 64);
    }

    #[test]
    fn test_typed_values() {
        let files = [PathBuf::from("tests/files/trees/support.nwk")];
        let mut app = app(&files);
        let type_text = |app: &mut App, text: &str| {
            while matches!(&app.overlay, Overlay::Text { input, .. } if !input.is_empty()) {
                app.handle_key(key(KeyCode::Backspace));
            }
            for c in text.chars() {
                app.handle_key(key(KeyCode::Char(c)));
            }
            app.handle_key(key(KeyCode::Enter));
        };

        // Scale bar length: Enter types one, an empty one is auto.
        let length = SCALE_MENU
            .iter()
            .position(|i| *i == ScaleMenuItem::Length)
            .unwrap();
        app.overlay = Overlay::ScaleBar(length);
        app.handle_key(key(KeyCode::Enter));
        assert!(matches!(
            app.overlay,
            Overlay::Text {
                field: TextField::BarLength,
                ..
            }
        ));
        type_text(&mut app, "-1");
        assert!(matches!(app.overlay, Overlay::Text { .. }));
        type_text(&mut app, "0.05");
        assert_eq!(app.scale_bar_length, Some(0.05));
        assert_eq!(app.overlay, Overlay::ScaleBar(length));
        app.handle_key(key(KeyCode::Enter));
        type_text(&mut app, "");
        assert_eq!(app.scale_bar_length, None);

        // Value names rename the support layers.
        let names = SYMBOL_MENU
            .iter()
            .position(|i| *i == SymbolMenuItem::ValueNames)
            .unwrap();
        app.overlay = Overlay::Symbols(names);
        app.handle_key(key(KeyCode::Enter));
        type_text(&mut app, "alrt, boot");
        assert_eq!(app.symbols.part_names(), ["alrt", "boot"]);
        app.overlay = Overlay::Symbols(names);
        app.handle_key(key(KeyCode::Enter));
        type_text(&mut app, "");
        assert_eq!(app.symbols.part_names(), ["SH-aLRT", "UFboot"]);

        // Youngest tip age.
        app.overlay = Overlay::Timescale(0);
        app.apply_timescale_item(MenuItem::TipAge);
        type_text(&mut app, "66.5");
        assert_eq!(app.timescale.age.tip_age_ma, 66.5);
        assert!(matches!(app.overlay, Overlay::Timescale(_)));
    }

    #[test]
    fn test_collapse_without_support() {
        let files = [PathBuf::from("tests/files/trees/caterpillar.nwk")];
        let mut app = app(&files);
        app.symbols.set_collapse_cutoff(50.0);
        app.apply_collapse();
        assert_eq!(
            app.message.as_deref(),
            Some("No support values to collapse")
        );
        assert!(!app.view.is_collapsed());
    }
}
