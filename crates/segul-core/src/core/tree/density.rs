//! Density trees: many trees from one file placed on shared tip rows, so a
//! viewer can draw them over each other, as DensiTree does.
//!
//! Every kept tree shares one tip order. A tip sits on its row, and an
//! internal node halfway between its children's rows. Across the tree, nodes
//! sit at their distance from the root, or, for time trees, at their age with
//! the tips lined up on the right. Trees are ranked by how often their rooted
//! topology occurs, and the most common topology gives a summary tree with
//! the mean position of each node.

use std::path::Path;

use ahash::AHashMap;
use anyhow::{Context, Result, bail};
use rayon::prelude::*;

use crate::core::tree::summary::engine::compute_burnin_skip;
use crate::core::tree::summary::{BurninSpec, TreeSubsample};
use crate::core::tree::view::count_trees;
use crate::parser::tree::{NodeId, ParseOptions, Tree, TreeFmt, TreeReader};

/// Most trees scored when reducing crossings, spread over the kept trees.
const CROSSING_TREES: usize = 200;

/// Most greedy passes over the clades when reducing crossings.
const CROSSING_PASSES: usize = 3;

/// Parent index of a root in [`DensityTree::parents`].
pub const DENSITY_ROOT: u32 = u32::MAX;

/// Where trees line up across.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DensityAlign {
    /// Tips for time trees, the root for others.
    #[default]
    Auto,
    /// Tips on the right; roots fall where their ages put them.
    Tips,
    /// Roots on the left; tips fall where branch lengths put them.
    Root,
}

/// Which tree sets the tip order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DensityOrder {
    /// The first tree with the most common topology.
    #[default]
    TopTopology,
    /// The first kept tree.
    FirstTree,
    /// The most common topology with clades flipped so lines across the
    /// drawn trees travel less up and down, which crosses fewer of them.
    FewerCrossings,
}

/// Which trees a density tree draws and how it places them.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DensityOptions {
    /// Trees left out from the start of the file.
    pub burnin: BurninSpec,
    /// Trees kept after burn-in.
    pub subsample: TreeSubsample,
    /// Most trees kept, spread evenly over the rest.
    pub max_trees: usize,
    pub align: DensityAlign,
    pub order: DensityOrder,
}

impl Default for DensityOptions {
    fn default() -> Self {
        Self {
            burnin: BurninSpec::default(),
            subsample: TreeSubsample::None,
            max_trees: 1000,
            align: DensityAlign::Auto,
            order: DensityOrder::TopTopology,
        }
    }
}

/// One tree placed on the shared tip rows.
#[derive(Debug, Clone, PartialEq)]
pub struct DensityTree {
    /// Node positions in preorder: across (`0` to [`DensityLayout::x_max`])
    /// and the row (`0` to tips − 1).
    pub points: Vec<(f32, f32)>,
    /// Index of each point's parent, or [`DENSITY_ROOT`].
    pub parents: Vec<u32>,
    /// Rank of the tree's topology: 0 for the most common.
    pub topology: usize,
    /// Position of the tree in the file, counting from 0.
    pub index: usize,
}

/// Kept trees of a file on shared tip rows.
#[derive(Debug, Clone, PartialEq)]
pub struct DensityLayout {
    /// Tip names, one per row from the top.
    pub tips: Vec<String>,
    pub trees: Vec<DensityTree>,
    /// The most common topology at the mean node positions of its trees.
    pub summary: DensityTree,
    /// Share of kept trees with each topology, most common first.
    pub topologies: Vec<f64>,
    /// Trees in the file.
    pub total_trees: usize,
    /// Trees left out as burn-in.
    pub burnin_trees: usize,
    /// Largest position across.
    pub x_max: f64,
    /// Whether trees are dated: every tree has node heights, or is
    /// ultrametric.
    pub is_time: bool,
    /// Whether tips line up on the right.
    pub is_tip_aligned: bool,
}

