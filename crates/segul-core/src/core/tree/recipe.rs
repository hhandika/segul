//! Tree view state recorded by tip names, so a tree figure can be drawn again
//! from its file, such as from a figure recipe.
//!
//! Node ids change whenever a tree is read or rerooted, so the state names
//! clades by the tips below them: the outgroup of a rerooted tree, folded
//! clades, the order of tips down the rows, and [`CladeMark`]s.
//!
//! ```rust
//! use segul_core::core::tree::recipe::TreeViewState;
//! use segul_core::core::tree::view::TreeView;
//! use segul_core::parser::tree::parse_tree_str;
//!
//! let tree = || parse_tree_str("((A:1,B:2):1,(C:1,D:1):2);").unwrap();
//! let mut view = TreeView::new(tree());
//! view.root_at_midpoint().unwrap();
//! let state = TreeViewState::capture(&view);
//!
//! let mut again = TreeView::new(tree());
//! state.apply(&mut again).unwrap();
//! assert_eq!(TreeViewState::capture(&again), state);
//! ```
use ahash::AHashMap;
use anyhow::{Result, bail};
use segul_plot::color::Rgb;
use segul_plot::typst::silhouette::Silhouette;
use serde::{Deserialize, Serialize};

use crate::core::tree::collapse::CollapseRule;
use crate::core::tree::view::{Ladder, TreeView};
use crate::parser::tree::{NodeId, SupportSource, Tree};

/// Where the tree is rooted.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum TreeRooting {
    /// As in the file.
    #[default]
    File,
    /// At the middle of the longest tip-to-tip path.
    Midpoint,
    /// On the middle of the branch between these tips and the rest.
    Outgroup { tips: Vec<String> },
}

/// Weak branches collapsed into polytomies.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TreeCollapse {
    pub cutoff: f64,
    /// Name of the compared support value, such as `SH-aLRT`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part_name: Option<String>,
    /// Index of the compared support value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part_index: Option<usize>,
}

impl TreeCollapse {
    fn from_rule(rule: &CollapseRule) -> Self {
        Self {
            cutoff: rule.cutoff(),
            part_name: rule.part_name().map(str::to_string),
            part_index: rule.part_index(),
        }
    }

    fn rule(&self) -> CollapseRule {
        let rule = CollapseRule::new(self.cutoff);
        match (&self.part_name, self.part_index) {
            (Some(name), _) => rule.with_part_name(name),
            (None, Some(index)) => rule.with_part_index(index),
            (None, None) => rule,
        }
    }
}

/// How a [`TreeView`] is rooted, collapsed, ordered, and folded.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct TreeViewState {
    pub rooting: TreeRooting,
    /// Support source, such as `auto`, `node-label`, or an annotation key.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub support_source: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub collapse: Option<TreeCollapse>,
    pub ladder: Ladder,
    /// Tip names from the top row down.
    pub tip_order: Vec<String>,
    /// Tips of each folded clade.
    pub folded: Vec<Vec<String>>,
}

impl TreeViewState {
    /// Records the state of `view`.
    pub fn capture(view: &TreeView) -> Self {
        let rooting = if !view.is_rerooted() {
            TreeRooting::File
        } else if view.is_midpoint_rooted() {
            TreeRooting::Midpoint
        } else {
            let tree = view.source_tree();
            match tree.children(tree.root()).next() {
                Some(child) => TreeRooting::Outgroup {
                    tips: tip_names(tree, child),
                },
                None => TreeRooting::File,
            }
        };
        let support_source = match view.support_source() {
            SupportSource::Auto => None,
            source => Some(source.to_string()),
        };
        let tree = view.tree();
        let folded = tree
            .preorder()
            .filter(|&id| view.is_folded(id))
            .map(|id| tip_names(tree, id))
            .collect();
        Self {
            rooting,
            support_source,
            collapse: view.collapse_rule().map(TreeCollapse::from_rule),
            ladder: view.ladder(),
            tip_order: tip_names(tree, tree.root()),
            folded,
        }
    }

