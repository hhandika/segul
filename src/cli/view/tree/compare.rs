//! A second tree to compare with: side by side with lines between linked
//! tips, or one tree with conflicting clades marked.
//!
//! Each tree keeps its own cursor, scroll, folds, and caches in a
//! [`TreeSlot`]. The focused tree lives in [`App`] itself, so every key works
//! on it unchanged; switching sides swaps the slots.

use std::mem;
use std::path::PathBuf;
use std::sync::mpsc::Receiver;

use segul_core::core::tree::compare::{
    CladeStatus, ConflictLink, LinkStatus, Side, TipAssociation, TreeComparison, count_crossings,
    matching_node, untangle,
};
use segul_core::core::tree::overview::{OverviewKind, OverviewPlot};
use segul_core::core::tree::tip_label::TipFormat;
use segul_core::core::tree::view::{TreeScale, TreeView};
use segul_core::parser::tree::{NodeId, TreeFmt};

use super::app::{App, fit_name_width, on_off, spawn_count};
use super::layers::Layers;
use super::lines::LineLayout;
use super::symbols::SymbolState;

/// How two trees are shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CompareView {
    /// Side by side, the second tree mirrored, with lines between tips.
    Tangle,
    /// One tree, with conflicting clades colored and linked.
    Conflict,
    /// One tree, as without a second one.
    Off,
}

impl CompareView {
    /// Reads `tangle` or `conflict`; anything else is side by side.
    pub(super) fn parse(text: &str) -> Self {
        match text {
            "conflict" => Self::Conflict,
            _ => Self::Tangle,
        }
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Tangle => "Side by side",
            Self::Conflict => "Conflicts",
            Self::Off => "Comparison off",
        }
    }

    fn next(self) -> Self {
        match self {
            Self::Tangle => Self::Conflict,
            Self::Conflict => Self::Off,
            Self::Off => Self::Tangle,
        }
    }
}

/// How lines between linked tips are colored.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum LinkColors {
    /// One color for every line.
    #[default]
    Plain,
    /// Lines of tips in moved clades in the conflict color.
    Status,
}

/// One tree and where the viewer is in it.
pub(super) struct TreeSlot<'a> {
    pub(super) files: &'a [PathBuf],
    pub(super) file_index: usize,
    pub(super) view: TreeView,
    pub(super) layers: Layers,
    pub(super) symbols: SymbolState,
    pub(super) tree_index: usize,
    pub(super) tree_count: Option<usize>,
    pub(super) counter: Option<Receiver<usize>>,
    pub(super) clades: Vec<NodeId>,
    pub(super) cursor: NodeId,
    pub(super) is_selected: bool,
    pub(super) top_row: usize,
    pub(super) left_col: usize,
    pub(super) name_width: u16,
    pub(super) is_name_width_set: bool,
    pub(super) layout_version: u64,
    pub(super) tree_generation: u64,
    pub(super) is_rotated: bool,
    pub(super) line_layout: LineLayout,
    pub(super) line_key: (u64, usize),
    pub(super) overview: Option<(usize, u64, OverviewKind, OverviewPlot)>,
    pub(super) bar_extent: Option<(f64, f64)>,
    pub(super) bar_extent_key: Option<(Option<String>, TreeScale, u64)>,
}

impl<'a> TreeSlot<'a> {
    /// The first tree of `files`, laid out like the focused tree.
    pub(super) fn new(
        files: &'a [PathBuf],
        input_fmt: TreeFmt,
        view: TreeView,
        tip_format: &TipFormat,
        row_lines: usize,
    ) -> Self {
        let counter = files.first().map(|path| spawn_count(path, input_fmt));
        Self {
            files,
            file_index: 0,
            layers: Layers::for_tree(view.tree(), None, &[]),
            symbols: SymbolState::new(view.tree()),
            tree_index: 0,
            tree_count: None,
            counter,
            clades: view.named_clades(),
            cursor: view.row_node(0),
            is_selected: false,
            top_row: 0,
            left_col: 0,
            name_width: fit_name_width(&view, tip_format),
            is_name_width_set: false,
            layout_version: 0,
            tree_generation: 0,
            is_rotated: false,
            line_layout: LineLayout::new(&view, row_lines),
            line_key: (0, row_lines),
            overview: None,
            bar_extent: None,
            bar_extent_key: None,
            view,
        }
    }

