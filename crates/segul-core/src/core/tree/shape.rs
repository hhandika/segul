//! Whole-tree layouts for viewers that draw a tree at once instead of in
//! rows: vertical (tips along the bottom), circular (tips around a circle
//! or fan), and unrooted (equal-angle) trees.
//!
//! Layouts follow the rows of a [`TreeView`], so a folded clade is one tip.
//! Positions are in tree units; viewers scale them to fit.

use std::f64::consts::TAU;

use anyhow::{Result, bail};

use crate::core::tree::view::{TreeScale, TreeView};
use crate::parser::tree::NodeId;

/// Most rows a whole-tree layout draws; fold clades for bigger trees.
pub const SHAPE_ROW_LIMIT: usize = 50_000;

/// A whole-tree shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TreeShape {
    /// Root at the top, tips along the bottom.
    Vertical,
    /// Root in the middle, tips around a circle or a fan.
    Circular,
    /// No root direction; clades spread by their share of tips.
    Unrooted,
}

/// A node placed by a [`ShapeLayout`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ShapePoint {
    pub node: NodeId,
    /// Index of the parent point, or `None` for the root.
    pub parent: Option<usize>,
    pub x: f64,
    pub y: f64,
    /// Direction in radians: of the tip for circular trees, of the branch
    /// for unrooted ones, and 0 for vertical ones.
    pub angle: f64,
    /// Distance from the root, the radius in circular trees.
    pub depth: f64,
    /// For circular trees, the angles of the first and last child, which an
    /// arc joins. For folded clades that keep their rows, the angles the
    /// clade is drawn between.
    pub child_angles: Option<(f64, f64)>,
    /// A tip or folded clade.
    pub is_leaf: bool,
}

/// Every visible node of a tree placed in one shape.
#[derive(Debug, Clone, PartialEq)]
pub struct ShapeLayout {
    pub shape: TreeShape,
    pub points: Vec<ShapePoint>,
}

/// Places the rows of `view` in `shape`, with depths along `scale`.
/// `open_angle` in degrees sets how far a circular tree goes around: 360
/// for a full circle, less for a fan. Fails past [`SHAPE_ROW_LIMIT`] tips
/// and folded clades.
pub fn shape_layout(
    view: &TreeView,
    scale: TreeScale,
    shape: TreeShape,
    open_angle: f64,
) -> Result<ShapeLayout> {
    let rows = view.row_count();
    // A folded clade may be on several rows in a row.
    let drawn = (0..rows)
        .filter(|&row| row == 0 || view.row_node(row) != view.row_node(row - 1))
        .count();
    if drawn > SHAPE_ROW_LIMIT {
        bail!("This shape draws at most {SHAPE_ROW_LIMIT} rows; fold clades to draw the tree");
    }
    let tree = view.tree();
    let x_min = view.x_range(scale).0;
    // Visible nodes in preorder, with their parent's index.
    let mut points: Vec<ShapePoint> = Vec::new();
    let mut stack: Vec<(NodeId, Option<usize>)> = Vec::new();
    if !tree.is_empty() {
        stack.push((tree.root(), None));
    }
    while let Some((id, parent)) = stack.pop() {
        let is_leaf = tree.is_leaf(id) || view.is_folded(id);
        let index = points.len();
        points.push(ShapePoint {
            node: id,
            parent,
            x: 0.0,
            y: 0.0,
            angle: 0.0,
            depth: view.x(id, scale) - x_min,
            child_angles: None,
            is_leaf,
        });
        if !is_leaf {
            let start = stack.len();
            stack.extend(tree.children(id).map(|c| (c, Some(index))));
            stack[start..].reverse();
        }
    }
    match shape {
        TreeShape::Vertical => {
            for p in &mut points {
                p.x = view.y(p.node).unwrap_or(0.0);
                p.y = p.depth;
            }
        }
        TreeShape::Circular => place_circular(view, &mut points, rows, open_angle),
        TreeShape::Unrooted => place_unrooted(view, &mut points),
    }
    Ok(ShapeLayout { shape, points })
}

// Tips spread over `open_angle` degrees by row; internal nodes sit at the
// angle midway between their children, as rows do.
fn place_circular(view: &TreeView, points: &mut [ShapePoint], rows: usize, open_angle: f64) {
    let open = (open_angle.clamp(1.0, 360.0) / 360.0) * TAU;
    // A full circle leaves a gap of one row between the last tip and the
    // first; a fan puts them at its edges.
    let steps = if open >= TAU - 1e-9 {
        rows as f64
    } else {
        rows.saturating_sub(1).max(1) as f64
    };
    let angle_of = |row: f64| row / steps * open;
    for p in points.iter_mut() {
        p.angle = angle_of(view.y(p.node).unwrap_or(0.0));
        p.x = p.depth * p.angle.cos();
        p.y = p.depth * p.angle.sin();
    }
    // Arcs join the first and last child of each internal node.
    let mut spans: Vec<Option<(f64, f64)>> = vec![None; points.len()];
    for p in points.iter() {
        if let Some(parent) = p.parent {
            spans[parent] = Some(match spans[parent] {
                Some((lo, hi)) => (lo.min(p.angle), hi.max(p.angle)),
                None => (p.angle, p.angle),
            });
        }
    }
    for (p, span) in points.iter_mut().zip(spans) {
        let fold = view.fold_span(p.node);
        p.child_angles = span.or(fold.map(|(top, bottom)| (angle_of(top), angle_of(bottom))));
    }
}