/// Reads the trees in `path` and places them on shared tip rows. Fails when
/// no trees remain or when trees have different tips.
pub fn density_layout(
    path: &Path,
    fmt: TreeFmt,
    options: &DensityOptions,
) -> Result<DensityLayout> {
    options.subsample.validate()?;
    if options.max_trees == 0 {
        bail!("Keep at least one tree");
    }
    let total_trees = count_trees(path, fmt)?;
    if total_trees == 0 {
        bail!("Failed finding trees in {}", path.display());
    }
    let skip = compute_burnin_skip(total_trees, options.burnin)?;
    let kept = kept_indices(total_trees - skip, options);
    let mut reader = TreeReader::open(path, fmt, ParseOptions::default())?;
    if skip > 0 {
        reader.skip_trees(skip)?;
    }
    let mut trees: Vec<(usize, Tree)> = Vec::with_capacity(kept.len());
    let mut next = kept.iter().peekable();
    for (i, tree) in reader.enumerate() {
        let Some(&&want) = next.peek() else {
            break;
        };
        let tree = tree?;
        if i == want {
            trees.push((skip + i, tree));
            next.next();
        }
    }
    if trees.is_empty() {
        bail!("No trees remain after burn-in");
    }
    DensityBuilder::new(&trees)?.build(options, total_trees, skip)
}

// Positions among the trees left after burn-in that are kept: the
// subsample, then at most `max_trees` spread evenly.
fn kept_indices(retained: usize, options: &DensityOptions) -> Vec<usize> {
    let sampled: Vec<usize> = (0..retained)
        .filter(|&i| options.subsample.keeps(i, retained))
        .collect();
    let cap = TreeSubsample::Count(options.max_trees);
    let count = sampled.len();
    sampled
        .into_iter()
        .enumerate()
        .filter(|&(j, _)| cap.keeps(j, count))
        .map(|(_, i)| i)
        .collect()
}

// Trees with a topology, and the position of the first one.
type TopologyCount = (usize, usize);

// A tree's clades as tip bitsets, keyed to its nodes.
struct TreeClades {
    // Bits of every node, tips included, by node index.
    bits: Vec<Vec<u64>>,
    // Sorted bits of internal nodes, the rooted topology.
    topology: Vec<Vec<u64>>,
}

struct DensityBuilder<'a> {
    trees: &'a [(usize, Tree)],
    taxa: AHashMap<&'a str, usize>,
    names: Vec<&'a str>,
    clades: Vec<TreeClades>,
}

impl<'a> DensityBuilder<'a> {
    fn new(trees: &'a [(usize, Tree)]) -> Result<Self> {
        let first = &trees[0].1;
        let names: Vec<&str> = first
            .leaves()
            .map(|id| first.label(id).filter(|l| !l.is_empty()))
            .collect::<Option<_>>()
            .context("Every tip needs a name")?;
        let taxa: AHashMap<&str, usize> = names.iter().enumerate().map(|(i, &n)| (n, i)).collect();
        if taxa.len() != names.len() {
            bail!("Tip names must be unique");
        }
        let clades = trees
            .par_iter()
            .map(|(_, tree)| tree_clades(tree, &taxa))
            .collect::<Result<Vec<_>>>()?;
        Ok(Self {
            trees,
            taxa,
            names,
            clades,
        })
    }

