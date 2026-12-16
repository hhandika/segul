//! Rerooting a tree view and collapsing its weak branches.

use anyhow::Result;

use super::{Collapsed, TreeView};
use crate::core::tree::collapse::{CollapseMap, CollapseRule, collapse_mapped};
use crate::core::tree::estimate::rooting::{reroot_midpoint_mapped, reroot_on_branch_mapped};
use crate::parser::tree::{NodeId, SupportSource, Tree};

impl TreeView {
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
        // Nothing is folded in a new view, so its rows need no new layout.
        let keeps_folded_rows = self.keeps_folded_rows;
        *self = Self::new(original);
        self.keeps_folded_rows = keeps_folded_rows;
        if let Some(rule) = rule {
            // The tree as read has the same support values, so this works
            // whenever the collapse did.
            let _ = self.set_collapse(Some(rule));
        }
        true
    }

    // Lays out a rerooted tree, keeping the tree from the file, and collapses
    // it again.
    pub(super) fn replace_tree(&mut self, tree: Tree) -> Result<()> {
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
    pub(super) fn rebuild(
        &mut self,
        source: Tree,
        original: Option<Tree>,
        collapse: Option<(CollapseRule, (Tree, CollapseMap))>,
    ) {
        let keeps_folded_rows = self.keeps_folded_rows;
        match collapse {
            Some((rule, (tree, map))) => {
                *self = Self::with_original(tree, original);
                self.collapsed = Some(Box::new(Collapsed { rule, source, map }));
            }
            None => *self = Self::with_original(source, original),
        }
        self.keeps_folded_rows = keeps_folded_rows;
    }

    // Takes the tree before collapsing out of the view.
    pub(super) fn take_source(&mut self) -> Tree {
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
}
