//! State and input of the MAF viewer: which block is open, the cursor, and
//! display settings.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::{Position, Rect};
use segul_core::core::maf::view::{MafBlock, MafOverview, MafView};

use crate::cli::view::align::palette::ColorMode;

/// Terminal lines of each block in the block list.
pub(super) const SIDEBAR_LINES: usize = 3;
const DEFAULT_ZOOM: usize = 1;
const MAX_ZOOM: usize = 4;
const JUMP_COLUMNS: usize = 10;
const DEFAULT_NAME_WIDTH: u16 = 16;
const MIN_NAME_WIDTH: u16 = 6;
const MAX_NAME_WIDTH: u16 = 60;

/// What the overview bars measure.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum OverviewMeasure {
    Score,
    Sequences,
    Coverage,
    Density,
    Gaps,
    Inversions,
    Species,
}

impl OverviewMeasure {
    pub(super) fn label(self) -> &'static str {
        match self {
            OverviewMeasure::Score => "Block score",
            OverviewMeasure::Sequences => "Sequences",
            OverviewMeasure::Coverage => "Aligned bases",
            OverviewMeasure::Density => "Block density",
            OverviewMeasure::Gaps => "Insertion ratio",
            OverviewMeasure::Inversions => "Reverse strand",
            OverviewMeasure::Species => "Species presence",
        }
    }

    fn next(self) -> Self {
        match self {
            OverviewMeasure::Score => OverviewMeasure::Sequences,
            OverviewMeasure::Sequences => OverviewMeasure::Coverage,
            OverviewMeasure::Coverage => OverviewMeasure::Density,
            OverviewMeasure::Density => OverviewMeasure::Gaps,
            OverviewMeasure::Gaps => OverviewMeasure::Inversions,
            OverviewMeasure::Inversions => OverviewMeasure::Species,
            OverviewMeasure::Species => OverviewMeasure::Score,
        }
    }
}

/// A popup or prompt over the viewer.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Overlay {
    None,
    Help,
    GoTo(String),
}

/// Screen areas from the last draw, for mouse input.
#[derive(Debug, Default)]
pub(super) struct Areas {
    pub(super) grid: Rect,
    pub(super) names: Rect,
    pub(super) divider: Rect,
    pub(super) overview: Rect,
    pub(super) sidebar: Rect,
}

pub(super) struct App {
    pub(super) view: MafView,
    pub(super) block: MafBlock,
    /// Block columns shown, in order: all of them, or those where the
    /// reference has a base.
    pub(super) columns: Vec<usize>,
    pub(super) row: usize,
    /// Cursor column among the shown columns.
    pub(super) column: usize,
    pub(super) top_row: usize,
    pub(super) left_column: usize,
    pub(super) zoom: usize,
    pub(super) color: ColorMode,
    pub(super) letters: bool,
    pub(super) hide_reference_gaps: bool,
    pub(super) show_sidebar: bool,
    pub(super) measure: OverviewMeasure,
    pub(super) name_width: u16,
    pub(super) overlay: Overlay,
    pub(super) message: Option<String>,
    pub(super) should_quit: bool,
    pub(super) grid_rows: usize,
    pub(super) grid_cols: usize,
    /// Blocks the list shows at once.
    pub(super) sidebar_shown: usize,
    pub(super) areas: Areas,
    sidebar_top: usize,
    overview: Option<MafOverview>,
    species_grid: Option<(usize, usize, Vec<f32>)>,
    is_chord: bool,
    resizing: bool,
}

