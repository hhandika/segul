//! Compare two trees for side-by-side and conflict views.
//!
//! Tips of the two trees are linked by identical names or by a table of
//! associations, such as hosts and their parasites. Linked tips that share a
//! link, directly or through other tips, count as one unit, so a host and
//! its parasites compare as a single taxon. Clades are compared as unrooted
//! splits over these units, so their status does not change with the root.
//!
//! Conflict links mark clades that sit in a different place in the other
//! tree. They are found greedily: the clade whose neighbors changed the most
//! moves first, and later clades are compared without the ones already
//! moved, so one move gives one link.
//!
//! # Example
//!
//! ```
//! use segul_core::core::tree::compare::{CladeStatus, Side, TipAssociation, TreeComparison};
//! use segul_core::parser::tree::parse_tree_str;
//!
//! let left = parse_tree_str("(((A,B),C),(D,E));").unwrap();
//! let right = parse_tree_str("(((A,C),B),(D,E));").unwrap();
//! let links = TipAssociation::identical(&left, &right);
//! let comparison = TreeComparison::new(&left, &right, &links).unwrap();
//! assert_eq!(comparison.links().len(), 5);
//! let ab = left.parent(left.leaves().next().unwrap()).unwrap();
//! assert_eq!(comparison.status(Side::Left, ab), CladeStatus::Conflict);
//! assert_eq!(comparison.conflict_links(Side::Left).len(), 1);
//! ```

use std::path::Path;

use ahash::{AHashMap, AHashSet};
use anyhow::{Result, bail};

use crate::core::tree::splits::{are_compatible, is_nontrivial, normalize_split, popcount};
use crate::core::tree::view::TreeView;
use crate::parser::delimited::try_parse_delimited_text;
use crate::parser::tree::{NodeId, Tree};

// Rounds of reordering when untangling; more rarely helps.
const UNTANGLE_PASSES: usize = 4;

/// One of the two trees being compared.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Side {
    #[default]
    Left,
    Right,
}

impl Side {
    /// The other tree.
    pub fn other(self) -> Self {
        match self {
            Side::Left => Side::Right,
            Side::Right => Side::Left,
        }
    }

    fn index(self) -> usize {
        match self {
            Side::Left => 0,
            Side::Right => 1,
        }
    }
}

/// Pairs of tip names that link the left tree to the right tree.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TipAssociation {
    pairs: Vec<(String, String)>,
}

impl TipAssociation {
    /// Links tips with the same name in both trees.
    pub fn identical(left: &Tree, right: &Tree) -> Self {
        let right_names: AHashSet<&str> = right.leaves().filter_map(|id| right.label(id)).collect();
        let mut seen = AHashSet::new();
        let pairs = left
            .leaves()
            .filter_map(|id| left.label(id))
            .filter(|name| right_names.contains(name) && seen.insert(*name))
            .map(|name| (name.to_string(), name.to_string()))
            .collect();
        Self { pairs }
    }

    /// Reads links from a `.csv` or `.tsv` file with a header row and two
    /// columns: a left tip name, then a right tip name. A name may appear in
    /// several rows to link it to several tips.
    pub fn from_file(path: &Path) -> Result<Self> {
        let pairs = try_parse_delimited_text(path)?;
        if pairs.is_empty() {
            bail!("No tip links found in {}", path.display());
        }
        Ok(Self { pairs })
    }

    /// Links from `(left, right)` name pairs.
    pub fn from_pairs(pairs: Vec<(String, String)>) -> Self {
        Self { pairs }
    }

    /// The `(left, right)` name pairs.
    pub fn pairs(&self) -> &[(String, String)] {
        &self.pairs
    }
}

/// A line between a tip of the left tree and a tip of the right tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TipLink {
    pub left: NodeId,
    pub right: NodeId,
}

/// How a clade compares with the other tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CladeStatus {
    /// The other tree has the same clade, or it holds a single unit.
    #[default]
    Shared,
    /// The other tree lacks the clade but has nothing against it, such as a
    /// polytomy.
    Unresolved,
    /// The other tree groups these tips differently.
    Conflict,
}

/// A clade of the viewed tree and the node it sits next to in the other
/// tree, both in the viewed tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConflictLink {
    pub from: NodeId,
    pub to: NodeId,
    /// Tips in the clade at `from`.
    pub tips: usize,
}

/// Clade status, conflict links, and tip links between two trees.
#[derive(Debug, Clone)]
pub struct TreeComparison {
    links: Vec<TipLink>,
    status: [Vec<CladeStatus>; 2],
    arcs: [Vec<ConflictLink>; 2],
    differing: usize,
    total: usize,
    units: usize,
    unmatched: usize,
    unlinked: [usize; 2],
}

