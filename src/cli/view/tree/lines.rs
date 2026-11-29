//! Canvas lines of tips and clades.
//!
//! Each clade sits on the line midway between its first and last child.
//! When that midpoint falls between two lines, a blank line goes before the
//! last child, so every clade joins its vertical line exactly in the middle.
use std::collections::HashSet;

use segul_core::core::tree::view::TreeView;
use segul_core::parser::tree::NodeId;

const HIDDEN: u32 = u32::MAX;

/// Lines of the rows and nodes of a tree view.
pub(super) struct LineLayout {
    // Line of each node, or `HIDDEN` inside a folded clade.
    node_lines: Vec<u32>,
    // Line of each row, in row order.
    row_lines: Vec<u32>,
    total: usize,
}

impl LineLayout {
    /// Lays out `view` with `spacing` lines from one row to the next, plus
    /// a blank line wherever a clade needs one to sit in the middle.
    pub(super) fn new(view: &TreeView, spacing: usize) -> Self {
        let tree = view.tree();
        let len = tree.len();
        let mut node_lines = vec![HIDDEN; len];
        if tree.is_empty() {
            return Self {
                node_lines,
                row_lines: Vec::new(),
                total: 0,
            };
        }
        let spacing = spacing.max(1) as u32;
        let is_end = |id: NodeId| tree.is_leaf(id) || view.is_folded(id);
        // Visible nodes in preorder.
        let mut preorder = Vec::new();
        let mut stack = vec![tree.root()];
        while let Some(id) = stack.pop() {
            preorder.push(id);
            if !is_end(id) {
                let start = stack.len();
                stack.extend(tree.children(id));
                stack[start..].reverse();
            }
        }
        // Children first: each subtree's node line and height from its own
        // first line, and where each child starts within its parent.
        let mut own_line = vec![0u32; len];
        let mut height = vec![0u32; len];
        let mut offset = vec![0u32; len];
        for &id in preorder.iter().rev() {
            if is_end(id) {
                continue;
            }
            // The first child starts at the clade's first line.
            let mut next = 0;
            let mut first_line = None;
            let mut last = None;
            for child in tree.children(id) {
                offset[child.index()] = next;
                next += height[child.index()] + spacing;
                first_line.get_or_insert(own_line[child.index()]);
                last = Some(child);
            }
            let (Some(first_line), Some(last)) = (first_line, last) else {
                continue;
            };
            let mut last_line = offset[last.index()] + own_line[last.index()];
            if (last_line - first_line) % 2 == 1 {
                offset[last.index()] += 1;
                last_line += 1;
            }
            own_line[id.index()] = (first_line + last_line) / 2;
            height[id.index()] = offset[last.index()] + height[last.index()];
        }
        // Parents first: absolute lines.
        let mut start = vec![0u32; len];
        for &id in &preorder {
            if let Some(parent) = tree.parent(id) {
                start[id.index()] = start[parent.index()] + offset[id.index()];
            }
            node_lines[id.index()] = start[id.index()] + own_line[id.index()];
        }
        let row_lines: Vec<u32> = (0..view.row_count())
            .map(|row| node_lines[view.row_node(row).index()])
            .collect();
        let total = row_lines.last().map_or(0, |&l| l as usize + 1);
        Self {
            node_lines,
            row_lines,
            total,
        }
    }

    /// Line of `id`, or `None` inside a folded clade.
    pub(super) fn node(&self, id: NodeId) -> Option<usize> {
        match self.node_lines.get(id.index()) {
            Some(&line) if line != HIDDEN => Some(line as usize),
            _ => None,
        }
    }

    /// Line of `row`; rows past the end follow the last one.
    pub(super) fn row(&self, row: usize) -> usize {
        match self.row_lines.get(row) {
            Some(&line) => line as usize,
            None => self.total + row.saturating_sub(self.row_lines.len()),
        }
    }

    /// Lines from the first row to the last.
    pub(super) fn total(&self) -> usize {
        self.total
    }