    /// Applies the state to `view`, a fresh view of the same tree.
    pub fn apply(&self, view: &mut TreeView) -> Result<()> {
        if let Some(source) = &self.support_source {
            let source: SupportSource = source.parse().unwrap_or_default();
            view.set_support_source(source)?;
        }
        match &self.rooting {
            TreeRooting::File => {
                view.restore_root();
            }
            TreeRooting::Midpoint => {
                view.root_at_midpoint()?;
            }
            TreeRooting::Outgroup { tips } => {
                let Some(node) = find_split(view.tree(), tips) else {
                    bail!("Failed finding the outgroup in the tree");
                };
                view.root_on(node)?;
            }
        }
        if let Some(collapse) = &self.collapse {
            view.set_collapse(Some(collapse.rule()))?;
        }
        view.ladderize(self.ladder);
        if !self.tip_order.is_empty() {
            let orders = child_orders(view.tree(), &self.tip_order);
            view.reorder_children(&orders);
        }
        view.unfold_all();
        for tips in &self.folded {
            if let Some(node) = find_clade(view.tree(), tips)
                && !view.is_folded(node)
            {
                view.toggle_fold(node);
            }
        }
        Ok(())
    }
}

/// How a [`CladeMark`] shows its clade.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum CladeMarkKind {
    /// Branches of the clade in the mark color.
    Branches,
    /// A shaded box behind the clade, from its node to `reach`, with
    /// corners rounded by `radius` percent of half its shorter side. A box
    /// past the names ends where `align_to` says.
    Box {
        #[serde(default)]
        reach: CladeBoxReach,
        #[serde(default)]
        radius: u8,
        #[serde(default)]
        align_to: CladeMarkAlign,
    },
    /// One vertical bar beside the tip names, from the first to the last
    /// row of the marked tips, with `text` placed by `align`. The bar sits
    /// past the names `align_to` says.
    Label {
        text: String,
        #[serde(default)]
        align: CladeLabelAlign,
        #[serde(default)]
        align_to: CladeMarkAlign,
        /// Text size and style, and bar width.
        #[serde(default, skip_serializing_if = "CladeLabelStyle::is_default")]
        style: CladeLabelStyle,
    },
    /// A silhouette beside the tip names, centered on the rows of the
    /// marked tips, or at the marked node, as `side` says. After the names,
    /// it sits past those `align_to` says.
    Silhouette {
        silhouette: Silhouette,
        #[serde(default)]
        side: SilhouetteSide,
        /// Height in percent of a row. Before the names, it is no taller
        /// than the marked rows; at a node, than the rows on its side.
        #[serde(default = "default_silhouette_size")]
        size: u16,
        /// Faces the other side.
        #[serde(default)]
        flip: bool,
        #[serde(default)]
        align_to: CladeMarkAlign,
        /// Percent, from 0 for invisible to 100.
        #[serde(default = "default_opacity", skip_serializing_if = "is_opaque")]
        opacity: u8,
        /// Repeats beside the name of every marked tip, at most a row
        /// tall. Silhouettes at a node never repeat.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        each_tip: bool,
    },
}

/// Usual height of a silhouette in percent of a row.
pub const SILHOUETTE_SIZE: u16 = 200;
/// Smallest and largest height of a silhouette in percent of a row.
pub const SILHOUETTE_SIZE_RANGE: (u16, u16) = (50, 5000);

fn default_silhouette_size() -> u16 {
    SILHOUETTE_SIZE
}

fn default_opacity() -> u8 {
    100
}

fn is_opaque(opacity: &u8) -> bool {
    *opacity >= 100
}

/// Where a silhouette sits: beside the tip names, or at the marked node.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SilhouetteSide {
    /// Between the tips and their names, which move over.
    Before,
    #[default]
    After,
    /// On top of the branch leading to the node, ending at the node.
    Above,
    /// Under the branch leading to the node, ending at the node.
    Below,
    /// Centered on the node.
    Node,
}

impl SilhouetteSide {
    /// Whether it is at the marked node rather than beside the names.
    pub fn is_at_node(self) -> bool {
        matches!(self, Self::Above | Self::Below | Self::Node)
    }
}

/// Which way the text of a clade label reads.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CladeLabelDirection {
    #[default]
    Horizontal,
    /// From bottom to top along the bar. Text longer than its bar reads
    /// horizontally.
    Up,
}

/// How a clade label's text and bar look, relative to the tip names and
/// the usual bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CladeLabelStyle {
    /// Text size in percent of the tip names.
    pub text_size: u16,
    pub bold: bool,
    pub italic: bool,
    /// Bar width in percent of the usual bar.
    pub bar_width: u16,
    /// Shades the labeled rows from the tip names out to the label.
    pub shade: bool,
    pub direction: CladeLabelDirection,
}

