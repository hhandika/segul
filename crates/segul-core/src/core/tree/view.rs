//! Lay out trees for interactive viewers.
//!
//! The layout is computed once per tree in linear time. Viewers then ask for
//! the rows in view, so drawing costs depend on the screen size, not the
//! tree size. Each tip, or each folded clade, takes one row. Multi-tree
//! files are read one tree at a time.
//!
//! Values drawn on top of the branches, such as support or annotations, come
//! from [`TreeLayer`]s, so viewers can add new kinds of layers without
//! changing the layout.
//!
//! # Example
//!
//! ```
//! use segul_core::core::tree::view::{Segment, TreeScale, TreeView};
//! use segul_core::parser::tree::parse_tree_str;
//!
//! let tree = parse_tree_str("((A:1,B:2)95:1,C:3);").unwrap();
//! let mut view = TreeView::new(tree);
//! assert_eq!(view.row_count(), 3);
//! assert_eq!(view.label(view.row_node(0)), Some("A"));
//! // Tip B sits three units from the root.
//! assert_eq!(view.x(view.row_node(1), TreeScale::Length), 3.0);
//!
//! // Fold the clade of A and B into one row.
//! let clade = view.tree().parent(view.row_node(0)).unwrap();
//! view.toggle_fold(clade);
//! assert_eq!(view.row_count(), 2);
//! assert!(view
//!     .segments(0, 2, TreeScale::Length)
//!     .iter()
//!     .any(|s| matches!(s, Segment::Branch { row: 1, .. })));
//! ```

use std::fmt::Write as _;
use std::path::Path;
use std::sync::OnceLock;

use ahash::AHashSet;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::core::tree::collapse::{CollapseMap, CollapseRule, collapse_mapped};
use crate::core::tree::estimate::rooting::{reroot_midpoint_mapped, reroot_on_branch_mapped};
use crate::core::tree::support::{SupportParts, is_support_label, node_support_parts};
use crate::parser::tree::{
    AnnotationValue, NodeId, ParseOptions, Rootedness, SupportSource, Tree, TreeFmt, TreeReader,
    split_entries,
};

const HIDDEN: u32 = u32::MAX;

/// How branch positions are measured.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TreeScale {
    /// Distance from the root along branch lengths.
    #[default]
    Length,
    /// Equal steps per node, with every tip aligned on the right.
    Cladogram,
    /// Node ages from `height` annotations, such as BEAST time trees, with
    /// the root at 0 and age 0 on the right. Falls back to branch lengths
    /// when the tree has no heights.
    Height,
}

/// Order of sister clades.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Ladder {
    /// As in the file.
    #[default]
    None,
    /// Smaller clades first, larger ones last.
    Increasing,
    /// Larger clades first.
    Decreasing,
}

/// A piece of the tree that crosses the rows in view.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Segment {
    /// Horizontal branch on `row` from the parent (`from`) to the node (`to`).
    /// `y` is the exact height in rows, midway between the node's first and
    /// last child; `row` is `y` rounded, for drawing on whole rows.
    Branch {
        node: NodeId,
        row: usize,
        y: f64,
        from: f64,
        to: f64,
    },
    /// Vertical line joining the children of `node`, from its first child's
    /// row (`top`) to its last child's row (`bottom`), or exactly from
    /// `top_y` to `bottom_y`. Rows may lie outside the requested range.
    Connector {
        node: NodeId,
        x: f64,
        top: usize,
        bottom: usize,
        top_y: f64,
        bottom_y: f64,
    },
}

/// A tree laid out in rows, with foldable clades.
pub struct TreeView {
    tree: Tree,
    has_lengths: bool,
    length_x: Vec<f64>,
    cladogram_x: Vec<f64>,
    length_range: (f64, f64),
    cladogram_max: f64,
    tips_below: Vec<u32>,
    folded: Vec<bool>,
    // Row to the tip or folded clade shown there.
    rows: Vec<NodeId>,
    // Node to its row, or `HIDDEN` inside a folded clade.
    node_rows: Vec<u32>,
    // Node to its exact height in rows; tips and folded clades sit on whole
    // rows, internal nodes midway between their first and last child.
    node_ys: Vec<f64>,
    // Lowercase tip names in tip order, built on the first search.
    search_names: OnceLock<Vec<(NodeId, String)>>,
    // The tree as read, kept once the view is rerooted.
    original: Option<Tree>,
    // Positions from node heights, and the root's height, when every
    // internal node has one.
    height_x: Option<Vec<f64>>,
    height_top: f64,
    ladder: Ladder,
    // Children of each internal node as in the file, kept once the view is
    // ladderized.
    file_order: Option<Vec<(NodeId, Vec<NodeId>)>>,
    // Whether a clade was rotated since the last ladderize.
    is_rotated: bool,
    // Whether the root sits at the midpoint rather than on a chosen branch.
    is_midpoint: bool,
    // Weak branches collapsed into polytomies, with the tree before.
    collapsed: Option<Box<Collapsed>>,
}

// A collapsed view: the rule, the rooted tree before collapsing, and where
// each node went.
struct Collapsed {
    rule: CollapseRule,
    source: Tree,
    map: CollapseMap,
}

impl TreeView {
    /// Lay out `tree`, with every clade unfolded.
    pub fn new(tree: Tree) -> Self {
        Self::with_original(tree, None)
    }

    fn with_original(tree: Tree, original: Option<Tree>) -> Self {
        let len = tree.len();
        let preorder: Vec<NodeId> = tree.preorder().collect();
        let has_lengths = preorder
            .iter()
            .any(|&id| !tree.is_root(id) && tree.branch_length(id).is_some());
        let mut length_x = vec![0.0; len];
        for &id in &preorder {
            if let Some(parent) = tree.parent(id) {
                let step = if has_lengths {
                    tree.branch_length(id).unwrap_or(0.0)
                } else {
                    1.0
                };
                length_x[id.index()] = length_x[parent.index()] + step;
            }
        }
        // Children come after parents in preorder, so walking it backwards
        // finishes every subtree before its parent.
        let mut heights = vec![0u32; len];
        let mut tips_below = vec![0u32; len];
        for &id in preorder.iter().rev() {
            if tree.is_leaf(id) {
                tips_below[id.index()] = 1;
            }
            if let Some(parent) = tree.parent(id) {
                let (p, i) = (parent.index(), id.index());
                heights[p] = heights[p].max(heights[i] + 1);
                tips_below[p] += tips_below[i];
            }
        }
        let cladogram_max = preorder
            .first()
            .map(|root| heights[root.index()] as f64)
            .unwrap_or(0.0);
        let cladogram_x = heights.iter().map(|&h| cladogram_max - h as f64).collect();
        let length_range = length_x
            .iter()
            .fold((0.0f64, 0.0f64), |(lo, hi), &x| (lo.min(x), hi.max(x)));
        // Heights describe the tree as read, so a rerooted tree has none.
        let heights = if original.is_none() {
            node_heights(&tree)
        } else {
            None
        };
        let height_top = heights
            .as_ref()
            .and_then(|h| preorder.first().map(|root| h[root.index()]))
            .unwrap_or(0.0);
        let height_x = heights.map(|h| h.iter().map(|&age| height_top - age).collect());
        let mut view = Self {
            tree,
            has_lengths,
            length_x,
            cladogram_x,
            length_range,
            cladogram_max,
            tips_below,
            folded: vec![false; len],
            rows: Vec::new(),
            node_rows: vec![HIDDEN; len],
            node_ys: vec![0.0; len],
            search_names: OnceLock::new(),
            original,
            height_x,
            height_top,
            ladder: Ladder::None,
            file_order: None,
            is_rotated: false,
            is_midpoint: false,
            collapsed: None,
        };
        view.layout_rows();
        view
    }