// Equal-angle layout: each clade gets a wedge as wide as its share of tips,
// and branches leave their parent along the middle of their wedge.
fn place_unrooted(view: &TreeView, points: &mut [ShapePoint]) {
    let n = points.len();
    // Tips below each point; children come after parents in preorder.
    let mut leaves = vec![0usize; n];
    for i in (0..n).rev() {
        if points[i].is_leaf {
            leaves[i] = match view.fold_span(points[i].node) {
                Some(_) => view.tips_below(points[i].node),
                None => 1,
            };
        }
        if let Some(parent) = points[i].parent {
            leaves[parent] += leaves[i];
        }
    }
    let mut wedge = vec![(0.0f64, TAU); n];
    // Next free angle in each parent's wedge.
    let mut next_start = vec![0.0f64; n];
    for i in 0..n {
        let Some(parent) = points[i].parent else {
            next_start[i] = 0.0;
            continue;
        };
        let (parent_lo, parent_hi) = wedge[parent];
        if next_start[parent] < parent_lo {
            next_start[parent] = parent_lo;
        }
        let share = leaves[i] as f64 / leaves[parent].max(1) as f64;
        let lo = next_start[parent];
        let hi = lo + (parent_hi - parent_lo) * share;
        next_start[parent] = hi;
        wedge[i] = (lo, hi);
        next_start[i] = lo;
        let angle = (lo + hi) / 2.0;
        let length = (points[i].depth - points[parent].depth).max(0.0);
        points[i].angle = angle;
        points[i].x = points[parent].x + length * angle.cos();
        points[i].y = points[parent].y + length * angle.sin();
    }
}

#[cfg(test)]
mod test {
    use super::*;

    use crate::parser::tree::parse_tree_str;

    fn view() -> TreeView {
        TreeView::new(parse_tree_str("((A:1,B:1):1,(C:1,(D:1,E:1):1):1);").unwrap())
    }

    #[test]
    fn test_vertical_and_circular() {
        let view = view();
        let vertical = shape_layout(&view, TreeScale::Length, TreeShape::Vertical, 360.0).unwrap();
        assert_eq!(vertical.points.len(), 9);
        let tips: Vec<&ShapePoint> = vertical.points.iter().filter(|p| p.is_leaf).collect();
        assert_eq!(tips.len(), 5);
        assert!(tips.iter().all(|p| p.y == 2.0 || p.y == 3.0));
        assert_eq!(vertical.points[0].parent, None);

        let fan = shape_layout(&view, TreeScale::Length, TreeShape::Circular, 180.0).unwrap();
        let max = fan.points.iter().map(|p| p.angle).fold(0.0, f64::max);
        assert!((max - std::f64::consts::PI).abs() < 1e-9);
        let root = &fan.points[0];
        let (lo, hi) = root.child_angles.unwrap();
        assert!(lo < hi);
        // Tips sit at their depth from the root.
        let tip = fan.points.iter().find(|p| p.is_leaf).unwrap();
        assert!((tip.x.hypot(tip.y) - tip.depth).abs() < 1e-9);
    }

    #[test]
    fn test_unrooted_and_limits() {
        let mut view = view();
        let layout = shape_layout(&view, TreeScale::Length, TreeShape::Unrooted, 360.0).unwrap();
        // Every branch keeps its length.
        for p in &layout.points {
            if let Some(parent) = p.parent {
                let q = &layout.points[parent];
                let length = (p.x - q.x).hypot(p.y - q.y);
                assert!((length - (p.depth - q.depth)).abs() < 1e-9);
            }
        }
        // A folded clade is one tip.
        let a = view.find_tips("a")[0];
        let ab = view.tree().parent(a).unwrap();
        view.toggle_fold(ab);
        let folded = shape_layout(&view, TreeScale::Length, TreeShape::Unrooted, 360.0).unwrap();
        assert_eq!(folded.points.len(), 7);
        // Keeping its rows, it keeps its share of the circle too.
        view.set_keeps_folded_rows(true);
        let at = |view: &TreeView, shape, node| {
            let layout = shape_layout(view, TreeScale::Length, shape, 360.0).unwrap();
            layout.points.into_iter().find(|p| p.node == node).unwrap()
        };
        for shape in [TreeShape::Circular, TreeShape::Unrooted] {
            let folded = at(&view, shape, ab);
            view.toggle_fold(ab);
            let open = at(&view, shape, ab);
            view.toggle_fold(ab);
            assert_eq!((folded.x, folded.y), (open.x, open.y));
            assert_eq!(folded.child_angles, open.child_angles);
            assert!(folded.is_leaf);
        }
    }
}
