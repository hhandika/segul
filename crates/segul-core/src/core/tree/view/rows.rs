//! Rows of a tree view: folding clades, and the lines crossing a run of rows.

use ahash::AHashSet;

use super::{HIDDEN, Segment, TreeScale, TreeView};
use crate::parser::tree::{NodeId, Tree};

impl TreeView {
    /// Rows in the current layout: one per tip or folded clade, or one per
    /// tip when folded clades keep their rows.
    pub fn row_count(&self) -> usize {
        self.rows.len()
    }

    /// Tip or folded clade on `row`. A folded clade that keeps its rows is on
    /// each of them.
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

    /// Height of `id` in rows as laid out, even inside a folded clade that
    /// keeps its rows.
    pub(crate) fn placed_y(&self, id: NodeId) -> Option<f64> {
        if self.keeps_folded_rows {
            Some(self.node_ys[id.index()])
        } else {
            self.y(id)
        }
    }

    /// Heights of the first and last child of `id` when it is a folded clade
    /// that keeps its rows: the ends of the line joining them, between which
    /// the clade is drawn.
    pub fn fold_span(&self, id: NodeId) -> Option<(f64, f64)> {
        let is_drawn = self.keeps_folded_rows && self.is_folded(id) && self.row_of(id).is_some();
        is_drawn.then(|| self.children_ys(id))
    }

    /// First and last row the tips of `id` take, or `None` when it is inside
    /// a folded clade.
    pub fn row_span(&self, id: NodeId) -> Option<(usize, usize)> {
        let row = self.row_of(id)?;
        if self.is_folded(id) && !self.keeps_folded_rows {
            return Some((row, row));
        }
        let end = |next: fn(&Tree, NodeId) -> Option<NodeId>| {
            let mut node = id;
            while let Some(child) = next(&self.tree, node) {
                let is_row = self.is_folded(node) && !self.keeps_folded_rows;
                if is_row {
                    break;
                }
                node = child;
            }
            self.node_ys[node.index()] as usize
        };
        Some((
            end(|tree, node| tree.first_child(node)),
            end(|tree, node| tree.children(node).last()),
        ))
    }

    /// Keep the rows of folded clades, so folding moves nothing, or give each
    /// folded clade one row, as by default.
    pub fn set_keeps_folded_rows(&mut self, keeps: bool) {
        if keeps != self.keeps_folded_rows {
            self.keeps_folded_rows = keeps;
            self.layout_rows();
        }
    }

    /// Whether `id` is folded.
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

    // First and last child rows of a visible, unfolded internal node.
    pub(super) fn child_span(&self, id: NodeId) -> Option<(usize, usize)> {
        let is_drawn = !self.tree.is_leaf(id)
            && self.node_rows[id.index()] != HIDDEN
            && !self.folded[id.index()];
        is_drawn.then(|| {
            let (top, bottom) = self.children_ys(id);
            (top.round() as usize, bottom.round() as usize)
        })
    }

    // Exact heights of the first and last child of a laid out node.
    pub(super) fn children_ys(&self, id: NodeId) -> (f64, f64) {
        let first = self.tree.first_child(id).expect("Connector has children");
        let last = self.tree.children(id).last().unwrap_or(first);
        (self.node_ys[first.index()], self.node_ys[last.index()])
    }

    // Gives each tip or folded clade a row, then places internal nodes
    // midway between their first and last child. Heights are kept exact, so
    // nested clades stay centered; rows are the heights rounded. When folded
    // clades keep their rows, the nodes in them are placed too but stay
    // hidden, and their rows show the clade.
    pub(super) fn layout_rows(&mut self) {
        self.rows.clear();
        self.node_rows.iter_mut().for_each(|r| *r = HIDDEN);
        if self.tree.is_empty() {
            return;
        }
        // Nodes placed midway between their children, with whether a folded
        // clade hides them.
        let mut inner = Vec::new();
        let mut stack = vec![(self.tree.root(), None)];
        while let Some((id, hidden_by)) = stack.pop() {
            let is_folded = self.folded[id.index()];
            if self.tree.is_leaf(id) || (is_folded && !self.keeps_folded_rows) {
                if hidden_by.is_none() {
                    self.node_rows[id.index()] = self.rows.len() as u32;
                }
                self.node_ys[id.index()] = self.rows.len() as f64;
                self.rows.push(hidden_by.unwrap_or(id));
                continue;
            }
            inner.push((id, hidden_by.is_some()));
            let hides = hidden_by.or(is_folded.then_some(id));
            let start = stack.len();
            stack.extend(self.tree.children(id).map(|child| (child, hides)));
            stack[start..].reverse();
        }
        for &(id, is_hidden) in inner.iter().rev() {
            let (top, bottom) = self.children_ys(id);
            let y = (top + bottom) / 2.0;
            self.node_ys[id.index()] = y;
            if !is_hidden {
                self.node_rows[id.index()] = y.round() as u32;
            }
        }
    }
}