    // Exchanges this tree with the one shown in `app`.
    fn swap_with(&mut self, app: &mut App<'a>) {
        mem::swap(&mut self.files, &mut app.files);
        mem::swap(&mut self.file_index, &mut app.file_index);
        mem::swap(&mut self.view, &mut app.view);
        mem::swap(&mut self.layers, &mut app.layers);
        mem::swap(&mut self.symbols, &mut app.symbols);
        mem::swap(&mut self.tree_index, &mut app.tree_index);
        mem::swap(&mut self.tree_count, &mut app.tree_count);
        mem::swap(&mut self.counter, &mut app.counter);
        mem::swap(&mut self.clades, &mut app.clades);
        mem::swap(&mut self.cursor, &mut app.cursor);
        mem::swap(&mut self.is_selected, &mut app.is_selected);
        mem::swap(&mut self.top_row, &mut app.top_row);
        mem::swap(&mut self.left_col, &mut app.left_col);
        mem::swap(&mut self.name_width, &mut app.name_width);
        mem::swap(&mut self.is_name_width_set, &mut app.is_name_width_set);
        mem::swap(&mut self.layout_version, &mut app.layout_version);
        mem::swap(&mut self.tree_generation, &mut app.tree_generation);
        mem::swap(&mut self.is_rotated, &mut app.is_rotated);
        mem::swap(&mut self.line_layout, &mut app.line_layout);
        mem::swap(&mut self.line_key, &mut app.line_key);
        mem::swap(&mut self.overview, &mut app.overview);
        mem::swap(&mut self.bar_extent, &mut app.bar_extent);
        mem::swap(&mut self.bar_extent_key, &mut app.bar_extent_key);
    }
}

/// The second tree and how the two compare.
pub(super) struct CompareState<'a> {
    /// The tree not in focus.
    pub(super) other: TreeSlot<'a>,
    /// Side of the focused tree.
    pub(super) focus: Side,
    pub(super) view: CompareView,
    /// Rotate clades so lines between tips cross less.
    pub(super) untangle: bool,
    /// The tree not in focus follows the focused one as it scrolls.
    pub(super) scroll_together: bool,
    /// Rooting acts on both trees.
    pub(super) root_both: bool,
    pub(super) link_colors: LinkColors,
    // Links from a file; `None` links tips with the same name.
    assoc: Option<TipAssociation>,
    pub(super) comparison: Option<TreeComparison>,
    /// Why the trees could not be compared.
    pub(super) error: Option<String>,
    // Tree generations of the left and right tree last compared.
    synced: Option<(u64, u64)>,
}

impl<'a> CompareState<'a> {
    pub(super) fn new(
        other: TreeSlot<'a>,
        assoc: Option<TipAssociation>,
        view: CompareView,
        untangle: bool,
    ) -> Self {
        Self {
            other,
            focus: Side::Left,
            view,
            untangle,
            scroll_together: true,
            root_both: false,
            link_colors: LinkColors::Plain,
            assoc,
            comparison: None,
            error: None,
            synced: None,
        }
    }
}

impl<'a> App<'a> {
    /// Starts comparing with the tree in `slot`, shown on the right.
    pub(super) fn set_compare(&mut self, compare: CompareState<'a>) {
        self.compare = Some(compare);
        self.sync_compare();
        if let Some(error) = self.compare.as_ref().and_then(|c| c.error.clone()) {
            self.message = Some(error);
        }
    }

    /// How the two trees are shown, if there are two.
    pub(super) fn compare_view(&self) -> Option<CompareView> {
        self.compare.as_ref().map(|c| c.view)
    }

    /// Whether two trees are drawn side by side.
    pub(super) fn is_tangle(&self) -> bool {
        self.compare_view() == Some(CompareView::Tangle)
    }

    /// Whether the focused tree is drawn mirrored, on the right.
    pub(super) fn is_mirrored(&self) -> bool {
        self.is_tangle()
            && self
                .compare
                .as_ref()
                .is_some_and(|c| c.focus == Side::Right)
    }

    /// How the clade of `node` in the focused tree compares with the other
    /// tree, while comparing.
    pub(super) fn compare_status(&self, node: NodeId) -> Option<CladeStatus> {
        let compare = self.compare.as_ref()?;
        if compare.view == CompareView::Off {
            return None;
        }
        let status = compare.comparison.as_ref()?.status(compare.focus, node);
        (status != CladeStatus::Shared).then_some(status)
    }