impl TreeComparison {
    /// Compares `left` and `right`, linking their tips with `assoc`. Names
    /// in `assoc` that are not tips are counted, not refused. Fails when no
    /// tips link.
    pub fn new(left: &Tree, right: &Tree, assoc: &TipAssociation) -> Result<Self> {
        let trees = [left, right];
        let tips = trees.map(tip_index);
        let mut links = Vec::new();
        let mut seen = AHashSet::new();
        let mut unmatched = 0;
        for (l, r) in assoc.pairs() {
            match (tips[0].get(l.as_str()), tips[1].get(r.as_str())) {
                (Some(&left), Some(&right)) => {
                    if seen.insert((left, right)) {
                        links.push(TipLink { left, right });
                    }
                }
                _ => unmatched += 1,
            }
        }
        if links.is_empty() {
            bail!("No tips link the two trees");
        }

        let (unit_of, units) = link_units(left, right, &links);
        let sides = [
            SideBits::new(left, &unit_of[0], units),
            SideBits::new(right, &unit_of[1], units),
        ];
        let splits = [sides[0].split_set(left), sides[1].split_set(right)];
        let differing = splits[0].symmetric_difference(&splits[1]).count();
        let total = splits[0].len() + splits[1].len();
        let status = [
            sides[0].statuses(left, &splits[1]),
            sides[1].statuses(right, &splits[0]),
        ];
        let arcs = [
            conflict_links(left, &sides[0], right, &sides[1]),
            conflict_links(right, &sides[1], left, &sides[0]),
        ];
        let unlinked = [0, 1].map(|i| {
            trees[i]
                .leaves()
                .filter(|id| unit_of[i][id.index()].is_none())
                .count()
        });
        Ok(Self {
            links,
            status,
            arcs,
            differing,
            total,
            units,
            unmatched,
            unlinked,
        })
    }

    /// Lines between linked tips.
    pub fn links(&self) -> &[TipLink] {
        &self.links
    }

    /// How the clade of `id` on `side` compares with the other tree.
    pub fn status(&self, side: Side, id: NodeId) -> CladeStatus {
        self.status[side.index()]
            .get(id.index())
            .copied()
            .unwrap_or_default()
    }

    /// Status of every node on `side`, by node index.
    pub fn statuses(&self, side: Side) -> &[CladeStatus] {
        &self.status[side.index()]
    }

    /// Clades on `side` that sit elsewhere in the other tree.
    pub fn conflict_links(&self, side: Side) -> &[ConflictLink] {
        &self.arcs[side.index()]
    }

    /// Splits found in only one tree, and splits in both trees together
    /// (the Robinson-Foulds distance and its maximum).
    pub fn rf(&self) -> (usize, usize) {
        (self.differing, self.total)
    }

    /// Groups of linked tips compared as one taxon; with identical names,
    /// the shared tips.
    pub fn units(&self) -> usize {
        self.units
    }

    /// Links whose names are not tips of the trees.
    pub fn unmatched(&self) -> usize {
        self.unmatched
    }

    /// Tips on `side` without a link.
    pub fn unlinked(&self, side: Side) -> usize {
        self.unlinked[side.index()]
    }

    /// Whether each link, in [`TreeComparison::links`] order, has a tip in
    /// a clade that sits elsewhere in the other tree.
    pub fn link_status(&self, left: &Tree, right: &Tree) -> Vec<LinkStatus> {
        let moved = |tree: &Tree, side: Side, tip: NodeId| {
            self.conflict_links(side)
                .iter()
                .any(|arc| is_ancestor(tree, arc.from, tip))
        };
        self.links
            .iter()
            .map(|l| {
                if moved(left, Side::Left, l.left) || moved(right, Side::Right, l.right) {
                    LinkStatus::Moved
                } else {
                    LinkStatus::Shared
                }
            })
            .collect()
    }
}

/// Whether a tip link joins tips the two trees place alike.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LinkStatus {
    #[default]
    Shared,
    /// A tip of the link sits in a clade that moved in the other tree.
    Moved,
}

/// Indexes of the links in `links` whose tip on `side` is `node` or below it.
pub fn links_under(tree: &Tree, links: &[TipLink], side: Side, node: NodeId) -> Vec<usize> {
    links
        .iter()
        .enumerate()
        .filter(|(_, l)| is_ancestor(tree, node, link_tip(l, side)))
        .map(|(i, _)| i)
        .collect()
}

