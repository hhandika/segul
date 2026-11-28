//! Viewer state and key bindings.
//!
//! Key bindings follow the alignment viewer. Drawing lives in `ui`; this
//! module only changes state, so it can be tested without a terminal.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::thread;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::{Position, Rect};
use segul_core::core::tree::overview::{
    branch_lengths, density, histogram, lineages_through_time, node_ages, support_values,
    tip_depths, value_range,
};
use segul_core::core::tree::view::{
    Ladder, Segment, TreeScale, TreeView, count_trees, read_tree_at,
};
use segul_core::parser::tree::{NodeId, TreeFmt};

use super::layers::Layers;

/// Columns per unit of tree width, as multiples of the screen width.
pub(super) const ZOOM_LEVELS: [usize; 6] = [1, 2, 4, 8, 16, 32];
const JUMP_COLUMNS: usize = 10;
const MIN_NAME_WIDTH: u16 = 6;
const MAX_NAME_WIDTH: u16 = 60;

/// Popups and prompts over the tree.
#[derive(Debug, PartialEq)]
pub(super) enum Overlay {
    None,
    Find(String),
    Files { query: String, index: usize },
    Help,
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

/// What the overview strip plots.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum OverviewMode {
    /// Mean tip depth along the rows, with the rows in view.
    Profile,
    /// Lineages through time, on a log scale.
    Lineages,
    /// Density of tip distances from the root.
    TipDepths,
    /// Histogram of branch lengths.
    BranchLengths,
    /// Histogram of support values.
    Support,
    /// Density of node ages in time trees.
    NodeAges,
}

impl OverviewMode {
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Profile => "Tip depth along rows",
            Self::Lineages => "Lineages through time",
            Self::TipDepths => "Tip depth density",
            Self::BranchLengths => "Branch lengths",
            Self::Support => "Support",
            Self::NodeAges => "Node age density",
        }
    }
}

/// A plotted overview: bar heights from 0 to 1, and the range across.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct OverviewStrip {
    pub(super) bars: Vec<f64>,
    pub(super) lo: f64,
    pub(super) hi: f64,
    pub(super) note: String,
}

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
    counter: Option<Receiver<usize>>,
    /// Named clades, for the sidebar.
    pub(super) clades: Vec<NodeId>,
    pub(super) cursor: NodeId,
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
    pub(super) show_rulers: bool,
    pub(super) show_grid: bool,
    pub(super) show_scale_bar: bool,
    /// Draw end marks on the scale bar.
    pub(super) scale_bar_ends: bool,
    pub(super) scale_bar_label: ScaleBarLabel,
    /// Scale bar above the tree instead of below it.
    pub(super) scale_bar_top: bool,
    pub(super) scale_bar_align: ScaleBarAlign,
    /// Scale bar length in tree units; `None` picks a round one.
    pub(super) scale_bar_length: Option<f64>,
    /// Decimals of layer values and of axis labels; `None` picks them.
    pub(super) label_decimals: Option<usize>,
    pub(super) axis_decimals: Option<usize>,
    pub(super) show_sidebar: bool,
    pub(super) sidebar_tab: SidebarTab,
    /// Columns for tip names: the longest name, until resized.
    pub(super) name_width: u16,
    // Whether the names were resized, so new trees keep that width.
    is_name_width_set: bool,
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
    pub(super) canvas_cols: usize,
    /// Changes whenever rows change, so cached drawings can be refreshed.
    pub(super) layout_version: u64,
    /// Overview strip with the width, layout version, and mode it was made
    /// for.
    pub(super) overview: Option<(usize, u64, OverviewMode, OverviewStrip)>,
    pub(super) overview_mode: OverviewMode,
    /// Tree width as a share of the fitted width, times the zoom.
    pub(super) width_factor: f64,
    // Positions node bars reach, with what they were found for.
    bar_extent: Option<(f64, f64)>,
    bar_extent_key: Option<(Option<String>, TreeScale, u64)>,
    pub(super) areas: Areas,
}

