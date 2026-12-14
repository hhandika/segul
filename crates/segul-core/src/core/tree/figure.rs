//! Draw trees as publication figures with Typst.
//!
//! A [`TreeScene`] lists what to draw in tree coordinates: rows down and
//! scale units across, as laid out by [`TreeView`]. Viewers that style trees
//! themselves, such as the segui app, fill a scene with exactly what they
//! show; [`TreeScene::from_view`] builds a plain one, and
//! [`TreeScene::add_clade_marks`] adds highlighted and labeled clades.
//! [`TreeFigure`] then
//! turns a scene into self-contained Typst source, and, with the `typst`
//! feature, compiles it to PDF, SVG, or PNG.
//!
//! Only rectangular layouts are drawn.
//!
//! # Example
//!
//! ```
//! use segul_core::core::tree::figure::{TreeFigure, TreeFigureStyle, TreeScene};
//! use segul_core::core::tree::view::{TreeScale, TreeView};
//! use segul_core::parser::tree::parse_tree_str;
//!
//! let tree = parse_tree_str("((A:1,B:2)95:1,C:3);").unwrap();
//! let view = TreeView::new(tree);
//! let scene = TreeScene::from_view(&view, TreeScale::Length);
//! let source = TreeFigure::new(&scene, &TreeFigureStyle::default()).to_typst();
//! assert!(source.contains("\"A\""));
//! assert!(source.contains("\"95\""));
//! ```

use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::Path;

use anyhow::{Result, bail};
use segul_plot::color::ui::ChartTokens;
use segul_plot::color::{Colormap, Rgb, Theme};
use segul_plot::typst::compose::PanelContent;
use segul_plot::typst::markup::{self, TextAlign, TextStyle};
#[cfg(feature = "typst")]
use segul_plot::{
    fonts::PlotFonts,
    spec::PlotFormat,
    typst::{TypstDocumentMode, TypstOptions, TypstPdfStandard},
};

use crate::core::tree::recipe::{
    CladeBoxReach, CladeLabelAlign, CladeMark, CladeMarkAlign, CladeMarkKind,
};
use crate::core::tree::view::{Segment, SupportLayer, TreeLayer, TreeScale, TreeView};
use crate::parser::tree::NodeId;

/// Width of one character as a share of the font size, to size text boxes.
const CHAR_SHARE: f64 = 0.6;
/// Space between a tip and its label, in points.
const LABEL_GAP: f64 = 3.0;
/// Height of the axis area below the tree, in points.
const AXIS_AREA: f64 = 24.0;
/// Target number of ruler ticks.
const RULER_TICKS: f64 = 5.0;
/// Narrowest tree drawing when fitting a figure width, in points.
const MIN_TREE_WIDTH: f64 = 60.0;
/// Smallest text drawn on the page, in points, when the figure is shrunk.
const MIN_SHOWN_TEXT: f64 = 1.0;
/// Lines closer than this on the page, in points, merge when the figure is
/// shrunk: one pixel at 288 dpi.
const MERGE_DISTANCE: f64 = 0.25;
/// Space between tip names and the first clade bar, and between bar
/// columns, in points.
const CLADE_BAR_GAP: f64 = 6.0;
/// Opacity of clade boxes.
const CLADE_BOX_OPACITY: f64 = 0.18;

/// Most lines, labels, and symbols a tree figure draws. Typst needs about
/// 11 KB of memory for each, so the limit keeps a figure near 3 GB; larger
/// trees still open in viewers.
pub const MAX_FIGURE_ITEMS: usize = 250_000;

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
fn assign_bar_columns(placed: &mut [CladePlacement], marks: &[CladeMark]) {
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
            let folded = view.is_folded(node);
            scene.tips.push(SceneTip {
                y: view.y(node).unwrap_or(row as f64),
                x: view.x(node, scale),
                label: vec![LabelSpan::plain(view.label(node).unwrap_or_default())],
                folded_tips: folded.then(|| view.tips_below(node)),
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
                } => self.clade_bars.push(SceneCladeBar {
                    top_y: place.top_y,
                    bottom_y: place.bottom_y,
                    label: text.clone(),
                    align: *align,
                    align_to: *align_to,
                    color: mark.color,
                    column: place.column,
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

/// Axis drawn below the tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TreeAxisKind {
    None,
    /// A short bar of a round length.
    #[default]
    ScaleBar,
    /// A ruler across the whole tree.
    Ruler,
}

/// Where the scale bar sits across the tree drawing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TreeScaleBarAlign {
    #[default]
    Left,
    Center,
    Right,
}

/// Corner of the tree drawing that holds the legend.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TreeLegendCorner {
    #[default]
    BottomLeft,
    BottomRight,
    TopLeft,
    TopRight,
}

/// What the legend sits on: a filled card, an outline, or nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TreeLegendBackground {
    #[default]
    Card,
    Outline,
    None,
}

/// Where legend rows put their names: before or after their keys. Stacked
/// rows line names and keys up in columns either way.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TreeLegendNames {
    #[default]
    First,
    Last,
}

/// A row of a [`TreeLegend`]: a name, such as the support value, and its
/// key.
#[derive(Debug, Clone, PartialEq)]
pub enum TreeLegendEntry {
    /// Support symbols: filled for `strong`, open for `weak`, named by the
    /// support value.
    Symbols {
        strong: String,
        weak: String,
        label: String,
    },
    /// Branch colors from `min` to `max` on the figure's colormap.
    Colors {
        label: String,
        min: String,
        max: String,
    },
    /// Node bars in the figure's bar color.
    Bars { label: String },
    /// A name and its value, such as `Collapsed` and `< 50`.
    Note { label: String, value: String },
}

/// Key to the symbols, colors, and bars of a tree figure, in a corner of
/// the tree drawing.
#[derive(Debug, Clone, PartialEq)]
pub struct TreeLegend {
    pub title: Option<String>,
    pub entries: Vec<TreeLegendEntry>,
    pub corner: TreeLegendCorner,
    pub background: TreeLegendBackground,
    /// Rows side by side on one line instead of stacked.
    pub is_row: bool,
    /// Names before or after their keys.
    pub names: TreeLegendNames,
    /// Text size in points.
    pub size_pt: f64,
}

impl Default for TreeLegend {
    fn default() -> Self {
        Self {
            title: None,
            entries: Vec::new(),
            corner: TreeLegendCorner::default(),
            background: TreeLegendBackground::default(),
            is_row: false,
            names: TreeLegendNames::First,
            size_pt: 7.0,
        }
    }
}

/// How a [`TreeFigure`] looks. Sizes are in Typst points.
#[derive(Debug, Clone, PartialEq)]
pub struct TreeFigureStyle {
    pub theme: Theme,
    /// Figure background; none uses the theme's. Text and lines follow it
    /// to stay readable.
    pub background: Option<Rgb>,
    /// Font family; none uses common system fonts.
    pub font_family: Option<String>,
    pub title: Option<String>,
    /// Width of the tree drawing, without labels.
    pub tree_width_pt: f64,
    /// Width of the whole figure; when set, the tree drawing takes the
    /// room the labels leave, ignoring `tree_width_pt`.
    pub width_pt: Option<f64>,
    /// Height of one row.
    pub row_pt: f64,
    pub margin_pt: f64,
    pub branch_width_pt: f64,
    pub branch_color: Option<Rgb>,
    /// Colormap for branches that carry a color position.
    pub colormap: Colormap,
    pub tip_size_pt: f64,
    pub bold_tips: bool,
    pub show_tip_names: bool,
    /// Lines up tip names after the farthest tip, with dotted leaders.
    pub align_tips: bool,
    pub node_label_size_pt: f64,
    pub show_node_labels: bool,
    pub symbol_size_pt: f64,
    pub bar_color: Option<Rgb>,
    pub bar_opacity: f64,
    /// Node bar height as a share of the row.
    pub bar_thickness: f64,
    pub axis: TreeAxisKind,
    /// Draws faint lines through the tree at each ruler step.
    pub grid: bool,
    /// Scale bar length in scale units; none picks a round one.
    pub scale_bar_length: Option<f64>,
    /// Where the scale bar sits across the tree drawing.
    pub scale_bar_align: TreeScaleBarAlign,
    /// Unit after axis numbers, such as `subs/site`.
    pub axis_unit: String,
    /// Title under the axis.
    pub axis_label: Option<String>,
    /// Decimals of axis numbers; none picks them.
    pub axis_decimals: Option<usize>,
    /// Scale the figure is shown at, such as in a shrunken panel of a
    /// composed figure. Below 1, text too small to read is left out and
    /// lines that would overlap on the page merge, so large trees draw
    /// quickly. Sizes and layout stay the same.
    pub display_scale: f64,
    /// Key drawn over a corner of the tree; none draws no legend.
    pub legend: Option<TreeLegend>,
}

impl Default for TreeFigureStyle {
    fn default() -> Self {
        Self {
            theme: Theme::Light,
            background: None,
            font_family: None,
            title: None,
            tree_width_pt: 360.0,
            width_pt: None,
            row_pt: 12.0,
            margin_pt: 12.0,
            branch_width_pt: 0.75,
            branch_color: None,
            colormap: Colormap::Viridis,
            tip_size_pt: 8.0,
            bold_tips: false,
            show_tip_names: true,
            align_tips: false,
            node_label_size_pt: 6.0,
            show_node_labels: true,
            symbol_size_pt: 4.0,
            bar_color: None,
            bar_opacity: 0.28,
            bar_thickness: 0.4,
            axis: TreeAxisKind::ScaleBar,
            grid: false,
            scale_bar_length: None,
            scale_bar_align: TreeScaleBarAlign::Left,
            axis_unit: String::new(),
            axis_label: None,
            axis_decimals: None,
            display_scale: 1.0,
            legend: None,
        }
    }
}

/// Typst figure of a [`TreeScene`].
pub struct TreeFigure<'a> {
    scene: &'a TreeScene,
    style: &'a TreeFigureStyle,
}

impl<'a> TreeFigure<'a> {
    pub fn new(scene: &'a TreeScene, style: &'a TreeFigureStyle) -> Self {
        Self { scene, style }
    }

    /// Self-contained Typst source on a page that fits the figure.
    pub fn to_typst(&self) -> String {
        let tokens = ChartTokens::with_background(&self.style.theme, self.style.background);
        let mut out = String::with_capacity(256 + self.scene.row_count * 400);
        markup::auto_page_rule(&mut out, 0.0, tokens.background);
        markup::text_rule(
            &mut out,
            self.style.font_family.as_deref(),
            tokens.text,
            self.style.tip_size_pt,
        );
        out.push('\n');
        out.push_str(&self.to_typst_block());
        out
    }