/// Node of `to` whose branch splits off the same linked tips as the branch
/// above `node` in `from`, the tree on `from_side`. Rooting both trees on
/// these nodes gives them the same root. `None` when no branch of `to`
/// splits the linked tips that way.
pub fn matching_node(
    from: &Tree,
    to: &Tree,
    links: &[TipLink],
    from_side: Side,
    node: NodeId,
) -> Option<NodeId> {
    let to_side = from_side.other();
    let all: AHashSet<NodeId> = links.iter().map(|l| link_tip(l, to_side)).collect();
    let inside: AHashSet<NodeId> = links_under(from, links, from_side, node)
        .into_iter()
        .map(|i| link_tip(&links[i], to_side))
        .collect();
    if inside.is_empty() || inside.len() == all.len() {
        return None;
    }
    let outside: AHashSet<NodeId> = all.difference(&inside).copied().collect();
    [inside, outside]
        .iter()
        .find_map(|set| clade_of(to, set, &all))
}

fn link_tip(link: &TipLink, side: Side) -> NodeId {
    match side {
        Side::Left => link.left,
        Side::Right => link.right,
    }
}

// The clade of `tree` holding exactly the tips of `set` among `linked`,
// other than the root.
fn clade_of(tree: &Tree, set: &AHashSet<NodeId>, linked: &AHashSet<NodeId>) -> Option<NodeId> {
    let first = *set.iter().next()?;
    let mut current = Some(first);
    while let Some(id) = current {
        if set.iter().all(|&tip| is_ancestor(tree, id, tip)) {
            let below = linked
                .iter()
                .filter(|&&tip| is_ancestor(tree, id, tip))
                .count();
            return (below == set.len() && !tree.is_root(id)).then_some(id);
        }
        current = tree.parent(id);
    }
    None
}

/// Reorders clades of both trees so tip links cross less, keeping the
/// order with the fewest crossings. Returns the crossings left.
pub fn untangle(left: &mut TreeView, right: &mut TreeView, links: &[TipLink]) -> usize {
    let mut best = count_crossings(left, right, links);
    if best == 0 {
        return 0;
    }
    let mut best_orders = (child_orders(left.tree()), child_orders(right.tree()));
    let to_left: Vec<(NodeId, NodeId)> = links.iter().map(|l| (l.left, l.right)).collect();
    let to_right: Vec<(NodeId, NodeId)> = links.iter().map(|l| (l.right, l.left)).collect();
    for _ in 0..UNTANGLE_PASSES {
        let orders = barycenter_orders(right, left, &to_right);
        right.reorder_children(&orders);
        let orders = barycenter_orders(left, right, &to_left);
        left.reorder_children(&orders);
        let crossings = count_crossings(left, right, links);
        if crossings < best {
            best = crossings;
            best_orders = (child_orders(left.tree()), child_orders(right.tree()));
        }
        if best == 0 {
            break;
        }
    }
    left.reorder_children(&best_orders.0);
    right.reorder_children(&best_orders.1);
    best
}

/// Pairs of tip links that cross. Tips in folded clades count at the row of
/// the clade.
pub fn count_crossings(left: &TreeView, right: &TreeView, links: &[TipLink]) -> usize {
    let mut pairs: Vec<(f64, f64)> = links
        .iter()
        .map(|l| (visible_y(left, l.left), visible_y(right, l.right)))
        .collect();
    pairs.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)));
    let mut ys: Vec<f64> = pairs.into_iter().map(|(_, y)| y).collect();
    count_inversions(&mut ys)
}

/// Height in rows of `id`, or of the folded clade hiding it.
pub fn visible_y(view: &TreeView, id: NodeId) -> f64 {
    let mut current = Some(id);
    while let Some(node) = current {
        if let Some(y) = view.y(node) {
            return y;
        }
        current = view.tree().parent(node);
    }
    0.0
}

// Clade bits of one tree over link units.
struct SideBits {
    words: usize,
    units: usize,
    // Units below each node, `words` per node.
    inside: Vec<u64>,
    // Whether no unit is both below the node and elsewhere.
    clean: Vec<bool>,
    tips: Vec<usize>,
    // A tip of each unit.
    unit_tip: Vec<Option<NodeId>>,
}

