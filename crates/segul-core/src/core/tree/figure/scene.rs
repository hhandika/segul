//! What a tree figure draws, in rows down and scale units across.

use segul_plot::color::Rgb;

use crate::core::tree::recipe::{
    CladeBoxReach, CladeLabelAlign, CladeLabelStyle, CladeMark, CladeMarkAlign, CladeMarkKind,
};
use crate::core::tree::view::{Segment, SupportLayer, TreeLayer, TreeScale, TreeView};
use crate::parser::tree::NodeId;

/// A run of label text, set in italics or not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LabelSpan {
    pub text: String,
    pub italic: bool,
}

impl LabelSpan {
    pub fn plain(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            italic: false,
        }
    }
}

/// Horizontal branch at height `y` (rows) from `from` to `to` (scale units).
#[derive(Debug, Clone, PartialEq)]
pub struct SceneBranch {
    pub y: f64,
    pub from: f64,
    pub to: f64,
    /// Position on the branch colormap, from 0 to 1; none uses the line color.
    pub color: Option<f64>,
}

/// Vertical line joining the children of a node at `x`.
#[derive(Debug, Clone, PartialEq)]
pub struct SceneConnector {
    pub x: f64,
    pub top_y: f64,
    pub bottom_y: f64,
}

/// A tip, or a folded clade drawn as a wedge with its tip count.
#[derive(Debug, Clone, PartialEq)]
pub struct SceneTip {
    pub y: f64,
    pub x: f64,
    pub label: Vec<LabelSpan>,
    /// Tips inside a folded clade; none for a tip.
    pub folded_tips: Option<usize>,
    /// Heights between which a folded clade that keeps its rows is drawn, as
    /// [`TreeView::fold_span`] gives them; none for a small wedge on one row.
    pub fold_span: Option<(f64, f64)>,
}

impl SceneTip {
    // Heights in rows of the ends of the wedge of a folded clade, at least
    // two thirds of a row apart.
    pub(super) fn wedge_span(&self) -> (f64, f64) {
        let half = self
            .fold_span
            .map_or(0.0, |(top, bottom)| (bottom - top) / 2.0)
            .max(1.0 / 3.0);
        (self.y - half, self.y + half)
    }

    // Width of the wedge of a folded clade with rows `row` high.
    pub(super) fn wedge_width(&self, row: f64) -> f64 {
        match self.fold_span {
            Some((top, bottom)) => fold_wedge_width((bottom - top) * row, row),
            None => row * 0.5,
        }
    }
}

/// Width of the wedge of a folded clade `height` high, in a tree with rows
/// `row` high: half its height, within half a row and one and a half.
pub fn fold_wedge_width(height: f64, row: f64) -> f64 {
    (height * 0.5).clamp(row * 0.5, row * 1.5)
}

/// Text on an internal node, such as support values.
#[derive(Debug, Clone, PartialEq)]
pub struct SceneNodeLabel {
    pub y: f64,
    pub x: f64,
    pub text: String,
}

/// Support symbol on a node: filled when strong, outlined when weak.
#[derive(Debug, Clone, PartialEq)]
pub struct SceneSymbol {
    pub y: f64,
    pub x: f64,
    pub strong: bool,
}

/// Interval bar across a node, such as a 95% HPD.
#[derive(Debug, Clone, PartialEq)]
pub struct SceneBar {
    pub y: f64,
    pub from: f64,
    pub to: f64,
}

/// Shaded box behind a clade, from its node at `x` to its farthest tip at
/// `tips_x` or past the tip names, as `reach` says.
#[derive(Debug, Clone, PartialEq)]
pub struct SceneCladeBox {
    pub x: f64,
    pub tips_x: f64,
    pub top_y: f64,
    pub bottom_y: f64,
    pub color: Rgb,
    pub reach: CladeBoxReach,
    /// Corner rounding, in percent of half the box's shorter side.
    pub radius: u8,
    /// Which names a box past the names ends after.
    pub align_to: CladeMarkAlign,
}

/// Branches and connectors of a clade drawn again over the tree in `color`.
#[derive(Debug, Clone, PartialEq)]
pub struct SceneHighlight {
    pub color: Rgb,
    pub branches: Vec<SceneBranch>,
    pub connectors: Vec<SceneConnector>,
}