    /// Typst `block` of the figure without page rules, to place inside
    /// another document.
    pub fn to_typst_block(&self) -> String {
        Layout::new(self.scene, self.style).emit()
    }

    /// Number of lines, labels, and symbols the figure draws, after merging
    /// lines of a shrunken figure.
    pub fn drawn_items(&self) -> usize {
        Layout::new(self.scene, self.style).drawn_items()
    }

    /// Fails when the figure draws more than [`MAX_FIGURE_ITEMS`], with how
    /// many tips of this tree fit, before any memory is used for it.
    pub fn check_size(&self) -> Result<()> {
        let items = self.drawn_items();
        if items <= MAX_FIGURE_ITEMS {
            return Ok(());
        }
        let tips = self.scene.row_count;
        let fit = (tips as f64 * MAX_FIGURE_ITEMS as f64 / items as f64) as usize;
        bail!(
            "Tree too large for a figure: {} tips. Figures fit about {} tips of this tree. \
             Fold clades or hide labels first",
            group_digits(tips),
            group_digits(round_down(fit))
        );
    }

    /// Width and height of the figure in points.
    pub fn size_pt(&self) -> (f64, f64) {
        let layout = Layout::new(self.scene, self.style);
        (layout.width, layout.height)
    }

    /// The figure as a panel of a composed figure. Set `width_pt` in the
    /// style to the panel width so text keeps its size.
    pub fn to_panel_content(&self) -> Result<PanelContent> {
        self.check()?;
        let (width_pt, height_pt) = self.size_pt();
        Ok(PanelContent::Block {
            typst: self.to_typst_block(),
            width_pt,
            height_pt,
        })
    }

    /// Write the Typst source to `output`.
    pub fn write_typst(&self, output: &Path) -> Result<()> {
        self.check()?;
        write_bytes(output, self.to_typst().as_bytes())
    }

    /// Compile the figure to `format` with the embedded Typst compiler.
    #[cfg(feature = "typst")]
    pub fn render_bytes(
        &self,
        format: &PlotFormat,
        fonts: &PlotFonts,
        pdf_standard: TypstPdfStandard,
        png_scale: f32,
    ) -> Result<Vec<u8>> {
        use anyhow::Context;
        use segul_plot::typst::{compile_to_pdf, compile_to_png, compile_to_svg};

        self.check()?;
        if *format == PlotFormat::Typst {
            return Ok(self.to_typst().into_bytes());
        }
        if *format == PlotFormat::Png {
            // Fail before compiling, which takes long for large trees.
            let (width_pt, height_pt) = self.size_pt();
            segul_plot::typst::check_png_page(width_pt, height_pt, png_scale)?;
        }
        let options = TypstOptions {
            mode: TypstDocumentMode::Standalone,
            theme: self.style.theme,
            background: self.style.background,
            font_family: self
                .style
                .font_family
                .clone()
                .or_else(|| fonts.family().map(str::to_string)),
            pdf_standard,
            ..TypstOptions::default()
        };
        let mut style = self.style.clone();
        style.font_family = options.font_family.clone();
        let source = TreeFigure::new(self.scene, &style).to_typst();
        match format {
            PlotFormat::Pdf => compile_to_pdf(&source, fonts, &options),
            PlotFormat::Svg => compile_to_svg(&source, fonts, &options)?
                .into_iter()
                .next()
                .map(String::into_bytes)
                .context("Typst compilation produced no pages"),
            PlotFormat::Png => compile_to_png(&source, fonts, &options, png_scale)?
                .into_iter()
                .next()
                .context("Typst compilation produced no pages"),
            PlotFormat::Typst => unreachable!("handled above"),
        }
    }

    /// Compile the figure to `output` in `format`.
    #[cfg(feature = "typst")]
    pub fn render(
        &self,
        output: &Path,
        format: &PlotFormat,
        fonts: &PlotFonts,
        pdf_standard: TypstPdfStandard,
        png_scale: f32,
    ) -> Result<()> {
        let bytes = self.render_bytes(format, fonts, pdf_standard, png_scale)?;
        write_bytes(output, &bytes)
    }

    fn check(&self) -> Result<()> {
        if self.scene.is_empty() {
            bail!("The tree has nothing to draw");
        }
        if !(self.style.tree_width_pt > 0.0 && self.style.row_pt > 0.0) {
            bail!("Tree width and row height must be above zero");
        }
        self.check_size()
    }
}

/// Positions of the figure parts, in points.
pub(super) struct Layout<'a> {
    scene: &'a TreeScene,
    style: &'a TreeFigureStyle,
    tokens: ChartTokens,
    line: Rgb,
    // Left edge and top of the tree drawing.
    left: f64,
    top: f64,
    x_min: f64,
    per_unit: f64,
    tree_width: f64,
    label_x: f64,
    // Right end of the tip names of the whole tree, as drawn.
    names_end: f64,
    // Left edge of each clade bar, in the order of `scene.clade_bars`.
    bar_xs: Vec<f64>,
    pub(super) width: f64,
    pub(super) height: f64,
    // Text drawn turned back, for a figure mirrored as a whole, so it
    // still reads left to right.
    flip_text: bool,
}

impl<'a> Layout<'a> {
    pub(super) fn new(scene: &'a TreeScene, style: &'a TreeFigureStyle) -> Self {
        Self::with_flip(scene, style, false)
    }

    /// Layout of a figure that is drawn mirrored as a whole, with its text
    /// turned back to read left to right.
    pub(super) fn mirrored(scene: &'a TreeScene, style: &'a TreeFigureStyle) -> Self {
        Self::with_flip(scene, style, true)
    }

    fn with_flip(scene: &'a TreeScene, style: &'a TreeFigureStyle, flip_text: bool) -> Self {
        let tokens = ChartTokens::with_background(&style.theme, style.background);
        let line = style.branch_color.unwrap_or(tokens.text);
        let margin = style.margin_pt.max(0.0);
        let title_h = match &style.title {
            Some(title) if !title.is_empty() => style.tip_size_pt * 2.2,
            _ => 0.0,
        };
        let label_w = if style.show_tip_names {
            scene
                .tips
                .iter()
                .map(|t| tip_display(t).chars().count())
                .max()
                .unwrap_or(0) as f64
                * style.tip_size_pt
                * CHAR_SHARE
                + style.row_pt
        } else {
            0.0
        };
        let bar_widths = clade_bar_widths(scene, style);
        let bars_w: f64 = bar_widths.iter().sum();
        let tree_width = match style.width_pt {
            Some(total) => {
                (total - 2.0 * margin - LABEL_GAP - label_w - bars_w).max(MIN_TREE_WIDTH)
            }
            None => style.tree_width_pt,
        };
        let (x_min, x_max) = scene.x_range;
        let span = (x_max - x_min).max(f64::EPSILON);
        let per_unit = tree_width / span;
        let left = margin;
        let top = margin + title_h + style.row_pt * 0.5;
        let label_x = left + tree_width + LABEL_GAP;
        let axis_h = match style.axis {
            TreeAxisKind::None => 0.0,
            _ => {
                AXIS_AREA
                    + if style.axis_label.is_some() {
                        12.0
                    } else {
                        0.0
                    }
            }
        };
        let height =
            top + scene.row_count as f64 * style.row_pt - style.row_pt * 0.5 + axis_h + margin;
        let mut layout = Self {
            scene,
            style,
            tokens,
            line,
            left,
            top,
            x_min,
            per_unit,
            tree_width,
            label_x,
            names_end: left + tree_width,
            bar_xs: Vec::new(),
            width: 0.0,
            height,
            flip_text,
        };
        layout.names_end = layout.name_end(f64::NEG_INFINITY, f64::INFINITY);
        layout.bar_xs = layout.place_bars(&bar_widths);
        let stroke = clade_bar_stroke(style);
        let bars_right = scene
            .clade_bars
            .iter()
            .zip(&layout.bar_xs)
            .map(|(bar, x)| {
                let label = if bar.label.is_empty() {
                    0.0
                } else {
                    LABEL_GAP + text_width(&bar.label, style.tip_size_pt) + 2.0
                };
                x + stroke + label
            })
            .fold(f64::NEG_INFINITY, f64::max);
        // Fitted figures end at the content; set widths never shrink.
        let content = layout
            .names_end
            .max(bars_right)
            .max(left + tree_width + LABEL_GAP)
            + margin;
        layout.width = match style.width_pt {
            Some(total) => total.max(content),
            None => content,
        };
        layout
    }

    // Right end of the drawn tip names on rows `top_y` to `bottom_y`, or of
    // the tips without names. Text widths are estimated, so a little room
    // is left after them.
    fn name_end(&self, top_y: f64, bottom_y: f64) -> f64 {
        let row = self.style.row_pt;
        // Names hidden in a shrunk figure keep their room, so the size does
        // not depend on the scale it is shown at.
        let shows_names = self.style.show_tip_names;
        let size = self.style.tip_size_pt;
        let mut end = f64::NEG_INFINITY;
        for tip in &self.scene.tips {
            if tip.y < top_y || tip.y > bottom_y {
                continue;
            }
            let x = self.px(tip.x);
            let tip_end = if tip.folded_tips.is_some() {
                let wedge = x + row / 3.0 * 1.5;
                if shows_names {
                    wedge + LABEL_GAP + text_width(&tip_display(tip), size)
                } else {
                    wedge
                }
            } else if !shows_names {
                x
            } else {
                let start = if self.style.align_tips {
                    self.label_x
                } else {
                    x + LABEL_GAP
                };
                start + text_width(&tip_display(tip), size)
            };
            end = end.max(tip_end);
        }
        if end.is_finite() {
            end + row * 0.25
        } else {
            self.left + self.tree_width
        }
    }

    // Left edge of each clade bar: after the names its alignment names,
    // pushed out past bars of lower columns on overlapping rows so bars
    // never cross, then past the lower columns themselves.
    fn place_bars(&self, widths: &[f64]) -> Vec<f64> {
        let bars = &self.scene.clade_bars;
        let mut order: Vec<usize> = (0..bars.len()).collect();
        order.sort_by_key(|&i| bars[i].column);
        let mut anchors = vec![0.0; bars.len()];
        for (n, &i) in order.iter().enumerate() {
            let bar = &bars[i];
            let mut anchor = match bar.align_to {
                CladeMarkAlign::Tree => self.names_end,
                CladeMarkAlign::Clade => self.name_end(bar.top_y, bar.bottom_y),
            };
            for &j in &order[..n] {
                let lower = &bars[j];
                let overlaps = lower.column < bar.column
                    && !(lower.bottom_y < bar.top_y || lower.top_y > bar.bottom_y);
                if overlaps {
                    anchor = anchor.max(anchors[j]);
                }
            }
            anchors[i] = anchor;
        }
        bars.iter()
            .zip(anchors)
            .map(|(bar, anchor)| {
                let below: f64 = widths.iter().take(bar.column).sum();
                anchor + below + CLADE_BAR_GAP
            })
            .collect()
    }