impl App {
    pub(super) fn new(view: MafView) -> anyhow::Result<Self> {
        let block = view.block(0)?;
        let mut app = Self {
            view,
            block,
            columns: Vec::new(),
            row: 0,
            column: 0,
            top_row: 0,
            left_column: 0,
            zoom: DEFAULT_ZOOM,
            color: ColorMode::Base,
            letters: true,
            hide_reference_gaps: false,
            show_sidebar: true,
            measure: OverviewMeasure::Score,
            name_width: DEFAULT_NAME_WIDTH,
            overlay: Overlay::None,
            message: None,
            should_quit: false,
            grid_rows: 1,
            grid_cols: 1,
            sidebar_shown: 1,
            areas: Areas::default(),
            sidebar_top: 0,
            overview: None,
            species_grid: None,
            is_chord: false,
            resizing: false,
        };
        app.update_columns();
        Ok(app)
    }

    pub(super) fn index(&self) -> usize {
        self.block.index
    }

    /// Block column under the cursor.
    pub(super) fn block_column(&self) -> Option<usize> {
        self.columns.get(self.column).copied()
    }

    /// Columns that fit in the grid from `left_column`.
    pub(super) fn visible_columns(&self) -> usize {
        (self.grid_cols / self.zoom).min(self.columns.len().saturating_sub(self.left_column))
    }

    /// Overview bars for a strip `width` cells wide, computed once per
    /// width.
    pub(super) fn ensure_overview(&mut self, width: usize) {
        let width = width.max(1);
        if self.overview.as_ref().is_none_or(|o| o.bins.len() != width) {
            self.overview = Some(self.view.overview(width));
        }
    }

    pub(super) fn overview_ref(&self) -> Option<&MafOverview> {
        self.overview.as_ref()
    }

    /// Species presence heatmap for `(row_bins, col_bins)`, computed once
    /// per size.
    pub(super) fn ensure_species_grid(&mut self, row_bins: usize, col_bins: usize) {
        let row_bins = row_bins.max(1).min(self.view.species().len());
        let col_bins = col_bins.max(1);
        if self
            .species_grid
            .as_ref()
            .is_none_or(|(r, c, _)| *r != row_bins || *c != col_bins)
        {
            let grid = self.view.species_grid(row_bins, col_bins);
            self.species_grid = Some((row_bins, col_bins, grid));
        }
    }

    pub(super) fn species_grid_ref(&self) -> Option<(usize, usize, &[f32])> {
        self.species_grid
            .as_ref()
            .map(|(r, c, v)| (*r, *c, v.as_slice()))
    }

    /// Bar of the overview holding the current block.
    pub(super) fn current_bin(&self) -> Option<usize> {
        let overview = self.overview.as_ref()?;
        let index = self.index();
        if overview.is_by_position {
            let summary = self.view.block_summary(index)?;
            let length = (overview.end - overview.start).max(1);
            let offset = summary.start.saturating_sub(overview.start).min(length - 1);
            let bins = overview.bins.len() as u128;
            return Some((offset as u128 * bins / length as u128) as usize);
        }
        Some(index * overview.bins.len() / self.view.block_count().max(1))
    }

    /// First block the list shows, keeping the current block in view.
    pub(super) fn sidebar_first(&mut self) -> usize {
        let shown = self.sidebar_shown.max(1);
        let index = self.index();
        if index < self.sidebar_top {
            self.sidebar_top = index;
        } else if index >= self.sidebar_top + shown {
            self.sidebar_top = index + 1 - shown;
        }
        let last_top = self.view.block_count().saturating_sub(shown);
        self.sidebar_top = self.sidebar_top.min(last_top);
        self.sidebar_top
    }

    /// Keeps the cursor inside the grid after a resize or a new block.
    pub(super) fn clamp_scroll(&mut self) {
        let rows = self.block.rows.len();
        self.row = self.row.min(rows.saturating_sub(1));
        self.column = self.column.min(self.columns.len().saturating_sub(1));
        let page_rows = self.grid_rows.max(1);
        if self.row < self.top_row {
            self.top_row = self.row;
        } else if self.row >= self.top_row + page_rows {
            self.top_row = self.row + 1 - page_rows;
        }
        self.top_row = self.top_row.min(rows.saturating_sub(page_rows));
        let page_columns = (self.grid_cols / self.zoom).max(1);
        if self.column < self.left_column {
            self.left_column = self.column;
        } else if self.column >= self.left_column + page_columns {
            self.left_column = self.column + 1 - page_columns;
        }
        self.left_column = self
            .left_column
            .min(self.columns.len().saturating_sub(page_columns));
    }