impl Default for CladeLabelStyle {
    fn default() -> Self {
        Self {
            text_size: 100,
            bold: false,
            italic: false,
            bar_width: 100,
            shade: false,
            direction: CladeLabelDirection::Horizontal,
        }
    }
}

impl CladeLabelStyle {
    /// Smallest and largest percent of a size.
    pub const SIZE_RANGE: (u16, u16) = (25, 400);

    /// Whether the style is the usual one, so recipes can leave it out.
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// Text size as a multiple of the tip names.
    pub fn text_scale(&self) -> f64 {
        Self::scale(self.text_size)
    }

    /// Bar width as a multiple of the usual bar.
    pub fn bar_scale(&self) -> f64 {
        Self::scale(self.bar_width)
    }

    fn scale(percent: u16) -> f64 {
        let (lo, hi) = Self::SIZE_RANGE;
        f64::from(percent.clamp(lo, hi)) / 100.0
    }
}

/// Which tip names a clade bar, or a box past the names, lines up after.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CladeMarkAlign {
    /// The longest tip name of the whole tree, so marks line up.
    Tree,
    /// The longest tip name of the marked rows.
    #[default]
    Clade,
}

/// How far right a clade box reaches.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CladeBoxReach {
    /// To the farthest tip of the clade, leaving the names outside.
    Tips,
    /// Past the tip names.
    #[default]
    Names,
}

/// Where a clade bar's label sits along the bar.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CladeLabelAlign {
    Top,
    #[default]
    Center,
    Bottom,
}

/// A clade highlighted or labeled in a tree figure, named by its tips so
/// the mark stays on the clade when the tree is rerooted or reordered.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CladeMark {
    /// Tip names below the marked node.
    pub tips: Vec<String>,
    #[serde(flatten)]
    pub kind: CladeMarkKind,
    pub color: Rgb,
}

impl CladeMark {
    /// Marks the clade of `id` in the tree `view` shows.
    pub fn capture(view: &TreeView, id: NodeId, kind: CladeMarkKind, color: Rgb) -> Self {
        Self {
            tips: tip_names(view.tree(), id),
            kind,
            color,
        }
    }

    /// Labels the tips of all `ids` with one bar, from the first to the
    /// last row they show on.
    pub fn capture_label(
        view: &TreeView,
        ids: &[NodeId],
        text: String,
        align: CladeLabelAlign,
        align_to: CladeMarkAlign,
        color: Rgb,
    ) -> Self {
        let kind = CladeMarkKind::Label {
            text,
            align,
            align_to,
            style: CladeLabelStyle::default(),
        };
        Self::capture_all(view, ids, kind, color)
    }

    /// One mark on the tips of all `ids`, for labels and silhouettes, which
    /// may span several clades.
    pub fn capture_all(view: &TreeView, ids: &[NodeId], kind: CladeMarkKind, color: Rgb) -> Self {
        let mut seen = ahash::AHashSet::new();
        let tips = ids
            .iter()
            .flat_map(|&id| tip_names(view.tree(), id))
            .filter(|name| seen.insert(name.clone()))
            .collect();
        Self { tips, kind, color }
    }

    /// The mark with its label drawn in `style`; other marks are kept as
    /// they are.
    pub fn with_label_style(mut self, style: CladeLabelStyle) -> Self {
        if let CladeMarkKind::Label { style: current, .. } = &mut self.kind {
            *current = style;
        }
        self
    }

    /// The node of the marked clade in the tree `view` shows, or none when
    /// its tips no longer form a clade, such as after rerooting inside it.
    /// A label or silhouette beside the names, which may span several
    /// clades, gives the common ancestor of its tips.
    pub fn node(&self, view: &TreeView) -> Option<NodeId> {
        if self.is_label() || self.is_silhouette() && !self.is_at_node() {
            let ids = tip_ids(view.tree());
            let tips: Vec<NodeId> = self
                .tips
                .iter()
                .filter_map(|n| ids.get(n.as_str()).copied())
                .collect();
            return mrca(view.tree(), &tips);
        }
        find_clade(view.tree(), &self.tips)
    }

    /// Heights in rows of the first and last row the marked tips show on;
    /// a tip inside a folded clade shows on the clade's row, unless the clade
    /// keeps its rows. None when no
    /// tip is in the tree.
    pub fn rows(&self, view: &TreeView) -> Option<(f64, f64)> {
        let tree = view.tree();
        let ids = tip_ids(tree);
        let (mut top, mut bottom) = (f64::INFINITY, f64::NEG_INFINITY);
        for name in &self.tips {
            let Some(&tip) = ids.get(name.as_str()) else {
                continue;
            };
            let y = view.placed_y(tip).or_else(|| {
                let folded = ancestors(tree, tip)
                    .into_iter()
                    .find(|&id| view.is_folded(id))?;
                view.y(folded)
            });
            if let Some(y) = y {
                top = top.min(y);
                bottom = bottom.max(y);
            }
        }
        top.is_finite().then_some((top, bottom))
    }