    /// Right end of the tip name on row `y`, or of the tip without names.
    pub(super) fn tip_end(&self, y: f64) -> f64 {
        self.name_end(y - 0.25, y + 0.25)
    }

    pub(super) fn emit(&self) -> String {
        let mut out = String::with_capacity(128 + self.scene.row_count * 400);
        let _ = writeln!(
            out,
            "#block(width: {}pt, height: {}pt, fill: {}, breakable: false)[",
            markup::num(self.width),
            markup::num(self.height),
            markup::rgb(self.tokens.background)
        );
        // Written straight into the block, unindented, so large trees keep
        // one copy of the source.
        self.emit_title(&mut out);
        if self.style.grid && self.style.axis == TreeAxisKind::Ruler {
            self.emit_grid(&mut out);
        }
        self.emit_clade_boxes(&mut out);
        self.emit_bars(&mut out);
        self.emit_branches(&mut out);
        self.emit_highlights(&mut out);
        self.emit_symbols(&mut out);
        self.emit_node_labels(&mut out);
        self.emit_tips(&mut out);
        self.emit_clade_bars(&mut out);
        self.emit_axis(&mut out);
        self.emit_legend(&mut out);
        out.push_str("]\n");
        out
    }

    fn px(&self, x: f64) -> f64 {
        self.left + (x - self.x_min) * self.per_unit
    }

    pub(super) fn py(&self, y: f64) -> f64 {
        self.top + y * self.style.row_pt
    }

    fn emit_title(&self, out: &mut String) {
        let Some(title) = self.style.title.as_deref().filter(|t| !t.is_empty()) else {
            return;
        };
        let size = self.style.tip_size_pt * 1.4;
        self.text_box(
            out,
            self.left,
            self.style.margin_pt,
            self.width - 2.0 * self.style.margin_pt,
            size * 1.4,
            title,
            TextStyle {
                size_pt: size,
                color: self.tokens.text,
                bold: true,
                italic: false,
                align: TextAlign::Left,
            },
        );
    }

    fn bar_color(&self) -> Rgb {
        self.style.bar_color.unwrap_or(Rgb::new(0x1B, 0x9E, 0x77))
    }

    fn emit_bars(&self, out: &mut String) {
        let color = self.bar_color();
        let h = self.style.row_pt * self.style.bar_thickness.clamp(0.05, 1.0);
        for bar in &self.scene.bars {
            let (a, b) = (self.px(bar.from), self.px(bar.to));
            let _ = writeln!(
                out,
                "#place(top + left, dx: {}pt, dy: {}pt, rect(width: {}pt, height: {}pt, fill: {}, stroke: none))",
                markup::num(a.min(b)),
                markup::num(self.py(bar.y) - h * 0.5),
                markup::num((b - a).abs()),
                markup::num(h),
                markup::rgba(color, self.style.bar_opacity)
            );
        }
    }

    fn emit_clade_boxes(&self, out: &mut String) {
        let row = self.style.row_pt;
        // Padding around the node and the tips, so both sit inside.
        let pad = row * 0.35;
        for clade in &self.scene.clade_boxes {
            let x = self.px(clade.x) - pad;
            let right = match (clade.reach, clade.align_to) {
                (CladeBoxReach::Tips, _) => self.px(clade.tips_x) + pad,
                (CladeBoxReach::Names, CladeMarkAlign::Tree) => self.names_end,
                (CladeBoxReach::Names, CladeMarkAlign::Clade) => {
                    self.name_end(clade.top_y, clade.bottom_y)
                }
            };
            let y = self.py(clade.top_y) - row * 0.5;
            let width = (right - x).max(0.0);
            let height = (clade.bottom_y - clade.top_y) * row + row;
            let _ = writeln!(
                out,
                "#place(top + left, dx: {}pt, dy: {}pt, rect(width: {}pt, height: {}pt, radius: {}pt, fill: {}, stroke: none))",
                markup::num(x),
                markup::num(y),
                markup::num(width),
                markup::num(height),
                markup::num(clade_box_radius(width, height, clade.radius)),
                markup::rgba(clade.color, CLADE_BOX_OPACITY)
            );
        }
    }

    fn highlight_width(&self) -> f64 {
        (self.style.branch_width_pt * 2.0).max(self.style.branch_width_pt + 0.75)
    }

    fn emit_highlights(&self, out: &mut String) {
        let width = self.highlight_width();
        let cap = width / 2.0;
        for highlight in &self.scene.highlights {
            for c in &highlight.connectors {
                markup::vline(
                    out,
                    self.px(c.x),
                    self.py(c.top_y) - cap,
                    self.py(c.bottom_y) + cap,
                    width,
                    highlight.color,
                );
            }
            for b in &highlight.branches {
                markup::hline(
                    out,
                    self.px(b.from),
                    self.px(b.to),
                    self.py(b.y),
                    width,
                    highlight.color,
                );
            }
        }
    }

    fn emit_clade_bars(&self, out: &mut String) {
        let row = self.style.row_pt;
        let stroke = clade_bar_stroke(self.style);
        let size = self.style.tip_size_pt;
        let shows_text = self.shows_text(size);
        for (bar, &x) in self.scene.clade_bars.iter().zip(&self.bar_xs) {
            // Inset from the row edges so bars of adjacent clades stay apart.
            let top = self.py(bar.top_y) - row * 0.4;
            let bottom = self.py(bar.bottom_y) + row * 0.4;
            let _ = writeln!(
                out,
                "#place(top + left, dx: {}pt, dy: {}pt, rect(width: {}pt, height: {}pt, fill: {}, stroke: none))",
                markup::num(x),
                markup::num(top),
                markup::num(stroke),
                markup::num(bottom - top),
                markup::rgb(bar.color)
            );
            if !shows_text || bar.label.is_empty() {
                continue;
            }
            let h = row.max(size * 1.2);
            let y = match bar.align {
                CladeLabelAlign::Top => top,
                CladeLabelAlign::Center => (top + bottom) * 0.5 - h * 0.5,
                CladeLabelAlign::Bottom => bottom - h,
            };
            self.text_box(
                out,
                x + stroke + LABEL_GAP,
                y,
                text_width(&bar.label, size) + 2.0,
                h,
                &bar.label,
                TextStyle {
                    size_pt: size,
                    color: self.tokens.text,
                    bold: false,
                    italic: false,
                    align: TextAlign::Left,
                },
            );
        }
    }

    fn emit_branches(&self, out: &mut String) {
        if self.is_shrunk() {
            self.emit_merged_branches(out);
            return;
        }
        let width = self.style.branch_width_pt;
        // Connectors reach half a line past their ends to fill the outer
        // corner where they meet the flat-ended branches.
        let cap = width / 2.0;
        for c in &self.scene.connectors {
            markup::vline(
                out,
                self.px(c.x),
                self.py(c.top_y) - cap,
                self.py(c.bottom_y) + cap,
                width,
                self.line,
            );
        }
        for b in &self.scene.branches {
            let color = b.color.map_or(self.line, |t| self.style.colormap.at(t));
            markup::hline(
                out,
                self.px(b.from),
                self.px(b.to),
                self.py(b.y),
                width,
                color,
            );
        }
    }

    // Branches of a shrunken figure, merged where they meet on the page: a
    // tree of thousands of tips shrunk into a panel draws hundreds of lines
    // instead of tens of thousands.
    fn emit_merged_branches(&self, out: &mut String) {
        let width = self.style.branch_width_pt;
        let cap = width / 2.0;
        let (vertical, horizontal) = self.merged_lines();
        for (x, top, bottom) in vertical {
            markup::vline(out, x, top - cap, bottom + cap, width, self.line);
        }
        for (y, from, to, color) in horizontal {
            markup::hline(out, from, to, y, width, color);
        }
    }

    // Connectors as (x, top, bottom) and branches as (y, from, to, color),
    // in points, joined where they lie within one merge step on the page.
    #[allow(clippy::type_complexity)]
    fn merged_lines(&self) -> (Vec<(f64, f64, f64)>, Vec<(f64, f64, f64, Rgb)>) {
        let step = MERGE_DISTANCE / self.display_scale();
        let snap = |v: f64| (v / step).round() as i64;
        let mut columns: HashMap<i64, Vec<(f64, f64)>> = HashMap::new();
        for c in &self.scene.connectors {
            let (top, bottom) = (self.py(c.top_y), self.py(c.bottom_y));
            columns
                .entry(snap(self.px(c.x)))
                .or_default()
                .push((top.min(bottom), top.max(bottom)));
        }
        let mut rows: HashMap<(i64, [u8; 3]), Vec<(f64, f64)>> = HashMap::new();
        for b in &self.scene.branches {
            let color = b.color.map_or(self.line, |t| self.style.colormap.at(t));
            let (from, to) = (self.px(b.from), self.px(b.to));
            rows.entry((snap(self.py(b.y)), [color.r, color.g, color.b]))
                .or_default()
                .push((from.min(to), from.max(to)));
        }
        let mut columns: Vec<_> = columns.into_iter().collect();
        columns.sort_unstable_by_key(|(x, _)| *x);
        let vertical = columns
            .into_iter()
            .flat_map(|(x, spans)| {
                merge_spans(spans, step)
                    .into_iter()
                    .map(move |(top, bottom)| (x as f64 * step, top, bottom))
            })
            .collect();
        let mut rows: Vec<_> = rows.into_iter().collect();
        rows.sort_unstable_by_key(|(key, _)| *key);
        let horizontal = rows
            .into_iter()
            .flat_map(|((y, [r, g, b]), spans)| {
                merge_spans(spans, step)
                    .into_iter()
                    .map(move |(from, to)| (y as f64 * step, from, to, Rgb::new(r, g, b)))
            })
            .collect();
        (vertical, horizontal)
    }

