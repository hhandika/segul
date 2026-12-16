//! Viewer state and key bindings.
//!
//! Key bindings follow the alignment viewer. Drawing lives in `ui`; this
//! module only changes state, so it can be tested without a terminal.

use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use segul_core::core::tree::overview::{OverviewKind, OverviewPlot};
use segul_core::core::tree::support::SupportSource;
use segul_core::core::tree::tip_label::TipFormat;
use segul_core::core::tree::view::{LayerValue, TreeScale, TreeView};
use segul_core::parser::tree::{NodeId, TreeFmt};

use super::compare::CompareState;
use super::layers::Layers;
use super::lines::LineLayout;
use super::symbols::SymbolState;
use super::timescale::TimescaleState;
use super::units::{BarValues, UnitChoice};

mod count;
mod display;
mod keys;
mod navigate;
mod scale;
mod state;
mod support;

pub(super) use state::{
    Areas, Overlay, ReplaceForm, SCALE_MENU, ScaleBarAlign, ScaleBarLabel, ScaleMenuItem,
    SidebarTab, TextField,
};

pub(super) use count::spawn_count;

/// Columns per unit of tree width, as multiples of the screen width.
pub(super) const ZOOM_LEVELS: [usize; 7] = [1, 2, 4, 8, 16, 32, 64];
const JUMP_COLUMNS: usize = 10;
/// Columns a click may land from a node and still pick it.
const CLICK_COLUMNS: isize = 2;
const MIN_NAME_WIDTH: u16 = 6;
const MAX_NAME_WIDTH: u16 = 60;
/// Columns each timescale interval needs, on average, for auto divisions.
const MIN_BAND_COLUMNS: f64 = 6.0;

/// Tree width steps, as shares of the fitted width.
const WIDTH_MIN: f64 = 0.5;
const WIDTH_MAX: f64 = 3.0;
const WIDTH_STEP: f64 = 0.25;

/// Canvas lines per row, at most.
const MAX_ROW_LINES: usize = 3;
/// Most decimals the settings cycle through.
const MAX_DECIMALS: usize = 6;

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
    use super::super::symbols::{SYMBOL_MENU, SymbolMenuItem};
    use super::super::timescale::MenuItem;
    use super::*;
    use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
    use ratatui::layout::Rect;
    use segul_core::core::tree::support::SupportScheme;
    use segul_core::core::tree::tip_label::ItalicRule;
    use segul_core::core::tree::tip_label::TipRename;
    use segul_core::core::tree::view::{Ladder, read_tree_at};
    use std::thread;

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