    /// How sister clades are ordered.
    pub fn ladder(&self) -> Ladder {
        self.ladder
    }

    /// Orders sister clades by their tip counts, or back to the file order
    /// with [`Ladder::None`]. Ties keep the file order. Node ids, folds, and
    /// positions across stay; only rows move.
    pub fn ladderize(&mut self, order: Ladder) {
        if order == self.ladder && !self.is_rotated {
            return;
        }
        self.keep_file_order();
        let file_order = self.file_order.as_ref().expect("Failed keeping file order");
        for (parent, children) in file_order.iter() {
            let mut sorted = children.clone();
            match order {
                Ladder::None => (),
                Ladder::Increasing => {
                    sorted.sort_by_key(|c| self.tips_below[c.index()]);
                }
                Ladder::Decreasing => {
                    sorted.sort_by_key(|c| std::cmp::Reverse(self.tips_below[c.index()]));
                }
            }
            self.tree.set_children(*parent, &sorted);
        }
        self.ladder = order;
        self.is_rotated = false;
        // Tip search lists names in row order.
        self.search_names = OnceLock::new();
        self.layout_rows();
    }

    /// Reverses the order of the clades below `id`, swapping them when there
    /// are two. Node ids, folds, and positions across stay; only rows move.
    /// Ladderizing again goes back to sorted or file order. Returns whether
    /// anything changed: tips have nothing to rotate.
    pub fn rotate(&mut self, id: NodeId) -> bool {
        if self.tree.child_count(id) < 2 {
            return false;
        }
        self.keep_file_order();
        let mut children: Vec<NodeId> = self.tree.children(id).collect();
        children.reverse();
        self.tree.set_children(id, &children);
        self.is_rotated = true;
        self.search_names = OnceLock::new();
        self.layout_rows();
        true
    }

    /// Sets the order of the clades below each listed node, such as to line
    /// up two trees, laying out rows once. Orders that are not the node's
    /// own children are skipped. Ladderizing again goes back to sorted or
    /// file order. Returns whether anything changed.
    pub fn reorder_children(&mut self, orders: &[(NodeId, Vec<NodeId>)]) -> bool {
        let mut changed = false;
        for (id, order) in orders {
            if id.index() >= self.tree.len() {
                continue;
            }
            let current: Vec<NodeId> = self.tree.children(*id).collect();
            if current == *order || !is_same_set(&current, order) {
                continue;
            }
            if !changed {
                self.keep_file_order();
            }
            self.tree.set_children(*id, order);
            changed = true;
        }
        if changed {
            self.is_rotated = true;
            self.search_names = OnceLock::new();
            self.layout_rows();
        }
        changed
    }

    // Keeps the children of each internal node as in the file, before the
    // first reorder.
    fn keep_file_order(&mut self) {
        if self.file_order.is_some() {
            return;
        }
        let tree = &self.tree;
        self.file_order = Some(
            tree.preorder()
                .filter(|&id| !tree.is_leaf(id))
                .map(|id| (id, tree.children(id).collect()))
                .collect(),
        );
    }

    /// Smallest and largest position of every bar `layer` draws in `scale`,
    /// such as 95% HPD intervals, which can reach past the tree.
    pub fn interval_extent(&self, layer: &dyn TreeLayer, scale: TreeScale) -> Option<(f64, f64)> {
        let mut extent: Option<(f64, f64)> = None;
        for id in self.tree.preorder() {
            let Some(LayerValue::Range(lo, hi)) = layer.value(&self.tree, id) else {
                continue;
            };
            if let Some((from, to)) = self.interval_x(id, layer.name(), (lo, hi), scale) {
                extent = Some(match extent {
                    Some((min, max)) => (min.min(from), max.max(to)),
                    None => (from, to),
                });
            }
        }
        extent
    }

    /// The tree being shown.
    pub fn tree(&self) -> &Tree {
        &self.tree
    }

    /// Label of `id`, if any.
    pub fn label(&self, id: NodeId) -> Option<&str> {
        self.tree.label(id)
    }

    /// Tips in the whole tree.
    pub fn tip_count(&self) -> usize {
        self.tree.tip_count()
    }

    /// Tips in the subtree of `id`.
    pub fn tips_below(&self, id: NodeId) -> usize {
        self.tips_below[id.index()] as usize
    }

    /// Whether any branch has a length. Without lengths every branch counts
    /// as one unit.
    pub fn has_lengths(&self) -> bool {
        self.has_lengths
    }

    /// Whether the file marks the tree as rooted or unrooted.
    pub fn rootedness(&self) -> Rootedness {
        self.tree.metadata.rootedness
    }

    /// Whether the view is rooted somewhere other than in the file.
    pub fn is_rerooted(&self) -> bool {
        self.original.is_some()
    }

    /// Whether the view is rooted at the midpoint with
    /// [`TreeView::root_at_midpoint`].
    pub fn is_midpoint_rooted(&self) -> bool {
        self.is_midpoint && self.is_rerooted()
    }

    /// Root on the middle of the branch above `id`, keeping support values
    /// and annotations with their branches. Clades are unfolded. Returns the
    /// new id of `id`.
    pub fn root_on(&mut self, id: NodeId) -> Result<NodeId> {
        let source_id = self.source_id(id);
        let (tree, mapped) = reroot_on_branch_mapped(self.source_tree(), source_id)?;
        self.replace_tree(tree)?;
        Ok(mapped
            .get(source_id.index())
            .copied()
            .flatten()
            .map(|id| self.collapsed_id(id))
            .unwrap_or_else(|| self.tree.root()))
    }

    /// Root at the middle of the longest path between two tips. Needs branch
    /// lengths. Returns the new root.
    pub fn root_at_midpoint(&mut self) -> Result<NodeId> {
        let (tree, _) = reroot_midpoint_mapped(self.source_tree())?;
        self.replace_tree(tree)?;
        self.is_midpoint = true;
        Ok(self.tree.root())
    }

    /// Go back to the root from the file. Returns whether anything changed.
    /// Collapsed branches stay collapsed.
    pub fn restore_root(&mut self) -> bool {
        let Some(original) = self.original.take() else {
            return false;
        };
        let rule = self.collapsed.take().map(|c| c.rule);
        *self = Self::new(original);
        if let Some(rule) = rule {
            // The tree as read has the same support values, so this works
            // whenever the collapse did.
            let _ = self.set_collapse(Some(rule));
        }
        true
    }

    // Lays out a rerooted tree, keeping the tree from the file, and collapses
    // it again.
    fn replace_tree(&mut self, tree: Tree) -> Result<()> {
        let collapse = match self.collapse_rule() {
            Some(rule) => Some((rule.clone(), collapse_mapped(&tree, rule)?)),
            None => None,
        };
        let original = match self.original.take() {
            Some(original) => original,
            None => self.take_source(),
        };
        self.rebuild(tree, Some(original), collapse);
        Ok(())
    }

    /// Collapses branches with support below the cutoff of `rule` into
    /// polytomies, or brings them back with `None`. Rooting changes apply
    /// before the collapse. Clades are unfolded and ladder order is kept.
    /// Returns how many branches are collapsed.
    pub fn set_collapse(&mut self, rule: Option<CollapseRule>) -> Result<usize> {
        let collapse = match rule {
            Some(rule) => {
                let collapsed = collapse_mapped(self.source_tree(), &rule)?;
                Some((rule, collapsed))
            }
            None if self.collapsed.is_none() => return Ok(0),
            None => None,
        };
        let ladder = self.ladder;
        let is_midpoint = self.is_midpoint;
        let original = self.original.take();
        let source = self.take_source();
        self.rebuild(source, original, collapse);
        self.is_midpoint = is_midpoint;
        self.ladderize(ladder);
        Ok(self.collapsed_count())
    }