    // Items `emit` draws, counted without drawing them.
    pub(super) fn drawn_items(&self) -> usize {
        let lines = if self.is_shrunk() {
            let (vertical, horizontal) = self.merged_lines();
            vertical.len() + horizontal.len()
        } else {
            self.scene.connectors.len() + self.scene.branches.len()
        };
        let symbols = if self.shows_text(self.style.symbol_size_pt) {
            self.scene.symbols.len()
        } else {
            0
        };
        let node_labels =
            if self.style.show_node_labels && self.shows_text(self.style.node_label_size_pt) {
                self.scene.node_labels.len()
            } else {
                0
            };
        let shows_names = self.style.show_tip_names && self.shows_text(self.style.tip_size_pt);
        let folded = self
            .scene
            .tips
            .iter()
            .filter(|t| t.folded_tips.is_some())
            .count();
        let names = if shows_names {
            // Aligned names add a dotted leader each.
            self.scene.tips.len() * if self.style.align_tips { 2 } else { 1 }
        } else {
            0
        };
        let highlights: usize = self
            .scene
            .highlights
            .iter()
            .map(|h| h.branches.len() + h.connectors.len())
            .sum();
        let clade_marks = self.scene.clade_boxes.len() + self.scene.clade_bars.len() * 2;
        lines
            + self.scene.bars.len()
            + symbols
            + node_labels
            + folded
            + names
            + highlights
            + clade_marks
    }

    fn is_shrunk(&self) -> bool {
        self.display_scale() < 1.0
    }

    fn display_scale(&self) -> f64 {
        let scale = self.style.display_scale;
        if scale.is_finite() && scale > 0.0 {
            scale.min(1.0)
        } else {
            1.0
        }
    }

    // Whether text `size_pt` tall is large enough to read as shown.
    fn shows_text(&self, size_pt: f64) -> bool {
        size_pt * self.display_scale() >= MIN_SHOWN_TEXT
    }

    fn emit_symbols(&self, out: &mut String) {
        if !self.shows_text(self.style.symbol_size_pt) {
            return;
        }
        let r = self.style.symbol_size_pt * 0.5;
        for s in &self.scene.symbols {
            let (cx, cy) = (self.px(s.x), self.py(s.y));
            if s.strong {
                markup::dot(out, cx, cy, r, self.line);
            } else {
                let _ = writeln!(
                    out,
                    "#place(top + left, dx: {}pt, dy: {}pt, circle(radius: {}pt, fill: {}, stroke: 0.6pt + {}))",
                    markup::num(cx - r),
                    markup::num(cy - r),
                    markup::num(r),
                    markup::rgb(self.tokens.background),
                    markup::rgb(self.line)
                );
            }
        }
    }

    fn emit_node_labels(&self, out: &mut String) {
        if !self.style.show_node_labels || !self.shows_text(self.style.node_label_size_pt) {
            return;
        }
        let size = self.style.node_label_size_pt;
        for label in &self.scene.node_labels {
            let w = label.text.chars().count() as f64 * size * CHAR_SHARE + 2.0;
            // Above the branch, ending at the node.
            self.text_box(
                out,
                self.px(label.x) - w - 1.0,
                self.py(label.y) - size * 1.3,
                w,
                size * 1.2,
                &label.text,
                TextStyle {
                    size_pt: size,
                    color: self.tokens.axis,
                    bold: false,
                    italic: false,
                    align: TextAlign::Right,
                },
            );
        }
    }

    fn emit_tips(&self, out: &mut String) {
        let row = self.style.row_pt;
        let shows_names = self.style.show_tip_names && self.shows_text(self.style.tip_size_pt);
        for tip in &self.scene.tips {
            let cy = self.py(tip.y);
            let mut x = self.px(tip.x) + LABEL_GAP;
            if tip.folded_tips.is_some() {
                let half = row / 3.0;
                let x0 = self.px(tip.x);
                let _ = writeln!(
                    out,
                    "#place(top + left, polygon(fill: {}, stroke: none, ({}pt, {}pt), ({}pt, {}pt), ({}pt, {}pt)))",
                    markup::rgba(self.line, 0.35),
                    markup::num(x0),
                    markup::num(cy),
                    markup::num(x0 + half * 1.5),
                    markup::num(cy - half),
                    markup::num(x0 + half * 1.5),
                    markup::num(cy + half)
                );
                x = x0 + half * 1.5 + LABEL_GAP;
                if shows_names {
                    self.emit_label(out, x, cy, &[LabelSpan::plain(tip_display(tip))]);
                }
                continue;
            }
            if !shows_names {
                continue;
            }
            if self.style.align_tips {
                let end = self.label_x - LABEL_GAP * 0.5;
                if end - x > 2.0 {
                    let _ = writeln!(
                        out,
                        "#place(top + left, dx: {}pt, dy: {}pt, line(length: {}pt, stroke: (paint: {}, thickness: 0.4pt, dash: \"dotted\")))",
                        markup::num(x),
                        markup::num(cy),
                        markup::num(end - x),
                        markup::rgba(self.tokens.axis, 0.6)
                    );
                }
                x = self.label_x;
            }
            self.emit_label(out, x, cy, &tip.label);
        }
    }

    fn emit_label(&self, out: &mut String, x: f64, cy: f64, spans: &[LabelSpan]) {
        let size = self.style.tip_size_pt;
        let h = self.style.row_pt.max(size * 1.2);
        let weight = if self.style.bold_tips {
            ", weight: \"bold\""
        } else {
            ""
        };
        let parts: Vec<String> = spans
            .iter()
            .filter(|s| !s.text.is_empty())
            .map(|s| {
                let style = if s.italic { ", style: \"italic\"" } else { "" };
                format!("text({}{})", markup::string(&s.text), style)
            })
            .collect();
        if parts.is_empty() {
            return;
        }
        let (open, close) = self.flip_marks();
        let _ = writeln!(
            out,
            "#place(top + left, dx: {}pt, dy: {}pt, {open}box(height: {}pt, align(left + horizon, text(size: {}pt{}, fill: {})[#{}])){close})",
            markup::num(x),
            markup::num(cy - h * 0.5),
            markup::num(h),
            markup::num(size),
            weight,
            markup::rgb(self.tokens.text),
            parts.join("#")
        );
    }

    // Wraps text so it reads left to right on a mirrored figure.
    fn flip_marks(&self) -> (&'static str, &'static str) {
        if self.flip_text {
            ("scale(x: -100%, ", ")")
        } else {
            ("", "")
        }
    }

    // A text box, as `markup::text_box` draws it. On a mirrored figure the
    // box turns back around its middle, so left and right alignment swap
    // to keep the text at the same end of the box.
    #[allow(clippy::too_many_arguments)]
    fn text_box(
        &self,
        out: &mut String,
        x: f64,
        y: f64,
        w: f64,
        h: f64,
        content: &str,
        style: TextStyle,
    ) {
        if !self.flip_text {
            markup::text_box(out, x, y, w, h, content, style);
            return;
        }
        let align = match style.align {
            TextAlign::Left => "right",
            TextAlign::Center => "center",
            TextAlign::Right => "left",
        };
        let weight = if style.bold { ", weight: \"bold\"" } else { "" };
        let italic = if style.italic {
            ", style: \"italic\""
        } else {
            ""
        };
        let _ = writeln!(
            out,
            "#place(top + left, dx: {}pt, dy: {}pt, scale(x: -100%, box(width: {}pt, height: {}pt, \
             align({align} + horizon, text(size: {}pt{weight}{italic}, fill: {}, {})))))",
            markup::num(x),
            markup::num(y),
            markup::num(w.max(0.0)),
            markup::num(h.max(0.0)),
            markup::num(style.size_pt),
            markup::rgb(style.color),
            markup::string(content)
        );
    }

    // The legend, laid out by Typst, placed in its corner of the tree
    // drawing, above the axis.
    fn emit_legend(&self, out: &mut String) {
        let Some(legend) = self.style.legend.as_ref() else {
            return;
        };
        let size = legend.size_pt;
        if legend.entries.is_empty() || !self.shows_text(size) {
            return;
        }
        let gap = markup::num(size * 0.4);
        let is_last = legend.names == TreeLegendNames::Last;
        // Each row as its name and its keys, in the order shown.
        let pairs: Vec<[String; 2]> = legend
            .entries
            .iter()
            .map(|entry| {
                let (name, keys) = self.legend_cells(entry, size);
                let keys = format!(
                    "grid(columns: {}, column-gutter: {}pt, align: horizon, {})",
                    keys.len(),
                    gap,
                    keys.join(", ")
                );
                if is_last { [keys, name] } else { [name, keys] }
            })
            .collect();
        let title = legend
            .title
            .as_deref()
            .filter(|t| !t.trim().is_empty())
            .map(|title| {
                format!(
                    "text(size: {}pt, weight: \"bold\", fill: {}, {})",
                    markup::num(size),
                    markup::rgb(self.tokens.text),
                    markup::string(title.trim())
                )
            });
        let content = if legend.is_row {
            let mut rows: Vec<String> = pairs
                .iter()
                .map(|pair| {
                    format!(
                        "grid(columns: 2, column-gutter: {}pt, align: horizon, {})",
                        gap,
                        pair.join(", ")
                    )
                })
                .collect();
            rows.splice(0..0, title);
            format!(
                "stack(dir: ltr, spacing: {}pt, {})",
                markup::num(size * 1.2),
                rows.join(", ")
            )
        } else {
            // One grid, so names and keys line up in columns.
            let mut cells: Vec<String> = title
                .map(|t| format!("grid.cell(colspan: 2, {t})"))
                .into_iter()
                .collect();
            cells.extend(pairs.into_iter().flatten());
            format!(
                "grid(columns: 2, column-gutter: {}pt, row-gutter: {}pt, align: left + horizon, {})",
                markup::num(size * 0.8),
                markup::num(size * 0.4),
                cells.join(", ")
            )
        };
        let (fill, stroke) = match legend.background {
            TreeLegendBackground::Card => (
                markup::rgb(self.tokens.legend_background),
                format!("0.5pt + {}", markup::rgb(self.tokens.grid)),
            ),
            TreeLegendBackground::Outline => (
                "none".to_string(),
                format!("0.5pt + {}", markup::rgb(self.tokens.grid)),
            ),
            TreeLegendBackground::None => ("none".to_string(), "none".to_string()),
        };
        let margin = self.style.margin_pt.max(0.0);
        let tree_top = self.top - self.style.row_pt * 0.5;
        let tree_bottom =
            self.py(self.scene.row_count.saturating_sub(1) as f64) + self.style.row_pt * 0.5;
        let (align, dx, dy) = match legend.corner {
            TreeLegendCorner::TopLeft => ("top + left", self.left, tree_top),
            TreeLegendCorner::TopRight => ("top + right", -margin, tree_top),
            TreeLegendCorner::BottomLeft => ("bottom + left", self.left, tree_bottom - self.height),
            TreeLegendCorner::BottomRight => ("bottom + right", -margin, tree_bottom - self.height),
        };
        let _ = writeln!(
            out,
            "#place({}, dx: {}pt, dy: {}pt, block(inset: (x: {}pt, y: {}pt), radius: 2pt, \
             fill: {}, stroke: {}, {}))",
            align,
            markup::num(dx),
            markup::num(dy),
            markup::num(size * 0.6),
            markup::num(size * 0.4),
            fill,
            stroke,
            content
        );
    }

