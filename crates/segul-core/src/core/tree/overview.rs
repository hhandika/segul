//! Whole-tree summaries for viewer overviews: lineages through time, tip
//! depths, branch lengths, support, and node ages, with histograms and
//! density curves to draw them.
//!
//! Each summary walks the tree once. Folded clades still count, so the
//! plots describe the tree, not the rows on screen.

use crate::core::tree::view::{TreeScale, TreeView};
use crate::parser::tree::Tree;

/// What an overview plots.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverviewKind {
    /// Mean tip depth along the rows, from [`TreeView::overview`].
    Profile,
    /// Lineages through time, on a log scale.
    Lineages,
    /// Density of tip distances from the root.
    TipDepths,
    /// Histogram of branch lengths.
    BranchLengths,
    /// Histogram of support values.
    Support,
    /// Density of node ages in time trees.
    NodeAges,
}

impl OverviewKind {
    /// Short name for viewers.
    pub fn name(self) -> &'static str {
        match self {
            Self::Profile => "Tip depth along rows",
            Self::Lineages => "Lineages through time",
            Self::TipDepths => "Tip depth density",
            Self::BranchLengths => "Branch lengths",
            Self::Support => "Support",
            Self::NodeAges => "Node age density",
        }
    }

    /// Whether the plot runs along positions across the tree, so ages
    /// apply in the Height scale.
    pub fn is_position(self) -> bool {
        matches!(self, Self::Lineages | Self::TipDepths)
    }
}

/// An overview ready to draw: bar heights from 0 to 1 over `lo..hi`.
#[derive(Debug, Clone, PartialEq)]
pub struct OverviewPlot {
    pub bars: Vec<f64>,
    /// A second series on the same scale: internal branches in
    /// [`OverviewKind::BranchLengths`], empty otherwise.
    pub second: Vec<f64>,
    pub lo: f64,
    pub hi: f64,
    /// A short note, such as the share of support below a cutoff.
    pub note: String,
}

/// Overviews `view` has data for, in the order viewers cycle them.
pub fn overview_kinds(view: &TreeView) -> Vec<OverviewKind> {
    let mut kinds = vec![
        OverviewKind::Profile,
        OverviewKind::Lineages,
        OverviewKind::TipDepths,
    ];
    if view.has_lengths() {
        kinds.push(OverviewKind::BranchLengths);
    }
    let tree = view.tree();
    if tree
        .preorder()
        .any(|id| !tree.is_leaf(id) && tree.support_value(id).is_some())
    {
        kinds.push(OverviewKind::Support);
    }
    if view.has_heights() {
        kinds.push(OverviewKind::NodeAges);
    }
    kinds
}

/// Plot of `kind` in `bins` bars, with positions along `scale`.
pub fn overview_plot(
    view: &TreeView,
    kind: OverviewKind,
    bins: usize,
    scale: TreeScale,
) -> OverviewPlot {
    let empty = OverviewPlot {
        bars: vec![0.0; bins],
        second: Vec::new(),
        lo: 0.0,
        hi: 0.0,
        note: String::new(),
    };
    let counts = |values: &[f64], range| -> Vec<f64> {
        histogram(values, bins, range)
            .into_iter()
            .map(f64::from)
            .collect()
    };
    match kind {
        OverviewKind::Profile => OverviewPlot {
            bars: view.overview(bins, scale),
            ..empty
        },
        OverviewKind::Lineages => {
            let steps = lineages_through_time(view, scale);
            let (lo, hi) = view.x_range(scale);
            let max = steps.iter().map(|s| s.1).max().unwrap_or(0);
            let log_max = ((max + 1) as f64).ln().max(f64::MIN_POSITIVE);
            let mut step = 0;
            let bars = (0..bins)
                .map(|i| {
                    let x = lo + (hi - lo) * (i as f64 + 0.5) / bins as f64;
                    // Lineages alive at `x`: the last change at or before it.
                    while step + 1 < steps.len() && steps[step + 1].0 <= x {
                        step += 1;
                    }
                    let count = steps.get(step).filter(|s| s.0 <= x).map_or(0, |s| s.1);
                    ((count + 1) as f64).ln() / log_max
                })
                .collect();
            OverviewPlot {
                bars,
                lo,
                hi,
                note: format!("up to {max} lineages, log scale"),
                ..empty
            }
        }
        OverviewKind::TipDepths | OverviewKind::NodeAges => {
            let values = if kind == OverviewKind::TipDepths {
                tip_depths(view, scale)
            } else {
                node_ages(view)
            };
            let Some((lo, hi)) = value_range(&values) else {
                return empty;
            };
            OverviewPlot {
                bars: scale_to_max(density(&values, bins, (lo, hi)), None),
                lo,
                hi,
                note: format!("{} values", values.len()),
                ..empty
            }
        }
        OverviewKind::BranchLengths => {
            let (tips, internal) = branch_lengths(view.tree());
            let all: Vec<f64> = tips.iter().chain(&internal).copied().collect();
            let Some(range) = value_range(&all) else {
                return empty;
            };
            let total = counts(&all, range);
            let max = total.iter().copied().fold(0.0, f64::max);
            OverviewPlot {
                second: scale_to_max(counts(&internal, range), Some(max)),
                bars: scale_to_max(total, None),
                lo: range.0,
                hi: range.1,
                note: format!("{} tip, {} internal", tips.len(), internal.len()),
            }
        }
        OverviewKind::Support => {
            let values = support_values(view.tree());
            let Some(range) = value_range(&values) else {
                return empty;
            };
            // Percentages run to 100; proportions to 1.
            let cutoff = if range.1 > 1.0 { 70.0 } else { 0.7 };
            let below = values.iter().filter(|&&v| v < cutoff).count();
            OverviewPlot {
                bars: scale_to_max(counts(&values, range), None),
                lo: range.0,
                hi: range.1,
                note: format!(
                    "{:.0}% below {cutoff}",
                    below as f64 * 100.0 / values.len() as f64
                ),
                ..empty
            }
        }
    }
}