    fn build(
        &self,
        options: &DensityOptions,
        total_trees: usize,
        skip: usize,
    ) -> Result<DensityLayout> {
        let (ranks, topologies) = self.rank_topologies();
        let top = ranks.iter().position(|&r| r == 0).unwrap_or(0);
        let rows = match options.order {
            DensityOrder::TopTopology => self.tip_rows(top),
            DensityOrder::FirstTree => self.tip_rows(0),
            DensityOrder::FewerCrossings => self.uncrossed_rows(top),
        };
        let heights: Option<Vec<Vec<f64>>> = self
            .trees
            .par_iter()
            .map(|(_, t)| node_heights(t))
            .collect();
        let depths: Vec<Vec<f64>> = self.trees.par_iter().map(|(_, t)| node_depths(t)).collect();
        let is_time = heights.is_some()
            || depths
                .iter()
                .zip(self.trees)
                .all(|(d, (_, t))| is_ultrametric(t, d));
        let is_tip_aligned = match options.align {
            DensityAlign::Auto => is_time,
            DensityAlign::Tips => true,
            DensityAlign::Root => false,
        };
        // Ages: heights when every tree has them, else depth back from the
        // farthest tip.
        let across: Vec<Vec<f64>> = if is_tip_aligned {
            let ages: Vec<Vec<f64>> = heights.unwrap_or_else(|| {
                depths
                    .iter()
                    .map(|d| {
                        let far = d.iter().copied().fold(0.0, f64::max);
                        d.iter().map(|x| far - x).collect()
                    })
                    .collect()
            });
            let oldest = ages.iter().flatten().copied().fold(0.0, f64::max);
            ages.into_iter()
                .map(|a| a.into_iter().map(|age| oldest - age).collect())
                .collect()
        } else {
            depths
        };
        let x_max = across.iter().flatten().copied().fold(0.0, f64::max);
        let trees: Vec<DensityTree> = self
            .trees
            .par_iter()
            .zip(across.par_iter())
            .zip(ranks.par_iter())
            .map(|((&(index, ref tree), x), &topology)| {
                let (points, parents) = place(tree, &rows, &self.taxa, |id| x[id.index()]);
                DensityTree {
                    points,
                    parents,
                    topology,
                    index,
                }
            })
            .collect();
        let summary = self.summary_tree(&ranks, &across, &rows);
        Ok(DensityLayout {
            tips: self.tip_names(&rows),
            trees,
            summary,
            topologies,
            total_trees,
            burnin_trees: skip,
            x_max,
            is_time,
            is_tip_aligned,
        })
    }

    // Rank of each tree's topology, and the share of each rank.
    fn rank_topologies(&self) -> (Vec<usize>, Vec<f64>) {
        // Trees with each topology, and the first of them.
        let mut counts: AHashMap<&[Vec<u64>], TopologyCount> = AHashMap::new();
        for (i, clades) in self.clades.iter().enumerate() {
            counts.entry(clades.topology.as_slice()).or_insert((0, i)).0 += 1;
        }
        // Most common first; ties keep file order.
        let mut ordered: Vec<(&[Vec<u64>], TopologyCount)> = counts.into_iter().collect();
        ordered.sort_by(|a, b| b.1.0.cmp(&a.1.0).then(a.1.1.cmp(&b.1.1)));
        let rank_of: AHashMap<&[Vec<u64>], usize> = ordered
            .iter()
            .enumerate()
            .map(|(r, (k, _))| (*k, r))
            .collect();
        let total = self.clades.len() as f64;
        let ranks = self
            .clades
            .iter()
            .map(|c| rank_of[c.topology.as_slice()])
            .collect();
        let shares = ordered
            .iter()
            .map(|(_, (n, _))| *n as f64 / total)
            .collect();
        (ranks, shares)
    }

    // Row of each taxon: tips of the tree at `tree` in order, with smaller
    // clades first.
    fn tip_rows(&self, tree: usize) -> Vec<usize> {
        let tree_ref = &self.trees[tree].1;
        let bits = &self.clades[tree].bits;
        let mut rows = vec![0; self.names.len()];
        let mut next = 0;
        let mut stack = vec![tree_ref.root()];
        while let Some(id) = stack.pop() {
            if tree_ref.is_leaf(id) {
                if let Some(&taxon) = tree_ref.label(id).and_then(|l| self.taxa.get(l)) {
                    rows[taxon] = next;
                    next += 1;
                }
                continue;
            }
            let mut children: Vec<NodeId> = tree_ref.children(id).collect();
            children.sort_by_key(|c| popcount(&bits[c.index()]));
            // Last pushed comes out first.
            stack.extend(children.into_iter().rev());
        }
        rows
    }

