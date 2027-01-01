//! Keys and the mouse in the alignment viewer.

use std::collections::BTreeSet;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::Position;

use super::{
    App, DEFAULT_ZOOM, JUMP_SITES, MAX_NAME_WIDTH, MIN_NAME_WIDTH, Mode, Overlay, Prompt,
    SIDEBAR_LINES, SidebarTab, is_ctrl,
};

impl<'a> App<'a> {
    pub(in crate::cli::view::align) fn handle_key(&mut self, key: KeyEvent) {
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
            Overlay::GoTo { .. } => self.handle_goto_key(key),
            Overlay::Find(_) => self.handle_find_key(key),
            Overlay::Files { .. } => self.handle_files_key(key),
            Overlay::Rename(_) | Overlay::SaveAs(_) => self.handle_text_key(key),
            Overlay::Confirm(_) => self.handle_confirm_key(key),
            Overlay::Trim(_) => self.handle_trim_key(key),
        }
    }

    pub(in crate::cli::view::align) fn handle_view_key(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        if self.is_chord {
            self.is_chord = false;
            match key.code {
                KeyCode::Char('c' | 'C') => self.color = self.color.next(),
                KeyCode::Char('l' | 'L') => self.letters = !self.letters,
                KeyCode::Char('o' | 'O') => self.cycle_overview(),
                KeyCode::Char('t' | 'T') => self.toggle_sidebar_tab(),
                KeyCode::Char('a' | 'A') => self.cycle_translation(),
                KeyCode::Char('r' | 'R') => self.cycle_frame(),
                KeyCode::Char('e' | 'E') => self.toggle_mode(),
                KeyCode::Char('g' | 'G') if self.mode == Mode::Edit => self.trim_gap_sites(),
                KeyCode::Char('p' | 'P') if self.mode == Mode::Edit => self.start_trim(),
                KeyCode::Char('w' | 'W') if self.mode == Mode::Edit => self.start_save_as(),
                _ => self.message = Some(String::from("Unknown chord")),
            }
            return;
        }
        if self.mode == Mode::Edit && self.handle_edit_key(key) {
            return;
        }
        let page = self.grid_rows.saturating_sub(1).max(1);
        match key.code {
            KeyCode::Esc => self.ask(Prompt::Quit),
            KeyCode::Char('q') if ctrl => self.ask(Prompt::Quit),
            KeyCode::Char('k') if ctrl => {
                self.is_chord = true;
                self.message = Some(String::from(match self.mode {
                    Mode::View => {
                        "Ctrl+K: C color · L letters · O overview · T sidebar · A translate \
                         · R frame · E edit"
                    }
                    Mode::Edit => {
                        "Ctrl+K: E view · P trim sites · G trim gap-only sites · W save as · \
                         C color · O overview"
                    }
                }));
            }
            KeyCode::Char('g') if ctrl => {
                self.overlay = Overlay::GoTo {
                    input: String::new(),
                    index: None,
                }
            }
            KeyCode::Char('f') if ctrl => self.overlay = Overlay::Find(String::new()),
            KeyCode::Char('p') if ctrl => {
                self.overlay = Overlay::Files {
                    query: String::new(),
                    index: self.file_index,
                }
            }
            KeyCode::Char('b') if ctrl => self.show_sidebar = !self.show_sidebar,
            KeyCode::Char('a') if ctrl => self.selected = (0..self.view.rows()).collect(),
            KeyCode::Char('c') if ctrl => self.copy_selection(),
            KeyCode::Char('s') if ctrl => self.save_selection(),
            KeyCode::Char('0') if ctrl => self.set_zoom(DEFAULT_ZOOM),
            KeyCode::Char('=' | '+') => self.zoom_by(1),
            KeyCode::Char('-' | '_') => self.zoom_by(-1),
            KeyCode::Char(' ') => self.toggle_row(self.row),
            // Option+← and Option+→ in macOS terminals that send Esc+b and Esc+f.
            KeyCode::Char('b') if alt => self.move_site(-(JUMP_SITES as isize)),
            KeyCode::Char('f') if alt => self.move_site(JUMP_SITES as isize),
            KeyCode::Char('[') => self.step_window(-1),
            KeyCode::Char(']') => self.step_window(1),
            KeyCode::Char('(') => self.step_stop(false),
            KeyCode::Char(')') => self.step_stop(true),
            KeyCode::Char('{') => self.step_partition(-1),
            KeyCode::Char('}') => self.step_partition(1),
            KeyCode::Char('<' | ',') => self.resize_names(-2),
            KeyCode::Char('>' | '.') => self.resize_names(2),
            KeyCode::Char('?') | KeyCode::F(1) => self.overlay = Overlay::Help,
            KeyCode::F(2) => self.color = self.color.next(),
            KeyCode::F(3) if shift => self.find_next(false),
            KeyCode::F(3) => self.find_next(true),
            KeyCode::F(4) => self.letters = !self.letters,
            KeyCode::F(5) => self.cycle_overview(),
            KeyCode::Left if ctrl && shift => self.resize_names(-2),
            KeyCode::Right if ctrl && shift => self.resize_names(2),
            KeyCode::Left if alt && shift => self.move_site(-(self.grid_sites() as isize)),
            KeyCode::Right if alt && shift => self.move_site(self.grid_sites() as isize),
            // Ctrl+arrows on Windows and Linux, Option+arrows on macOS.
            KeyCode::Left if ctrl || alt => self.move_site(-(JUMP_SITES as isize)),
            KeyCode::Right if ctrl || alt => self.move_site(JUMP_SITES as isize),
            KeyCode::Left => self.move_site(-1),
            KeyCode::Right => self.move_site(1),
            KeyCode::Up if shift => self.extend_selection(-1),
            KeyCode::Down if shift => self.extend_selection(1),
            // Option+↑ and Option+↓, for Mac keyboards without page keys.
            KeyCode::Up if alt => self.move_row(-(page as isize)),
            KeyCode::Down if alt => self.move_row(page as isize),
            KeyCode::Up => self.move_row(-1),
            KeyCode::Down => self.move_row(1),
            KeyCode::Home if ctrl => self.set_cursor(0, self.site_range().0),
            KeyCode::End if ctrl => {
                let last_site = self.site_range().1 - 1;
                self.set_cursor(self.view.rows().saturating_sub(1), last_site)
            }
            KeyCode::Home => self.set_cursor(self.row, self.site_range().0),
            KeyCode::End => self.set_cursor(self.row, self.row_end()),
            KeyCode::PageUp if ctrl => self.step_file(-1),
            KeyCode::PageDown if ctrl => self.step_file(1),
            KeyCode::PageUp if alt => self.move_site(-(self.grid_sites() as isize)),
            KeyCode::PageDown if alt => self.move_site(self.grid_sites() as isize),
            KeyCode::PageUp => self.move_row(-(page as isize)),
            KeyCode::PageDown => self.move_row(page as isize),
            _ => (),
        }
    }

    pub(super) fn handle_goto_key(&mut self, key: KeyEvent) {
        let matches = match &self.overlay {
            Overlay::GoTo { input, .. } => self.goto_matches(input),
            _ => return,
        };
        let Overlay::GoTo { input, index } = &mut self.overlay else {
            return;
        };
        let count = matches.len();
        match key.code {
            KeyCode::Esc => self.overlay = Overlay::None,
            KeyCode::Up if count > 0 => {
                *index = Some(index.map_or(count - 1, |i| (i + count - 1) % count));
            }
            KeyCode::Down if count > 0 => {
                *index = Some(index.map_or(0, |i| (i + 1) % count));
            }
            // Fill in the picked or first suggestion, ready for `:site`.
            KeyCode::Tab if count > 0 => {
                let block = matches[index.unwrap_or(0).min(count - 1)];
                if let Some(track) = &self.partitions {
                    *input = track.blocks[block].name.clone();
                }
                *index = None;
            }
            KeyCode::Enter => {
                let picked = index.and_then(|i| matches.get(i).copied());
                let input = input.trim().to_string();
                self.overlay = Overlay::None;
                match picked {
                    Some(block) => self.jump_to_block(block),
                    None => {
                        if let Err(msg) = self.go_to(&input) {
                            self.message = Some(msg);
                        }
                    }
                }
            }
            KeyCode::Backspace => {
                input.pop();
                *index = None;
            }
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                input.push(c);
                *index = None;
            }
            _ => (),
        }
    }

    pub(super) fn handle_find_key(&mut self, key: KeyEvent) {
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
                // Search as you type, from the current row.
                if let Some(&row) = self
                    .find_matches(&self.find_query)
                    .iter()
                    .find(|&&r| r >= self.row)
                    .or(self.find_matches(&self.find_query).first())
                {
                    self.set_cursor(row, self.site);
                }
            }
            _ => (),
        }
    }

    pub(super) fn handle_files_key(&mut self, key: KeyEvent) {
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

    pub(in crate::cli::view::align) fn handle_mouse(&mut self, mouse: MouseEvent) {
        if self.overlay != Overlay::None {
            return;
        }
        let ctrl = mouse.modifiers.contains(KeyModifiers::CONTROL);
        let shift = mouse.modifiers.contains(KeyModifiers::SHIFT);
        let at = Position::new(mouse.column, mouse.row);
        match mouse.kind {
            MouseEventKind::ScrollUp if ctrl => self.zoom_by(1),
            MouseEventKind::ScrollDown if ctrl => self.zoom_by(-1),
            MouseEventKind::ScrollUp if shift => self.scroll_sites(-(JUMP_SITES as isize)),
            MouseEventKind::ScrollDown if shift => self.scroll_sites(JUMP_SITES as isize),
            MouseEventKind::ScrollLeft => self.scroll_sites(-(JUMP_SITES as isize)),
            MouseEventKind::ScrollRight => self.scroll_sites(JUMP_SITES as isize),
            MouseEventKind::ScrollUp => self.scroll_rows(-3),
            MouseEventKind::ScrollDown => self.scroll_rows(3),
            MouseEventKind::Down(MouseButton::Left) => {
                if self.areas.divider.contains(at) {
                    self.resizing = true;
                } else if self.areas.overview.contains(at) {
                    self.jump_overview(mouse.column);
                } else if self.areas.track.contains(at) {
                    self.click_track(at);
                } else if self.areas.sidebar.contains(at) {
                    self.click_sidebar(at);
                } else if self.areas.grid.contains(at) {
                    if let Some((row, site)) = self.cell_at(at) {
                        self.set_cursor(row, site);
                    }
                } else if self.areas.names.contains(at) {
                    self.click_name(at, ctrl, shift);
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

    pub(super) fn click_track(&mut self, at: Position) {
        let site = self.left_site + (at.x - self.areas.track.x) as usize / self.zoom;
        if let Some(block) = self.partitions.as_ref().and_then(|t| t.block_at(site)) {
            self.jump_to_block(block);
        }
    }

    pub(super) fn click_sidebar(&mut self, at: Position) {
        let area = self.areas.sidebar;
        let shown = (area.height as usize / SIDEBAR_LINES).max(1);
        let index = self.sidebar_first(shown) + (at.y - area.y) as usize / SIDEBAR_LINES;
        if index >= self.sidebar_count() {
            return;
        }
        match (&self.partitions, self.sidebar_tab) {
            (Some(_), SidebarTab::Partitions) => self.jump_to_block(index),
            _ => {
                let site = index * self.window_size;
                self.jump_to(self.row, site);
                self.left_site = site;
                self.clamp_scroll();
            }
        }
    }

    pub(super) fn click_name(&mut self, at: Position, ctrl: bool, shift: bool) {
        let Some((row, _)) = self.cell_at(Position::new(self.areas.grid.x, at.y)) else {
            return;
        };
        if ctrl {
            self.toggle_row(row);
        } else if shift {
            let (from, to) = (self.row.min(row), self.row.max(row));
            self.selected.extend(from..=to);
        } else {
            self.selected = BTreeSet::from([row]);
        }
        self.set_cursor(row, self.site);
    }

    // Grid row and site under a screen position.
    pub(super) fn cell_at(&self, at: Position) -> Option<(usize, usize)> {
        let grid = self.areas.grid;
        if at.y < grid.y || at.x < grid.x {
            return None;
        }
        let row = self.top_row + (at.y - grid.y) as usize;
        let site = self.left_site + (at.x - grid.x) as usize / self.zoom;
        (row < self.view.rows() && site < self.site_range().1).then_some((row, site))
    }

    pub(super) fn jump_overview(&mut self, column: u16) {
        let area = self.areas.overview;
        if area.width == 0 {
            return;
        }
        let x = column.saturating_sub(area.x) as usize;
        let site = x * self.view.length() / area.width as usize;
        self.jump_to(self.row, site);
        self.center_on_cursor();
    }
}