    // Lays out `source`, or its collapsed tree when given.
    fn rebuild(
        &mut self,
        source: Tree,
        original: Option<Tree>,
        collapse: Option<(CollapseRule, (Tree, CollapseMap))>,
    ) {
        match collapse {
            Some((rule, (tree, map))) => {
                *self = Self::with_original(tree, original);
                self.collapsed = Some(Box::new(Collapsed { rule, source, map }));
            }
            None => *self = Self::with_original(source, original),
        }
    }

    // Takes the tree before collapsing out of the view.
    fn take_source(&mut self) -> Tree {
        match self.collapsed.take() {
            Some(collapsed) => collapsed.source,
            None => std::mem::take(&mut self.tree),
        }
    }

    /// Whether weak branches are collapsed.
    pub fn is_collapsed(&self) -> bool {
        self.collapsed.is_some()
    }

    /// Branches collapsed into polytomies.
    pub fn collapsed_count(&self) -> usize {
        self.collapsed.as_ref().map_or(0, |c| c.map.count)
    }

    /// Rule used to collapse weak branches, if any.
    pub fn collapse_rule(&self) -> Option<&CollapseRule> {
        self.collapsed.as_ref().map(|c| &c.rule)
    }

    /// Where support is read from, as set by [`TreeView::set_support_source`].
    pub fn support_source(&self) -> &SupportSource {
        self.tree.support_source()
    }

    /// Reads support from `source` in the tree, the tree as read, and the
    /// tree before collapsing. A collapse by support is redone with the new
    /// values, and dropped when they cannot collapse it. Returns how many
    /// branches are collapsed.
    pub fn set_support_source(&mut self, source: SupportSource) -> Result<usize> {
        if self.tree.support_source() == &source {
            return Ok(self.collapsed_count());
        }
        self.tree.set_support_source(source.clone());
        if let Some(original) = self.original.as_mut() {
            original.set_support_source(source.clone());
        }
        let Some(collapsed) = self.collapsed.as_mut() else {
            return Ok(0);
        };
        collapsed.source.set_support_source(source);
        let rule = collapsed.rule.clone();
        match self.set_collapse(Some(rule)) {
            Ok(count) => Ok(count),
            Err(error) => {
                self.set_collapse(None)?;
                Err(error)
            }
        }
    }

    /// The tree before weak branches were collapsed, rerooted if the view
    /// is. The same as [`TreeView::tree`] when nothing is collapsed.
    pub fn source_tree(&self) -> &Tree {
        self.collapsed.as_ref().map_or(&self.tree, |c| &c.source)
    }

    /// Id of shown node `id` in [`TreeView::source_tree`].
    pub fn source_id(&self, id: NodeId) -> NodeId {
        self.collapsed
            .as_ref()
            .and_then(|c| c.map.to_old.get(id.index()).copied())
            .unwrap_or(id)
    }

    /// Shown id of node `id` in [`TreeView::source_tree`]; collapsed nodes
    /// give the node their children joined.
    pub fn collapsed_id(&self, id: NodeId) -> NodeId {
        self.collapsed
            .as_ref()
            .and_then(|c| c.map.to_new.get(id.index()).copied())
            .unwrap_or(id)
    }

    /// Rows in the current layout: one per tip or folded clade.
    pub fn row_count(&self) -> usize {
        self.rows.len()
    }

    /// Tip or folded clade on `row`.
    pub fn row_node(&self, row: usize) -> NodeId {
        self.rows[row]
    }

    /// Row of `id`, or `None` when it is inside a folded clade. Internal
    /// nodes sit midway between their first and last child.
    pub fn row_of(&self, id: NodeId) -> Option<usize> {
        match self.node_rows[id.index()] {
            HIDDEN => None,
            row => Some(row as usize),
        }
    }

    /// Exact height of `id` in rows, or `None` when it is inside a folded
    /// clade. Internal nodes sit midway between their first and last child,
    /// so they may fall between rows.
    pub fn y(&self, id: NodeId) -> Option<f64> {
        self.row_of(id).map(|_| self.node_ys[id.index()])
    }

    /// Horizontal position of `id` from the root.
    pub fn x(&self, id: NodeId, scale: TreeScale) -> f64 {
        match (scale, &self.height_x) {
            (TreeScale::Cladogram, _) => self.cladogram_x[id.index()],
            (TreeScale::Height, Some(height_x)) => height_x[id.index()],
            _ => self.length_x[id.index()],
        }
    }

    /// Smallest and largest horizontal position. The smallest is below zero
    /// only with negative branch lengths. In [`TreeScale::Height`], the
    /// largest is the root's age.
    pub fn x_range(&self, scale: TreeScale) -> (f64, f64) {
        match (scale, &self.height_x) {
            (TreeScale::Cladogram, _) => (0.0, self.cladogram_max),
            (TreeScale::Height, Some(height_x)) => height_x
                .iter()
                .fold((0.0f64, self.height_top), |(lo, hi), &x| {
                    (lo.min(x), hi.max(x))
                }),
            _ => self.length_range,
        }
    }

    /// Whether every internal node has a `height` annotation, so
    /// [`TreeScale::Height`] places nodes by age.
    pub fn has_heights(&self) -> bool {
        self.height_x.is_some()
    }

    /// Age at horizontal position `x` in [`TreeScale::Height`].
    pub fn age_at(&self, x: f64) -> f64 {
        self.height_top - x
    }

    /// Span in `scale` positions of interval `range` from layer `name` on
    /// `id`, for drawing it as a bar. Layers named `height...` hold ages;
    /// layers named `length...` hold lengths of the branch above `id`.
    /// Cladograms, other layers, and tips whose interval is `{0,0}` have
    /// no span.
    pub fn interval_x(
        &self,
        id: NodeId,
        name: &str,
        range: (f64, f64),
        scale: TreeScale,
    ) -> Option<(f64, f64)> {
        let (lo, hi) = (range.0.min(range.1), range.0.max(range.1));
        // Tips at age 0 in every tree, as without tip dates, have nothing
        // to show.
        let is_zero_tip = self.tree.is_leaf(id) && lo == 0.0 && hi == 0.0;
        if scale == TreeScale::Cladogram || is_zero_tip {
            return None;
        }
        if name.starts_with("height") {
            // Age 0 sits at the youngest tip.
            let top = match (scale, &self.height_x) {
                (TreeScale::Height, Some(_)) => self.height_top,
                _ => self.length_range.1,
            };
            return Some((top - hi, top - lo));
        }
        if name.starts_with("length") {
            let parent = self.tree.parent(id)?;
            let from = self.x(parent, scale);
            return Some((from + lo, from + hi));
        }
        None
    }

    /// Whether `id` is folded into one row.
    pub fn is_folded(&self, id: NodeId) -> bool {
        self.folded[id.index()]
    }

    /// Fold or unfold the clade of `id`. Tips cannot be folded. Returns
    /// whether anything changed.
    pub fn toggle_fold(&mut self, id: NodeId) -> bool {
        if self.tree.is_leaf(id) {
            return false;
        }
        self.folded[id.index()] = !self.folded[id.index()];
        self.layout_rows();
        true
    }

    /// Unfold every clade.
    pub fn unfold_all(&mut self) {
        self.folded.iter_mut().for_each(|f| *f = false);
        self.layout_rows();
    }