impl<'a> App<'a> {
    pub(super) fn new(files: &'a [PathBuf], input_fmt: TreeFmt, view: TreeView) -> Self {
        let layers = Layers::for_tree(view.tree(), None);
        let scale = default_scale(&view);
        let name_width = fit_name_width(&view);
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
            view,
            top_row: 0,
            left_col: 0,
            zoom: ZOOM_LEVELS[0],
            scale,
            row_lines: 1,
            is_heavy: false,
            show_rulers: true,
            show_grid: false,
            show_scale_bar: false,
            scale_bar_ends: true,
            scale_bar_label: ScaleBarLabel::Right,
            scale_bar_length: None,
            scale_bar_top: false,
            scale_bar_align: ScaleBarAlign::Left,
            label_decimals: None,
            axis_decimals: None,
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
            canvas_cols: 1,
            layout_version: 0,
            overview: None,
            overview_mode: OverviewMode::Profile,
            width_factor: 1.0,
            bar_extent: None,
            bar_extent_key: None,
            areas: Areas::default(),
        };
        app.count_trees();
        app
    }

    pub(super) fn path(&self) -> &Path {
        &self.files[self.file_index]
    }

    /// Whether trees are still being counted.
    pub(super) fn is_counting(&self) -> bool {
        self.counter.is_some()
    }

    /// Picks up the tree count when the background count finishes.
    pub(super) fn poll_count(&mut self) {
        if let Some(rx) = &self.counter {
            match rx.try_recv() {
                Ok(count) => {
                    self.tree_count = Some(count);
                    self.counter = None;
                }
                Err(mpsc::TryRecvError::Disconnected) => self.counter = None,
                Err(mpsc::TryRecvError::Empty) => (),
            }
        }
    }

    // Counts trees on another thread, so large files open at once.
    fn count_trees(&mut self) {
        let (tx, rx) = mpsc::channel();
        let path = self.path().to_path_buf();
        let fmt = self.input_fmt;
        thread::spawn(move || {
            if let Ok(count) = count_trees(&path, fmt) {
                let _ = tx.send(count);
            }
        });
        self.tree_count = None;
        self.counter = Some(rx);
    }

    /// Canvas columns for branches; tip names use the rest, up to half the
    /// canvas.
    pub(super) fn tree_cols(&self) -> usize {
        let names = (self.name_width as usize).min(self.canvas_cols / 2);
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
                KeyCode::Char('a' | 'A') => {
                    self.show_rulers = !self.show_rulers;
                    self.message = Some(on_off("Rulers", self.show_rulers));
                }
                KeyCode::Char('g' | 'G') => {
                    self.show_grid = !self.show_grid;
                    self.message = Some(on_off("Grid lines", self.show_grid));
                }
                KeyCode::Char('l' | 'L') => {
                    self.show_scale_bar = !self.show_scale_bar;
                    self.message = Some(on_off("Scale bar", self.show_scale_bar));
                }
                KeyCode::Char('e' | 'E') => {
                    self.scale_bar_ends = !self.scale_bar_ends;
                    self.message = Some(on_off("Scale bar end marks", self.scale_bar_ends));
                }
                KeyCode::Char('p' | 'P') => self.cycle_scale_bar_label(),
                KeyCode::Char('v' | 'V') => {
                    self.scale_bar_top = !self.scale_bar_top;
                    self.message = Some(String::from(if self.scale_bar_top {
                        "Scale bar above the tree"
                    } else {
                        "Scale bar below the tree"
                    }));
                }
                KeyCode::Char('j' | 'J') => {
                    self.scale_bar_align = match self.scale_bar_align {
                        ScaleBarAlign::Left => ScaleBarAlign::Center,
                        ScaleBarAlign::Center => ScaleBarAlign::Right,
                        ScaleBarAlign::Right => ScaleBarAlign::Left,
                    };
                    self.message = Some(format!(
                        "Scale bar on the {}",
                        match self.scale_bar_align {
                            ScaleBarAlign::Left => "left",
                            ScaleBarAlign::Center => "center",
                            ScaleBarAlign::Right => "right",
                        }
                    ));
                }
                KeyCode::Char('+' | '=') => self.step_scale_bar(true),
                KeyCode::Char('-' | '_') => self.step_scale_bar(false),
                KeyCode::Char('0') => {
                    self.scale_bar_length = None;
                    self.message = Some(String::from("Scale bar length: auto"));
                }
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
                KeyCode::Char('m' | 'M') => self.root_at_midpoint(),
                KeyCode::Char('o' | 'O') => self.restore_root(),
                KeyCode::Char('r' | 'R') => self.root_on_cursor(),
                KeyCode::Char('s' | 'S') => self.toggle_scale(),
                KeyCode::Char('t' | 'T') => self.toggle_sidebar_tab(),
                _ => self.message = Some(String::from("Unknown chord")),
            }
            return;
        }
        let page = self.canvas_rows.saturating_sub(1).max(1) as isize;
        match key.code {
            KeyCode::Esc => self.should_quit = true,
            KeyCode::Char('q') if ctrl => self.should_quit = true,
            KeyCode::Char('k') if ctrl => {
                self.is_chord = true;
                self.message = Some(String::from(
                    "Ctrl+K: C color · B bars · S scale · H rows · W lines · A G L E P V J + - 0 axis · . , decimals · T list · R M O root",
                ));
            }
            KeyCode::Char('f') if ctrl => self.overlay = Overlay::Find(String::new()),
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
            KeyCode::End => self.set_cursor(self.view.row_node(self.view.row_count() - 1)),
            KeyCode::PageUp if ctrl => self.step_file(-1),
            KeyCode::PageDown if ctrl => self.step_file(1),
            KeyCode::PageUp => self.move_row(-page),
            KeyCode::PageDown => self.move_row(page),
            _ => (),
        }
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
                if self.areas.overview.contains(at) {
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
        let last = self.view.row_count().saturating_sub(1);
        let row = offset(self.cursor_row(), delta, last);
        self.set_cursor(self.view.row_node(row));
    }

    fn go_parent(&mut self) {
        match self.view.tree().parent(self.cursor) {
            Some(parent) => self.set_cursor(parent),
            None => self.message = Some(String::from("At the root")),
        }
    }

    // Opens a folded clade, or moves to the first child.
    fn go_child(&mut self) {
        if self.view.is_folded(self.cursor) {
            self.toggle_fold();
        } else if let Some(child) = self.view.tree().first_child(self.cursor) {
            self.set_cursor(child);
        }
    }

    pub(super) fn set_cursor(&mut self, id: NodeId) {
        self.cursor = id;
        self.scroll_to_cursor();
    }

    /// Unfolds clades hiding `id`, then moves to it and centers it.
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
        let row = self.cursor_row();
        if row < self.top_row {
            self.top_row = row;
        } else if row >= self.top_row + self.canvas_rows {
            self.top_row = row + 1 - self.canvas_rows;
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
        let rows = self.view.row_count();
        self.top_row = self.top_row.min(rows.saturating_sub(self.canvas_rows));
        let max_left = self.virtual_cols().saturating_sub(self.tree_cols());
        self.left_col = self.left_col.min(max_left);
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
        canvas.contains(at).then(|| (at.x - canvas.x) as usize)
    }

    fn root_on_cursor(&mut self) {
        let result = self.view.root_on(self.cursor);
        self.after_root(result, "Rooted on the selected branch");
    }

    fn root_at_midpoint(&mut self) {
        let result = self.view.root_at_midpoint();
        self.after_root(result, "Rooted at the midpoint");
    }

    fn restore_root(&mut self) {
        if !self.view.restore_root() {
            self.message = Some(String::from("Already at the original root"));
            return;
        }
        let root = self.view.tree().root();
        self.after_root(Ok(root), "Original root restored");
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
            self.message = Some(format!("No layer {}", slot + 1));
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

    // File order, then larger clades first, then smaller first.
    fn cycle_ladder(&mut self) {
        let next = match self.view.ladder() {
            Ladder::None => Ladder::Decreasing,
            Ladder::Decreasing => Ladder::Increasing,
            Ladder::Increasing => Ladder::None,
        };
        self.view.ladderize(next);
        self.layout_version += 1;
        self.go_to_node(self.cursor);
        self.message = Some(String::from(match next {
            Ladder::None => "Clades in file order",
            Ladder::Decreasing => "Larger clades first",
            Ladder::Increasing => "Smaller clades first",
        }));
    }

    /// Overview plots the tree has data for.
    pub(super) fn overview_modes(&self) -> Vec<OverviewMode> {
        let tree = self.view.tree();
        let mut modes = vec![
            OverviewMode::Profile,
            OverviewMode::Lineages,
            OverviewMode::TipDepths,
        ];
        if self.view.has_lengths() {
            modes.push(OverviewMode::BranchLengths);
        }
        if !support_values(tree).is_empty() {
            modes.push(OverviewMode::Support);
        }
        if self.view.has_heights() {
            modes.push(OverviewMode::NodeAges);
        }
        modes
    }

    fn cycle_overview(&mut self) {
        let modes = self.overview_modes();
        let at = modes.iter().position(|&m| m == self.overview_mode);
        self.overview_mode = modes[at.map_or(0, |i| (i + 1) % modes.len())];
        self.message = Some(format!("Overview: {}", self.overview_mode.name()));
    }

    /// Plot of `mode` in `bins` bars, for the overview strip.
    pub(super) fn overview_strip(&self, mode: OverviewMode, bins: usize) -> OverviewStrip {
        let view = &self.view;
        let scale = self.scale;
        let empty = OverviewStrip {
            bars: vec![0.0; bins],
            lo: 0.0,
            hi: 0.0,
            note: String::new(),
        };
        let scaled = |values: Vec<f64>| -> Vec<f64> {
            let max = values.iter().copied().fold(0.0, f64::max);
            values
                .into_iter()
                .map(|v| if max > 0.0 { v / max } else { 0.0 })
                .collect()
        };
        let counts = |values: &[f64], range| -> Vec<f64> {
            histogram(values, bins, range)
                .into_iter()
                .map(f64::from)
                .collect()
        };
        match mode {
            OverviewMode::Profile => OverviewStrip {
                bars: view.overview(bins, scale),
                ..empty
            },
            OverviewMode::Lineages => {
                let steps = lineages_through_time(view, scale);
                let (lo, hi) = view.x_range(scale);
                let max = steps.iter().map(|s| s.1).max().unwrap_or(0);
                let bars = (0..bins)
                    .map(|i| {
                        let x = lo + (hi - lo) * (i as f64 + 0.5) / bins as f64;
                        // Lineages alive at `x`: the last change at or before it.
                        let count = steps
                            .iter()
                            .take_while(|s| s.0 <= x)
                            .last()
                            .map_or(0, |s| s.1);
                        ((count + 1) as f64).ln() / ((max + 1) as f64).ln().max(f64::MIN_POSITIVE)
                    })
                    .collect();
                OverviewStrip {
                    bars,
                    lo,
                    hi,
                    note: format!("up to {max} lineages, log scale"),
                }
            }
            OverviewMode::TipDepths | OverviewMode::NodeAges => {
                let values = if mode == OverviewMode::TipDepths {
                    tip_depths(view, scale)
                } else {
                    node_ages(view)
                };
                let Some((lo, hi)) = value_range(&values) else {
                    return empty;
                };
                OverviewStrip {
                    bars: scaled(density(&values, bins, (lo, hi))),
                    lo,
                    hi,
                    note: format!("{} values", values.len()),
                }
            }
            OverviewMode::BranchLengths => {
                let (tips, internal) = branch_lengths(view.tree());
                let all: Vec<f64> = tips.iter().chain(&internal).copied().collect();
                let Some(range) = value_range(&all) else {
                    return empty;
                };
                OverviewStrip {
                    bars: scaled(counts(&all, range)),
                    lo: range.0,
                    hi: range.1,
                    note: format!("{} tip, {} internal", tips.len(), internal.len()),
                }
            }
            OverviewMode::Support => {
                let values = support_values(view.tree());
                let Some(range) = value_range(&values) else {
                    return empty;
                };
                // Percentages run to 100; proportions to 1.
                let cutoff = if range.1 > 1.0 { 70.0 } else { 0.7 };
                let below = values.iter().filter(|&&v| v < cutoff).count();
                OverviewStrip {
                    bars: scaled(counts(&values, range)),
                    lo: range.0,
                    hi: range.1,
                    note: format!(
                        "{:.0}% below {cutoff}",
                        below as f64 * 100.0 / values.len() as f64
                    ),
                }
            }
        }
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

    /// Scale bar length: the one set, or a round length about a fifth of
    /// the tree wide.
    pub(super) fn scale_bar_length(&self) -> Option<f64> {
        let per_col = self.units_per_col()?;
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
        self.message = Some(format!(
            "Scale bar length: {next:.*}",
            length_decimals(next)
        ));
    }

    // Length right of the scale bar, centered above it, or below it.
    fn cycle_scale_bar_label(&mut self) {
        self.scale_bar_label = match self.scale_bar_label {
            ScaleBarLabel::Right => ScaleBarLabel::Above,
            ScaleBarLabel::Above => ScaleBarLabel::Below,
            ScaleBarLabel::Below => ScaleBarLabel::Right,
        };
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
        let newick = self.view.subtree_newick(self.cursor);
        let tips = self.view.tips_below(self.cursor);
        self.clipboard = Some(newick);
        self.message = Some(format!("Copied subtree of {tips} tip(s) as Newick"));
    }

    // The node on the clicked row nearest the click. Clicking the cursor
    // again folds or unfolds it.
    fn click_canvas(&mut self, at: Position) {
        let canvas = self.areas.canvas;
        let row = self.top_row + (at.y - canvas.y) as usize / self.row_lines;
        if row >= self.view.row_count() {
            return;
        }
        let col = (at.x - canvas.x) as isize;
        let nearest = self
            .view
            .segments(row, 1, self.scale)
            .into_iter()
            .filter_map(|s| match s {
                Segment::Branch { node, to, .. } => Some((node, self.column(to))),
                Segment::Connector { .. } => None,
            })
            .min_by_key(|&(node, node_col)| {
                // Labels follow tips, so clicks on them pick the tip.
                let distance = if self.view.tree().is_leaf(node) && col > node_col {
                    0
                } else {
                    (col - node_col).abs()
                };
                (distance, -node_col)
            })
            .map(|(node, _)| node);
        if let Some(node) = nearest {
            if node == self.cursor && !self.view.tree().is_leaf(node) {
                self.toggle_fold();
            } else {
                self.set_cursor(node);
            }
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
        if area.width == 0 || self.overview_mode != OverviewMode::Profile {
            return;
        }
        let x = column.saturating_sub(area.x) as usize;
        let rows = self.view.row_count();
        let row = (x * rows / area.width as usize).min(rows.saturating_sub(1));
        self.cursor = self.view.row_node(row);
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
            Ok(tree) => {
                self.tree_index = index;
                self.show(TreeView::new(tree));
            }
            Err(_) => {
                self.message = Some(String::from("At the last tree"));
                if self.tree_count.is_none() {
                    self.tree_count = Some(self.tree_index + 1);
                }
            }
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
            Ok(tree) => {
                self.file_index = index;
                self.tree_index = 0;
                self.show(TreeView::new(tree));
                self.count_trees();
            }
            Err(e) => self.message = Some(format!("{e:#}")),
        }
    }

    fn show(&mut self, view: TreeView) {
        self.layers = Layers::for_tree(view.tree(), Some(&self.layers));
        if self.scale == TreeScale::Height && !view.has_heights()
            || self.scale == TreeScale::Length && !view.has_lengths()
        {
            self.scale = default_scale(&view);
        }
        self.clades = view.named_clades();
        self.cursor = view.row_node(0);
        if !self.is_name_width_set {
            self.name_width = fit_name_width(&view);
        }
        self.view = view;
        self.top_row = 0;
        self.left_col = 0;
        self.layout_version += 1;
    }
}

// Room for the longest tip name, with a space before it and one after.
fn fit_name_width(view: &TreeView) -> u16 {
    let tree = view.tree();
    let longest = tree
        .leaves()
        .filter_map(|id| tree.label(id))
        .map(|label| label.chars().count())
        .max()
        .unwrap_or(0);
    u16::try_from(longest + 2)
        .unwrap_or(MAX_NAME_WIDTH)
        .clamp(MIN_NAME_WIDTH, MAX_NAME_WIDTH)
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

fn on_off(what: &str, is_on: bool) -> String {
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
fn offset(value: usize, delta: isize, max: usize) -> usize {
    value.saturating_add_signed(delta).min(max)
}

#[cfg(test)]
mod test {
    use super::*;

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
        app.canvas_cols = 60;
        app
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
        while app.is_counting() {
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
        assert_eq!(app.message.as_deref(), Some("No layer 9"));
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
        app.handle_key(key(KeyCode::Esc));
        assert!(app.should_quit);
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
        chord(&mut app, 'l');
        assert!(app.show_scale_bar && app.show_rulers);
        chord(&mut app, 'a');
        assert!(!app.show_rulers);
        assert_eq!(app.message.as_deref(), Some("Rulers off"));
        chord(&mut app, 'e');
        assert!(!app.scale_bar_ends);
        chord(&mut app, 'p');
        assert_eq!(app.scale_bar_label, ScaleBarLabel::Above);
        chord(&mut app, 'p');
        chord(&mut app, 'p');
        assert_eq!(app.scale_bar_label, ScaleBarLabel::Right);
        chord(&mut app, '.');
        assert_eq!(app.label_decimals, Some(0));
        assert_eq!(app.message.as_deref(), Some("Value decimals: 0"));
        for _ in 0..8 {
            chord(&mut app, ',');
        }
        assert_eq!(app.axis_decimals, None);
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
    fn test_scale_bar_place() {
        let files = [PathBuf::from(SIMPLE)];
        let mut app = app(&files);
        let chord = |app: &mut App, c: char| {
            app.handle_key(with(KeyCode::Char('k'), KeyModifiers::CONTROL));
            app.handle_key(key(KeyCode::Char(c)));
        };
        chord(&mut app, 'v');
        assert!(app.scale_bar_top);
        chord(&mut app, 'j');
        assert_eq!(app.scale_bar_align, ScaleBarAlign::Center);
        assert_eq!(app.message.as_deref(), Some("Scale bar on the center"));
        chord(&mut app, 'j');
        chord(&mut app, 'j');
        assert_eq!(app.scale_bar_align, ScaleBarAlign::Left);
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
        assert!(modes.contains(&OverviewMode::Support));
        assert!(!modes.contains(&OverviewMode::NodeAges));
        chord(&mut app, 'd');
        assert_eq!(app.overview_mode, OverviewMode::Lineages);
        let strip = app.overview_strip(OverviewMode::Support, 10);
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
}