    // Rows from the tree at `tree`, with each clade flipped when that
    // shortens the vertical travel of lines summed over up to
    // `CROSSING_TREES` trees. Greedy passes stop once no flip helps.
    fn uncrossed_rows(&self, tree: usize) -> Vec<usize> {
        let tree_ref = &self.trees[tree].1;
        let bits = &self.clades[tree].bits;
        // Child order of each node, starting with smaller clades first.
        let mut children: Vec<Vec<NodeId>> = vec![Vec::new(); tree_ref.len()];
        for id in tree_ref.preorder() {
            let mut c: Vec<NodeId> = tree_ref.children(id).collect();
            c.sort_by_key(|c| popcount(&bits[c.index()]));
            children[id.index()] = c;
        }
        let step = self.trees.len().div_ceil(CROSSING_TREES).max(1);
        let scored: Vec<usize> = (0..self.trees.len()).step_by(step).collect();
        let mut rows = self.rows_from(tree_ref, &children);
        let mut best = self.travel(&rows, &scored);
        let internal: Vec<NodeId> = tree_ref
            .postorder()
            .filter(|&id| children[id.index()].len() > 1)
            .collect();
        for _ in 0..CROSSING_PASSES {
            let mut improved = false;
            for &id in &internal {
                children[id.index()].reverse();
                let trial = self.rows_from(tree_ref, &children);
                let score = self.travel(&trial, &scored);
                if score + 1e-9 < best {
                    best = score;
                    rows = trial;
                    improved = true;
                } else {
                    children[id.index()].reverse();
                }
            }
            if !improved {
                break;
            }
        }
        rows
    }

    // Row of each taxon from a depth-first walk with `children` orders.
    fn rows_from(&self, tree: &Tree, children: &[Vec<NodeId>]) -> Vec<usize> {
        let mut rows = vec![0; self.names.len()];
        let mut next = 0;
        let mut stack = vec![tree.root()];
        while let Some(id) = stack.pop() {
            if tree.is_leaf(id) {
                if let Some(&taxon) = tree.label(id).and_then(|l| self.taxa.get(l)) {
                    rows[taxon] = next;
                    next += 1;
                }
                continue;
            }
            stack.extend(children[id.index()].iter().rev());
        }
        rows
    }

    // Vertical distance lines travel from parents to children, summed over
    // the trees at `scored` with tips on `rows`.
    fn travel(&self, rows: &[usize], scored: &[usize]) -> f64 {
        scored
            .par_iter()
            .map(|&i| {
                let tree = &self.trees[i].1;
                let mut ys = vec![0.0f64; tree.len()];
                let mut total = 0.0;
                for id in tree.postorder() {
                    if tree.is_leaf(id) {
                        ys[id.index()] = tree
                            .label(id)
                            .and_then(|l| self.taxa.get(l))
                            .map_or(0.0, |&t| rows[t] as f64);
                        continue;
                    }
                    let (sum, n) = tree
                        .children(id)
                        .fold((0.0, 0usize), |(s, n), c| (s + ys[c.index()], n + 1));
                    let y = sum / n.max(1) as f64;
                    total += tree
                        .children(id)
                        .map(|c| (ys[c.index()] - y).abs())
                        .sum::<f64>();
                    ys[id.index()] = y;
                }
                total
            })
            .sum()
    }

    fn tip_names(&self, rows: &[usize]) -> Vec<String> {
        let mut tips = vec![String::new(); rows.len()];
        for (taxon, &row) in rows.iter().enumerate() {
            tips[row] = self.names[taxon].to_string();
        }
        tips
    }

    // The first tree of the most common topology, with each node at the
    // mean position of the same clade in every tree of that topology.
    fn summary_tree(&self, ranks: &[usize], across: &[Vec<f64>], rows: &[usize]) -> DensityTree {
        let top: Vec<usize> = (0..ranks.len()).filter(|&i| ranks[i] == 0).collect();
        let mut sums: AHashMap<&[u64], f64> = AHashMap::new();
        for &i in &top {
            let tree = &self.trees[i].1;
            for id in tree.preorder() {
                *sums
                    .entry(self.clades[i].bits[id.index()].as_slice())
                    .or_insert(0.0) += across[i][id.index()];
            }
        }
        let first = top[0];
        let n = top.len() as f64;
        let bits = &self.clades[first].bits;
        let (index, ref tree) = self.trees[first];
        let (points, parents) = place(tree, rows, &self.taxa, |id| {
            sums.get(bits[id.index()].as_slice()).map_or(0.0, |s| s / n)
        });
        DensityTree {
            points,
            parents,
            topology: 0,
            index,
        }
    }
}