    /// Unfold the clades hiding `id`, so it gets a row.
    pub fn reveal(&mut self, id: NodeId) {
        let mut changed = false;
        let mut current = self.tree.parent(id);
        while let Some(node) = current {
            if self.folded[node.index()] {
                self.folded[node.index()] = false;
                changed = true;
            }
            current = self.tree.parent(node);
        }
        if changed {
            self.layout_rows();
        }
    }

    /// Branches and connectors that cross rows `first..first + count`, with
    /// positions on `scale`.
    ///
    /// Walks up from each row only until it reaches a node already seen, so
    /// the cost grows with the rows asked for plus the tree depth.
    pub fn segments(&self, first: usize, count: usize, scale: TreeScale) -> Vec<Segment> {
        let end = first.saturating_add(count).min(self.rows.len());
        let mut seen = AHashSet::new();
        let mut segments = Vec::new();
        for row in first..end {
            let mut current = Some(self.rows[row]);
            while let Some(id) = current {
                if !seen.insert(id) {
                    break;
                }
                let x = self.x(id, scale);
                let node_row = self.node_rows[id.index()] as usize;
                if (first..end).contains(&node_row) {
                    let from = self.tree.parent(id).map_or(x, |p| self.x(p, scale));
                    segments.push(Segment::Branch {
                        node: id,
                        row: node_row,
                        y: self.node_ys[id.index()],
                        from,
                        to: x,
                    });
                }
                if let Some((top, bottom)) = self.child_span(id)
                    && top < end
                    && bottom >= first
                {
                    let (top_y, bottom_y) = self.children_ys(id);
                    segments.push(Segment::Connector {
                        node: id,
                        x,
                        top,
                        bottom,
                        top_y,
                        bottom_y,
                    });
                }
                current = self.tree.parent(id);
            }
        }
        segments
    }

    /// Tips whose names contain `query`, ignoring case, in row order.
    pub fn find_tips(&self, query: &str) -> Vec<NodeId> {
        if query.is_empty() {
            return Vec::new();
        }
        let query = query.to_lowercase();
        self.search_names()
            .iter()
            .filter(|(_, name)| name.contains(&query))
            .map(|(id, _)| *id)
            .collect()
    }

    /// Internal nodes with a label that is not a number, such as clade names.
    pub fn named_clades(&self) -> Vec<NodeId> {
        self.tree
            .preorder()
            .filter(|&id| !self.tree.is_leaf(id))
            .filter(|&id| {
                self.tree
                    .label(id)
                    .is_some_and(|l| !l.trim().is_empty() && !is_support_label(l))
            })
            .collect()
    }

    /// Mean tip position for `bins` runs of rows, scaled to 0 to 1, for a
    /// whole-tree overview. Folded clades count at their own position.
    pub fn overview(&self, bins: usize, scale: TreeScale) -> Vec<f64> {
        let rows = self.rows.len();
        if bins == 0 || rows == 0 {
            return Vec::new();
        }
        let (lo, hi) = self.x_range(scale);
        let span = (hi - lo).max(f64::MIN_POSITIVE);
        (0..bins)
            .map(|bin| {
                let start = bin * rows / bins;
                let end = ((bin + 1) * rows / bins).max(start + 1).min(rows);
                if start >= rows {
                    return 0.0;
                }
                let sum: f64 = self.rows[start..end]
                    .iter()
                    .map(|&id| (self.x(id, scale) - lo) / span)
                    .sum();
                sum / (end - start) as f64
            })
            .collect()
    }

    /// The subtree of `id` as a Newick string with labels and branch lengths.
    pub fn subtree_newick(&self, id: NodeId) -> String {
        enum Step {
            Open(NodeId),
            Comma,
            Close(NodeId),
        }
        let mut out = String::new();
        let mut stack = vec![Step::Open(id)];
        while let Some(step) = stack.pop() {
            match step {
                Step::Open(node) if self.tree.is_leaf(node) => self.push_node(&mut out, node, id),
                Step::Open(node) => {
                    out.push('(');
                    stack.push(Step::Close(node));
                    let children: Vec<NodeId> = self.tree.children(node).collect();
                    for (i, &child) in children.iter().enumerate().rev() {
                        stack.push(Step::Open(child));
                        if i > 0 {
                            stack.push(Step::Comma);
                        }
                    }
                }
                Step::Comma => out.push(','),
                Step::Close(node) => {
                    out.push(')');
                    self.push_node(&mut out, node, id);
                }
            }
        }
        out.push(';');
        out
    }

    fn push_node(&self, out: &mut String, node: NodeId, top: NodeId) {
        if let Some(label) = self.tree.label(node) {
            out.push_str(&quote_label(label));
        }
        if node != top
            && let Some(length) = self.tree.branch_length(node)
        {
            let _ = write!(out, ":{length}");
        }
    }

    // First and last child rows of a visible, unfolded internal node.
    fn child_span(&self, id: NodeId) -> Option<(usize, usize)> {
        if self.node_rows[id.index()] == HIDDEN {
            return None;
        }
        self.children_rows(id)
    }

    // First and last child rows, before the node itself has a row.
    fn children_rows(&self, id: NodeId) -> Option<(usize, usize)> {
        if self.folded[id.index()] {
            return None;
        }
        let first = self.tree.first_child(id)?;
        let last = self.tree.children(id).last()?;
        Some((
            self.node_rows[first.index()] as usize,
            self.node_rows[last.index()] as usize,
        ))
    }

    // Exact heights of the first and last child of an unfolded node.
    fn children_ys(&self, id: NodeId) -> (f64, f64) {
        let first = self.tree.first_child(id).expect("Connector has children");
        let last = self.tree.children(id).last().unwrap_or(first);
        (self.node_ys[first.index()], self.node_ys[last.index()])
    }

    fn search_names(&self) -> &[(NodeId, String)] {
        self.search_names.get_or_init(|| {
            self.tree
                .leaves()
                .map(|id| (id, self.tree.label(id).unwrap_or("").to_lowercase()))
                .collect()
        })
    }

    // Gives each tip or folded clade a row, then places internal nodes
    // midway between their first and last child. Heights are kept exact, so
    // nested clades stay centered; rows are the heights rounded.
    fn layout_rows(&mut self) {
        self.rows.clear();
        self.node_rows.iter_mut().for_each(|r| *r = HIDDEN);
        if self.tree.is_empty() {
            return;
        }
        let mut visited = Vec::new();
        let mut stack = vec![self.tree.root()];
        while let Some(id) = stack.pop() {
            visited.push(id);
            if self.tree.is_leaf(id) || self.folded[id.index()] {
                self.node_rows[id.index()] = self.rows.len() as u32;
                self.node_ys[id.index()] = self.rows.len() as f64;
                self.rows.push(id);
                continue;
            }
            let start = stack.len();
            stack.extend(self.tree.children(id));
            stack[start..].reverse();
        }
        for &id in visited.iter().rev() {
            if self.children_rows(id).is_some() {
                let (top, bottom) = self.children_ys(id);
                let y = (top + bottom) / 2.0;
                self.node_ys[id.index()] = y;
                self.node_rows[id.index()] = y.round() as u32;
            }
        }
    }
}

// Node ages from numeric `height` annotations, with tips missing one at 0.
// `None` unless every internal node has a height.
fn node_heights(tree: &Tree) -> Option<Vec<f64>> {
    let layer = AnnotationLayer::new("height");
    let mut heights = vec![0.0; tree.len()];
    for id in tree.preorder() {
        match layer.value(tree, id) {
            Some(LayerValue::Number(h)) => heights[id.index()] = h,
            _ if tree.is_leaf(id) => (),
            _ => return None,
        }
    }
    (!tree.is_empty()).then_some(heights)
}