    /// Tips and folded clades the marked tips show as, from the top row
    /// down, each once.
    pub fn shown_tips(&self, view: &TreeView) -> Vec<NodeId> {
        let tree = view.tree();
        let ids = tip_ids(tree);
        let mut seen = ahash::AHashSet::new();
        let mut shown: Vec<(f64, NodeId)> = self
            .tips
            .iter()
            .filter_map(|name| {
                let mut node = *ids.get(name.as_str())?;
                // Folded clades may lie in one another; the outermost shows.
                let mut above = Some(node);
                while let Some(id) = above {
                    if view.is_folded(id) {
                        node = id;
                    }
                    above = tree.parent(id);
                }
                let y = view.y(node)?;
                seen.insert(node).then_some((y, node))
            })
            .collect();
        shown.sort_by(|a, b| a.0.total_cmp(&b.0));
        shown.into_iter().map(|(_, node)| node).collect()
    }

    /// Whether the mark draws a bar with a label.
    pub fn is_label(&self) -> bool {
        matches!(self.kind, CladeMarkKind::Label { .. })
    }

    /// Whether the mark draws a silhouette.
    pub fn is_silhouette(&self) -> bool {
        self.silhouette().is_some()
    }

    /// Whether the mark draws a silhouette at its node.
    pub fn is_at_node(&self) -> bool {
        matches!(&self.kind, CladeMarkKind::Silhouette { side, .. } if side.is_at_node())
    }

    /// Whether the mark repeats a silhouette beside every marked tip.
    pub fn repeats(&self) -> bool {
        matches!(
            &self.kind,
            CladeMarkKind::Silhouette { side, each_tip: true, .. } if !side.is_at_node()
        )
    }

    /// The silhouette the mark draws, if any.
    pub fn silhouette(&self) -> Option<&Silhouette> {
        match &self.kind {
            CladeMarkKind::Silhouette { silhouette, .. } => Some(silhouette),
            _ => None,
        }
    }
}

/// Tip names below `id`, from the top row down.
fn tip_names(tree: &Tree, id: NodeId) -> Vec<String> {
    let mut names = Vec::new();
    let mut stack = vec![id];
    while let Some(node) = stack.pop() {
        if tree.is_leaf(node) {
            names.push(tree.label(node).unwrap_or_default().to_string());
        } else {
            let children: Vec<NodeId> = tree.children(node).collect();
            stack.extend(children.into_iter().rev());
        }
    }
    names
}

fn tip_ids(tree: &Tree) -> AHashMap<&str, NodeId> {
    let mut ids = AHashMap::new();
    for id in tree.preorder() {
        if tree.is_leaf(id)
            && let Some(name) = tree.label(id)
        {
            ids.entry(name).or_insert(id);
        }
    }
    ids
}

fn leaf_count(tree: &Tree, id: NodeId) -> usize {
    let mut count = 0;
    let mut stack = vec![id];
    while let Some(node) = stack.pop() {
        if tree.is_leaf(node) {
            count += 1;
        } else {
            stack.extend(tree.children(node));
        }
    }
    count
}

/// The node whose tips are exactly `names`, if any.
fn find_clade(tree: &Tree, names: &[String]) -> Option<NodeId> {
    let ids = tip_ids(tree);
    let tips: Option<Vec<NodeId>> = names.iter().map(|n| ids.get(n.as_str()).copied()).collect();
    let tips = tips?;
    let node = mrca(tree, &tips)?;
    (leaf_count(tree, node) == tips.len()).then_some(node)
}

/// A node whose branch splits `names` from the other tips.
fn find_split(tree: &Tree, names: &[String]) -> Option<NodeId> {
    if let Some(node) = find_clade(tree, names) {
        return Some(node);
    }
    let inside: ahash::AHashSet<&str> = names.iter().map(String::as_str).collect();
    let rest: Vec<String> = tip_names(tree, tree.root())
        .into_iter()
        .filter(|n| !inside.contains(n.as_str()))
        .collect();
    find_clade(tree, &rest)
}