// Tip bitsets of every node of `tree`, and its sorted internal clades.
fn tree_clades(tree: &Tree, taxa: &AHashMap<&str, usize>) -> Result<TreeClades> {
    let words = taxa.len().div_ceil(64);
    let mut bits = vec![Vec::new(); tree.len()];
    let mut tips = 0;
    for id in tree.postorder() {
        let mut node = vec![0u64; words];
        if tree.is_leaf(id) {
            let taxon = tree
                .label(id)
                .and_then(|l| taxa.get(l))
                .context("Trees need the same tips")?;
            node[taxon / 64] |= 1 << (taxon % 64);
            tips += 1;
        } else {
            for child in tree.children(id) {
                for (w, b) in node.iter_mut().zip(&bits[child.index()]) {
                    *w |= b;
                }
            }
        }
        bits[id.index()] = node;
    }
    if tips != taxa.len() {
        bail!("Trees need the same tips");
    }
    let mut topology: Vec<Vec<u64>> = tree
        .preorder()
        .filter(|&id| !tree.is_leaf(id))
        .map(|id| bits[id.index()].clone())
        .collect();
    topology.sort_unstable();
    Ok(TreeClades { bits, topology })
}

// Points of `tree` in preorder at `x` across, with tips on their rows and
// internal nodes halfway between their children.
fn place(
    tree: &Tree,
    rows: &[usize],
    taxa: &AHashMap<&str, usize>,
    x: impl Fn(NodeId) -> f64,
) -> (Vec<(f32, f32)>, Vec<u32>) {
    let mut ys = vec![0.0f64; tree.len()];
    for id in tree.postorder() {
        ys[id.index()] = if tree.is_leaf(id) {
            tree.label(id)
                .and_then(|l| taxa.get(l))
                .map_or(0.0, |&t| rows[t] as f64)
        } else {
            let (sum, n) = tree
                .children(id)
                .fold((0.0, 0usize), |(s, n), c| (s + ys[c.index()], n + 1));
            sum / n.max(1) as f64
        };
    }
    let mut points = Vec::with_capacity(tree.len());
    let mut parents = Vec::with_capacity(tree.len());
    let mut point_of = vec![DENSITY_ROOT; tree.len()];
    for id in tree.preorder() {
        point_of[id.index()] = points.len() as u32;
        parents.push(
            tree.parent(id)
                .map_or(DENSITY_ROOT, |p| point_of[p.index()]),
        );
        points.push((x(id) as f32, ys[id.index()] as f32));
    }
    (points, parents)
}

// Node ages from `height` annotations, tips without one at 0. `None` unless
// every internal node has one.
fn node_heights(tree: &Tree) -> Option<Vec<f64>> {
    let mut heights = vec![0.0; tree.len()];
    for id in tree.preorder() {
        match tree.annotation_number(id, "height") {
            Some(h) => heights[id.index()] = h,
            None if tree.is_leaf(id) => (),
            None => return None,
        }
    }
    Some(heights)
}

// Distance of each node from the root. Trees without branch lengths count
// one step per node.
fn node_depths(tree: &Tree) -> Vec<f64> {
    let has_lengths = tree.preorder().any(|id| tree.branch_length(id).is_some());
    let mut depths = vec![0.0; tree.len()];
    for id in tree.preorder() {
        if let Some(parent) = tree.parent(id) {
            let step = if has_lengths {
                tree.branch_length(id).unwrap_or(0.0)
            } else {
                1.0
            };
            depths[id.index()] = depths[parent.index()] + step;
        }
    }
    depths
}