/// Vertical bar beside the tip names of the marked tips, with its label.
#[derive(Debug, Clone, PartialEq)]
pub struct SceneCladeBar {
    pub top_y: f64,
    pub bottom_y: f64,
    pub label: String,
    pub align: CladeLabelAlign,
    /// Which names the bar lines up after.
    pub align_to: CladeMarkAlign,
    pub color: Rgb,
    /// Column counted outward from the tip names, so nested or overlapping
    /// clades get bars side by side.
    pub column: usize,
    /// Text size and style, and bar width.
    pub style: CladeLabelStyle,
}

/// A [`CladeMark`] placed on the rows of a [`TreeView`].
#[derive(Debug, Clone, PartialEq)]
pub struct CladePlacement {
    /// Index of the mark in the marks placed.
    pub index: usize,
    pub node: NodeId,
    /// Nodes of the clade shown, the marked node first. Folded clades stop
    /// the list.
    pub nodes: Vec<NodeId>,
    /// Position of the marked node across.
    pub x: f64,
    /// Position of the clade's farthest tip across.
    pub tips_x: f64,
    /// Heights in rows of the clade's first and last row.
    pub top_y: f64,
    pub bottom_y: f64,
    /// Bar column of a label mark, counted outward from the tip names; zero
    /// for other marks.
    pub column: usize,
}

/// Places `marks` on the rows of `view`, leaving out marks whose clade is
/// not in the tree or hidden in a folded clade.
pub fn place_clade_marks(
    view: &TreeView,
    scale: TreeScale,
    marks: &[CladeMark],
) -> Vec<CladePlacement> {
    let tree = view.tree();
    let mut placed: Vec<CladePlacement> = marks
        .iter()
        .enumerate()
        .filter_map(|(index, mark)| {
            let node = mark.node(view)?;
            let (top_y, bottom_y) = mark.rows(view)?;
            let x = view.x(node, scale);
            if mark.is_label() {
                return Some(CladePlacement {
                    index,
                    node,
                    nodes: vec![node],
                    x,
                    tips_x: x,
                    top_y,
                    bottom_y,
                    column: 0,
                });
            }
            view.y(node)?;
            // Nodes shown stop at folded clades; the farthest tip counts
            // every node, as folded clades reach it too.
            let mut nodes = Vec::new();
            let mut tips_x = x;
            let mut stack = vec![(node, true)];
            while let Some((id, shown)) = stack.pop() {
                if shown {
                    nodes.push(id);
                }
                tips_x = tips_x.max(view.x(id, scale));
                let shows_children = shown && !view.is_folded(id);
                stack.extend(tree.children(id).map(|c| (c, shows_children)));
            }
            Some(CladePlacement {
                index,
                node,
                nodes,
                x,
                tips_x,
                top_y,
                bottom_y,
                column: 0,
            })
        })
        .collect();
    assign_bar_columns(&mut placed, marks);
    placed
}

// Gives each label mark the column nearest the tip names where its bar
// overlaps no other; smaller clades go first, so they sit nearest.
pub(super) fn assign_bar_columns(placed: &mut [CladePlacement], marks: &[CladeMark]) {
    let mut labels: Vec<usize> = (0..placed.len())
        .filter(|&i| marks[placed[i].index].is_label())
        .collect();
    labels.sort_by(|&a, &b| {
        let span = |p: &CladePlacement| p.bottom_y - p.top_y;
        span(&placed[a])
            .total_cmp(&span(&placed[b]))
            .then(placed[a].index.cmp(&placed[b].index))
    });
    let mut columns: Vec<Vec<(f64, f64)>> = Vec::new();
    for i in labels {
        let (top, bottom) = (placed[i].top_y, placed[i].bottom_y);
        let free = columns
            .iter()
            .position(|spans| spans.iter().all(|&(t, b)| bottom < t || top > b));
        let column = free.unwrap_or_else(|| {
            columns.push(Vec::new());
            columns.len() - 1
        });
        columns[column].push((top, bottom));
        placed[i].column = column;
    }
}

/// Everything a tree figure draws, in rows down and scale units across.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TreeScene {
    pub row_count: usize,
    /// Smallest and largest position across.
    pub x_range: (f64, f64),
    /// Root age when positions are ages counted from the root, so the axis
    /// reads ages; none for lengths.
    pub age_top: Option<f64>,
    pub branches: Vec<SceneBranch>,
    pub connectors: Vec<SceneConnector>,
    pub tips: Vec<SceneTip>,
    pub node_labels: Vec<SceneNodeLabel>,
    pub symbols: Vec<SceneSymbol>,
    pub bars: Vec<SceneBar>,
    pub clade_boxes: Vec<SceneCladeBox>,
    pub highlights: Vec<SceneHighlight>,
    pub clade_bars: Vec<SceneCladeBar>,
}