    // Typst name and key cells of one legend row.
    fn legend_cells(&self, entry: &TreeLegendEntry, size: f64) -> (String, Vec<String>) {
        let text = |value: &str, color: Rgb| {
            format!(
                "text(size: {}pt, fill: {}, {})",
                markup::num(size),
                markup::rgb(color),
                markup::string(value)
            )
        };
        let (value, dim) = (self.tokens.text, self.tokens.axis);
        let r = markup::num(size * 0.35);
        match entry {
            TreeLegendEntry::Symbols {
                strong,
                weak,
                label,
            } => (
                text(label, dim),
                vec![
                    format!(
                        "circle(radius: {}pt, fill: {}, stroke: none)",
                        r,
                        markup::rgb(self.line)
                    ),
                    text(strong, value),
                    format!(
                        "circle(radius: {}pt, fill: {}, stroke: 0.6pt + {})",
                        r,
                        markup::rgb(self.tokens.background),
                        markup::rgb(self.line)
                    ),
                    text(weak, value),
                ],
            ),
            TreeLegendEntry::Colors { label, min, max } => {
                let stops: Vec<String> = (0..=4)
                    .map(|i| markup::rgb(self.style.colormap.at(f64::from(i) / 4.0)))
                    .collect();
                (
                    text(label, dim),
                    vec![
                        text(min, value),
                        format!(
                            "box(width: {}pt, height: {}pt, fill: gradient.linear({}))",
                            markup::num(size * 5.0),
                            markup::num(size * 0.4),
                            stops.join(", ")
                        ),
                        text(max, value),
                    ],
                )
            }
            TreeLegendEntry::Bars { label } => {
                let color = self.bar_color();
                (
                    text(label, dim),
                    vec![format!(
                        "rect(width: {}pt, height: {}pt, fill: {}, stroke: none)",
                        markup::num(size * 1.4),
                        markup::num(size * 0.5),
                        markup::rgba(color, self.style.bar_opacity)
                    )],
                )
            }
            TreeLegendEntry::Note { label, value: note } => {
                (text(label, dim), vec![text(note, value)])
            }
        }
    }

    fn axis_top(&self) -> f64 {
        self.py(self.scene.row_count.saturating_sub(1) as f64) + self.style.row_pt * 0.5 + 6.0
    }

    fn emit_grid(&self, out: &mut String) {
        let bottom = self.axis_top() - 6.0;
        for (x, _) in self.ruler_ticks() {
            markup::vline(
                out,
                self.px(x),
                self.top - self.style.row_pt * 0.5,
                bottom,
                0.4,
                self.tokens.grid,
            );
        }
    }

    fn emit_axis(&self, out: &mut String) {
        let y = self.axis_top();
        let size = self.style.node_label_size_pt.max(6.0);
        let text_style = TextStyle {
            size_pt: size,
            color: self.tokens.text,
            bold: false,
            italic: false,
            align: TextAlign::Center,
        };
        match self.style.axis {
            TreeAxisKind::None => return,
            TreeAxisKind::ScaleBar => {
                let span = self.scene.x_range.1 - self.scene.x_range.0;
                let length = self
                    .style
                    .scale_bar_length
                    .filter(|l| *l > 0.0)
                    .unwrap_or_else(|| nice_step(span / RULER_TICKS));
                let w = length * self.per_unit;
                let text = self.axis_text(length, length);
                let box_w = (text.chars().count() as f64 * size * CHAR_SHARE).max(w) + 8.0;
                // The bar with its length centered below it, kept inside the
                // tree drawing.
                let room = (self.tree_width - box_w).max(0.0);
                let start = self.left
                    + match self.style.scale_bar_align {
                        TreeScaleBarAlign::Left => 0.0,
                        TreeScaleBarAlign::Center => room * 0.5,
                        TreeScaleBarAlign::Right => room,
                    };
                let bar_x = match self.style.scale_bar_align {
                    TreeScaleBarAlign::Left => self.left,
                    _ => start + (box_w - w) * 0.5,
                };
                markup::hline(out, bar_x, bar_x + w, y, 1.0, self.tokens.text);
                self.text_box(
                    out,
                    bar_x + w * 0.5 - box_w * 0.5,
                    y + 2.0,
                    box_w,
                    size * 1.4,
                    &text,
                    text_style,
                );
            }
            TreeAxisKind::Ruler => {
                let right = self.left + self.tree_width;
                markup::hline(out, self.left, right, y, 0.6, self.tokens.axis);
                let ticks = self.ruler_ticks();
                let step = ticks.get(1).map_or(1.0, |t| (t.0 - ticks[0].0).abs());
                let last = ticks.len().saturating_sub(1);
                for (i, (x, value)) in ticks.into_iter().enumerate() {
                    let px = self.px(x);
                    markup::vline(out, px, y, y + 3.0, 0.6, self.tokens.axis);
                    // The unit follows the last number only.
                    let text = if i == last {
                        self.axis_text(value, step)
                    } else {
                        self.axis_number(value, step)
                    };
                    let box_w = text.chars().count() as f64 * size * CHAR_SHARE + 8.0;
                    self.text_box(
                        out,
                        px - box_w * 0.5,
                        y + 4.0,
                        box_w,
                        size * 1.4,
                        &text,
                        text_style,
                    );
                }
            }
        }
        if let Some(label) = self.style.axis_label.as_deref().filter(|l| !l.is_empty()) {
            let w = self.tree_width;
            self.text_box(
                out,
                self.left,
                y + 4.0 + size * 1.6,
                w,
                size * 1.6,
                label,
                TextStyle {
                    size_pt: size * 1.1,
                    ..text_style
                },
            );
        }
    }

    /// Positions across and the numbers shown there, ages when the scene
    /// has them.
    fn ruler_ticks(&self) -> Vec<(f64, f64)> {
        let (lo, hi) = self.scene.x_range;
        let step = nice_step((hi - lo) / RULER_TICKS);
        if step.is_nan() || step <= 0.0 {
            return Vec::new();
        }
        let mut ticks = Vec::new();
        match self.scene.age_top {
            Some(top) => {
                // Round ages, counted back from the root age.
                let mut age = (top / step).floor() * step;
                while age >= -step * 1e-6 {
                    let x = top - age;
                    if x >= lo - step * 1e-6 {
                        ticks.push((x, age.max(0.0)));
                    }
                    age -= step;
                }
            }
            None => {
                let mut x = (lo / step).ceil() * step;
                while x <= hi + step * 1e-6 {
                    ticks.push((x, x));
                    x += step;
                }
            }
        }
        ticks
    }

    fn axis_number(&self, value: f64, step: f64) -> String {
        let decimals = self
            .style
            .axis_decimals
            .unwrap_or_else(|| step_decimals(step));
        format!("{value:.decimals$}")
    }

    fn axis_text(&self, value: f64, step: f64) -> String {
        let number = self.axis_number(value, step);
        if self.style.axis_unit.is_empty() {
            number
        } else {
            format!("{number} {}", self.style.axis_unit)
        }
    }
}

fn tip_text(tip: &SceneTip) -> String {
    tip.label.iter().map(|s| s.text.as_str()).collect()
}

/// Text drawn after a tip, with the tip count of a folded clade.
fn tip_display(tip: &SceneTip) -> String {
    let name = tip_text(tip);
    match tip.folded_tips {
        Some(count) if name.is_empty() => format!("{count} tips"),
        Some(count) => format!("{name} · {count} tips"),
        None => name,
    }
}

/// Round step near `raw`: 1, 2, or 5 times a power of ten.
/// Width of `text` set at `size_pt`, estimated from its characters.
fn text_width(text: &str, size_pt: f64) -> f64 {
    text.chars().count() as f64 * size_pt * CHAR_SHARE
}

/// Line width of clade bars.
/// Corner radius of a `width` by `height` box rounded by `percent` of half
/// its shorter side.
pub fn clade_box_radius(width: f64, height: f64, percent: u8) -> f64 {
    width.min(height) * 0.5 * f64::from(percent.min(100)) / 100.0
}

fn clade_bar_stroke(style: &TreeFigureStyle) -> f64 {
    (style.branch_width_pt * 2.0).max(1.5)
}

/// Width of each clade bar column, with the gap before it and its widest
/// label.
fn clade_bar_widths(scene: &TreeScene, style: &TreeFigureStyle) -> Vec<f64> {
    let mut widths: Vec<f64> = Vec::new();
    let stroke = clade_bar_stroke(style);
    for bar in &scene.clade_bars {
        if widths.len() <= bar.column {
            widths.resize(bar.column + 1, 0.0);
        }
        let label = if bar.label.is_empty() {
            0.0
        } else {
            LABEL_GAP + text_width(&bar.label, style.tip_size_pt) + 2.0
        };
        let w = CLADE_BAR_GAP + stroke + label;
        widths[bar.column] = widths[bar.column].max(w);
    }
    // Empty columns, if any, still keep the gap.
    for w in &mut widths {
        *w = w.max(CLADE_BAR_GAP + stroke);
    }
    widths
}

fn nice_step(raw: f64) -> f64 {
    if !(raw.is_finite() && raw > 0.0) {
        return 1.0;
    }
    let power = 10f64.powf(raw.log10().floor());
    let fraction = raw / power;
    let nice = if fraction < 1.5 {
        1.0
    } else if fraction < 3.5 {
        2.0
    } else if fraction < 7.5 {
        5.0
    } else {
        10.0
    };
    nice * power
}

/// Decimals needed to show multiples of `step`.
fn step_decimals(step: f64) -> usize {
    if !(step.is_finite() && step > 0.0) || step >= 1.0 {
        return 0;
    }
    (-step.log10().floor()).max(0.0) as usize
}

pub(super) fn write_bytes(output: &Path, bytes: &[u8]) -> Result<()> {
    use anyhow::Context;

    if let Some(parent) = output.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("Failed creating a folder for {}", output.display()))?;
    }
    std::fs::write(output, bytes)
        .with_context(|| format!("Failed writing tree figure to {}", output.display()))
}

