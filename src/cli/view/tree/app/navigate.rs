//! Moving, folding, rooting, and zooming in the tree viewer.

use ratatui::layout::Position;
use segul_core::core::tree::view::{TreeScale, TreeView};
use segul_core::parser::tree::NodeId;

use super::{App, ZOOM_LEVELS, default_scale, offset};

impl<'a> App<'a> {
    pub(in crate::cli::view::tree) fn move_row(&mut self, delta: isize) {
        if self.reselect() {
            return;
        }
        let last = self.view.row_count().saturating_sub(1);
        let row = offset(self.cursor_row(), delta, last);
        self.set_cursor(self.view.row_node(row));
    }

    pub(super) fn go_parent(&mut self) {
        if self.reselect() {
            return;
        }
        match self.view.tree().parent(self.cursor) {
            Some(parent) => self.set_cursor(parent),
            None => self.message = Some(String::from("At the root")),
        }
    }

    // Opens a folded clade, or moves to the first child.
    pub(super) fn go_child(&mut self) {
        if self.reselect() {
            return;
        }
        if self.view.is_folded(self.cursor) {
            self.toggle_fold();
        } else if let Some(child) = self.view.tree().first_child(self.cursor) {
            self.set_cursor(child);
        }
    }

    pub(in crate::cli::view::tree) fn set_cursor(&mut self, id: NodeId) {
        self.cursor = id;
        self.is_selected = true;
        self.scroll_to_cursor();
    }

    /// Unfolds clades hiding `id`, then moves to it and centers it.
    /// Hides the selection; the cursor stays for the next move.
    pub(in crate::cli::view::tree) fn clear_selection(&mut self) {
        self.is_selected = false;
        self.message = Some(String::from("Selection cleared"));
    }

    // Selects the cursor again after the selection was cleared, without
    // moving. Returns whether it did.
    pub(super) fn reselect(&mut self) -> bool {
        if self.is_selected {
            return false;
        }
        self.is_selected = true;
        self.scroll_to_cursor();
        true
    }

    // Whether a node is selected for an action, with a note when not.
    pub(super) fn has_selection(&mut self) -> bool {
        if !self.is_selected {
            self.message = Some(String::from("Select a node first"));
        }
        self.is_selected
    }

    pub(in crate::cli::view::tree) fn go_to_node(&mut self, id: NodeId) {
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
    pub(in crate::cli::view::tree) fn toggle_fold(&mut self) {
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

    pub(super) fn unfold_all(&mut self) {
        self.view.unfold_all();
        self.layout_version += 1;
        self.clamp_scroll();
        self.scroll_to_cursor();
    }

    pub(super) fn scroll_to_cursor(&mut self) {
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

    pub(in crate::cli::view::tree) fn clamp_scroll(&mut self) {
        self.refresh_lines();
        let last_top = self.last_top_row();
        self.top_row = self.top_row.min(last_top);
        let max_left = self.virtual_cols().saturating_sub(self.tree_cols());
        self.left_col = self.left_col.min(max_left);
    }

    // Top row when scrolled to the end: the last lines fill the view,
    // without blank space below.
    pub(in crate::cli::view::tree) fn last_top_row(&self) -> usize {
        let lines = self.lines();
        lines.first_row_from(lines.total().saturating_sub(self.canvas_lines.max(1)))
    }

    pub(super) fn scroll_rows(&mut self, delta: isize) {
        self.top_row = self.top_row.saturating_add_signed(delta);
        self.clamp_scroll();
    }

    pub(super) fn scroll_cols(&mut self, delta: isize) {
        self.left_col = self.left_col.saturating_add_signed(delta);
        self.clamp_scroll();
    }

    /// Zooms one step, keeping the tree under canvas column `anchor` in
    /// place, or the cursor when `None`.
    pub(in crate::cli::view::tree) fn zoom_by(&mut self, step: isize, anchor: Option<usize>) {
        let at = ZOOM_LEVELS
            .iter()
            .position(|&z| z == self.zoom)
            .unwrap_or(0);
        let next = offset(at, step, ZOOM_LEVELS.len() - 1);
        self.set_zoom(ZOOM_LEVELS[next], anchor);
    }

    pub(super) fn set_zoom(&mut self, zoom: usize, anchor: Option<usize>) {
        if zoom == self.zoom {
            return;
        }
        self.rescale(anchor, |app| app.zoom = zoom);
    }

    // Changes the tree width with `change`, keeping the tree under canvas
    // column `anchor`, or the cursor, in place.
    pub(super) fn rescale(&mut self, anchor: Option<usize>, change: impl FnOnce(&mut Self)) {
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
    pub(super) fn fit(&mut self) {
        self.zoom = ZOOM_LEVELS[0];
        self.width_factor = 1.0;
        self.left_col = 0;
        self.clamp_scroll();
    }

    // Canvas column of a mouse position on the canvas.
    pub(super) fn canvas_col(&self, at: Position) -> Option<usize> {
        let canvas = self.areas.canvas;
        canvas
            .contains(at)
            .then(|| self.unmirror(at.x - canvas.x) as usize)
    }

    // Column from the left of the canvas as drawn unmirrored.
    pub(in crate::cli::view::tree) fn unmirror(&self, col: u16) -> u16 {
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

    pub(super) fn root_on_cursor(&mut self) {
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
    pub(super) fn root_other(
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
    pub(super) fn rotate_cursor(&mut self) {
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

    pub(super) fn root_at_midpoint(&mut self) {
        let result = self.view.root_at_midpoint();
        self.after_root(result, "Rooted at the midpoint");
        if self.roots_both() {
            self.root_other(
                |view| view.root_at_midpoint(),
                "Rooted both at the midpoint",
            );
        }
    }

    pub(super) fn restore_root(&mut self) {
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
    pub(super) fn after_root(&mut self, result: anyhow::Result<NodeId>, done: &str) {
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

    pub(super) fn find_next(&mut self, forward: bool) {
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
}
