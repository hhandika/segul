//! Keys and the mouse in the tree viewer.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::Position;
use segul_core::core::tree::overview::OverviewKind;
use segul_core::core::tree::tip_label::{ItalicRule, TipRename};

use super::super::symbols::SymbolMenuItem;
use super::{
    App, CLICK_COLUMNS, JUMP_COLUMNS, Overlay, ReplaceForm, ScaleMenuItem, SidebarTab, TextField,
    decimals_note, is_ctrl, next_decimals, number_text, on_off, parse_number, span_distance,
};

impl<'a> App<'a> {
    pub(in crate::cli::view::tree) fn handle_key(&mut self, key: KeyEvent) {
        self.message = None;
        self.handle_key_inner(key);
        self.sync_compare();
    }

    pub(super) fn handle_key_inner(&mut self, key: KeyEvent) {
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
    pub(super) fn handle_text_key(&mut self, key: KeyEvent) {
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
    pub(super) fn apply_text(&mut self, field: TextField, text: &str) -> Result<String, String> {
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

    pub(super) fn handle_view_key(&mut self, key: KeyEvent) {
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
                // Search as you type, from the first match.
                if let Some(&tip) = self.view.find_tips(&self.find_query).first() {
                    self.go_to_node(tip);
                }
            }
            _ => (),
        }
    }

    pub(super) fn handle_replace_key(&mut self, key: KeyEvent) {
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

    pub(super) fn handle_italic_key(&mut self, key: KeyEvent) {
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

    pub(in crate::cli::view::tree) fn handle_mouse(&mut self, mouse: MouseEvent) {
        self.handle_mouse_inner(mouse);
        self.sync_compare();
    }

    pub(super) fn handle_mouse_inner(&mut self, mouse: MouseEvent) {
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

    // The node whose branch is nearest the click on its row. A click on a
    // branch picks the node it leads to; one on the line joining clades
    // picks their parent. Clicking the cursor again folds or unfolds it.
    pub(super) fn click_canvas(&mut self, at: Position) {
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

    pub(super) fn click_sidebar(&mut self, at: Position) {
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

    pub(super) fn jump_overview(&mut self, column: u16) {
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
}