fn mrca(tree: &Tree, tips: &[NodeId]) -> Option<NodeId> {
    let (first, rest) = tips.split_first()?;
    let mut path = ancestors(tree, *first);
    for &tip in rest {
        let other = ancestors(tree, tip);
        let shared = path.iter().zip(&other).take_while(|(a, b)| a == b).count();
        path.truncate(shared);
    }
    path.last().copied()
}

// Path from the root down to `id`.
fn ancestors(tree: &Tree, id: NodeId) -> Vec<NodeId> {
    let mut path = vec![id];
    let mut current = tree.parent(id);
    while let Some(node) = current {
        path.push(node);
        current = tree.parent(node);
    }
    path.reverse();
    path
}

/// Child orders that put tips in `order`, for nodes whose order differs.
fn child_orders(tree: &Tree, order: &[String]) -> Vec<(NodeId, Vec<NodeId>)> {
    let rank: AHashMap<&str, usize> = order
        .iter()
        .enumerate()
        .map(|(i, n)| (n.as_str(), i))
        .collect();
    // Lowest rank of the tips below each node; children come after parents
    // in preorder, so walking it backwards fills children first.
    let preorder: Vec<NodeId> = tree.preorder().collect();
    let mut first = vec![usize::MAX; tree.len()];
    for &id in preorder.iter().rev() {
        if tree.is_leaf(id) {
            first[id.index()] = tree
                .label(id)
                .and_then(|n| rank.get(n).copied())
                .unwrap_or(usize::MAX);
        }
        if let Some(parent) = tree.parent(id) {
            first[parent.index()] = first[parent.index()].min(first[id.index()]);
        }
    }
    preorder
        .into_iter()
        .filter(|&id| tree.child_count(id) > 1)
        .filter_map(|id| {
            let current: Vec<NodeId> = tree.children(id).collect();
            let mut sorted = current.clone();
            sorted.sort_by_key(|c| first[c.index()]);
            (sorted != current).then_some((id, sorted))
        })
        .collect()
}

#[cfg(test)]
mod test {
    use super::*;
    use crate::parser::tree::parse_tree_str;

    const NEWICK: &str = "(((A:1,B:2)90:1,(C:1,D:1)40:1):1,(E:2,F:1)80:2);";

    fn view() -> TreeView {
        TreeView::new(parse_tree_str(NEWICK).unwrap())
    }

    fn find(view: &TreeView, tips: &[&str]) -> NodeId {
        let names: Vec<String> = tips.iter().map(|t| t.to_string()).collect();
        find_clade(view.tree(), &names).unwrap()
    }

    #[test]
    fn test_file_state() {
        let state = TreeViewState::capture(&view());
        assert_eq!(state.rooting, TreeRooting::File);
        assert_eq!(state.tip_order, ["A", "B", "C", "D", "E", "F"]);
        assert!(state.folded.is_empty());
    }

    #[test]
    fn test_outgroup_round_trip() {
        let mut live = view();
        let node = find(&live, &["E", "F"]);
        live.root_on(node).unwrap();
        live.ladderize(Ladder::Increasing);
        let clade = find(&live, &["A", "B"]);
        live.rotate(clade);
        let folded = find(&live, &["C", "D"]);
        live.toggle_fold(folded);
        let state = TreeViewState::capture(&live);
        assert!(matches!(state.rooting, TreeRooting::Outgroup { .. }));

        let mut again = view();
        state.apply(&mut again).unwrap();
        assert_eq!(TreeViewState::capture(&again), state);
        let json = serde_json::to_string(&state).unwrap();
        assert_eq!(serde_json::from_str::<TreeViewState>(&json).unwrap(), state);
    }

    #[test]
    fn test_collapse_round_trip() {
        let mut live = view();
        live.set_collapse(Some(CollapseRule::new(50.0))).unwrap();
        live.root_at_midpoint().unwrap();
        let state = TreeViewState::capture(&live);
        assert_eq!(state.rooting, TreeRooting::Midpoint);
        assert_eq!(state.collapse.as_ref().unwrap().cutoff, 50.0);

        let mut again = view();
        state.apply(&mut again).unwrap();
        assert_eq!(again.collapsed_count(), live.collapsed_count());
        assert_eq!(TreeViewState::capture(&again), state);
    }