// Whether `a` and `b` hold the same nodes in any order.
fn is_same_set(a: &[NodeId], b: &[NodeId]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut a = a.to_vec();
    let mut b = b.to_vec();
    a.sort_unstable_by_key(|id| id.index());
    b.sort_unstable_by_key(|id| id.index());
    a == b
}

// Newick needs quotes around labels with spaces or punctuation.
fn quote_label(label: &str) -> String {
    let needs_quotes = label
        .chars()
        .any(|c| c.is_whitespace() || "()[]{}:;,'\"".contains(c));
    if needs_quotes {
        format!("'{}'", label.replace('\'', "''"))
    } else {
        label.to_string()
    }
}

/// Read tree number `index` (zero-based) from a tree file, skipping the
/// trees before it without building them.
pub fn read_tree_at(path: &Path, fmt: TreeFmt, index: usize) -> Result<Tree> {
    let mut reader = TreeReader::open(path, fmt, ParseOptions::default())?;
    if index > 0 {
        reader.skip_trees(index)?;
    }
    reader
        .next()
        .transpose()?
        .with_context(|| format!("Failed finding tree {} in {}", index + 1, path.display()))
}

/// Count the trees in a tree file without building them.
pub fn count_trees(path: &Path, fmt: TreeFmt) -> Result<usize> {
    TreeReader::open(path, fmt, ParseOptions::default())?.skip_trees(usize::MAX)
}

/// A value a layer shows for a node.
#[derive(Debug, Clone, PartialEq)]
pub enum LayerValue {
    Number(f64),
    /// An interval, such as a 95% HPD, from low to high.
    Range(f64, f64),
    Text(String),
}

impl LayerValue {
    /// The value with exactly `decimals` digits after the point, or, with
    /// `None`, whole numbers without decimals and others with up to four.
    pub fn format(&self, decimals: Option<usize>) -> String {
        match self {
            Self::Number(v) => format_number(*v, decimals),
            Self::Range(lo, hi) => format!(
                "{{{},{}}}",
                format_number(*lo, decimals),
                format_number(*hi, decimals)
            ),
            Self::Text(s) => s.clone(),
        }
    }
}

impl std::fmt::Display for LayerValue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.format(None))
    }
}