// `values` divided by `max`, or by their own largest value.
fn scale_to_max(values: Vec<f64>, max: Option<f64>) -> Vec<f64> {
    let max = max.unwrap_or_else(|| values.iter().copied().fold(0.0, f64::max));
    values
        .into_iter()
        .map(|v| if max > 0.0 { v / max } else { 0.0 })
        .collect()
}

/// Lineages through time: positions across in `scale` where the number of
/// branches changes, each with the number alive after it, from the root to
/// the farthest tip. In [`TreeScale::Height`], positions run from the root
/// at 0, so ages are [`TreeView::age_at`] of them.
pub fn lineages_through_time(view: &TreeView, scale: TreeScale) -> Vec<(f64, usize)> {
    let tree = view.tree();
    // Each branch is alive from its parent to its node.
    let mut events: Vec<(f64, isize)> = Vec::new();
    for id in tree.preorder() {
        if let Some(parent) = tree.parent(id) {
            events.push((view.x(parent, scale), 1));
            events.push((view.x(id, scale), -1));
        }
    }
    events.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut steps: Vec<(f64, usize)> = Vec::new();
    let mut alive = 0isize;
    let mut i = 0;
    while i < events.len() {
        let x = events[i].0;
        while i < events.len() && events[i].0 == x {
            alive += events[i].1;
            i += 1;
        }
        steps.push((x, alive.max(0) as usize));
    }
    steps
}

/// Distance of every tip from the root in `scale`.
pub fn tip_depths(view: &TreeView, scale: TreeScale) -> Vec<f64> {
    view.tree().leaves().map(|id| view.x(id, scale)).collect()
}

/// Branch lengths of tips and of internal branches.
pub fn branch_lengths(tree: &Tree) -> (Vec<f64>, Vec<f64>) {
    let (mut tips, mut internal) = (Vec::new(), Vec::new());
    for id in tree.preorder() {
        if tree.is_root(id) {
            continue;
        }
        if let Some(length) = tree.branch_length(id).filter(|l| l.is_finite()) {
            if tree.is_leaf(id) {
                tips.push(length);
            } else {
                internal.push(length);
            }
        }
    }
    (tips, internal)
}

/// Support values of internal nodes.
pub fn support_values(tree: &Tree) -> Vec<f64> {
    tree.preorder()
        .filter(|&id| !tree.is_leaf(id))
        .filter_map(|id| tree.support_value(id))
        .collect()
}

/// Ages of internal nodes in time trees, or none without node heights.
pub fn node_ages(view: &TreeView) -> Vec<f64> {
    if !view.has_heights() {
        return Vec::new();
    }
    let tree = view.tree();
    tree.preorder()
        .filter(|&id| !tree.is_leaf(id))
        .map(|id| view.age_at(view.x(id, TreeScale::Height)))
        .collect()
}

/// Smallest and largest finite value, or `None` without any.
pub fn value_range(values: &[f64]) -> Option<(f64, f64)> {
    values
        .iter()
        .filter(|v| v.is_finite())
        .fold(None, |range, &v| match range {
            Some((lo, hi)) => Some((v.min(lo), v.max(hi))),
            None => Some((v, v)),
        })
}

/// Counts of `values` in `bins` equal bins over `range`. The top edge
/// belongs to the last bin; values outside the range are left out.
pub fn histogram(values: &[f64], bins: usize, range: (f64, f64)) -> Vec<u32> {
    let mut counts = vec![0u32; bins];
    let (lo, hi) = range;
    // A NaN or reversed range has nothing to count.
    if bins == 0 || hi.partial_cmp(&lo).is_none_or(|o| o.is_lt()) {
        return counts;
    }
    let width = hi - lo;
    for &v in values {
        if !(lo..=hi).contains(&v) {
            continue;
        }
        let bin = if width > 0.0 {
            (((v - lo) / width) * bins as f64) as usize
        } else {
            0
        };
        counts[bin.min(bins - 1)] += 1;
    }
    counts
}