// Whether every tip of `tree` lies at the same depth, within a small share
// of the deepest one.
fn is_ultrametric(tree: &Tree, depths: &[f64]) -> bool {
    let (low, high) = tree
        .leaves()
        .map(|id| depths[id.index()])
        .fold((f64::MAX, 0.0f64), |(lo, hi), d| (lo.min(d), hi.max(d)));
    high > 0.0 && (high - low) <= high * 1e-4
}

fn popcount(bits: &[u64]) -> u32 {
    bits.iter().map(|w| w.count_ones()).sum()
}

#[cfg(test)]
mod test {
    use super::*;

    fn fixture(name: &str) -> std::path::PathBuf {
        Path::new("../../tests/files/trees").join(name)
    }

    #[test]
    fn test_density_ranks_and_rows() {
        let layout = density_layout(
            &fixture("posterior_beast.trees"),
            TreeFmt::Auto,
            &DensityOptions::default(),
        )
        .expect("Failed laying out trees");
        assert_eq!(layout.total_trees, 10);
        assert_eq!(layout.trees.len(), 10);
        assert_eq!(layout.tips.len(), 4);
        // Five trees share the most common topology, then two, two, one.
        assert_eq!(layout.topologies, vec![0.5, 0.2, 0.2, 0.1]);
        assert_eq!(layout.trees[2].topology, 0);
        assert_eq!(layout.trees[9].topology, 3);
        for tree in &layout.trees {
            assert_eq!(tree.parents[0], DENSITY_ROOT);
            assert_eq!(tree.points.len(), 7);
            assert!(tree.points.iter().all(|&(x, y)| {
                (0.0..=layout.x_max as f32 + 1e-6).contains(&x) && (0.0..=3.0).contains(&y)
            }));
        }
        assert_eq!(layout.summary.points.len(), 7);
    }

    #[test]
    fn test_density_burnin_cap_and_alignment() {
        let options = DensityOptions {
            burnin: BurninSpec::Fraction(0.2),
            max_trees: 4,
            align: DensityAlign::Tips,
            ..DensityOptions::default()
        };
        let layout = density_layout(&fixture("posterior_beast.trees"), TreeFmt::Auto, &options)
            .expect("Failed laying out trees");
        assert_eq!(layout.burnin_trees, 2);
        assert_eq!(layout.trees.len(), 4);
        assert_eq!(layout.trees[0].index, 2);
        assert!(layout.is_tip_aligned);
        // Every tip ends at the right edge.
        let x_max = layout.x_max as f32;
        for tree in &layout.trees {
            let tips = (0..tree.points.len()).filter(|&i| !tree.parents.contains(&(i as u32)));
            for i in tips {
                assert!((tree.points[i].0 - x_max).abs() < 1e-5);
            }
        }
        // Rooted at the left, roots line up instead.
        let options = DensityOptions {
            align: DensityAlign::Root,
            ..options
        };
        let layout = density_layout(&fixture("posterior_beast.trees"), TreeFmt::Auto, &options)
            .expect("Failed laying out trees");
        assert!(layout.trees.iter().all(|t| t.points[0].0 == 0.0));
    }

    #[test]
    fn test_density_fewer_crossings() {
        let travel = |order| {
            let options = DensityOptions {
                order,
                ..DensityOptions::default()
            };
            let layout = density_layout(&fixture("posterior_beast.trees"), TreeFmt::Auto, &options)
                .expect("Failed laying out trees");
            layout
                .trees
                .iter()
                .map(|t| {
                    (1..t.points.len())
                        .map(|i| (t.points[i].1 - t.points[t.parents[i] as usize].1).abs())
                        .sum::<f32>()
                })
                .sum::<f32>()
        };
        assert!(travel(DensityOrder::FewerCrossings) <= travel(DensityOrder::TopTopology) + 1e-4);
    }

    #[test]
    fn test_density_needs_same_tips() {
        let error = density_layout(
            &fixture("gene_trees_partial.nwk"),
            TreeFmt::Auto,
            &DensityOptions::default(),
        )
        .expect_err("Trees with different tips should fail");
        assert!(error.to_string().contains("same tips"), "{error}");
    }
}