impl SideBits {
    fn new(tree: &Tree, unit_of: &[Option<usize>], units: usize) -> Self {
        let words = units.div_ceil(64).max(1);
        let len = tree.len();
        let mut inside = vec![0u64; len * words];
        let mut tips = vec![0usize; len];
        let mut unit_tip = vec![None; units];
        for id in tree.postorder() {
            let i = id.index();
            if tree.is_leaf(id) {
                tips[i] = 1;
                if let Some(unit) = unit_of[i] {
                    inside[i * words + unit / 64] |= 1u64 << (unit % 64);
                    unit_tip[unit].get_or_insert(id);
                }
            }
            if let Some(parent) = tree.parent(id) {
                let p = parent.index();
                tips[p] += tips[i];
                for w in 0..words {
                    inside[p * words + w] |= inside[i * words + w];
                }
            }
        }
        // Units outside each node: those outside its parent plus those below
        // its sisters, from running ORs over the children both ways.
        let mut outside = vec![0u64; len * words];
        let mut clean = vec![true; len];
        for id in tree.preorder() {
            let children: Vec<NodeId> = tree.children(id).collect();
            let base = outside[id.index() * words..(id.index() + 1) * words].to_vec();
            let mut before = vec![base.clone(); children.len()];
            let mut acc = base;
            for (k, child) in children.iter().enumerate() {
                before[k].clone_from(&acc);
                let c = child.index();
                for w in 0..words {
                    acc[w] |= inside[c * words + w];
                }
            }
            let mut after = vec![0u64; words];
            for (k, child) in children.iter().enumerate().rev() {
                let c = child.index();
                for w in 0..words {
                    let out = before[k][w] | after[w];
                    outside[c * words + w] = out;
                    clean[c] &= out & inside[c * words + w] == 0;
                    after[w] |= inside[c * words + w];
                }
            }
        }
        Self {
            words,
            units,
            inside,
            clean,
            tips,
            unit_tip,
        }
    }

    fn inside(&self, id: NodeId) -> &[u64] {
        &self.inside[id.index() * self.words..(id.index() + 1) * self.words]
    }

    // Normalized split of `id`, if it is a clean, non-trivial one.
    fn split(&self, tree: &Tree, id: NodeId) -> Option<Vec<u64>> {
        if tree.is_root(id) || tree.is_leaf(id) || !self.clean[id.index()] {
            return None;
        }
        let mut bits = self.inside(id).to_vec();
        normalize_split(&mut bits, self.units);
        is_nontrivial(&bits, self.units).then_some(bits)
    }

    fn split_set(&self, tree: &Tree) -> AHashSet<Vec<u64>> {
        tree.preorder()
            .filter_map(|id| self.split(tree, id))
            .collect()
    }

    fn statuses(&self, tree: &Tree, other: &AHashSet<Vec<u64>>) -> Vec<CladeStatus> {
        let mut status = vec![CladeStatus::Shared; tree.len()];
        for id in tree.preorder() {
            if tree.is_root(id) || tree.is_leaf(id) {
                continue;
            }
            status[id.index()] = if !self.clean[id.index()] {
                CladeStatus::Conflict
            } else {
                match self.split(tree, id) {
                    None => CladeStatus::Shared,
                    Some(bits) if other.contains(&bits) => CladeStatus::Shared,
                    Some(bits) if other.iter().all(|o| are_compatible(&bits, o, self.units)) => {
                        CladeStatus::Unresolved
                    }
                    Some(_) => CladeStatus::Conflict,
                }
            };
        }
        status
    }

    // Smallest clade holding every unit in `set`.
    fn mrca(&self, tree: &Tree, set: &[u64]) -> Option<NodeId> {
        let first = (0..self.units).find(|&u| set[u / 64] & (1u64 << (u % 64)) != 0)?;
        let mut current = self.unit_tip[first];
        while let Some(id) = current {
            if is_subset(set, self.inside(id)) {
                return Some(id);
            }
            current = tree.parent(id);
        }
        None
    }

    // Units next to `id` once `moved` units are taken out: those below its
    // parent but not below it, going up while none are left.
    fn sister(&self, tree: &Tree, id: NodeId, moved: &[u64]) -> Vec<u64> {
        let own = self.inside(id);
        let mut current = tree.parent(id);
        while let Some(parent) = current {
            let set: Vec<u64> = self
                .inside(parent)
                .iter()
                .zip(own)
                .zip(moved)
                .map(|((p, o), m)| p & !o & !m)
                .collect();
            if set.iter().any(|&w| w != 0) {
                return set;
            }
            current = tree.parent(parent);
        }
        vec![0; self.words]
    }
}

// A clade in both trees, with what the viewed and the other tree put next
// to it.
struct Candidate {
    viewed: NodeId,
    other: NodeId,
    score: Option<(usize, usize)>,
}