    pub(super) fn handle_key(&mut self, key: KeyEvent) {
        self.message = None;
        match &self.overlay {
            Overlay::None => self.handle_view_key(key),
            Overlay::Help => {
                if matches!(key.code, KeyCode::Esc | KeyCode::F(1) | KeyCode::Enter)
                    || is_ctrl(&key, 'q')
                {
                    self.overlay = Overlay::None;
                }
            }
            Overlay::GoTo(_) => self.handle_goto_key(key),
        }
    }

    pub(super) fn handle_mouse(&mut self, mouse: MouseEvent) {
        if self.overlay != Overlay::None {
            return;
        }
        let ctrl = mouse.modifiers.contains(KeyModifiers::CONTROL);
        let shift = mouse.modifiers.contains(KeyModifiers::SHIFT);
        let at = Position::new(mouse.column, mouse.row);
        match mouse.kind {
            MouseEventKind::ScrollUp if ctrl => self.zoom_by(1),
            MouseEventKind::ScrollDown if ctrl => self.zoom_by(-1),
            MouseEventKind::ScrollUp if self.areas.sidebar.contains(at) => self.step_block(-1),
            MouseEventKind::ScrollDown if self.areas.sidebar.contains(at) => self.step_block(1),
            MouseEventKind::ScrollUp if shift => self.scroll_columns(-(JUMP_COLUMNS as isize)),
            MouseEventKind::ScrollDown if shift => self.scroll_columns(JUMP_COLUMNS as isize),
            MouseEventKind::ScrollLeft => self.scroll_columns(-(JUMP_COLUMNS as isize)),
            MouseEventKind::ScrollRight => self.scroll_columns(JUMP_COLUMNS as isize),
            MouseEventKind::ScrollUp => self.scroll_rows(-3),
            MouseEventKind::ScrollDown => self.scroll_rows(3),
            MouseEventKind::Down(MouseButton::Left) => {
                if self.areas.divider.contains(at) {
                    self.resizing = true;
                } else if self.areas.overview.contains(at) {
                    self.jump_overview(mouse.column);
                } else if self.areas.sidebar.contains(at) {
                    let line = (at.y - self.areas.sidebar.y) as usize;
                    self.open_block(self.sidebar_top + line / SIDEBAR_LINES);
                } else if self.areas.grid.contains(at) {
                    let x = (at.x - self.areas.grid.x) as usize / self.zoom;
                    let y = (at.y - self.areas.grid.y) as usize;
                    self.set_cursor(self.top_row + y, self.left_column + x);
                } else if self.areas.names.contains(at) {
                    let y = (at.y - self.areas.names.y) as usize;
                    self.set_cursor(self.top_row + y, self.column);
                }
            }
            MouseEventKind::Drag(MouseButton::Left) => {
                if self.resizing {
                    let width = mouse.column.saturating_sub(self.areas.names.x);
                    self.name_width = width.clamp(MIN_NAME_WIDTH, MAX_NAME_WIDTH);
                } else if self.areas.overview.contains(at) {
                    self.jump_overview(mouse.column);
                }
            }
            MouseEventKind::Up(_) => self.resizing = false,
            _ => (),
        }
    }

    /// Opens block `index`, clamped to the file, keeping the cursor row.
    pub(super) fn open_block(&mut self, index: usize) {
        let index = index.min(self.view.block_count().saturating_sub(1));
        if index == self.index() {
            return;
        }
        match self.view.block(index) {
            Ok(block) => {
                self.block = block;
                self.column = 0;
                self.left_column = 0;
                self.update_columns();
                self.clamp_scroll();
            }
            Err(e) => self.message = Some(format!("{e:#}")),
        }
    }