// `value` with thousands separated by commas, such as `3,676,264`.
pub(super) fn group_digits(value: usize) -> String {
    let digits = value.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

// `value` rounded down to two significant digits, such as 230,000 for
// 234,567, so limits read as estimates.
pub(super) fn round_down(value: usize) -> usize {
    let mut unit = 1;
    while value / unit >= 100 {
        unit *= 10;
    }
    value / unit * unit
}

// `spans` sorted and joined where they overlap or lie within `gap`.
fn merge_spans(mut spans: Vec<(f64, f64)>, gap: f64) -> Vec<(f64, f64)> {
    spans.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
    let mut merged: Vec<(f64, f64)> = Vec::with_capacity(spans.len());
    for (start, end) in spans {
        match merged.last_mut() {
            Some(last) if start <= last.1 + gap => last.1 = last.1.max(end),
            _ => merged.push((start, end)),
        }
    }
    merged
}

#[cfg(test)]
mod test {
    use super::*;
    use crate::parser::tree::parse_tree_str;

    fn scene(newick: &str, scale: TreeScale) -> TreeScene {
        let view = TreeView::new(parse_tree_str(newick).unwrap());
        TreeScene::from_view(&view, scale)
    }

    #[test]
    fn test_scene_from_view() {
        let scene = scene("((A:1,B:2)95:1,C:3);", TreeScale::Length);
        assert_eq!(scene.row_count, 3);
        assert_eq!(scene.tips.len(), 3);
        assert_eq!(scene.connectors.len(), 2);
        assert_eq!(scene.node_labels.len(), 1);
        assert_eq!(scene.node_labels[0].text, "95");
        assert_eq!(scene.x_range, (0.0, 3.0));
    }

    #[test]
    fn test_folded_clade() {
        let mut view = TreeView::new(parse_tree_str("((A:1,B:2)95:1,C:3);").unwrap());
        let clade = view.tree().parent(view.row_node(0)).unwrap();
        view.toggle_fold(clade);
        let scene = TreeScene::from_view(&view, TreeScale::Length);
        assert_eq!(scene.tips.len(), 2);
        assert_eq!(scene.tips[0].folded_tips, Some(2));
        let source = TreeFigure::new(&scene, &TreeFigureStyle::default()).to_typst();
        assert!(source.contains("polygon("));
        assert!(source.contains("2 tips"));
    }

    #[test]
    fn test_typst_parts() {
        let scene = scene("((A:1,B:2)95:1,C:3);", TreeScale::Length);
        let style = TreeFigureStyle {
            title: Some("Example".to_string()),
            axis: TreeAxisKind::Ruler,
            grid: true,
            axis_unit: "subs/site".to_string(),
            axis_label: Some("Distance".to_string()),
            align_tips: true,
            ..TreeFigureStyle::default()
        };
        let source = TreeFigure::new(&scene, &style).to_typst();
        assert!(source.starts_with("#set page(width: auto, height: auto"));
        assert!(source.contains("\"Example\""));
        assert!(source.contains("subs/site"));
        assert!(source.contains("\"Distance\""));
        assert!(source.contains("dash: \"dotted\""));
    }

    #[test]
    fn test_italic_spans() {
        let mut scene = scene("(A:1,B:1);", TreeScale::Length);
        scene.tips[0].label = vec![
            LabelSpan {
                text: "Homo sapiens".to_string(),
                italic: true,
            },
            LabelSpan::plain(" A1"),
        ];
        let source = TreeFigure::new(&scene, &TreeFigureStyle::default()).to_typst();
        assert!(source.contains("text(\"Homo sapiens\", style: \"italic\")#text(\" A1\")"));
    }

    #[test]
    fn test_age_ticks() {
        let scene = TreeScene {
            row_count: 1,
            x_range: (0.0, 10.0),
            age_top: Some(10.0),
            tips: vec![SceneTip {
                y: 0.0,
                x: 10.0,
                label: vec![LabelSpan::plain("A")],
                folded_tips: None,
            }],
            ..TreeScene::default()
        };
        let style = TreeFigureStyle::default();
        let ticks = Layout::new(&scene, &style).ruler_ticks();
        assert_eq!(ticks.first(), Some(&(0.0, 10.0)));
        assert_eq!(ticks.last(), Some(&(10.0, 0.0)));
    }

    #[test]
    fn test_empty_scene_fails() {
        let scene = TreeScene::default();
        let style = TreeFigureStyle::default();
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("tree.typ");
        assert!(TreeFigure::new(&scene, &style).write_typst(&out).is_err());
    }

    #[test]
    fn test_fit_width() {
        let scene = scene("((A:1,B:2)95:1,C:3);", TreeScale::Length);
        let style = TreeFigureStyle {
            width_pt: Some(240.0),
            ..TreeFigureStyle::default()
        };
        let layout = Layout::new(&scene, &style);
        assert!((layout.width - 240.0).abs() < 1e-6);
        assert!(layout.tree_width < 240.0);
    }

    #[test]
    fn test_scale_bar_align() {
        let scene = scene("((A:1,B:2)95:1,C:3);", TreeScale::Length);
        // Start of the scale bar line.
        let bar_x = |align: TreeScaleBarAlign| {
            let style = TreeFigureStyle {
                scale_bar_align: align,
                scale_bar_length: Some(1.0),
                ..TreeFigureStyle::default()
            };
            let layout = Layout::new(&scene, &style);
            let mut out = String::new();
            layout.emit_axis(&mut out);
            let at = out.find("dx: ").unwrap() + 4;
            let end = out[at..].find("pt").unwrap() + at;
            out[at..end].parse::<f64>().unwrap()
        };
        let (left, center, right) = (
            bar_x(TreeScaleBarAlign::Left),
            bar_x(TreeScaleBarAlign::Center),
            bar_x(TreeScaleBarAlign::Right),
        );
        let style = TreeFigureStyle::default();
        assert!((left - style.margin_pt).abs() < 1e-6);
        assert!(left < center && center < right);
        // One unit of a three-unit tree: the bar ends at the tree's edge.
        let bar_w = style.tree_width_pt / 3.0;
        assert!(right + bar_w <= style.margin_pt + style.tree_width_pt + 1e-6);
    }

    #[test]
    fn test_nice_step() {
        assert_eq!(nice_step(0.023), 0.02);
        assert_eq!(nice_step(4.0), 5.0);
        assert_eq!(step_decimals(0.05), 2);
        assert_eq!(step_decimals(2.0), 0);
    }

    fn legend() -> TreeLegend {
        TreeLegend {
            title: Some("Key \"A\"".to_string()),
            entries: vec![
                TreeLegendEntry::Symbols {
                    strong: "≥95".to_string(),
                    weak: "70–95".to_string(),
                    label: "UFboot".to_string(),
                },
                TreeLegendEntry::Colors {
                    label: "rate".to_string(),
                    min: "0.1".to_string(),
                    max: "2.5".to_string(),
                },
                TreeLegendEntry::Bars {
                    label: "height_95%_HPD".to_string(),
                },
                TreeLegendEntry::Note {
                    label: "Collapsed".to_string(),
                    value: "< 50".to_string(),
                },
            ],
            ..TreeLegend::default()
        }
    }

    #[test]
    fn test_legend_names_first_or_last() {
        let scene = scene("((A:1,B:2)95:1,C:3);", TreeScale::Length);
        let source = |legend: TreeLegend| {
            let style = TreeFigureStyle {
                legend: Some(legend),
                ..TreeFigureStyle::default()
            };
            TreeFigure::new(&scene, &style).to_typst()
        };
        let at = |source: &str, text: &str| source.find(text).unwrap();
        // Stacked rows share one two-column grid with the title across it.
        let first = source(legend());
        assert!(first.contains("grid(columns: 2, column-gutter"));
        assert!(first.contains("grid.cell(colspan: 2, text("));
        for (name, key) in [
            ("\"UFboot\"", "\"≥95\""),
            ("\"rate\"", "\"0.1\""),
            ("\"Collapsed\"", "\"< 50\""),
        ] {
            assert!(at(&first, name) < at(&first, key), "{name} not first");
        }
        let bar_name = at(&first, "\"height_95%_HPD\"");
        assert!(bar_name < first[bar_name..].find("rect(").unwrap() + bar_name);

        let last = source(TreeLegend {
            names: TreeLegendNames::Last,
            ..legend()
        });
        for (name, key) in [
            ("\"UFboot\"", "\"70–95\""),
            ("\"rate\"", "\"2.5\""),
            ("\"Collapsed\"", "\"< 50\""),
        ] {
            assert!(at(&last, name) > at(&last, key), "{name} not last");
        }

        let row = source(TreeLegend {
            is_row: true,
            ..legend()
        });
        assert!(row.contains("stack(dir: ltr"));
        assert!(at(&row, "\"UFboot\"") < at(&row, "\"≥95\""));
    }

    fn marked(marks: &[CladeMark]) -> TreeScene {
        let view = TreeView::new(parse_tree_str("(((A:1,B:1):1,C:2):1,(D:1,E:1):2);").unwrap());
        let mut scene = TreeScene::from_view(&view, TreeScale::Length);
        scene.add_clade_marks(&view, TreeScale::Length, marks);
        scene
    }

    fn mark(tips: &[&str], kind: CladeMarkKind) -> CladeMark {
        CladeMark {
            tips: tips.iter().map(|t| t.to_string()).collect(),
            kind,
            color: Rgb::new(0xD9, 0x5F, 0x02),
        }
    }

    fn label(text: &str) -> CladeMarkKind {
        CladeMarkKind::Label {
            text: text.to_string(),
            align: CladeLabelAlign::Center,
            align_to: CladeMarkAlign::Clade,
        }
    }

    fn shaded() -> CladeMarkKind {
        CladeMarkKind::Box {
            reach: CladeBoxReach::Names,
            radius: 0,
            align_to: CladeMarkAlign::Clade,
        }
    }

    #[test]
    fn test_clade_marks_in_scene() {
        let scene = marked(&[
            mark(&["A", "B"], CladeMarkKind::Branches),
            mark(&["D", "E"], shaded()),
            mark(&["A", "B", "C"], label("Clade X")),
            mark(&["A", "Z"], shaded()),
        ]);
        // A, B, and their stem; one connector joining them.
        assert_eq!(scene.highlights.len(), 1);
        assert_eq!(scene.highlights[0].branches.len(), 3);
        assert_eq!(scene.highlights[0].connectors.len(), 1);
        // Tips not in the tree leave the mark out.
        assert_eq!(scene.clade_boxes.len(), 1);
        assert_eq!(
            (scene.clade_boxes[0].top_y, scene.clade_boxes[0].bottom_y),
            (3.0, 4.0)
        );
        assert_eq!(scene.clade_bars.len(), 1);
        let bar = &scene.clade_bars[0];
        assert_eq!((bar.top_y, bar.bottom_y, bar.column), (0.0, 2.0, 0));
    }

    #[test]
    fn test_clade_box_reach() {
        let scene = marked(&[mark(
            &["D", "E"],
            CladeMarkKind::Box {
                reach: CladeBoxReach::Tips,
                radius: 50,
                align_to: CladeMarkAlign::Clade,
            },
        )]);
        let clade = &scene.clade_boxes[0];
        assert_eq!((clade.x, clade.tips_x), (2.0, 3.0));
        let style = TreeFigureStyle::default();
        let source = TreeFigure::new(&scene, &style).to_typst();
        let layout = Layout::new(&scene, &style);
        let row = style.row_pt;
        // From the node to the farthest tip, padded, short of the names.
        let width = layout.px(3.0) - layout.px(2.0) + row * 0.7;
        let height = 2.0 * row;
        assert!(source.contains(&format!(
            "rect(width: {}pt, height: {}pt, radius: {}pt",
            markup::num(width),
            markup::num(height),
            markup::num(clade_box_radius(width, height, 50))
        )));
        let names = TreeFigure::new(&marked(&[mark(&["D", "E"], shaded())]), &style).to_typst();
        assert!(!names.contains(&format!("rect(width: {}pt", markup::num(width))));
    }

    #[test]
    fn test_clade_box_radius() {
        assert_eq!(clade_box_radius(40.0, 10.0, 0), 0.0);
        assert_eq!(clade_box_radius(40.0, 10.0, 50), 2.5);
        assert_eq!(clade_box_radius(40.0, 10.0, 100), 5.0);
        assert_eq!(clade_box_radius(40.0, 10.0, 200), 5.0);
    }

    #[test]
    fn test_label_spans_clades() {
        // Two clades apart make one bar from the first tip to the last.
        let scene = marked(&[mark(&["A", "B", "D", "E"], label("Both"))]);
        assert_eq!(scene.clade_bars.len(), 1);
        let bar = &scene.clade_bars[0];
        assert_eq!((bar.top_y, bar.bottom_y), (0.0, 4.0));
        // Tips missing from the tree are skipped; none at all, no bar.
        let missing = marked(&[
            mark(&["A", "Z"], label("Some")),
            mark(&["Y", "Z"], label("None")),
        ]);
        assert_eq!(missing.clade_bars.len(), 1);
        assert_eq!(missing.clade_bars[0].label, "Some");
    }

    #[test]
    fn test_label_align() {
        let style = TreeFigureStyle::default();
        let label_y = |align: CladeLabelAlign| {
            let scene = marked(&[mark(
                &["A", "B", "C"],
                CladeMarkKind::Label {
                    text: "Clade X".to_string(),
                    align,
                    align_to: CladeMarkAlign::Clade,
                },
            )]);
            let source = TreeFigure::new(&scene, &style).to_typst();
            let line = source
                .lines()
                .find(|l| l.contains("\"Clade X\""))
                .unwrap()
                .to_string();
            let start = line.find("dy: ").unwrap() + 4;
            let end = start + line[start..].find("pt").unwrap();
            line[start..end].parse::<f64>().unwrap()
        };
        let (top, center, bottom) = (
            label_y(CladeLabelAlign::Top),
            label_y(CladeLabelAlign::Center),
            label_y(CladeLabelAlign::Bottom),
        );
        assert!(top < center && center < bottom);
    }

    // Tips at unequal depths: the short-branch tip has the longest name.
    fn uneven(marks: &[CladeMark]) -> TreeScene {
        let view = TreeView::new(
            parse_tree_str("((A:5,B:5):1,(A_much_longer_tip_name_here_x:3,D:3):1);").unwrap(),
        );
        let mut scene = TreeScene::from_view(&view, TreeScale::Length);
        scene.add_clade_marks(&view, TreeScale::Length, marks);
        scene
    }

    fn bar_x(scene: &TreeScene, text: &str) -> f64 {
        let style = TreeFigureStyle::default();
        let layout = Layout::new(scene, &style);
        let i = scene
            .clade_bars
            .iter()
            .position(|b| b.label == text)
            .unwrap();
        layout.bar_xs[i]
    }

    fn label_to(text: &str, align_to: CladeMarkAlign) -> CladeMarkKind {
        CladeMarkKind::Label {
            text: text.to_string(),
            align: CladeLabelAlign::Center,
            align_to,
        }
    }

    #[test]
    fn test_clade_bar_align_to() {
        let clade = uneven(&[mark(&["A", "B"], label_to("AB", CladeMarkAlign::Clade))]);
        let tree = uneven(&[mark(&["A", "B"], label_to("AB", CladeMarkAlign::Tree))]);
        // The clade's own short names end left of the long name below.
        assert!(bar_x(&clade, "AB") < bar_x(&tree, "AB"));
        let style = TreeFigureStyle::default();
        let layout = Layout::new(&clade, &style);
        assert!(bar_x(&clade, "AB") > layout.px(6.0));
        // A bar on the long-named clade sits past that name either way.
        let other = uneven(&[mark(
            &["A_much_longer_tip_name_here_x", "D"],
            label_to("CD", CladeMarkAlign::Clade),
        )]);
        let layout = Layout::new(&other, &style);
        assert!((bar_x(&other, "CD") - layout.names_end - CLADE_BAR_GAP).abs() < 1e-9);
    }

    #[test]
    fn test_overlapping_bars_never_cross() {
        // The outer bar's clade names end left of the inner's, yet it sits
        // past the inner bar.
        let scene = marked(&[
            mark(&["A", "B"], label_to("Inner", CladeMarkAlign::Tree)),
            mark(&["A", "B", "C"], label_to("Outer", CladeMarkAlign::Clade)),
        ]);
        assert!(bar_x(&scene, "Outer") > bar_x(&scene, "Inner"));
    }

    #[test]
    fn test_fitted_width_ends_at_content() {
        let style = TreeFigureStyle::default();
        let scene = uneven(&[mark(&["A", "B"], label_to("", CladeMarkAlign::Clade))]);
        let layout = Layout::new(&scene, &style);
        let margin = style.margin_pt;
        // The bar ends before the long name, so the names set the width.
        assert!((layout.width - layout.names_end - margin).abs() < 1e-9);
        // A set width is kept.
        let wide = TreeFigureStyle {
            width_pt: Some(layout.width + 100.0),
            ..TreeFigureStyle::default()
        };
        let set = Layout::new(&scene, &wide);
        assert!((set.width - (layout.width + 100.0)).abs() < 1e-9);
    }

    #[test]
    fn test_clade_box_align_to() {
        let style = TreeFigureStyle::default();
        let boxed = |align_to| {
            let scene = uneven(&[mark(
                &["A", "B"],
                CladeMarkKind::Box {
                    reach: CladeBoxReach::Names,
                    radius: 0,
                    align_to,
                },
            )]);
            let source = TreeFigure::new(&scene, &style).to_typst();
            let line = source
                .lines()
                .find(|l| l.contains(&format!("radius: {}pt, fill", markup::num(0.0))))
                .unwrap()
                .to_string();
            let start = line.find("width: ").unwrap() + 7;
            let end = start + line[start..].find("pt").unwrap();
            line[start..end].parse::<f64>().unwrap()
        };
        assert!(boxed(CladeMarkAlign::Clade) < boxed(CladeMarkAlign::Tree));
    }

    #[test]
    fn test_custom_background() {
        let scene = marked(&[]);
        let navy = Rgb::new(0x10, 0x20, 0x40);
        let style = TreeFigureStyle {
            background: Some(navy),
            ..TreeFigureStyle::default()
        };
        let source = TreeFigure::new(&scene, &style).to_typst();
        // The page and block take the color; text turns light to read on it.
        assert!(source.contains(&format!("fill: {}", markup::rgb(navy))));
        let dark = ChartTokens::with_background(&Theme::Light, Some(navy));
        assert!(source.contains(&markup::rgb(dark.text)));
        assert!(!source.contains(&markup::rgb(ChartTokens::new(&Theme::Light).background)));
    }

    #[test]
    fn test_clade_bar_columns() {
        let scene = marked(&[
            mark(&["A", "B", "C"], label("Outer")),
            mark(&["A", "B"], label("Inner")),
            mark(&["D", "E"], label("Other")),
        ]);
        let column = |text: &str| {
            scene
                .clade_bars
                .iter()
                .find(|b| b.label == text)
                .unwrap()
                .column
        };
        assert_eq!(column("Inner"), 0);
        assert_eq!(column("Outer"), 1);
        assert_eq!(column("Other"), 0);
    }

    #[test]
    fn test_clade_marks_drawn() {
        let plain = marked(&[]);
        let scene = marked(&[
            mark(&["A", "B"], CladeMarkKind::Branches),
            mark(&["D", "E"], shaded()),
            mark(&["A", "B", "C"], label("Clade X")),
        ]);
        let style = TreeFigureStyle::default();
        let source = TreeFigure::new(&scene, &style).to_typst();
        assert!(source.contains("\"Clade X\""));
        let color = Rgb::new(0xD9, 0x5F, 0x02);
        // Highlighted lines and the bar in the mark color, the box shaded.
        assert!(source.contains(&markup::rgb(color)));
        assert!(source.contains(&format!(
            "radius: {}pt, fill: {}",
            markup::num(0.0),
            markup::rgba(color, CLADE_BOX_OPACITY)
        )));
        let (w, h) = TreeFigure::new(&scene, &style).size_pt();
        let (plain_w, plain_h) = TreeFigure::new(&plain, &style).size_pt();
        // Bars and their labels widen the figure, past the tip names.
        assert!(w > plain_w + text_width("Clade X", style.tip_size_pt));
        assert_eq!(h, plain_h);
        assert!(
            TreeFigure::new(&scene, &style).drawn_items()
                > TreeFigure::new(&plain, &style).drawn_items()
        );
        // A set width keeps its size, giving the tree less room.
        let fit = TreeFigureStyle {
            width_pt: Some(300.0),
            ..TreeFigureStyle::default()
        };
        assert!((TreeFigure::new(&scene, &fit).size_pt().0 - 300.0).abs() < 1e-6);
    }

    #[test]
    fn test_legend_drawn_only_when_set() {
        let scene = scene("((A:1,B:2)95:1,C:3);", TreeScale::Length);
        let plain = TreeFigure::new(&scene, &TreeFigureStyle::default()).to_typst();
        assert!(!plain.contains("UFboot"));
        assert!(!plain.contains("gradient.linear"));

        let style = TreeFigureStyle {
            legend: Some(legend()),
            ..TreeFigureStyle::default()
        };
        let source = TreeFigure::new(&scene, &style).to_typst();
        for text in [
            "\"Key \\\"A\\\"\"",
            "\"≥95\"",
            "\"70–95\"",
            "\"UFboot\"",
            "\"rate\"",
            "gradient.linear(",
            "\"height_95%_HPD\"",
            "\"Collapsed\"",
            "#place(bottom + left",
        ] {
            assert!(source.contains(text), "missing {text}");
        }
        // The legend sits over the tree, so the figure keeps its size.
        assert_eq!(
            TreeFigure::new(&scene, &style).size_pt(),
            TreeFigure::new(&scene, &TreeFigureStyle::default()).size_pt()
        );
    }

    #[test]
    fn test_empty_legend_draws_nothing() {
        let scene = scene("((A:1,B:2)95:1,C:3);", TreeScale::Length);
        let style = TreeFigureStyle {
            legend: Some(TreeLegend {
                title: Some("Key".to_string()),
                ..TreeLegend::default()
            }),
            ..TreeFigureStyle::default()
        };
        let source = TreeFigure::new(&scene, &style).to_typst();
        assert_eq!(
            source,
            TreeFigure::new(&scene, &TreeFigureStyle::default()).to_typst()
        );
    }

    #[test]
    fn test_legend_corners() {
        let scene = scene("((A:1,B:2)95:1,C:3);", TreeScale::Length);
        for (corner, align) in [
            (TreeLegendCorner::TopLeft, "top + left"),
            (TreeLegendCorner::TopRight, "top + right"),
            (TreeLegendCorner::BottomLeft, "bottom + left"),
            (TreeLegendCorner::BottomRight, "bottom + right"),
        ] {
            let style = TreeFigureStyle {
                legend: Some(TreeLegend { corner, ..legend() }),
                ..TreeFigureStyle::default()
            };
            let source = TreeFigure::new(&scene, &style).to_typst();
            assert!(source.contains(&format!("#place({align}, dx:")));
        }
    }

    #[cfg(feature = "typst")]
    #[test]
    fn test_render_clade_marks() {
        let scene = marked(&[
            mark(&["A", "B"], CladeMarkKind::Branches),
            mark(&["D", "E"], shaded()),
            mark(&["A", "B", "C"], label("Clade X")),
            mark(&["A", "B"], label("")),
        ]);
        let mut fonts = PlotFonts::new();
        fonts.add_system_fonts();
        if fonts.is_empty() {
            return;
        }
        let style = TreeFigureStyle::default();
        let figure = TreeFigure::new(&scene, &style);
        for format in [PlotFormat::Pdf, PlotFormat::Svg] {
            let bytes = figure
                .render_bytes(&format, &fonts, TypstPdfStandard::Default, 2.0)
                .unwrap();
            assert!(!bytes.is_empty());
        }
    }

    #[cfg(feature = "typst")]
    #[test]
    fn test_render_legend() {
        let scene = scene("((A:1,B:2)95:1,C:3);", TreeScale::Length);
        let mut fonts = PlotFonts::new();
        fonts.add_system_fonts();
        if fonts.is_empty() {
            return;
        }
        let plain = TreeFigure::new(&scene, &TreeFigureStyle::default())
            .render_bytes(&PlotFormat::Svg, &fonts, TypstPdfStandard::Default, 2.0)
            .unwrap();
        for (is_row, background, names) in [
            (false, TreeLegendBackground::Card, TreeLegendNames::First),
            (true, TreeLegendBackground::Outline, TreeLegendNames::Last),
            (false, TreeLegendBackground::None, TreeLegendNames::Last),
        ] {
            let style = TreeFigureStyle {
                theme: Theme::Dark,
                legend: Some(TreeLegend {
                    is_row,
                    background,
                    names,
                    ..legend()
                }),
                ..TreeFigureStyle::default()
            };
            let figure = TreeFigure::new(&scene, &style);
            for format in [PlotFormat::Pdf, PlotFormat::Svg, PlotFormat::Png] {
                let bytes = figure
                    .render_bytes(&format, &fonts, TypstPdfStandard::Default, 2.0)
                    .unwrap();
                assert!(!bytes.is_empty());
                if format == PlotFormat::Svg {
                    assert_ne!(bytes, plain);
                }
            }
        }
    }

    #[cfg(feature = "typst")]
    #[test]
    fn test_render_pdf_svg() {
        let scene = scene("((A:1,B:2)95:1,C:3);", TreeScale::Length);
        let style = TreeFigureStyle::default();
        let mut fonts = PlotFonts::new();
        fonts.add_system_fonts();
        if fonts.is_empty() {
            return;
        }
        let figure = TreeFigure::new(&scene, &style);
        let pdf = figure
            .render_bytes(&PlotFormat::Pdf, &fonts, TypstPdfStandard::Default, 2.0)
            .unwrap();
        assert!(pdf.starts_with(b"%PDF"));
        let svg = figure
            .render_bytes(&PlotFormat::Svg, &fonts, TypstPdfStandard::Default, 2.0)
            .unwrap();
        assert!(String::from_utf8(svg).unwrap().contains("<svg"));
        let png = figure
            .render_bytes(&PlotFormat::Png, &fonts, TypstPdfStandard::Default, 2.0)
            .unwrap();
        assert!(png.starts_with(&[0x89, b'P', b'N', b'G']));
    }

    #[cfg(feature = "typst")]
    #[test]
    fn test_render_png_too_large_fails_before_compiling() {
        let tips: Vec<String> = (0..3000).map(|i| format!("t{i}:1")).collect();
        let newick = format!("({});", tips.join(","));
        let scene = scene(&newick, TreeScale::Length);
        let style = TreeFigureStyle::default();
        // Without fonts, compiling would fail with a different error.
        let fonts = PlotFonts::new();
        let err = TreeFigure::new(&scene, &style)
            .render_bytes(&PlotFormat::Png, &fonts, TypstPdfStandard::Default, 8.0)
            .unwrap_err();
        assert!(err.to_string().contains("too large for PNG"));
    }

    #[test]
    fn test_shrunk_figure_merges_lines_and_hides_text() {
        let tips: Vec<String> = (0..3000).map(|i| format!("t{i}:{}", 1 + i % 7)).collect();
        let scene = scene(&format!("({});", tips.join(",")), TreeScale::Length);
        let full = TreeFigureStyle::default();
        let shrunk = TreeFigureStyle {
            // About how far a 20,000-tip tree shrinks into a panel.
            display_scale: 0.002,
            ..TreeFigureStyle::default()
        };
        let full_typst = TreeFigure::new(&scene, &full).to_typst_block();
        let shrunk_typst = TreeFigure::new(&scene, &shrunk).to_typst_block();
        assert!(full_typst.contains("\"t2999\""));
        assert!(!shrunk_typst.contains("\"t2999\""));
        assert!(shrunk_typst.len() * 20 < full_typst.len());
        assert_eq!(
            TreeFigure::new(&scene, &full).size_pt(),
            TreeFigure::new(&scene, &shrunk).size_pt()
        );
    }

    #[test]
    fn test_connectors_close_branch_corners() {
        let scene = scene("(A:1,B:1);", TreeScale::Length);
        let style = TreeFigureStyle {
            branch_width_pt: 2.0,
            ..TreeFigureStyle::default()
        };
        let source = TreeFigure::new(&scene, &style).to_typst_block();
        // (dy, length) of each vertical line, and dy of each horizontal one.
        let number = |line: &str, key: &str| -> f64 {
            let start = line.find(key).unwrap() + key.len();
            let end = start + line[start..].find("pt").unwrap();
            line[start..end].parse().unwrap()
        };
        let vertical: Vec<(f64, f64)> = source
            .lines()
            .filter(|l| l.contains("angle: 90deg"))
            .map(|l| (number(l, "dy: "), number(l, "length: ")))
            .collect();
        let branch_ys: Vec<f64> = source
            .lines()
            .filter(|l| l.contains("line(length:") && l.contains("stroke: 2.00pt"))
            .map(|l| number(l, "dy: "))
            .collect();
        assert_eq!(vertical.len(), 1);
        let (top, length) = vertical[0];
        let first = branch_ys.iter().cloned().fold(f64::INFINITY, f64::min);
        let last = branch_ys.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
        assert!((top - (first - 1.0)).abs() < 1e-6);
        assert!((top + length - (last + 1.0)).abs() < 1e-6);
    }

    #[test]
    fn test_display_scale_one_draws_every_line() {
        let scene = scene("((A:1,B:2)95:1,C:3);", TreeScale::Length);
        let style = TreeFigureStyle::default();
        let off = TreeFigureStyle {
            display_scale: f64::NAN,
            ..TreeFigureStyle::default()
        };
        assert_eq!(
            TreeFigure::new(&scene, &style).to_typst_block(),
            TreeFigure::new(&scene, &off).to_typst_block()
        );
    }

    #[test]
    fn test_check_size_limits_full_figures_only() {
        let tips: Vec<String> = (0..130_000).map(|i| format!("t{i}:1")).collect();
        let scene = scene(&format!("({});", tips.join(",")), TreeScale::Length);
        let full = TreeFigureStyle::default();
        let figure = TreeFigure::new(&scene, &full);
        assert!(figure.drawn_items() > MAX_FIGURE_ITEMS);
        let message = figure.check_size().unwrap_err().to_string();
        assert!(message.starts_with("Tree too large for a figure: 130,000 tips."));
        assert!(figure.to_panel_content().is_err());
        // Shrunk into a panel, lines merge and names hide.
        let shrunk = TreeFigureStyle {
            display_scale: 0.0002,
            ..TreeFigureStyle::default()
        };
        let panel = TreeFigure::new(&scene, &shrunk);
        assert!(panel.drawn_items() < 10_000);
        assert!(panel.check_size().is_ok());
    }

    #[test]
    fn test_group_digits_and_round_down() {
        assert_eq!(group_digits(0), "0");
        assert_eq!(group_digits(999), "999");
        assert_eq!(group_digits(3_676_264), "3,676,264");
        assert_eq!(round_down(87), 87);
        assert_eq!(round_down(234_567), 230_000);
    }

    #[test]
    fn test_merge_spans() {
        let spans = vec![(5.0, 6.0), (0.0, 1.0), (1.05, 2.0), (3.0, 4.0)];
        assert_eq!(
            merge_spans(spans, 0.1),
            vec![(0.0, 2.0), (3.0, 4.0), (5.0, 6.0)]
        );
    }

    #[test]
    fn test_panel_content_size() {
        let view = TreeView::new(parse_tree_str("((A:1,B:2):1,C:3);").unwrap());
        let scene = TreeScene::from_view(&view, TreeScale::Length);
        let style = TreeFigureStyle {
            width_pt: Some(200.0),
            ..TreeFigureStyle::default()
        };
        let figure = TreeFigure::new(&scene, &style);
        let (width, height) = figure.size_pt();
        assert!((width - 200.0).abs() < 1.0);
        match figure.to_panel_content().unwrap() {
            PanelContent::Block {
                typst,
                width_pt,
                height_pt,
            } => {
                assert_eq!((width_pt, height_pt), (width, height));
                assert!(typst.starts_with("#block("));
            }
            PanelContent::Chart(_) => panic!("Tree panels are blocks"),
        }
    }
}
