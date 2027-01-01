//! Edit mode: delete, rename, and move taxa, delete or trim sites, undo,
//! and save. Edits change what the viewer shows without touching the file
//! until it is saved.

use std::path::PathBuf;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use segul_core::report::edit::SavedEdits;

use crate::cli::view::count;
use crate::helper::types::{OutputFmt, PartitionFmt};

use super::app::{App, Mode, Overlay, Prompt};

impl App<'_> {
    /// Handles a key that only edit mode uses. Returns whether it did.
    pub(super) fn handle_edit_key(&mut self, key: KeyEvent) -> bool {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        match key.code {
            KeyCode::Esc if self.site_mark.is_some() => self.site_mark = None,
            KeyCode::Delete if shift => self.delete_sites(),
            KeyCode::Delete => self.delete_rows(),
            KeyCode::Char('X') => self.delete_sites(),
            KeyCode::Char('x') if !ctrl => self.delete_rows(),
            KeyCode::Char('n') if !ctrl => self.start_rename(),
            KeyCode::Char('v') if !ctrl => self.toggle_site_mark(),
            KeyCode::Up if alt => self.move_rows(-1),
            KeyCode::Down if alt => self.move_rows(1),
            KeyCode::Char('u') if !ctrl => self.undo(),
            KeyCode::Char('z') if ctrl => self.undo(),
            KeyCode::Char('y') if ctrl => self.redo(),
            KeyCode::Char('U') => self.redo(),
            KeyCode::Char('s') if ctrl => self.ask(Prompt::Save),
            _ => return false,
        }
        true
    }

    /// Handles a key in the rename or save-as prompt.
    pub(super) fn handle_text_key(&mut self, key: KeyEvent) {
        let (Overlay::Rename(input) | Overlay::SaveAs(input)) = &mut self.overlay else {
            return;
        };
        match key.code {
            KeyCode::Esc => self.overlay = Overlay::None,
            KeyCode::Enter => {
                let input = input.trim().to_string();
                let overlay = std::mem::replace(&mut self.overlay, Overlay::None);
                match overlay {
                    Overlay::Rename(_) => self.rename(&input),
                    Overlay::SaveAs(_) => self.save_as(&input),
                    _ => (),
                }
            }
            KeyCode::Backspace => {
                input.pop();
            }
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => input.push(c),
            _ => (),
        }
    }

    /// Handles the answer to a yes or no prompt.
    pub(super) fn handle_confirm_key(&mut self, key: KeyEvent) {
        let Overlay::Confirm(prompt) = self.overlay else {
            return;
        };
        match key.code {
            KeyCode::Char('y' | 'Y') | KeyCode::Enter => {
                self.overlay = Overlay::None;
                match prompt {
                    Prompt::Save => self.save(),
                    Prompt::Quit => self.should_quit = true,
                    Prompt::Open(index) => self.load_file(index),
                }
            }
            KeyCode::Char('n' | 'N') | KeyCode::Esc => self.overlay = Overlay::None,
            _ => (),
        }
    }

    pub(super) fn toggle_mode(&mut self) {
        self.mode = match self.mode {
            Mode::View => Mode::Edit,
            Mode::Edit => Mode::View,
        };
        self.site_mark = None;
        self.message = Some(String::from(match self.mode {
            Mode::View => "View mode",
            Mode::Edit => "Edit mode · ? for keys",
        }));
    }

    /// Sites marked for deletion: from the mark to the cursor.
    pub(super) fn marked_sites(&self) -> Option<(usize, usize)> {
        let mark = self.site_mark?;
        Some((mark.min(self.site), mark.max(self.site) + 1))
    }

    /// Deletes sites that are gaps or missing in every taxon.
    pub(super) fn trim_gap_sites(&mut self) {
        let trimmed = self.view.trim_gap_sites();
        if trimmed == 0 {
            self.message = Some(String::from("No gap-only sites"));
            return;
        }
        self.after_edit(format!("Trimmed {} gap-only sites", count(trimmed)));
    }

    /// Opens the save-as prompt, filled with a name next to the file.
    pub(super) fn start_save_as(&mut self) {
        let path = self.path();
        let stem = path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| String::from("alignment"));
        let extension = path
            .extension()
            .map(|e| e.to_string_lossy().into_owned())
            .unwrap_or_else(|| String::from("fas"));
        let name = path.with_file_name(format!("{stem}-edited.{extension}"));
        self.overlay = Overlay::SaveAs(name.to_string_lossy().into_owned());
    }

    /// Asks before discarding unsaved edits, or does `prompt` at once.
    pub(super) fn ask(&mut self, prompt: Prompt) {
        let needs_answer = match prompt {
            Prompt::Save => {
                if !self.view.is_edited() {
                    self.message = Some(String::from("No changes to save"));
                    return;
                }
                true
            }
            Prompt::Quit | Prompt::Open(_) => self.view.is_edited(),
        };
        if needs_answer {
            self.overlay = Overlay::Confirm(prompt);
            return;
        }
        match prompt {
            Prompt::Quit => self.should_quit = true,
            Prompt::Open(index) => self.load_file(index),
            Prompt::Save => (),
        }
    }

    fn delete_rows(&mut self) {
        let rows = self.chosen_rows();
        match self.view.delete_rows(&rows) {
            Ok(0) => (),
            Ok(deleted) => self.after_edit(format!("Deleted {} taxa", count(deleted))),
            Err(e) => self.message = Some(e.to_string()),
        }
    }

    fn delete_sites(&mut self) {
        let range = self.marked_sites().unwrap_or((self.site, self.site + 1));
        match self.view.delete_sites(&[range]) {
            Ok(0) => (),
            Ok(deleted) => {
                self.site = range.0;
                self.after_edit(format!("Deleted {} sites", count(deleted)));
            }
            Err(e) => self.message = Some(e.to_string()),
        }
    }

    fn start_rename(&mut self) {
        if self.view.rows() == 0 {
            return;
        }
        self.overlay = Overlay::Rename(self.view.name(self.row).to_string());
    }

    fn rename(&mut self, name: &str) {
        let old = self.view.name(self.row).to_string();
        match self.view.rename_row(self.row, name) {
            Ok(()) if old == name => (),
            Ok(()) => self.after_edit(format!("Renamed {old} to {name}")),
            Err(e) => self.message = Some(e.to_string()),
        }
    }

    // Moves the selected taxa, or the cursor row, up or down one place,
    // keeping them selected.
    fn move_rows(&mut self, delta: isize) {
        let rows = self.chosen_rows();
        let placed = self.view.move_rows(&rows, delta);
        if placed.start == rows[0] && rows.len() == placed.len() {
            return;
        }
        let row = placed.start + rows.iter().position(|&r| r == self.row).unwrap_or(0);
        let had_selection = !self.selected.is_empty();
        self.after_edit(format!("Moved {} taxa", count(rows.len())));
        if had_selection {
            self.selected = placed.collect();
        }
        self.set_cursor(row, self.site);
    }

    fn toggle_site_mark(&mut self) {
        self.site_mark = match self.site_mark {
            Some(_) => None,
            None => Some(self.site),
        };
        if self.site_mark.is_some() {
            self.message = Some(String::from("Move to mark sites · X deletes · v clears"));
        }
    }

    fn undo(&mut self) {
        if self.view.undo() {
            self.after_edit(String::from("Undone"));
        } else {
            self.message = Some(String::from("Nothing to undo"));
        }
    }

    fn redo(&mut self) {
        if self.view.redo() {
            self.after_edit(String::from("Redone"));
        } else {
            self.message = Some(String::from("Nothing to redo"));
        }
    }

    fn save(&mut self) {
        let saved = self
            .view
            .save_with_report(self.source_partitions.as_ref(), &self.report_context);
        match saved {
            Ok((track, saved)) => {
                self.source_partitions = track;
                let message = format!("Saved {}", self.path().display());
                self.after_edit(with_report_note(message, &saved));
            }
            Err(e) => {
                self.message = Some(e.to_string());
                // A failed reopen leaves an empty view; show what is there.
                self.after_edit_quiet();
            }
        }
    }

    fn save_as(&mut self, input: &str) {
        if input.is_empty() {
            return;
        }
        let path = PathBuf::from(input);
        let extension = path
            .extension()
            .map(|e| e.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        let output_fmt = match extension.as_str() {
            "fa" | "fas" | "fasta" | "fna" | "fsa" => OutputFmt::Fasta,
            "nex" | "nexus" | "nxs" => OutputFmt::Nexus,
            "phy" | "phylip" | "ph" => OutputFmt::Phylip,
            _ => {
                self.message = Some(String::from("Use a .fas, .nex, or .phy name"));
                return;
            }
        };
        if path.exists() {
            self.message = Some(format!("{} already exists", path.display()));
            return;
        }
        let part_fmt = match output_fmt {
            OutputFmt::Nexus => PartitionFmt::Charset,
            _ => PartitionFmt::Raxml,
        };
        let partitions = self.source_partitions.as_ref().map(|t| (t, &part_fmt));
        let saved =
            self.view
                .save_as_with_report(&path, &output_fmt, partitions, &self.report_context);
        self.message = Some(match saved {
            Ok(saved) => with_report_note(format!("Saved to {}", path.display()), &saved),
            Err(e) => e.to_string(),
        });
    }

    // Refreshes partitions and cached counts after an edit, clears the
    // selection, and keeps the cursor inside the alignment.
    pub(super) fn after_edit(&mut self, message: String) {
        self.after_edit_quiet();
        self.message = Some(message);
    }

    fn after_edit_quiet(&mut self) {
        self.partitions = self
            .source_partitions
            .as_ref()
            .and_then(|track| self.view.edited_partitions(track));
        self.profile = None;
        self.totals = None;
        self.stop_profile = None;
        self.stops = None;
        self.selected.clear();
        self.site_mark = None;
        self.set_cursor(self.row, self.site);
    }
}