    /// Clades of the focused tree that sit elsewhere in the other tree.
    pub(super) fn conflict_links(&self) -> &[ConflictLink] {
        match &self.compare {
            Some(c) if c.view == CompareView::Conflict => c
                .comparison
                .as_ref()
                .map_or(&[], |cmp| cmp.conflict_links(c.focus)),
            _ => &[],
        }
    }

    /// Tip links as `(focused tip, other tip)`.
    pub(super) fn tip_links(&self) -> Vec<(NodeId, NodeId)> {
        let Some(compare) = &self.compare else {
            return Vec::new();
        };
        let Some(cmp) = &compare.comparison else {
            return Vec::new();
        };
        cmp.links()
            .iter()
            .map(|l| match compare.focus {
                Side::Left => (l.left, l.right),
                Side::Right => (l.right, l.left),
            })
            .collect()
    }

    /// Whether each tip link joins tips in moved clades, in
    /// [`App::tip_links`] order. Empty when lines are not colored by it.
    pub(super) fn tip_link_status(&self) -> Vec<LinkStatus> {
        let Some(compare) = &self.compare else {
            return Vec::new();
        };
        let Some(cmp) = &compare.comparison else {
            return Vec::new();
        };
        if compare.link_colors != LinkColors::Status {
            return Vec::new();
        }
        let (left, right) = match compare.focus {
            Side::Left => (self.view.tree(), compare.other.view.tree()),
            Side::Right => (compare.other.view.tree(), self.view.tree()),
        };
        cmp.link_status(left, right)
    }

    /// Whether the tree not in focus scrolls with the focused one.
    pub(super) fn scrolls_together(&self) -> bool {
        self.is_tangle() && self.compare.as_ref().is_some_and(|c| c.scroll_together)
    }

    /// Whether rooting acts on both trees.
    pub(super) fn roots_both(&self) -> bool {
        self.compare.as_ref().is_some_and(|c| c.root_both)
    }

    /// Node of the other tree to root on with the branch above `node` of
    /// the focused tree, so both share a root.
    pub(super) fn matching_root(&self, node: NodeId) -> Result<NodeId, String> {
        let compare = self
            .compare
            .as_ref()
            .ok_or("Open a second tree with --compare")?;
        let cmp = compare
            .comparison
            .as_ref()
            .ok_or("The trees could not be compared")?;
        let other = compare.other.view.tree();
        matching_node(self.view.tree(), other, cmp.links(), compare.focus, node)
            .ok_or_else(|| String::from("No matching clade in the other tree"))
    }

    /// Turns following the focused tree's scroll on or off.
    pub(super) fn toggle_scroll_together(&mut self) {
        let Some(compare) = &mut self.compare else {
            self.message = Some(String::from("Open a second tree with --compare"));
            return;
        };
        compare.scroll_together = !compare.scroll_together;
        self.message = Some(on_off("Scroll together", compare.scroll_together));
    }

    /// Turns rooting both trees on or off.
    pub(super) fn toggle_root_both(&mut self) {
        let Some(compare) = &mut self.compare else {
            self.message = Some(String::from("Open a second tree with --compare"));
            return;
        };
        compare.root_both = !compare.root_both;
        self.message = Some(on_off("Root both trees", compare.root_both));
    }

    /// Colors lines by one color, or by whether their tips moved.
    pub(super) fn cycle_link_colors(&mut self) {
        let Some(compare) = &mut self.compare else {
            self.message = Some(String::from("Open a second tree with --compare"));
            return;
        };
        compare.link_colors = match compare.link_colors {
            LinkColors::Plain => LinkColors::Status,
            LinkColors::Status => LinkColors::Plain,
        };
        self.message = Some(String::from(match compare.link_colors {
            LinkColors::Plain => "Lines in one color",
            LinkColors::Status => "Lines of moved tips colored",
        }));
    }