    /// Goes to `#12` or `block 12` (a block), or to a reference position:
    /// `16050000`, or `chr22:16,050,000` with a sequence name or its part
    /// after the species. A position between blocks opens the next block.
    pub(super) fn go_to(&mut self, input: &str) -> Result<(), String> {
        let text = input.trim();
        let lower = text.to_ascii_lowercase();
        let block = lower
            .strip_prefix('#')
            .or_else(|| lower.strip_prefix("block"))
            .map(|n| n.trim().replace(',', ""));
        if let Some(number) = block {
            let count = self.view.block_count();
            return match number.parse::<usize>() {
                Ok(n) if (1..=count).contains(&n) => {
                    self.open_block(n - 1);
                    Ok(())
                }
                _ => Err(format!("Enter a block from 1 to {count}.")),
            };
        }
        let (name, position) = match text.rsplit_once(':') {
            Some((name, position)) => (Some(name.trim()), position),
            None => (None, text),
        };
        let position = position
            .trim()
            .replace(',', "")
            .parse::<u64>()
            .ok()
            .filter(|&p| p > 0)
            .ok_or_else(|| String::from("Enter #block, a position, or sequence:position."))?;
        let reference = match name {
            Some(name) => Some(
                self.resolve_reference(name)
                    .ok_or_else(|| format!("No blocks on {name}."))?,
            ),
            None => None,
        };
        match self.view.find_block(reference.as_deref(), position - 1) {
            Some(index) => {
                self.open_block(index);
                self.point_at_reference(position);
                Ok(())
            }
            None => Err(String::from("No block at or after that position.")),
        }
    }

    fn handle_view_key(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        if self.is_chord {
            self.is_chord = false;
            match key.code {
                KeyCode::Char('c' | 'C') => self.color = self.color.next(),
                KeyCode::Char('l' | 'L') => self.letters = !self.letters,
                KeyCode::Char('o' | 'O') => self.measure = self.measure.next(),
                KeyCode::Char('h' | 'H') => self.toggle_reference_gaps(),
                _ => self.message = Some(String::from("Unknown chord")),
            }
            return;
        }
        let page = self.grid_rows.saturating_sub(1).max(1);
        match key.code {
            KeyCode::Esc => self.should_quit = true,
            KeyCode::Char('q') if ctrl => self.should_quit = true,
            KeyCode::Char('k') if ctrl => {
                self.is_chord = true;
                self.message = Some(String::from(
                    "Ctrl+K: C color · L letters · O overview · H reference gaps",
                ));
            }
            KeyCode::Char('g') if ctrl => self.overlay = Overlay::GoTo(String::new()),
            KeyCode::Char('b') if ctrl => self.show_sidebar = !self.show_sidebar,
            KeyCode::Char('0') if ctrl => self.zoom = DEFAULT_ZOOM,
            KeyCode::Char('=' | '+') => self.zoom_by(1),
            KeyCode::Char('-' | '_') => self.zoom_by(-1),
            // Option+← and Option+→ in macOS terminals that send Esc+b and Esc+f.
            KeyCode::Char('b') if alt => self.move_column(-(JUMP_COLUMNS as isize)),
            KeyCode::Char('f') if alt => self.move_column(JUMP_COLUMNS as isize),
            KeyCode::Char('[') => self.step_block(-1),
            KeyCode::Char(']') => self.step_block(1),
            KeyCode::Char('<' | ',') => self.resize_names(-2),
            KeyCode::Char('>' | '.') => self.resize_names(2),
            KeyCode::Char('?') | KeyCode::F(1) => self.overlay = Overlay::Help,
            KeyCode::F(2) => self.color = self.color.next(),
            KeyCode::F(4) => self.letters = !self.letters,
            KeyCode::F(5) => self.measure = self.measure.next(),
            KeyCode::F(6) => self.toggle_reference_gaps(),
            KeyCode::Left if ctrl || alt => self.move_column(-(JUMP_COLUMNS as isize)),
            KeyCode::Right if ctrl || alt => self.move_column(JUMP_COLUMNS as isize),
            KeyCode::Left => self.move_column(-1),
            KeyCode::Right => self.move_column(1),
            KeyCode::Up if alt => self.move_row(-(page as isize)),
            KeyCode::Down if alt => self.move_row(page as isize),
            KeyCode::Up => self.move_row(-1),
            KeyCode::Down => self.move_row(1),
            KeyCode::Home if ctrl => self.open_block(0),
            KeyCode::End if ctrl => self.open_block(self.view.block_count()),
            KeyCode::Home => self.set_cursor(self.row, 0),
            KeyCode::End => self.set_cursor(self.row, self.columns.len()),
            KeyCode::PageUp if ctrl => self.step_block(-1),
            KeyCode::PageDown if ctrl => self.step_block(1),
            KeyCode::PageUp => self.move_row(-(page as isize)),
            KeyCode::PageDown => self.move_row(page as isize),
            _ => (),
        }
    }