    /// The row on `line`, or the last row above it.
    pub(super) fn row_at(&self, line: usize) -> usize {
        self.row_lines
            .partition_point(|&l| l as usize <= line)
            .saturating_sub(1)
    }

    /// The first row on or below `line`.
    pub(super) fn first_row_from(&self, line: usize) -> usize {
        self.row_lines
            .partition_point(|&l| (l as usize) < line)
            .min(self.row_lines.len().saturating_sub(1))
    }

    /// Rows that start within `lines` lines from `top_row`.
    pub(super) fn rows_in(&self, top_row: usize, lines: usize) -> usize {
        let end = self.row(top_row) + lines;
        self.row_lines[top_row.min(self.row_lines.len())..].partition_point(|&l| (l as usize) < end)
    }

    /// Lines of the first and last child of an unfolded clade.
    pub(super) fn children(&self, view: &TreeView, id: NodeId) -> Option<(usize, usize)> {
        let tree = view.tree();
        if view.is_folded(id) {
            return None;
        }
        let first = tree.first_child(id)?;
        let last = tree.children(id).last()?;
        Some((self.node(first)?, self.node(last)?))
    }

    /// Nodes whose branch or vertical line may cross rows `first` to
    /// `end`: the rows' nodes and all their ancestors.
    pub(super) fn nodes_near(&self, view: &TreeView, first: usize, end: usize) -> Vec<NodeId> {
        let tree = view.tree();
        let end = end.min(view.row_count());
        let mut seen = HashSet::new();
        let mut nodes = Vec::new();
        for row in first.min(end)..end {
            let mut current = Some(view.row_node(row));
            while let Some(id) = current {
                if !seen.insert(id) {
                    break;
                }
                nodes.push(id);
                current = tree.parent(id);
            }
        }
        nodes
    }
}

#[cfg(test)]
mod test {
    use super::*;
    use segul_core::parser::tree::parse_tree_str;

    // Every unfolded clade sits exactly midway between its first and last
    // child.
    fn assert_centered(view: &TreeView, layout: &LineLayout) {
        for id in view.tree().preorder() {
            if let (Some(line), Some((top, bottom))) = (layout.node(id), layout.children(view, id))
            {
                assert_eq!(line * 2, top + bottom, "{id:?}");
                assert!(top < line && line < bottom || top == bottom);
            }
        }
    }

    #[test]
    fn test_two_tips_get_a_middle_line() {
        let view = TreeView::new(parse_tree_str("((A:1,B:1):1,C:2);").unwrap());
        let layout = LineLayout::new(&view, 1);
        // A, the clade, B, then the root between the clade and C.
        assert_eq!(
            (0..3).map(|r| layout.row(r)).collect::<Vec<_>>(),
            vec![0, 2, 3]
        );
        let clade = view.tree().parent(view.row_node(0)).unwrap();
        assert_eq!(layout.node(clade), Some(1));
        assert_eq!(layout.node(view.tree().root()), Some(2));
        assert_eq!(layout.total(), 4);
        assert_eq!(layout.row_at(1), 0);
        assert_eq!(layout.rows_in(0, 3), 2);
        assert_centered(&view, &layout);
    }

    #[test]
    fn test_layouts_stay_centered() {
        let trees = [
            "(((((A,B),C),D),E),F);",
            "((A,B),(C,D),(E,(F,G,H)));",
            "(A,(B,(C,(D,(E,F)))));",
            "((A,B,C),(D,E));",
        ];
        for newick in trees {
            let mut view = TreeView::new(parse_tree_str(newick).unwrap());
            for spacing in 1..=3 {
                assert_centered(&view, &LineLayout::new(&view, spacing));
            }
            // Folded clades take one line.
            let clade = view.tree().parent(view.row_node(0)).unwrap();
            view.toggle_fold(clade);
            let layout = LineLayout::new(&view, 1);
            assert_centered(&view, &layout);
            assert_eq!(layout.node(view.row_node(0)), Some(layout.row(0)));
        }
    }
}