    /// Summary for the toolbar: the view, splits that differ, and crossing
    /// lines when side by side.
    pub(super) fn compare_summary(&self) -> Option<String> {
        let compare = self.compare.as_ref()?;
        if let Some(error) = &compare.error {
            return Some(error.clone());
        }
        let cmp = compare.comparison.as_ref()?;
        let side = match compare.focus {
            Side::Left => "left",
            Side::Right => "right",
        };
        let (differing, total) = cmp.rf();
        let mut text = format!("{} · {side} · RF {differing}/{total}", compare.view.label());
        match compare.view {
            CompareView::Tangle => {
                let (left, right) = match compare.focus {
                    Side::Left => (&self.view, &compare.other.view),
                    Side::Right => (&compare.other.view, &self.view),
                };
                let crossings = count_crossings(left, right, cmp.links());
                text.push_str(&format!(" · {crossings} crossings"));
            }
            CompareView::Conflict => {
                text.push_str(&format!(
                    " · {} moved",
                    cmp.conflict_links(compare.focus).len()
                ));
            }
            CompareView::Off => (),
        }
        Some(text)
    }

    /// Moves the focus to the other tree.
    pub(super) fn switch_side(&mut self) {
        if !self.swap_slots() {
            self.message = Some(String::from("Open a second tree with --compare"));
            return;
        }
        self.message = Some(match self.compare.as_ref().map(|c| c.focus) {
            Some(Side::Right) => String::from("Right tree"),
            _ => String::from("Left tree"),
        });
    }

    /// Runs `draw` with the other tree in focus, then switches back.
    pub(super) fn with_other<R>(&mut self, draw: impl FnOnce(&mut Self) -> R) -> Option<R> {
        if !self.swap_slots() {
            return None;
        }
        let result = draw(self);
        self.swap_slots();
        Some(result)
    }

    /// Side by side, then conflicts only, then one tree as usual.
    pub(super) fn cycle_compare_view(&mut self) {
        let Some(compare) = &mut self.compare else {
            self.message = Some(String::from("Open a second tree with --compare"));
            return;
        };
        compare.view = compare.view.next();
        self.message = Some(compare.view.label().to_string());
        self.layout_version += 1;
    }

    /// Turns untangling on or off. Off puts both trees back in their own
    /// order.
    pub(super) fn toggle_untangle(&mut self) {
        let Some(compare) = &mut self.compare else {
            self.message = Some(String::from("Open a second tree with --compare"));
            return;
        };
        compare.untangle = !compare.untangle;
        let untangle = compare.untangle;
        if untangle {
            compare.synced = None;
        } else {
            for view in [&mut self.view, &mut compare.other.view] {
                let ladder = view.ladder();
                view.ladderize(ladder);
            }
            compare.other.layout_version += 1;
            self.layout_version += 1;
        }
        self.sync_compare();
        self.message = Some(String::from(if untangle {
            "Untangled"
        } else {
            "Clades in their own order"
        }));
    }

    /// Puts the focused tree on the other side.
    pub(super) fn swap_trees(&mut self) {
        let Some(compare) = &mut self.compare else {
            self.message = Some(String::from("Open a second tree with --compare"));
            return;
        };
        compare.focus = compare.focus.other();
        compare.synced = None;
        self.sync_compare();
        self.message = Some(String::from("Trees swapped"));
    }

    /// Compares the trees again after either one changed, untangling them
    /// when asked.
    pub(super) fn sync_compare(&mut self) {
        let Some(compare) = &mut self.compare else {
            return;
        };
        let (left, right, generations) = match compare.focus {
            Side::Left => (
                &mut self.view,
                &mut compare.other.view,
                (self.tree_generation, compare.other.tree_generation),
            ),
            Side::Right => (
                &mut compare.other.view,
                &mut self.view,
                (compare.other.tree_generation, self.tree_generation),
            ),
        };
        if compare.synced == Some(generations) {
            return;
        }
        compare.synced = Some(generations);
        let assoc = compare
            .assoc
            .clone()
            .unwrap_or_else(|| TipAssociation::identical(left.tree(), right.tree()));
        match TreeComparison::new(left.tree(), right.tree(), &assoc) {
            Ok(cmp) => {
                if compare.untangle {
                    untangle(left, right, cmp.links());
                    self.layout_version += 1;
                    compare.other.layout_version += 1;
                }
                compare.comparison = Some(cmp);
                compare.error = None;
            }
            Err(e) => {
                compare.comparison = None;
                compare.error = Some(format!("{e:#}"));
            }
        }
    }