// Conflict links on `viewed` against `other`.
fn conflict_links(
    viewed: &Tree,
    viewed_bits: &SideBits,
    other: &Tree,
    other_bits: &SideBits,
) -> Vec<ConflictLink> {
    // Highest node of each clean clade in the viewed tree, keyed by units.
    let mut clades: AHashMap<&[u64], NodeId> = AHashMap::new();
    for id in viewed.preorder() {
        if !viewed.is_root(id) && viewed_bits.clean[id.index()] {
            let bits = viewed_bits.inside(id);
            if bits.iter().any(|&w| w != 0) {
                clades.entry(bits).or_insert(id);
            }
        }
    }
    let mut candidates: Vec<Candidate> = other
        .preorder()
        .filter(|&id| !other.is_root(id) && other_bits.clean[id.index()])
        .filter_map(|id| {
            clades.get(other_bits.inside(id)).map(|&v| Candidate {
                viewed: v,
                other: id,
                score: None,
            })
        })
        .collect();
    let mut moved = vec![0u64; viewed_bits.words];
    let mut links = Vec::new();
    loop {
        for candidate in candidates.iter_mut() {
            candidate.score = move_score(viewed, viewed_bits, other, other_bits, candidate, &moved);
        }
        // Most changed neighbors first, then the smaller clade.
        let best = candidates
            .iter()
            .enumerate()
            .filter_map(|(k, c)| c.score.map(|(diff, size)| (k, diff, size)))
            .max_by(|a, b| a.1.cmp(&b.1).then(b.2.cmp(&a.2)).then(b.0.cmp(&a.0)));
        let Some((k, _, _)) = best else {
            break;
        };
        let candidate = candidates.swap_remove(k);
        let sister = other_bits.sister(other, candidate.other, &moved);
        if let Some(to) = viewed_bits.mrca(viewed, &sister) {
            links.push(ConflictLink {
                from: candidate.viewed,
                to,
                tips: viewed_bits.tips[candidate.viewed.index()],
            });
        }
        for (m, w) in moved.iter_mut().zip(viewed_bits.inside(candidate.viewed)) {
            *m |= w;
        }
        candidates.retain(|c| !is_subset(viewed_bits.inside(c.viewed), &moved));
    }
    links
}

// How far the neighbors of a clade differ between the trees, and its size,
// or `None` when it sits in the same place or moving it shows nothing.
fn move_score(
    viewed: &Tree,
    viewed_bits: &SideBits,
    other: &Tree,
    other_bits: &SideBits,
    candidate: &Candidate,
    moved: &[u64],
) -> Option<(usize, usize)> {
    let own = viewed_bits.inside(candidate.viewed);
    if is_subset(own, moved) {
        return None;
    }
    let in_viewed = viewed_bits.sister(viewed, candidate.viewed, moved);
    let in_other = other_bits.sister(other, candidate.other, moved);
    if in_viewed == in_other || in_other.iter().all(|&w| w == 0) {
        return None;
    }
    // A target above the clade itself only says other clades moved away.
    let to = viewed_bits.mrca(viewed, &in_other)?;
    if is_ancestor(viewed, to, candidate.viewed) {
        return None;
    }
    let diff: usize = in_viewed
        .iter()
        .zip(&in_other)
        .map(|(a, b)| (a ^ b).count_ones() as usize)
        .sum();
    Some((diff, popcount(own)))
}

// Tip names to their nodes; the first tip wins when names repeat.
fn tip_index(tree: &Tree) -> AHashMap<&str, NodeId> {
    let mut index = AHashMap::new();
    for id in tree.leaves() {
        if let Some(name) = tree.label(id) {
            index.entry(name).or_insert(id);
        }
    }
    index
}

// Groups linked tips into units, joined through shared links. Returns the
// unit of every node on each side and the number of units.
fn link_units(left: &Tree, right: &Tree, links: &[TipLink]) -> ([Vec<Option<usize>>; 2], usize) {
    let offset = left.len();
    let mut parent: Vec<usize> = (0..offset + right.len()).collect();
    for link in links {
        let a = find(&mut parent, link.left.index());
        let b = find(&mut parent, offset + link.right.index());
        if a != b {
            parent[a] = b;
        }
    }
    let mut unit_ids = AHashMap::new();
    let mut unit_of = [vec![None; left.len()], vec![None; right.len()]];
    for link in links {
        for (side, node) in [(0, link.left.index()), (1, offset + link.right.index())] {
            let root = find(&mut parent, node);
            let next = unit_ids.len();
            let unit = *unit_ids.entry(root).or_insert(next);
            let index = if side == 0 { node } else { node - offset };
            unit_of[side][index] = Some(unit);
        }
    }
    (unit_of, unit_ids.len())
}

fn find(parent: &mut [usize], mut i: usize) -> usize {
    while parent[i] != i {
        parent[i] = parent[parent[i]];
        i = parent[i];
    }
    i
}

