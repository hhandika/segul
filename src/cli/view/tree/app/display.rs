//! Display settings of the tree viewer, and the trees it opens.

use segul_core::core::tree::overview::{OverviewKind, overview_kinds};
use segul_core::core::tree::tip_label::{ItalicRule, TipFormat, TipRename};
use segul_core::core::tree::view::{Ladder, TreeScale, TreeView, read_tree_at};

use super::{
    App, MAX_NAME_WIDTH, MAX_ROW_LINES, MIN_NAME_WIDTH, Overlay, SidebarTab, WIDTH_MAX, WIDTH_MIN,
    WIDTH_STEP, fit_name_width, is_past_last_tree,
};

impl<'a> App<'a> {
    // Lengths, then node heights when the tree has them, then cladogram.
    pub(super) fn toggle_scale(&mut self) {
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

    pub(super) fn toggle_layer(&mut self, slot: usize) {
        if !self.layers.toggle(slot) {
            self.message = Some(format!("No value {}", slot + 1));
        }
    }

    // Narrower or wider tree, in steps of a quarter of the fitted width.
    pub(super) fn step_width(&mut self, steps: f64) {
        let factor = (self.width_factor + steps * WIDTH_STEP).clamp(WIDTH_MIN, WIDTH_MAX);
        if factor == self.width_factor {
            return;
        }
        self.rescale(None, |app| app.width_factor = factor);
        self.message = Some(format!("Tree width {:.0}%", factor * 100.0));
    }

    // File order, then larger clades first, then smaller first. After a
    // rotation, the first press puts the current order back.
    pub(super) fn cycle_ladder(&mut self) {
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
    pub(super) fn cycle_labels(&mut self) {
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
    pub(in crate::cli::view::tree) fn overview_modes(&self) -> Vec<OverviewKind> {
        overview_kinds(&self.view)
    }

    pub(super) fn cycle_overview(&mut self) {
        let modes = self.overview_modes();
        let at = modes.iter().position(|&m| m == self.overview_mode);
        self.overview_mode = modes[at.map_or(0, |i| (i + 1) % modes.len())];
        self.message = Some(format!("Overview: {}", self.overview_mode.name()));
    }

    // One, two, or three lines per row.
    pub(super) fn cycle_row_lines(&mut self) {
        self.row_lines = self.row_lines % MAX_ROW_LINES + 1;
        self.message = Some(format!("{} line(s) per row", self.row_lines));
        self.clamp_scroll();
        self.scroll_to_cursor();
    }

    pub(super) fn toggle_heavy(&mut self) {
        self.is_heavy = !self.is_heavy;
        self.message = Some(String::from(if self.is_heavy {
            "Heavy branches"
        } else {
            "Light branches"
        }));
    }

    pub(super) fn cycle_bar(&mut self) {
        self.layers.cycle_bar();
        self.message = Some(match self.layers.bar_name() {
            Some(name) => format!("Node bars show {name}"),
            None => String::from("Node bars off"),
        });
    }

    pub(super) fn cycle_color(&mut self) {
        self.layers.cycle_color(self.view.tree());
        self.message = Some(match self.layers.color_name() {
            Some(name) => format!("Branches colored by {name}"),
            None => String::from("Branch colors off"),
        });
    }

    // Genus and species, with subspecies, the first two words, a pattern,
    // then off.
    pub(super) fn cycle_italic(&mut self) {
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
    pub(super) fn set_italic(&mut self, italic: ItalicRule) -> bool {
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

    pub(super) fn apply_rename(&mut self, rename: TipRename) -> Result<(), String> {
        let spaces = self.tip_format.spaces();
        let italic = self.tip_format.italic().clone();
        self.set_tip_format(rename, spaces, italic)
    }

    // Replaces the tip format and refits the names. Keeps the old format
    // when a pattern is invalid.
    pub(super) fn set_tip_format(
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

    pub(super) fn toggle_sidebar_tab(&mut self) {
        self.show_sidebar = true;
        self.sidebar_tab = match self.sidebar_tab {
            SidebarTab::Trees => SidebarTab::Clades,
            SidebarTab::Clades => SidebarTab::Trees,
        };
    }

    pub(super) fn resize_names(&mut self, delta: i16) {
        self.is_name_width_set = true;
        self.name_width = self
            .name_width
            .saturating_add_signed(delta)
            .clamp(MIN_NAME_WIDTH, MAX_NAME_WIDTH);
        self.clamp_scroll();
    }

    pub(super) fn copy_subtree(&mut self) {
        if !self.has_selection() {
            return;
        }
        let newick = self.view.subtree_newick(self.cursor);
        let tips = self.view.tips_below(self.cursor);
        self.clipboard = Some(newick);
        self.message = Some(format!("Copied subtree of {tips} tip(s) as Newick"));
    }

    pub(super) fn step_tree(&mut self, step: isize) {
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
    pub(in crate::cli::view::tree) fn open_tree(&mut self, index: usize) {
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

    pub(super) fn step_file(&mut self, step: isize) {
        if self.files.len() < 2 {
            self.message = Some(String::from("Only one file is open"));
            return;
        }
        let count = self.files.len() as isize;
        let index = (self.file_index as isize + step).rem_euclid(count) as usize;
        self.open_file(index);
    }

    /// Opens the first tree of another input file, keeping the view settings.
    pub(in crate::cli::view::tree) fn open_file(&mut self, index: usize) {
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
}