    /// Position of the scroll from the first row (0) to the last (1).
    pub(super) fn scroll_fraction(&self) -> f64 {
        let last = self.last_top_row();
        if last == 0 {
            0.0
        } else {
            self.top_row as f64 / last as f64
        }
    }

    /// Scrolls to `fraction` of the way from the first row to the last.
    pub(super) fn set_scroll_fraction(&mut self, fraction: f64) {
        let last = self.last_top_row();
        self.top_row = (fraction.clamp(0.0, 1.0) * last as f64).round() as usize;
        self.clamp_scroll();
    }

    // Swaps the focused tree with the other one. Returns whether there is
    // another tree.
    fn swap_slots(&mut self) -> bool {
        let Some(mut compare) = self.compare.take() else {
            return false;
        };
        compare.other.swap_with(self);
        compare.focus = compare.focus.other();
        self.compare = Some(compare);
        true
    }
}

#[cfg(test)]
mod test {
    use std::path::Path;

    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use segul_core::core::tree::view::read_tree_at;

    use super::*;

    const DIR: &str = "tests/files/trees";

    fn files(name: &str) -> Vec<PathBuf> {
        vec![Path::new(DIR).join(name)]
    }

    fn view(path: &Path) -> TreeView {
        TreeView::new(read_tree_at(path, TreeFmt::Newick, 0).unwrap())
    }

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn with_ctrl(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::CONTROL)
    }

    fn open<'a>(left: &'a [PathBuf], right: &'a [PathBuf], untangle: bool) -> App<'a> {
        let mut app = App::new(left, TreeFmt::Newick, view(&left[0]));
        let slot = TreeSlot::new(
            right,
            TreeFmt::Newick,
            view(&right[0]),
            &app.tip_format,
            app.row_lines,
        );
        app.set_compare(CompareState::new(slot, None, CompareView::Tangle, untangle));
        app
    }

    #[test]
    fn test_switch_side_keeps_trees() {
        let left = files("compare_left.nwk");
        let right = files("compare_right.nwk");
        let mut app = open(&left, &right, false);
        assert!(app.is_tangle());
        assert!(!app.is_mirrored());
        let left_tips = app.view.tip_count();
        app.handle_key(key(KeyCode::Tab));
        assert!(app.is_mirrored());
        assert_eq!(app.path(), right[0].as_path());
        app.handle_key(key(KeyCode::Tab));
        assert_eq!(app.path(), left[0].as_path());
        assert_eq!(app.view.tip_count(), left_tips);
    }

    #[test]
    fn test_cycle_views() {
        let left = files("compare_left.nwk");
        let right = files("compare_right.nwk");
        let mut app = open(&left, &right, false);
        app.handle_key(key(KeyCode::Char('x')));
        assert_eq!(app.compare_view(), Some(CompareView::Conflict));
        assert_eq!(app.conflict_links().len(), 1);
        app.handle_key(key(KeyCode::Char('x')));
        assert_eq!(app.compare_view(), Some(CompareView::Off));
        assert!(app.conflict_links().is_empty());
        app.handle_key(key(KeyCode::Char('x')));
        assert!(app.is_tangle());
    }

    #[test]
    fn test_reroot_compares_again() {
        let left = files("compare_left.nwk");
        let right = files("compare_right.nwk");
        let mut app = open(&left, &right, false);
        let before = app.compare.as_ref().unwrap().synced;
        app.handle_key(key(KeyCode::Char('R')));
        let after = app.compare.as_ref().unwrap().synced;
        assert_ne!(before, after);
        assert!(app.compare.as_ref().unwrap().comparison.is_some());
    }

    #[test]
    fn test_untangle_toggle() {
        let left = files("compare_left.nwk");
        let right = files("compare_right.nwk");
        let mut app = open(&left, &right, true);
        let tangled = |app: &App| {
            let compare = app.compare.as_ref().unwrap();
            let links = compare.comparison.as_ref().unwrap().links();
            count_crossings(&app.view, &compare.other.view, links)
        };
        let untangled = tangled(&app);
        app.handle_key(key(KeyCode::Char('u')));
        assert!(!app.compare.as_ref().unwrap().untangle);
        assert!(tangled(&app) >= untangled);
        app.handle_key(key(KeyCode::Char('u')));
        assert_eq!(tangled(&app), untangled);
    }

    #[test]
    fn test_no_shared_tips_shows_error() {
        let left = files("compare_left.nwk");
        let right = files("host_parasite_hosts.nwk");
        let app = open(&left, &right, true);
        let compare = app.compare.as_ref().unwrap();
        assert!(compare.comparison.is_none());
        assert!(app.compare_summary().unwrap().contains("No tips link"));
    }

    #[test]
    fn test_swap_trees_moves_focus_side() {
        let left = files("compare_left.nwk");
        let right = files("compare_right.nwk");
        let mut app = open(&left, &right, false);
        app.handle_key(key(KeyCode::Char('w')));
        assert!(app.is_mirrored());
        assert_eq!(app.path(), left[0].as_path());
    }

    // Selects the clade of the tips `names` in the focused tree.
    fn select_clade(app: &mut App, names: &[&str]) {
        let tree = app.view.tree();
        let tips: Vec<NodeId> = tree
            .leaves()
            .filter(|&id| tree.label(id).is_some_and(|l| names.contains(&l)))
            .collect();
        let mut node = tips[0];
        while !tips.iter().all(|&tip| {
            let mut current = Some(tip);
            while let Some(id) = current {
                if id == node {
                    return true;
                }
                current = tree.parent(id);
            }
            false
        }) {
            node = tree.parent(node).unwrap();
        }
        app.cursor = node;
        app.is_selected = true;
    }

    fn other_rerooted(app: &App) -> bool {
        app.compare.as_ref().unwrap().other.view.is_rerooted()
    }

    #[test]
    fn test_root_both_on_matching_clade() {
        let left = files("compare_left.nwk");
        let right = files("compare_right.nwk");
        let mut app = open(&left, &right, false);
        app.handle_key(key(KeyCode::Char('b')));
        assert!(app.roots_both());
        select_clade(&mut app, &["A", "B"]);
        app.handle_key(key(KeyCode::Char('r')));
        assert!(app.view.is_rerooted());
        assert!(other_rerooted(&app));
        assert!(app.compare.as_ref().unwrap().comparison.is_some());
    }

    #[test]
    fn test_root_both_without_match_roots_nothing() {
        let left = files("compare_left.nwk");
        let right = files("compare_right.nwk");
        let mut app = open(&left, &right, false);
        app.handle_key(key(KeyCode::Char('b')));
        select_clade(&mut app, &["A", "B", "C"]);
        app.handle_key(key(KeyCode::Char('r')));
        assert!(!app.view.is_rerooted());
        assert!(!other_rerooted(&app));
        assert_eq!(
            app.message.as_deref(),
            Some("No matching clade in the other tree")
        );
    }

    #[test]
    fn test_root_one_leaves_other() {
        let left = files("compare_left.nwk");
        let right = files("compare_right.nwk");
        let mut app = open(&left, &right, false);
        app.handle_key(key(KeyCode::Char('R')));
        assert!(app.view.is_rerooted());
        assert!(!other_rerooted(&app));
        app.handle_key(key(KeyCode::Char('b')));
        app.handle_key(key(KeyCode::Char('R')));
        assert!(other_rerooted(&app));
        app.handle_key(with_ctrl(KeyCode::Char('r')));
        assert!(!app.view.is_rerooted());
        assert!(!other_rerooted(&app));
    }

    #[test]
    fn test_scroll_fraction_round_trip() {
        let left = files("compare_left.nwk");
        let right = files("compare_right.nwk");
        let mut app = open(&left, &right, false);
        assert!(app.scrolls_together());
        app.canvas_lines = 2;
        app.set_scroll_fraction(1.0);
        assert!(app.top_row > 0);
        assert_eq!(app.top_row, app.last_top_row());
        assert_eq!(app.scroll_fraction(), 1.0);
        app.set_scroll_fraction(0.0);
        assert_eq!(app.top_row, 0);
        app.handle_key(key(KeyCode::Char('l')));
        assert!(!app.scrolls_together());
    }

    #[test]
    fn test_link_colors_by_status() {
        let left = files("compare_left.nwk");
        let right = files("compare_right.nwk");
        let mut app = open(&left, &right, false);
        assert!(app.tip_link_status().is_empty());
        app.handle_key(key(KeyCode::Char('k')));
        let status = app.tip_link_status();
        assert_eq!(status.len(), app.tip_links().len());
        assert_eq!(
            status.iter().filter(|s| **s == LinkStatus::Moved).count(),
            1
        );
    }
}