fn is_subset(a: &[u64], b: &[u64]) -> bool {
    a.iter().zip(b).all(|(x, y)| x & !y == 0)
}

// Whether `a` is `b` or above it.
fn is_ancestor(tree: &Tree, a: NodeId, b: NodeId) -> bool {
    let mut current = Some(b);
    while let Some(id) = current {
        if id == a {
            return true;
        }
        current = tree.parent(id);
    }
    false
}

fn child_orders(tree: &Tree) -> Vec<(NodeId, Vec<NodeId>)> {
    tree.preorder()
        .filter(|&id| tree.child_count(id) > 1)
        .map(|id| (id, tree.children(id).collect()))
        .collect()
}

// Orders children of `target` by the mean row of the tips they link to in
// `fixed`. Clades without links stay after the clade before them.
fn barycenter_orders(
    target: &TreeView,
    fixed: &TreeView,
    links: &[(NodeId, NodeId)],
) -> Vec<(NodeId, Vec<NodeId>)> {
    let tree = target.tree();
    let mut sum = vec![0.0; tree.len()];
    let mut count = vec![0u32; tree.len()];
    for &(tip, other) in links {
        sum[tip.index()] += visible_y(fixed, other);
        count[tip.index()] += 1;
    }
    for id in tree.postorder() {
        if let Some(parent) = tree.parent(id) {
            sum[parent.index()] += sum[id.index()];
            count[parent.index()] += count[id.index()];
        }
    }
    let mut orders = Vec::new();
    for id in tree.preorder() {
        if tree.child_count(id) < 2 {
            continue;
        }
        let children: Vec<NodeId> = tree.children(id).collect();
        let mut last = f64::NEG_INFINITY;
        let mut keyed: Vec<(f64, NodeId)> = children
            .iter()
            .map(|&c| {
                if count[c.index()] > 0 {
                    last = sum[c.index()] / count[c.index()] as f64;
                }
                (last, c)
            })
            .collect();
        keyed.sort_by(|a, b| a.0.total_cmp(&b.0));
        let sorted: Vec<NodeId> = keyed.into_iter().map(|(_, c)| c).collect();
        if sorted != children {
            orders.push((id, sorted));
        }
    }
    orders
}

// Pairs out of order in `values`, by merge sort.
fn count_inversions(values: &mut [f64]) -> usize {
    let len = values.len();
    if len < 2 {
        return 0;
    }
    let mid = len / 2;
    let mut count = count_inversions(&mut values[..mid]) + count_inversions(&mut values[mid..]);
    let mut merged = Vec::with_capacity(len);
    let (mut i, mut j) = (0, mid);
    while i < mid && j < len {
        if values[j] < values[i] {
            count += mid - i;
            merged.push(values[j]);
            j += 1;
        } else {
            merged.push(values[i]);
            i += 1;
        }
    }
    merged.extend_from_slice(&values[i..mid]);
    merged.extend_from_slice(&values[j..]);
    values.copy_from_slice(&merged);
    count
}

#[cfg(test)]
mod test {
    use super::*;
    use crate::parser::tree::{TreeFmt, parse_tree_file, parse_tree_str};

    const DIR: &str = "../../tests/files/trees";

    fn open(name: &str) -> Tree {
        let path = Path::new(DIR).join(name);
        parse_tree_file(&path, TreeFmt::Newick).expect("Failed reading test tree")
    }

    fn tip(tree: &Tree, name: &str) -> NodeId {
        tree.leaves()
            .find(|&id| tree.label(id) == Some(name))
            .expect("Failed finding tip")
    }

    fn mrca_of(tree: &Tree, names: &[&str]) -> NodeId {
        let mut id = tip(tree, names[0]);
        loop {
            let below: Vec<&str> = tree
                .leaves()
                .filter(|&t| is_ancestor(tree, id, t))
                .filter_map(|t| tree.label(t))
                .collect();
            if names.iter().all(|n| below.contains(n)) {
                return id;
            }
            id = tree.parent(id).expect("Failed finding clade");
        }
    }

    fn names(tree: &Tree, id: NodeId) -> Vec<String> {
        let mut names: Vec<String> = tree
            .leaves()
            .filter(|&t| is_ancestor(tree, id, t))
            .filter_map(|t| tree.label(t).map(str::to_string))
            .collect();
        names.sort();
        names
    }