    fn handle_goto_key(&mut self, key: KeyEvent) {
        let Overlay::GoTo(input) = &mut self.overlay else {
            return;
        };
        match key.code {
            KeyCode::Esc => self.overlay = Overlay::None,
            KeyCode::Backspace => {
                input.pop();
            }
            KeyCode::Enter => {
                let text = std::mem::take(input);
                self.overlay = Overlay::None;
                if let Err(e) = self.go_to(&text) {
                    self.message = Some(e);
                }
            }
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => input.push(c),
            _ => (),
        }
    }

    // A reference name from what the user typed: the name itself, or the
    // part after the species, such as `chr22` for `hg38.chr22`.
    fn resolve_reference(&self, name: &str) -> Option<String> {
        self.view.resolve_reference(name).map(str::to_string)
    }

    // Moves the cursor to one-based reference `position` in this block.
    fn point_at_reference(&mut self, position: u64) {
        let Some(reference) = self.block.rows.first() else {
            return;
        };
        let column = match reference.column_of_position(position) {
            Some(block_col) => {
                let idx = self.columns.partition_point(|&c| c < block_col);
                if self.columns.get(idx).copied() == Some(block_col) {
                    idx
                } else {
                    0
                }
            }
            None => 0,
        };
        self.set_cursor(0, column);
    }

    fn update_columns(&mut self) {
        self.columns = if self.hide_reference_gaps {
            self.block.reference_columns()
        } else {
            (0..self.block.columns).collect()
        };
    }

    fn toggle_reference_gaps(&mut self) {
        let column = self.block_column();
        self.hide_reference_gaps = !self.hide_reference_gaps;
        self.update_columns();
        // Stay on the same block column, or the next one shown.
        if let Some(column) = column {
            self.column = self.columns.partition_point(|&c| c < column);
        }
        self.clamp_scroll();
    }

    fn step_block(&mut self, delta: isize) {
        let index = self.index().saturating_add_signed(delta);
        self.open_block(index);
    }

    fn jump_overview(&mut self, x: u16) {
        let Some(overview) = &self.overview else {
            return;
        };
        let bin = (x.saturating_sub(self.areas.overview.x)) as usize;
        if let Some(bin) = overview.bins.get(bin) {
            self.open_block(bin.first_block);
        }
    }

    fn set_cursor(&mut self, row: usize, column: usize) {
        self.row = row.min(self.block.rows.len().saturating_sub(1));
        self.column = column.min(self.columns.len().saturating_sub(1));
        self.clamp_scroll();
    }

    fn move_row(&mut self, delta: isize) {
        self.set_cursor(self.row.saturating_add_signed(delta), self.column);
    }

    fn move_column(&mut self, delta: isize) {
        self.set_cursor(self.row, self.column.saturating_add_signed(delta));
    }