/// Gaussian kernel density of `values` at `points` evenly spaced positions
/// over `range`, with Silverman's bandwidth. Identical values get a narrow
/// kernel a hundredth of the range wide.
pub fn density(values: &[f64], points: usize, range: (f64, f64)) -> Vec<f64> {
    let values: Vec<f64> = values.iter().copied().filter(|v| v.is_finite()).collect();
    let n = values.len();
    if n == 0 || points == 0 {
        return vec![0.0; points];
    }
    let (lo, hi) = range;
    let bandwidth = silverman(&values).max((hi - lo).abs() / 100.0).max(1e-12);
    let norm = 1.0 / (n as f64 * bandwidth * (2.0 * std::f64::consts::PI).sqrt());
    let step = if points > 1 {
        (hi - lo) / (points - 1) as f64
    } else {
        0.0
    };
    (0..points)
        .map(|i| {
            let x = lo + step * i as f64;
            let sum: f64 = values
                .iter()
                .map(|&v| {
                    let z = (x - v) / bandwidth;
                    (-0.5 * z * z).exp()
                })
                .sum();
            sum * norm
        })
        .collect()
}

// Silverman's rule of thumb: 0.9 times the smaller of the standard
// deviation and the interquartile range over 1.34, times n to the -1/5.
fn silverman(values: &[f64]) -> f64 {
    let n = values.len() as f64;
    let mean = values.iter().sum::<f64>() / n;
    let sd = (values.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / n).sqrt();
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    let quantile = |q: f64| sorted[((sorted.len() - 1) as f64 * q).round() as usize];
    let iqr = quantile(0.75) - quantile(0.25);
    let spread = if iqr > 0.0 { sd.min(iqr / 1.34) } else { sd };
    0.9 * spread * n.powf(-0.2)
}

#[cfg(test)]
mod test {
    use super::*;

    use std::path::Path;

    use crate::core::tree::view::read_tree_at;
    use crate::parser::tree::{TreeFmt, parse_tree_str};

    #[test]
    fn test_lineages_through_time() {
        let view = TreeView::new(parse_tree_str("((A:1,B:1):1,(C:1,D:1):0.5);").unwrap());
        let ltt = lineages_through_time(&view, TreeScale::Length);
        // Two lineages from the root, three after the (C,D) split, four
        // after (A,B), then the tips end.
        assert_eq!(ltt, [(0.0, 2), (0.5, 3), (1.0, 4), (1.5, 2), (2.0, 0)]);

        let path = Path::new("../../tests/files/trees/time_tree.nwk");
        let view = TreeView::new(read_tree_at(path, TreeFmt::Auto, 0).unwrap());
        let ltt = lineages_through_time(&view, TreeScale::Height);
        assert_eq!(ltt.first(), Some(&(0.0, 2)));
        assert_eq!(node_ages(&view), [3.0, 1.0]);
    }

    #[test]
    fn test_values_and_plots() {
        let tree = parse_tree_str("((A:1,B:2)90:0.5,C:3)80;").unwrap();
        let (tips, internal) = branch_lengths(&tree);
        assert_eq!(tips, [1.0, 2.0, 3.0]);
        assert_eq!(internal, [0.5]);
        assert_eq!(support_values(&tree), [80.0, 90.0]);
        let view = TreeView::new(tree);
        assert_eq!(tip_depths(&view, TreeScale::Length), [1.5, 2.5, 3.0]);
        assert_eq!(value_range(&[2.0, -1.0, f64::NAN]), Some((-1.0, 2.0)));

        assert_eq!(histogram(&[0.0, 0.5, 1.0, 2.0], 2, (0.0, 1.0)), [1, 2]);
        assert_eq!(histogram(&[1.0, 1.0], 3, (1.0, 1.0)), [2, 0, 0]);

        // A density integrates to about 1 over a range wide enough.
        let values = [1.0, 2.0, 2.5, 3.0, 4.0];
        let curve = density(&values, 401, (-4.0, 9.0));
        let area: f64 = curve.iter().sum::<f64>() * 13.0 / 400.0;
        assert!((area - 1.0).abs() < 0.01, "area {area}");
        assert!(density(&[2.0, 2.0], 3, (1.0, 3.0))[1] > 0.0);
    }

    #[test]
    fn test_overview_plots() {
        let view = TreeView::new(parse_tree_str("((A:1,B:2)90:0.5,C:3)80;").unwrap());
        let kinds = overview_kinds(&view);
        assert!(kinds.contains(&OverviewKind::Support));
        assert!(!kinds.contains(&OverviewKind::NodeAges));
        let branches = overview_plot(&view, OverviewKind::BranchLengths, 4, TreeScale::Length);
        assert_eq!(branches.bars.len(), 4);
        assert_eq!(branches.second.len(), 4);
        assert!(branches.bars.iter().all(|&b| (0.0..=1.0).contains(&b)));
        assert_eq!(branches.note, "3 tip, 1 internal");
        let ltt = overview_plot(&view, OverviewKind::Lineages, 6, TreeScale::Length);
        assert_eq!((ltt.lo, ltt.hi), (0.0, 3.0));
        assert!(ltt.bars.iter().cloned().fold(0.0, f64::max) <= 1.0);
    }
}