    #[test]
    fn test_identical_trees_share_everything() {
        let left = open("compare_left.nwk");
        let right = open("compare_left.nwk");
        let cmp =
            TreeComparison::new(&left, &right, &TipAssociation::identical(&left, &right)).unwrap();
        assert_eq!(cmp.links().len(), 6);
        assert_eq!(cmp.rf().0, 0);
        assert!(
            cmp.statuses(Side::Left)
                .iter()
                .all(|s| *s == CladeStatus::Shared)
        );
        assert!(cmp.conflict_links(Side::Left).is_empty());
        assert!(cmp.conflict_links(Side::Right).is_empty());
    }

    #[test]
    fn test_one_move_gives_one_link() {
        let left = open("compare_left.nwk");
        let right = open("compare_right.nwk");
        let cmp =
            TreeComparison::new(&left, &right, &TipAssociation::identical(&left, &right)).unwrap();
        // (A,B,C) and (D,E) are left only; (C,D) and (C,D,E) right only.
        assert_eq!(cmp.rf(), (4, 6));
        let abc = mrca_of(&left, &["A", "C"]);
        assert_eq!(cmp.status(Side::Left, abc), CladeStatus::Conflict);
        let ab = mrca_of(&left, &["A", "B"]);
        assert_eq!(cmp.status(Side::Left, ab), CladeStatus::Shared);

        let arcs = cmp.conflict_links(Side::Left);
        assert_eq!(arcs.len(), 1);
        assert_eq!(names(&left, arcs[0].from), vec!["C"]);
        assert_eq!(names(&left, arcs[0].to), vec!["D"]);

        let arcs = cmp.conflict_links(Side::Right);
        assert_eq!(arcs.len(), 1);
        assert_eq!(names(&right, arcs[0].from), vec!["C"]);
        assert_eq!(names(&right, arcs[0].to), vec!["A", "B"]);
    }

    #[test]
    fn test_link_status_marks_moved_tips() {
        let left = open("compare_left.nwk");
        let right = open("compare_right.nwk");
        let cmp =
            TreeComparison::new(&left, &right, &TipAssociation::identical(&left, &right)).unwrap();
        let status = cmp.link_status(&left, &right);
        let moved: Vec<&str> = cmp
            .links()
            .iter()
            .zip(&status)
            .filter(|(_, s)| **s == LinkStatus::Moved)
            .filter_map(|(l, _)| left.label(l.left))
            .collect();
        assert_eq!(moved, vec!["C"]);
    }

    #[test]
    fn test_links_under_clade() {
        let left = open("compare_left.nwk");
        let right = open("compare_right.nwk");
        let cmp =
            TreeComparison::new(&left, &right, &TipAssociation::identical(&left, &right)).unwrap();
        let ab = mrca_of(&left, &["A", "B"]);
        let mut under: Vec<&str> = links_under(&left, cmp.links(), Side::Left, ab)
            .into_iter()
            .filter_map(|i| left.label(cmp.links()[i].left))
            .collect();
        under.sort();
        assert_eq!(under, vec!["A", "B"]);
    }

    #[test]
    fn test_matching_node() {
        let left = open("compare_left.nwk");
        let right = open("compare_right.nwk");
        let cmp =
            TreeComparison::new(&left, &right, &TipAssociation::identical(&left, &right)).unwrap();
        let links = cmp.links();
        let ab = mrca_of(&left, &["A", "B"]);
        let found = matching_node(&left, &right, links, Side::Left, ab).unwrap();
        assert_eq!(names(&right, found), vec!["A", "B"]);
        let c = tip(&left, "C");
        let found = matching_node(&left, &right, links, Side::Left, c).unwrap();
        assert_eq!(names(&right, found), vec!["C"]);
        // A, B, and C share no branch in the right tree.
        let abc = mrca_of(&left, &["A", "C"]);
        assert_eq!(matching_node(&left, &right, links, Side::Left, abc), None);
        // The root splits off nothing.
        assert_eq!(
            matching_node(&left, &right, links, Side::Left, left.root()),
            None
        );
    }

    #[test]
    fn test_matching_node_across_root() {
        let left = parse_tree_str("((A,B),(C,D));").unwrap();
        let right = parse_tree_str("(A,(B,(C,D)));").unwrap();
        let cmp =
            TreeComparison::new(&left, &right, &TipAssociation::identical(&left, &right)).unwrap();
        let ab = mrca_of(&left, &["A", "B"]);
        let found = matching_node(&left, &right, cmp.links(), Side::Left, ab).unwrap();
        assert_eq!(names(&right, found), vec!["C", "D"]);
        let found = matching_node(&right, &left, cmp.links(), Side::Right, found).unwrap();
        assert!(names(&left, found) == vec!["A", "B"] || names(&left, found) == vec!["C", "D"]);
    }