fn format_number(v: f64, decimals: Option<usize>) -> String {
    if let Some(decimals) = decimals {
        return format!("{v:.decimals$}");
    }
    if v.fract() == 0.0 && v.abs() < 1e15 {
        return format!("{v:.0}");
    }
    let text = format!("{v:.4}");
    text.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// Per-node values drawn over the tree, such as support or annotations.
///
/// Implement this to add a new layer; viewers decide how to draw the values
/// (as labels or branch colors).
pub trait TreeLayer: Send + Sync {
    /// Short name shown in the viewer.
    fn name(&self) -> &str;

    /// Value for `id`, if it has one.
    fn value(&self, tree: &Tree, id: NodeId) -> Option<LayerValue>;
}

/// Branch support from labels or annotations.
pub struct SupportLayer;

impl TreeLayer for SupportLayer {
    fn name(&self) -> &str {
        "Support"
    }

    fn value(&self, tree: &Tree, id: NodeId) -> Option<LayerValue> {
        if tree.is_leaf(id) {
            return None;
        }
        tree.support_value(id).map(LayerValue::Number)
    }
}

/// One value of support labels with several, such as UFboot in IQ-TREE
/// `82.1/99`.
pub struct SupportPartLayer {
    index: usize,
    name: String,
}

impl SupportPartLayer {
    pub fn new(index: usize, name: &str) -> Self {
        Self {
            index,
            name: name.to_string(),
        }
    }
}

impl TreeLayer for SupportPartLayer {
    fn name(&self) -> &str {
        &self.name
    }

    fn value(&self, tree: &Tree, id: NodeId) -> Option<LayerValue> {
        node_support_parts(tree, id)
            .get(self.index)
            .copied()
            .flatten()
            .map(LayerValue::Number)
    }
}

/// Support layers of `tree`: one [`SupportLayer`], or one
/// [`SupportPartLayer`] per value when labels hold several, named from
/// [`SupportParts`] or `names`.
pub fn support_layers(tree: &Tree, names: Option<&[String]>) -> Vec<Box<dyn TreeLayer>> {
    let mut parts = SupportParts::detect(tree);
    if parts.len() < 2 {
        return vec![Box::new(SupportLayer)];
    }
    if let Some(names) = names {
        parts = parts.with_names(names);
    }
    parts
        .names()
        .iter()
        .enumerate()
        .map(|(i, name)| Box::new(SupportPartLayer::new(i, name)) as Box<dyn TreeLayer>)
        .collect()
}

/// Length of the branch leading to each node.
pub struct BranchLengthLayer;

impl TreeLayer for BranchLengthLayer {
    fn name(&self) -> &str {
        "Lengths"
    }

    fn value(&self, tree: &Tree, id: NodeId) -> Option<LayerValue> {
        if tree.is_root(id) {
            return None;
        }
        tree.branch_length(id).map(LayerValue::Number)
    }
}

/// One key from BEAST, FigTree, MrBayes, or NHX annotations.
pub struct AnnotationLayer {
    key: String,
}

impl AnnotationLayer {
    pub fn new(key: &str) -> Self {
        Self {
            key: key.to_string(),
        }
    }
}

impl TreeLayer for AnnotationLayer {
    fn name(&self) -> &str {
        &self.key
    }

    fn value(&self, tree: &Tree, id: NodeId) -> Option<LayerValue> {
        tree.node_annotations(id)
            .iter()
            .chain(tree.branch_annotations(id))
            .flat_map(|a| split_entries(&a.entries))
            .find(|(k, _)| *k == self.key)
            .map(|(_, v)| match &v {
                AnnotationValue::Float(x) => LayerValue::Number(*x),
                AnnotationValue::Int(x) => LayerValue::Number(*x as f64),
                AnnotationValue::Str(s) => s
                    .trim()
                    .parse::<f64>()
                    .ok()
                    .filter(|x| x.is_finite())
                    .map_or_else(|| LayerValue::Text(s.clone()), LayerValue::Number),
                AnnotationValue::Array(items) => match items.as_slice() {
                    [lo, hi] => match (number(lo), number(hi)) {
                        (Some(lo), Some(hi)) => LayerValue::Range(lo, hi),
                        _ => LayerValue::Text(v.to_string()),
                    },
                    _ => LayerValue::Text(v.to_string()),
                },
                other => LayerValue::Text(other.to_string()),
            })
    }
}

// A finite number from an annotation value.
fn number(value: &AnnotationValue) -> Option<f64> {
    match value {
        AnnotationValue::Float(x) => Some(*x),
        AnnotationValue::Int(x) => Some(*x as f64),
        AnnotationValue::Str(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
    .filter(|x| x.is_finite())
}

/// Whether tips of `tree` differ in `layer`. Values that are the same on
/// every tip, such as height 0 in trees without tip dates, say nothing
/// about a tip, so viewers leave them off tip labels.
pub fn tip_values_vary(layer: &dyn TreeLayer, tree: &Tree) -> bool {
    let mut values = tree.leaves().map(|id| layer.value(tree, id));
    let Some(first) = values.next() else {
        return false;
    };
    values.any(|value| value != first)
}

/// Annotation keys used anywhere in `tree`, in the order first seen.
pub fn annotation_keys(tree: &Tree) -> Vec<String> {
    let mut seen = AHashSet::new();
    let mut keys = Vec::new();
    for id in tree.preorder() {
        let annotations = tree.node_annotations(id).iter();
        for annotation in annotations.chain(tree.branch_annotations(id)) {
            for (key, _) in split_entries(&annotation.entries) {
                if seen.insert(key.clone()) {
                    keys.push(key);
                }
            }
        }
    }
    // Keys joined by `/` whose parts are keys of their own repeat them.
    let combined: Vec<String> = keys
        .iter()
        .filter(|key| key.contains('/') && key.split('/').all(|part| seen.contains(part.trim())))
        .cloned()
        .collect();
    keys.retain(|key| !combined.contains(key));
    // IQ-TREE `label` holds the support the Support value already shows.
    if label_gives_support(tree) {
        keys.retain(|key| !key.eq_ignore_ascii_case("label"));
    }
    keys
}

// Whether support comes from a numeric `label` annotation, as in IQ-TREE
// concordance trees.
fn label_gives_support(tree: &Tree) -> bool {
    let reads_label = match tree.support_source() {
        SupportSource::Auto => true,
        SupportSource::Label => false,
        SupportSource::Annotation(key) => key.eq_ignore_ascii_case("label"),
    };
    reads_label
        && tree
            .preorder()
            .filter(|&id| !tree.is_leaf(id))
            .any(|id| tree.annotation_number(id, "label").is_some())
}

#[cfg(test)]
mod test {
    use super::*;

    use crate::parser::tree::parse_tree_str;

    const TREES: &str = "../../tests/files/trees";

    fn view(newick: &str) -> TreeView {
        TreeView::new(parse_tree_str(newick).expect("Failed parsing tree"))
    }

    fn row_labels(view: &TreeView) -> Vec<String> {
        (0..view.row_count())
            .map(|r| view.label(view.row_node(r)).unwrap_or("").to_string())
            .collect()
    }

    #[test]
    fn test_layout() {
        let path = Path::new(TREES).join("simple.nwk");
        let tree = read_tree_at(&path, TreeFmt::Auto, 0).expect("Failed reading tree");
        let view = TreeView::new(tree);
        assert_eq!(view.tip_count(), 5);
        assert!(view.has_lengths());
        assert_eq!(
            row_labels(&view),
            ["Taxon_A", "Taxon_B", "Taxon_C", "Taxon_D", "Taxon_E"]
        );
        let b = view.row_node(1);
        assert!((view.x(b, TreeScale::Length) - 0.9).abs() < 1e-9);
        assert_eq!(view.x(b, TreeScale::Cladogram), 2.0);
        assert!((view.x_range(TreeScale::Length).1 - 0.9).abs() < 1e-9);
        // The clade of C, D, and E sits on the row of its middle child.
        let clade = view.tree().parent(view.row_node(2)).unwrap();
        assert_eq!(view.row_of(clade), Some(3));
        assert_eq!(view.tips_below(clade), 3);
        // The root sits midway between its clades at 0.5 and 3.
        let root = view.tree().root();
        assert_eq!(view.y(root), Some(1.75));
        assert_eq!(view.row_of(root), Some(2));
    }

    #[test]
    fn test_no_lengths() {
        let view = view("((A,B),C);");
        assert!(!view.has_lengths());
        assert_eq!(view.x(view.row_node(0), TreeScale::Length), 2.0);
        assert_eq!(view.x(view.row_node(2), TreeScale::Length), 1.0);
        assert_eq!(view.x(view.row_node(2), TreeScale::Cladogram), 2.0);
    }

    #[test]
    fn test_fold() {
        let mut view = view("((A,B)ab,(C,D,E)cde);");
        let ab = view.tree().parent(view.row_node(0)).unwrap();
        assert!(view.toggle_fold(ab));
        assert_eq!(row_labels(&view), ["ab", "C", "D", "E"]);
        assert!(view.is_folded(ab));
        assert_eq!(view.row_of(view.find_tips("a")[0]), None);
        assert!(!view.toggle_fold(view.row_node(1)));

        let d = view.find_tips("d")[0];
        let cde = view.tree().parent(d).unwrap();
        view.toggle_fold(cde);
        assert_eq!(view.row_count(), 2);
        view.reveal(d);
        assert_eq!(view.row_of(d), Some(2));
        assert!(view.is_folded(ab));
        view.unfold_all();
        assert_eq!(view.row_count(), 5);
    }

    #[test]
    fn test_segments_match_full_layout() {
        let view = view("(((A:1,B:1):1,C:2):1,((D:1,E:1):1,(F:1,(G:1,H:1):1):1):1);");
        let full = view.segments(0, view.row_count(), TreeScale::Length);
        // Every node has one branch.
        assert_eq!(
            full.iter()
                .filter(|s| matches!(s, Segment::Branch { .. }))
                .count(),
            view.tree().len()
        );
        // A slice holds exactly the full layout's pieces that cross it.
        for first in 0..view.row_count() {
            for count in 1..=3 {
                let end = first + count;
                let mut part = view.segments(first, count, TreeScale::Length);
                let mut expected: Vec<Segment> = full
                    .iter()
                    .copied()
                    .filter(|s| match *s {
                        Segment::Branch { row, .. } => row >= first && row < end,
                        Segment::Connector { top, bottom, .. } => top < end && bottom >= first,
                    })
                    .collect();
                let key = |s: &Segment| match *s {
                    Segment::Branch { node, .. } => (node, 0),
                    Segment::Connector { node, .. } => (node, 1),
                };
                part.sort_by_key(key);
                expected.sort_by_key(key);
                assert_eq!(part, expected, "rows {first}..{end}");
            }
        }
    }

    #[test]
    fn test_deep_tree() {
        let path = Path::new(TREES).join("caterpillar.nwk");
        let tree = read_tree_at(&path, TreeFmt::Auto, 0).expect("Failed reading tree");
        let view = TreeView::new(tree);
        assert_eq!(view.tip_count(), 2000);
        let segments = view.segments(1990, 10, TreeScale::Cladogram);
        assert!(segments.len() > 10);
        assert!(view.subtree_newick(view.tree().root()).ends_with(';'));
    }

    #[test]
    fn test_multi_tree_file() {
        let path = Path::new(TREES).join("multi.nwk");
        assert_eq!(count_trees(&path, TreeFmt::Auto).unwrap(), 3);
        let third = TreeView::new(read_tree_at(&path, TreeFmt::Auto, 2).unwrap());
        assert_eq!(row_labels(&third), ["TaxonE", "TaxonF"]);
        assert!(read_tree_at(&path, TreeFmt::Auto, 3).is_err());
    }

    #[test]
    fn test_find_and_clades() {
        let view = view("((Homo_sapiens,Pan)Hominini,Gorilla)95;");
        assert_eq!(view.find_tips("HOMO").len(), 1);
        assert!(view.find_tips("").is_empty());
        let clades = view.named_clades();
        assert_eq!(clades.len(), 1);
        assert_eq!(view.label(clades[0]), Some("Hominini"));
    }

    #[test]
    fn test_overview() {
        let view = view("((A:1,B:1):1,C:1);");
        let bins = view.overview(3, TreeScale::Length);
        assert_eq!(bins, vec![1.0, 1.0, 0.5]);
        assert!(view.overview(0, TreeScale::Length).is_empty());
    }

    #[test]
    fn test_subtree_newick() {
        let view = view("((A:1,'B c':2)90:0.5,C:3);");
        let clade = view.tree().parent(view.row_node(0)).unwrap();
        assert_eq!(view.subtree_newick(clade), "(A:1,'B c':2)90;");
    }

    #[test]
    fn test_layers() {
        let path = Path::new(TREES).join("beast_annotated.trees");
        let tree = read_tree_at(&path, TreeFmt::Auto, 0).expect("Failed reading tree");
        let keys = annotation_keys(&tree);
        assert!(keys.contains(&String::from("posterior")));
        assert!(keys.contains(&String::from("rate")));
        let view = TreeView::new(tree);
        let tree = view.tree();
        let clade = tree.parent(view.row_node(0)).unwrap();
        assert_eq!(
            SupportLayer.value(tree, clade),
            Some(LayerValue::Number(0.99))
        );
        assert_eq!(SupportLayer.value(tree, view.row_node(0)), None);
        let rate = AnnotationLayer::new("rate");
        assert_eq!(
            rate.value(tree, view.row_node(0)),
            Some(LayerValue::Number(0.002))
        );
        assert_eq!(
            BranchLengthLayer.value(tree, view.row_node(2)),
            Some(LayerValue::Number(0.5))
        );
        assert_eq!(LayerValue::Number(95.0).to_string(), "95");
        assert_eq!(LayerValue::Number(0.031_24).to_string(), "0.0312");
    }

    #[test]
    fn test_reroot() {
        let mut view = view("((A:1,B:2)90:0.5,C:1,(D:1,E:1)80:0.4);");
        assert!(!view.is_rerooted());
        let ab = view.tree().parent(view.row_node(0)).unwrap();
        view.toggle_fold(ab);
        let c = view.find_tips("c")[0];
        let new_c = view.root_on(c).unwrap();
        assert!(view.is_rerooted());
        assert_eq!(view.label(new_c), Some("C"));
        assert_eq!(view.tree().parent(new_c), Some(view.tree().root()));
        assert_eq!(view.row_count(), 5);
        assert_eq!(view.rootedness(), Rootedness::Rooted);
        // Rerooting twice still restores the file's root.
        view.root_on(view.find_tips("d")[0]).unwrap();
        assert!(view.restore_root());
        assert!(!view.is_rerooted());
        assert_eq!(row_labels(&view), ["A", "B", "C", "D", "E"]);
        assert!(!view.restore_root());
        let root = view.root_at_midpoint().unwrap();
        assert_eq!(root, view.tree().root());
        assert!(view.root_on(view.tree().root()).is_err());
        assert!(
            super::TreeView::new(parse_tree_str("((A,B),C);").unwrap())
                .root_at_midpoint()
                .is_err()
        );
    }

    #[test]
    fn test_height_scale_and_bars() {
        let mut view = view(
            "[&R] ((A[&height=0]:1,B[&height=0]:1)[&height=1,height_95%_HPD={0.8,1.4}]:2,\
             C[&height=0]:3)[&height=3];",
        );
        assert!(view.has_heights());
        let a = view.find_tips("a")[0];
        let ab = view.tree().parent(a).unwrap();
        let root = view.tree().root();
        assert_eq!(view.x(root, TreeScale::Height), 0.0);
        assert_eq!(view.x(ab, TreeScale::Height), 2.0);
        assert_eq!(view.x(a, TreeScale::Height), 3.0);
        assert_eq!(view.x_range(TreeScale::Height), (0.0, 3.0));
        assert_eq!(view.age_at(2.0), 1.0);

        let hpd = AnnotationLayer::new("height_95%_HPD");
        assert_eq!(
            hpd.value(view.tree(), ab),
            Some(LayerValue::Range(0.8, 1.4))
        );
        assert_eq!(LayerValue::Range(0.8, 1.4).to_string(), "{0.8,1.4}");
        let (from, to) = view
            .interval_x(ab, "height_95%_HPD", (0.8, 1.4), TreeScale::Height)
            .unwrap();
        assert!((from - 1.6).abs() < 1e-9 && (to - 2.2).abs() < 1e-9);
        // Lengths count from the parent along the branch.
        assert_eq!(
            view.interval_x(ab, "length_95%_HPD", (1.5, 2.5), TreeScale::Length),
            Some((1.5, 2.5))
        );
        assert_eq!(
            view.interval_x(ab, "height_95%_HPD", (0.8, 1.4), TreeScale::Cladogram),
            None
        );
        // Heights describe the tree as read, so rerooting drops them.
        view.root_on(view.find_tips("c")[0]).unwrap();
        assert!(!view.has_heights());
        view.restore_root();
        assert!(view.has_heights());
        assert!(!super::TreeView::new(parse_tree_str("((A,B),C);").unwrap()).has_heights());
    }

    #[test]
    fn test_tip_values_vary() {
        let tree = parse_tree_str(
            "((A[&height=0,rate=0.1]:1,B[&height=0,rate=0.2]:1)[&height=1]:1,C[&height=0,rate=0.1]:2);",
        )
        .unwrap();
        assert!(!tip_values_vary(&AnnotationLayer::new("height"), &tree));
        assert!(tip_values_vary(&AnnotationLayer::new("rate"), &tree));
        assert!(!tip_values_vary(&SupportLayer, &tree));
    }

    #[test]
    fn test_zero_tip_bars_and_decimals() {
        let view = view("((A:1,B:1):1,C:2);");
        let a = view.find_tips("a")[0];
        let ab = view.tree().parent(a).unwrap();
        let name = "height_95%_HPD";
        assert_eq!(
            view.interval_x(a, name, (0.0, 0.0), TreeScale::Length),
            None
        );
        assert!(
            view.interval_x(a, name, (0.1, 0.3), TreeScale::Length)
                .is_some()
        );
        assert!(
            view.interval_x(ab, name, (0.0, 0.0), TreeScale::Length)
                .is_some()
        );

        let range = LayerValue::Range(1.884555, 2.700495);
        assert_eq!(range.format(Some(2)), "{1.88,2.70}");
        assert_eq!(range.format(None), "{1.8846,2.7005}");
        assert_eq!(LayerValue::Number(0.5).format(Some(0)), "0");
        assert_eq!(LayerValue::Number(95.0).format(Some(1)), "95.0");
        assert_eq!(
            LayerValue::Text(String::from("north")).format(Some(2)),
            "north"
        );
    }

    #[test]
    fn test_rotate() {
        let mut view = view("((A:1,(B:1,C:1):1):1,(D:1,E:1):1);");
        let file = row_labels(&view);
        let root = view.tree().root();
        assert!(view.rotate(root));
        assert_eq!(row_labels(&view), ["D", "E", "A", "B", "C"]);
        assert!(view.rotate(root));
        assert_eq!(row_labels(&view), file);
        let tip = view.row_node(0);
        assert!(!view.rotate(tip));
        // Ladderizing, even to the current order, drops rotations.
        view.rotate(root);
        view.ladderize(Ladder::None);
        assert_eq!(row_labels(&view), file);
        view.ladderize(Ladder::Decreasing);
        let sorted = row_labels(&view);
        view.rotate(root);
        view.ladderize(Ladder::Decreasing);
        assert_eq!(row_labels(&view), sorted);
    }

    #[test]
    fn test_ladderize_and_bar_extent() {
        let mut view = view("((A:1,(B:1,C:1):1):1,(D:1,(E:1,(F:1,G:1):1):1):1);");
        let file = row_labels(&view);
        view.ladderize(Ladder::Decreasing);
        assert_eq!(row_labels(&view), ["F", "G", "E", "D", "B", "C", "A"]);
        view.ladderize(Ladder::Increasing);
        assert_eq!(row_labels(&view), ["A", "B", "C", "D", "E", "F", "G"]);
        view.ladderize(Ladder::None);
        assert_eq!(row_labels(&view), file);
        assert_eq!(view.ladder(), Ladder::None);

        let tree = read_tree_at(&Path::new(TREES).join("time_tree.nwk"), TreeFmt::Auto, 0)
            .expect("Failed reading tree");
        let view = TreeView::new(tree);
        let hpd = AnnotationLayer::new("height_95%_HPD");
        // The root's HPD reaches age 3.6, older than the root at 3.
        let (from, _) = view.interval_extent(&hpd, TreeScale::Height).unwrap();
        assert!((from - -0.6).abs() < 1e-9);
        assert_eq!(view.interval_extent(&hpd, TreeScale::Cladogram), None);
    }

    #[test]
    fn test_support_layers() {
        let tree = parse_tree_str("((A,B)82.1/0.97/99,(C,D)Primates,E);").unwrap();
        let layers = support_layers(&tree, None);
        let names: Vec<&str> = layers.iter().map(|l| l.name()).collect();
        assert_eq!(names, ["SH-aLRT", "aBayes", "UFboot"]);
        let ab = tree.parent(tree.leaves().next().unwrap()).unwrap();
        assert_eq!(layers[1].value(&tree, ab), Some(LayerValue::Number(0.97)));
        assert_eq!(layers[2].value(&tree, ab), Some(LayerValue::Number(99.0)));
        let renamed = support_layers(&tree, Some(&[String::from("alrt")]));
        assert_eq!(renamed[0].name(), "alrt");
        assert_eq!(
            support_layers(&parse_tree_str("((A,B)95,C);").unwrap(), None)[0].name(),
            "Support"
        );

        // Support labels are not clade names.
        let view = TreeView::new(tree);
        let clades = view.named_clades();
        assert_eq!(clades.len(), 1);
        assert_eq!(view.label(clades[0]), Some("Primates"));
    }

    #[test]
    fn test_collapse() {
        let tree = parse_tree_str("(((A:1,B:1)30:1,C:2)90:1,(D:1,E:1)40:1,F:3);").unwrap();
        let mut view = TreeView::new(tree);
        assert_eq!(view.row_count(), 6);
        view.ladderize(Ladder::Increasing);
        assert_eq!(view.set_collapse(Some(CollapseRule::new(50.0))).unwrap(), 2);
        assert!(view.is_collapsed());
        assert_eq!(view.ladder(), Ladder::Increasing);
        let root = view.tree().root();
        assert_eq!(view.tree().child_count(root), 4);
        // Tips keep their distance from the root.
        let a = view.find_tips("A")[0];
        assert_eq!(view.tree().branch_length(a), Some(2.0));
        assert_eq!(view.source_tree().len(), 10);
        assert_eq!(view.source_tree().label(view.source_id(a)), Some("A"));

        // Rerooting reroots the tree before collapsing, then collapses again.
        let d = view.find_tips("D")[0];
        let new_d = view.root_on(d).unwrap();
        assert_eq!(view.label(new_d), Some("D"));
        assert!(view.is_rerooted() && view.is_collapsed());
        assert_eq!(view.tip_count(), 6);
        assert!(view.restore_root());
        assert_eq!(view.collapsed_count(), 2);
        assert_eq!(view.tree().child_count(view.tree().root()), 4);

        assert_eq!(view.set_collapse(None).unwrap(), 0);
        assert!(!view.is_collapsed());
        assert_eq!(view.tree().len(), 10);
        assert_eq!(view.set_collapse(None).unwrap(), 0);
    }

    #[test]
    fn test_collapse_heights() {
        let tree = parse_tree_str(
            "((A[&height=0]:1,B[&height=0]:1)[&height=1,posterior=0.4]:2,\
             (C[&height=0]:2,D[&height=0]:2)[&height=2,posterior=1]:1)[&height=3];",
        )
        .unwrap();
        let mut view = TreeView::new(tree);
        assert!(view.has_heights());
        assert_eq!(view.set_collapse(Some(CollapseRule::new(95.0))).unwrap(), 1);
        assert!(view.has_heights());
        let a = view.find_tips("A")[0];
        assert_eq!(view.tree().branch_length(a), Some(3.0));
        // Support plots still count collapsed branches.
        assert_eq!(
            crate::core::tree::overview::support_values(view.source_tree()).len(),
            2
        );
    }

    // Support of internal nodes other than the root, in preorder.
    fn supports(tree: &Tree) -> Vec<Option<f64>> {
        tree.preorder()
            .filter(|&id| !tree.is_leaf(id) && !tree.is_root(id))
            .map(|id| tree.support_value(id))
            .collect()
    }

    fn concord(name: &str) -> Tree {
        read_tree_at(&Path::new(TREES).join(name), TreeFmt::Auto, 0).expect("Failed reading tree")
    }

    #[test]
    fn test_iqtree_label_support() {
        let tree = concord("iqtree_concord.cf.tree.nex");
        assert_eq!(supports(&tree), [None, Some(100.0), Some(40.0), Some(85.0)]);
        // `label` is the support; combined keys repeat their parts.
        let keys = annotation_keys(&tree);
        assert_eq!(keys, ["gCF", "gDF1", "gDF2", "gDFP", "gCF_N"]);
    }

    #[test]
    fn test_iqtree_split_keys() {
        let tree = concord("iqtree_concord.cf.tree");
        assert_eq!(supports(&tree), [None, Some(100.0), Some(40.0), Some(85.0)]);
        assert_eq!(annotation_keys(&tree), ["BS", "gSF"]);
        let layer = AnnotationLayer::new("gSF");
        let clade = tree
            .preorder()
            .find(|&id| tree.annotation_number(id, "BS") == Some(100.0))
            .expect("Failed finding clade");
        assert_eq!(layer.value(&tree, clade), Some(LayerValue::Number(62.4)));
    }

    #[test]
    fn test_support_sources() {
        let tree = concord("iqtree_concord.cf.tree.nex");
        let sources = crate::core::tree::support::support_sources(&tree);
        assert_eq!(sources[0], SupportSource::Annotation("gCF".to_string()));
        assert!(sources.contains(&SupportSource::Annotation("label".to_string())));
        assert!(!sources.contains(&SupportSource::Label));
        assert!(!sources.iter().any(|s| s.to_string().contains('/')));

        let labelled = parse_tree_str("((A,B)90,(C,D)70);").unwrap();
        let sources = crate::core::tree::support::support_sources(&labelled);
        assert_eq!(sources, [SupportSource::Label]);
    }

    #[test]
    fn test_set_support_source() {
        let mut view = TreeView::new(concord("iqtree_concord.cf.tree.nex"));
        view.set_support_source(SupportSource::Annotation("gCF".to_string()))
            .unwrap();
        assert_eq!(
            supports(view.tree()),
            [None, Some(62.44), Some(16.76), Some(25.45)]
        );
        // `label` is no longer the support, so it shows as its own value.
        assert!(annotation_keys(view.tree()).contains(&"label".to_string()));
        // Rerooting keeps the source.
        let tip = view.tree().leaves().next().unwrap();
        view.root_on(tip).unwrap();
        assert!(matches!(view.support_source(), SupportSource::Annotation(k) if k == "gCF"));
        assert!(view.restore_root());
        assert!(matches!(view.support_source(), SupportSource::Annotation(k) if k == "gCF"));
        // Node labels hold no support here.
        view.set_support_source(SupportSource::Label).unwrap();
        assert!(supports(view.tree()).iter().all(Option::is_none));
    }

    #[test]
    fn test_support_source_text() {
        assert_eq!(
            "auto".parse::<SupportSource>().unwrap(),
            SupportSource::Auto
        );
        assert_eq!(
            "node-label".parse::<SupportSource>().unwrap(),
            SupportSource::Label
        );
        assert_eq!(
            "label".parse::<SupportSource>().unwrap(),
            SupportSource::Annotation("label".to_string())
        );
        assert_eq!(SupportSource::Label.to_string(), "node-label");
    }
}