/// `message` of a save, which also says when its report was not written.
pub(super) fn with_report_note(message: String, saved: &SavedEdits) -> String {
    match saved.report {
        Ok(_) => message,
        Err(_) => format!("{message} · report not written"),
    }
}

#[cfg(test)]
mod test {
    use std::fs;
    use std::path::{Path, PathBuf};

    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use tempfile::TempDir;

    use super::*;
    use crate::core::align::view::AlignmentView;
    use crate::helper::types::{DataType, InputFmt};

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn ctrl(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)
    }

    fn type_text(app: &mut App, text: &str) {
        text.chars()
            .for_each(|c| app.handle_key(key(KeyCode::Char(c))));
    }

    // A copy of the edit fixture and its partitions, so saving leaves them
    // alone.
    fn files() -> (TempDir, Vec<PathBuf>) {
        let dir = TempDir::with_prefix("tui-edit").expect("Failed creating a temp dir");
        for name in ["edit.fas", "edit_partition.txt"] {
            fs::copy(Path::new("tests/files").join(name), dir.path().join(name))
                .expect("Failed copying a fixture");
        }
        let files = vec![dir.path().join("edit.fas")];
        (dir, files)
    }

    fn app(files: &[PathBuf]) -> App<'_> {
        let view = AlignmentView::open(&files[0], &InputFmt::Auto, &DataType::Ignore)
            .expect("Failed opening fixture");
        let mut app = App::new(files, &InputFmt::Auto, &DataType::Ignore, view, 4, "1", 0);
        app.grid_rows = 4;
        app.grid_cols = 12;
        app.handle_key(ctrl('k'));
        app.handle_key(key(KeyCode::Char('e')));
        assert_eq!(app.mode, Mode::Edit);
        app
    }

    #[test]
    fn test_edit_rows() {
        let (_dir, files) = files();
        let mut app = app(&files);
        app.handle_key(key(KeyCode::Char('x')));
        assert_eq!(app.view.names(), ["b", "c", "d"]);

        app.handle_key(key(KeyCode::Char('n')));
        app.handle_key(key(KeyCode::Backspace));
        type_text(&mut app, "beta");
        app.handle_key(key(KeyCode::Enter));
        assert_eq!(app.view.name(0), "beta");

        app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::ALT));
        assert_eq!(app.view.names(), ["c", "beta", "d"]);
        assert_eq!(app.row, 1);

        app.handle_key(key(KeyCode::Char('u')));
        assert_eq!(app.view.names(), ["beta", "c", "d"]);
        app.handle_key(ctrl('y'));
        assert_eq!(app.view.names(), ["c", "beta", "d"]);
        // View mode ignores edit keys.
        app.toggle_mode();
        app.handle_key(key(KeyCode::Char('x')));
        assert_eq!(app.view.rows(), 3);
    }

    #[test]
    fn test_edit_sites() {
        let (_dir, files) = files();
        let mut app = app(&files);
        app.move_site(3);
        app.handle_key(key(KeyCode::Char('v')));
        app.move_site(2);
        assert_eq!(app.marked_sites(), Some((3, 6)));
        app.handle_key(key(KeyCode::Char('X')));
        assert_eq!(app.view.length(), 9);
        assert_eq!(app.site, 3);
        let partitions = app.partitions.as_ref().expect("Failed keeping partitions");
        assert_eq!(partitions.blocks[1].start, 3);

        app.handle_key(key(KeyCode::Char('u')));
        app.handle_key(ctrl('k'));
        app.handle_key(key(KeyCode::Char('g')));
        assert_eq!(app.view.length(), 10);
    }

    #[test]
    fn test_save_and_quit() {
        let (dir, files) = files();
        let mut app = app(&files);
        // Nothing to lose, so quitting does not ask.
        app.handle_key(ctrl('q'));
        assert!(app.should_quit);
        app.should_quit = false;

        app.handle_key(key(KeyCode::Char('x')));
        app.handle_key(ctrl('q'));
        assert_eq!(app.overlay, Overlay::Confirm(Prompt::Quit));
        app.handle_key(key(KeyCode::Char('n')));
        assert!(!app.should_quit);

        app.handle_key(ctrl('k'));
        app.handle_key(key(KeyCode::Char('w')));
        app.handle_key(key(KeyCode::Enter));
        let copy = dir.path().join("edit-edited.fas");
        assert_eq!(fs::read_to_string(&copy).unwrap().lines().count(), 6);
        assert!(dir.path().join("edit-edited_partition.txt").exists());
        assert!(dir.path().join("edit-edited_report.json").exists());

        app.handle_key(ctrl('s'));
        app.handle_key(key(KeyCode::Char('y')));
        assert!(!app.view.is_edited());
        assert_eq!(fs::read_to_string(&files[0]).unwrap().lines().count(), 6);
        assert!(dir.path().join("edit_report.json").exists());
        app.handle_key(ctrl('q'));
        assert!(app.should_quit);
    }
}