    fn scroll_rows(&mut self, delta: isize) {
        let last = self.block.rows.len().saturating_sub(self.grid_rows);
        self.top_row = self.top_row.saturating_add_signed(delta).min(last);
        self.row = self.row.clamp(
            self.top_row,
            self.top_row + self.grid_rows.saturating_sub(1),
        );
        self.row = self.row.min(self.block.rows.len().saturating_sub(1));
    }

    fn scroll_columns(&mut self, delta: isize) {
        let page = (self.grid_cols / self.zoom).max(1);
        let last = self.columns.len().saturating_sub(page);
        self.left_column = self.left_column.saturating_add_signed(delta).min(last);
        self.column = self
            .column
            .clamp(self.left_column, self.left_column + page - 1)
            .min(self.columns.len().saturating_sub(1));
    }

    fn zoom_by(&mut self, delta: isize) {
        self.zoom = self.zoom.saturating_add_signed(delta).clamp(1, MAX_ZOOM);
        self.clamp_scroll();
    }

    fn resize_names(&mut self, delta: i16) {
        self.name_width = self
            .name_width
            .saturating_add_signed(delta)
            .clamp(MIN_NAME_WIDTH, MAX_NAME_WIDTH);
    }
}

fn is_ctrl(key: &KeyEvent, c: char) -> bool {
    key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char(c)
}

#[cfg(test)]
mod test {
    use std::path::Path;

    use super::*;

    fn app() -> App {
        let view = MafView::open(Path::new("tests/files/maf/simple.maf")).unwrap();
        let mut app = App::new(view).unwrap();
        app.grid_rows = 10;
        app.grid_cols = 20;
        app
    }

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    #[test]
    fn test_step_blocks() {
        let mut app = app();
        app.handle_key(key(KeyCode::Char(']')));
        assert_eq!(app.index(), 1);
        assert_eq!(app.columns.len(), 6);
        app.handle_key(key(KeyCode::Char(']')));
        app.handle_key(key(KeyCode::Char(']')));
        assert_eq!(app.index(), 2);
        app.handle_key(KeyEvent::new(KeyCode::Home, KeyModifiers::CONTROL));
        assert_eq!(app.index(), 0);
    }

    #[test]
    fn test_go_to() {
        let mut app = app();
        assert!(app.go_to("#3").is_ok());
        assert_eq!(app.index(), 2);
        assert!(app.go_to("block 1").is_ok());
        assert_eq!(app.index(), 0);
        assert!(app.go_to("#9").is_err());
        // A position inside block 2, by full and short reference name.
        assert!(app.go_to("hg18.chr7:27,699,742").is_ok());
        assert_eq!(app.index(), 1);
        assert_eq!(app.column, 2);
        assert!(app.go_to("#1").is_ok());
        assert!(app.go_to("chr7:27699741").is_ok());
        assert_eq!(app.index(), 1);
        // Between blocks opens the next one.
        assert!(app.go_to("27700000").is_ok());
        assert_eq!(app.index(), 2);
        assert!(app.go_to("chr9:5").is_err());
        assert!(app.go_to("hello").is_err());
    }

    #[test]
    fn test_hide_reference_gaps() {
        let mut app = app();
        assert_eq!(app.columns.len(), 42);
        app.column = 4;
        app.handle_key(key(KeyCode::F(6)));
        assert_eq!(app.columns.len(), 38);
        // Column 4 follows the gap at column 3, so it is shown third.
        assert_eq!(app.block_column(), Some(4));
        assert_eq!(app.column, 3);
    }

    #[test]
    fn test_cursor_stays_in_block() {
        let mut app = app();
        app.handle_key(key(KeyCode::End));
        assert_eq!(app.column, 41);
        app.handle_key(key(KeyCode::Char(']')));
        assert_eq!(app.column, 0);
        app.handle_key(key(KeyCode::PageDown));
        assert_eq!(app.row, 4);
    }
}