    #[test]
    fn test_clade_mark_follows_reroot() {
        let mut live = view();
        let node = find(&live, &["C", "D"]);
        let mark = CladeMark::capture(
            &live,
            node,
            CladeMarkKind::Box {
                reach: CladeBoxReach::Tips,
                radius: 30,
                align_to: CladeMarkAlign::Clade,
            },
            Rgb::new(1, 2, 3),
        );
        assert_eq!(mark.tips, ["C", "D"]);
        let outgroup = find(&live, &["E", "F"]);
        live.root_on(outgroup).unwrap();
        live.ladderize(Ladder::Increasing);
        let found = mark.node(&live).unwrap();
        assert_eq!(found, find(&live, &["C", "D"]));
        let json = serde_json::to_string(&mark).unwrap();
        assert_eq!(serde_json::from_str::<CladeMark>(&json).unwrap(), mark);
    }

    #[test]
    fn test_clade_mark_label_json() {
        let mark = CladeMark {
            tips: vec!["A".to_string(), "B".to_string()],
            kind: CladeMarkKind::Label {
                text: "Clade A".to_string(),
                align: CladeLabelAlign::Top,
                align_to: CladeMarkAlign::Tree,
                style: CladeLabelStyle::default(),
            },
            color: Rgb::new(0, 0, 0),
        };
        let json = serde_json::to_string(&mark).unwrap();
        assert!(json.contains("\"kind\":\"label\""));
        assert!(json.contains("\"align\":\"top\""));
        assert!(json.contains("\"align_to\":\"tree\""));
        assert_eq!(serde_json::from_str::<CladeMark>(&json).unwrap(), mark);
        assert!(mark.is_label());
        // Settings without the newer fields read as before.
        let old: CladeMark = serde_json::from_str(
            r#"{"tips":["A"],"kind":"label","text":"X","color":{"r":0,"g":0,"b":0}}"#,
        )
        .unwrap();
        assert_eq!(
            old.kind,
            CladeMarkKind::Label {
                text: "X".to_string(),
                align: CladeLabelAlign::Center,
                align_to: CladeMarkAlign::Clade,
                style: CladeLabelStyle::default(),
            }
        );
        // The usual style is left out of recipes; others round-trip.
        assert!(!json.contains("\"style\""));
        let styled = mark.clone().with_label_style(CladeLabelStyle {
            text_size: 150,
            bold: true,
            italic: true,
            bar_width: 200,
            shade: true,
            direction: CladeLabelDirection::Up,
        });
        let json = serde_json::to_string(&styled).unwrap();
        assert!(json.contains("\"text_size\":150"));
        assert!(json.contains("\"shade\":true"));
        assert!(json.contains("\"direction\":\"up\""));
        // Styles saved before the direction read horizontally.
        let old: CladeLabelStyle = serde_json::from_str(r#"{"text_size":150}"#).unwrap();
        assert_eq!(old.direction, CladeLabelDirection::Horizontal);
        assert_eq!(serde_json::from_str::<CladeMark>(&json).unwrap(), styled);
        // Sizes stay in range.
        let tiny = CladeLabelStyle {
            text_size: 1,
            bar_width: 9000,
            ..CladeLabelStyle::default()
        };
        assert_eq!((tiny.text_scale(), tiny.bar_scale()), (0.25, 4.0));
        let old: CladeMark =
            serde_json::from_str(r#"{"tips":["A"],"kind":"box","color":{"r":0,"g":0,"b":0}}"#)
                .unwrap();
        assert_eq!(
            old.kind,
            CladeMarkKind::Box {
                reach: CladeBoxReach::Names,
                radius: 0,
                align_to: CladeMarkAlign::Clade,
            }
        );
    }

    #[test]
    fn test_label_capture_spans_clades() {
        let view = view();
        let ids = [find(&view, &["C", "D"]), find(&view, &["E", "F"])];
        let mark = CladeMark::capture_label(
            &view,
            &ids,
            "Both".to_string(),
            CladeLabelAlign::Bottom,
            CladeMarkAlign::Clade,
            Rgb::new(0, 0, 0),
        );
        assert_eq!(mark.tips, ["C", "D", "E", "F"]);
        // Not one clade, but still placed, at their common ancestor.
        assert!(find_clade(view.tree(), &mark.tips).is_none());
        assert!(mark.node(&view).is_some());
        assert!(mark.rows(&view).is_some());
    }

    #[test]
    fn test_missing_outgroup() {
        let state = TreeViewState {
            rooting: TreeRooting::Outgroup {
                tips: vec!["Z".to_string()],
            },
            ..TreeViewState::default()
        };
        assert!(state.apply(&mut view()).is_err());
    }
}