    #[test]
    fn test_polytomy_is_unresolved() {
        let left = parse_tree_str("(((A,B),C),D,E);").unwrap();
        let right = parse_tree_str("((A,B,C),D,E);").unwrap();
        let cmp =
            TreeComparison::new(&left, &right, &TipAssociation::identical(&left, &right)).unwrap();
        let ab = mrca_of(&left, &["A", "B"]);
        assert_eq!(cmp.status(Side::Left, ab), CladeStatus::Unresolved);
        assert!(cmp.conflict_links(Side::Left).is_empty());
    }

    #[test]
    fn test_status_ignores_root() {
        let left = open("compare_left.nwk");
        let right = open("compare_right.nwk");
        let mut view = TreeView::new(left.clone());
        view.root_on(tip(view.tree(), "F")).unwrap();
        let assoc = TipAssociation::identical(&left, &right);
        let before = TreeComparison::new(&left, &right, &assoc).unwrap();
        let after = TreeComparison::new(view.tree(), &right, &assoc).unwrap();
        assert_eq!(before.rf(), after.rf());
        let ab = mrca_of(view.tree(), &["A", "B"]);
        assert_eq!(after.status(Side::Left, ab), CladeStatus::Shared);
    }

    #[test]
    fn test_associations_from_file() {
        let hosts = open("host_parasite_hosts.nwk");
        let parasites = open("host_parasite_parasites.nwk");
        let path = Path::new(DIR).join("host_parasite.csv");
        let assoc = TipAssociation::from_file(&path).unwrap();
        let cmp = TreeComparison::new(&hosts, &parasites, &assoc).unwrap();
        assert_eq!(cmp.links().len(), assoc.pairs().len() - 1);
        assert_eq!(cmp.unmatched(), 1);
        assert_eq!(cmp.unlinked(Side::Left), 1);
        // H1 links to P1 and P2, so the three count as one unit.
        assert_eq!(cmp.units(), 4);
        let h3_h4 = mrca_of(&hosts, &["H3", "H4"]);
        assert_eq!(cmp.status(Side::Left, h3_h4), CladeStatus::Shared);
    }

    #[test]
    fn test_no_links_fails() {
        let left = parse_tree_str("((A,B),C);").unwrap();
        let right = parse_tree_str("((X,Y),Z);").unwrap();
        let assoc = TipAssociation::identical(&left, &right);
        assert!(TreeComparison::new(&left, &right, &assoc).is_err());
    }

    #[test]
    fn test_untangle_mirror_order() {
        let left = parse_tree_str("((A,B),(C,(D,E)));").unwrap();
        let right = parse_tree_str("(((E,D),C),(B,A));").unwrap();
        let assoc = TipAssociation::identical(&left, &right);
        let cmp = TreeComparison::new(&left, &right, &assoc).unwrap();
        let mut left = TreeView::new(left);
        let mut right = TreeView::new(right);
        let before = count_crossings(&left, &right, cmp.links());
        assert!(before > 0);
        assert_eq!(untangle(&mut left, &mut right, cmp.links()), 0);
        assert_eq!(count_crossings(&left, &right, cmp.links()), 0);
    }

    #[test]
    fn test_untangle_never_worse() {
        let left = open("compare_left.nwk");
        let right = open("compare_right.nwk");
        let assoc = TipAssociation::identical(&left, &right);
        let cmp = TreeComparison::new(&left, &right, &assoc).unwrap();
        let mut left = TreeView::new(left);
        let mut right = TreeView::new(right);
        let before = count_crossings(&left, &right, cmp.links());
        let after = untangle(&mut left, &mut right, cmp.links());
        assert!(after <= before);
        assert_eq!(after, count_crossings(&left, &right, cmp.links()));
    }

    #[test]
    fn test_crossings_with_folded_clade() {
        let left = parse_tree_str("((A,B),C);").unwrap();
        let right = parse_tree_str("((B,A),C);").unwrap();
        let assoc = TipAssociation::identical(&left, &right);
        let cmp = TreeComparison::new(&left, &right, &assoc).unwrap();
        let mut left = TreeView::new(left);
        let right = TreeView::new(right);
        assert_eq!(count_crossings(&left, &right, cmp.links()), 1);
        let ab = left.tree().parent(left.row_node(0)).unwrap();
        left.toggle_fold(ab);
        assert_eq!(count_crossings(&left, &right, cmp.links()), 0);
    }

    #[test]
    fn test_count_inversions() {
        assert_eq!(count_inversions(&mut [1.0, 2.0, 3.0]), 0);
        assert_eq!(count_inversions(&mut [3.0, 2.0, 1.0]), 3);
        assert_eq!(count_inversions(&mut [1.0, 1.0, 0.0]), 2);
    }
}