impl TreeScene {
    /// Scene of every row of `view` on `scale`, with tip names and support
    /// values as node labels.
    pub fn from_view(view: &TreeView, scale: TreeScale) -> Self {
        let tree = view.tree();
        let rows = view.row_count();
        let mut scene = Self {
            row_count: rows,
            x_range: view.x_range(scale),
            age_top: (scale == TreeScale::Height && view.has_heights()).then(|| view.age_at(0.0)),
            ..Self::default()
        };
        for segment in view.segments(0, rows, scale) {
            match segment {
                Segment::Branch {
                    node, y, from, to, ..
                } => {
                    scene.branches.push(SceneBranch {
                        y,
                        from,
                        to,
                        color: None,
                    });
                    let text = SupportLayer
                        .value(tree, node)
                        .map(|v| v.to_string())
                        .or_else(|| {
                            // Labels with several values, such as `90/99`.
                            (!tree.is_leaf(node))
                                .then(|| view.label(node))
                                .flatten()
                                .map(str::to_string)
                        })
                        .filter(|t| !t.is_empty());
                    if let Some(text) = text
                        && !view.is_folded(node)
                    {
                        scene.node_labels.push(SceneNodeLabel { y, x: to, text });
                    }
                }
                Segment::Connector {
                    x, top_y, bottom_y, ..
                } => scene.connectors.push(SceneConnector { x, top_y, bottom_y }),
            }
        }
        for row in 0..rows {
            let node = view.row_node(row);
            // A folded clade that keeps its rows is on each of them.
            if row > 0 && view.row_node(row - 1) == node {
                continue;
            }
            let folded = view.is_folded(node);
            scene.tips.push(SceneTip {
                y: view.y(node).unwrap_or(row as f64),
                x: view.x(node, scale),
                label: vec![LabelSpan::plain(view.label(node).unwrap_or_default())],
                folded_tips: folded.then(|| view.tips_below(node)),
                fold_span: view.fold_span(node),
            });
        }
        scene
    }

    /// Adds the clades `marks` highlight or label in `view`, drawn on
    /// `scale`. Marks of clades not shown are left out.
    pub fn add_clade_marks(&mut self, view: &TreeView, scale: TreeScale, marks: &[CladeMark]) {
        let placed = place_clade_marks(view, scale, marks);
        let has_branches = placed
            .iter()
            .any(|p| marks[p.index].kind == CladeMarkKind::Branches);
        let segments = if has_branches {
            view.segments(0, view.row_count(), scale)
        } else {
            Vec::new()
        };
        for place in placed {
            let mark = &marks[place.index];
            match &mark.kind {
                CladeMarkKind::Box {
                    reach,
                    radius,
                    align_to,
                } => self.clade_boxes.push(SceneCladeBox {
                    x: place.x,
                    tips_x: place.tips_x,
                    top_y: place.top_y,
                    bottom_y: place.bottom_y,
                    color: mark.color,
                    reach: *reach,
                    radius: *radius,
                    align_to: *align_to,
                }),
                CladeMarkKind::Label {
                    text,
                    align,
                    align_to,
                    style,
                } => self.clade_bars.push(SceneCladeBar {
                    top_y: place.top_y,
                    bottom_y: place.bottom_y,
                    label: text.clone(),
                    align: *align,
                    align_to: *align_to,
                    color: mark.color,
                    column: place.column,
                    style: *style,
                }),
                CladeMarkKind::Branches => {
                    let nodes: ahash::AHashSet<NodeId> = place.nodes.iter().copied().collect();
                    let mut highlight = SceneHighlight {
                        color: mark.color,
                        branches: Vec::new(),
                        connectors: Vec::new(),
                    };
                    for segment in &segments {
                        match *segment {
                            Segment::Branch {
                                node, y, from, to, ..
                            } if nodes.contains(&node) => highlight.branches.push(SceneBranch {
                                y,
                                from,
                                to,
                                color: None,
                            }),
                            Segment::Connector {
                                node,
                                x,
                                top_y,
                                bottom_y,
                                ..
                            } if nodes.contains(&node) => highlight
                                .connectors
                                .push(SceneConnector { x, top_y, bottom_y }),
                            _ => {}
                        }
                    }
                    self.highlights.push(highlight);
                }
            }
        }
    }

    /// Whether the scene has nothing to draw.
    pub fn is_empty(&self) -> bool {
        self.row_count == 0 || self.branches.is_empty() && self.tips.is_empty()
    }
}
