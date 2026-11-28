//! Whole-tree summaries for viewer overviews: lineages through time, tip
//! depths, branch lengths, support, and node ages, with histograms and
//! density curves to draw them.
//!
//! Each summary walks the tree once. Folded clades still count, so the
//! plots describe the tree, not the rows on screen.

use crate::core::tree::view::{TreeScale, TreeView};
use crate::parser::tree::Tree;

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
    if bins == 0 || !(hi >= lo) {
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
}
