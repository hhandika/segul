//! How a tree figure looks: axis, legend, sizes, and colors.

use segul_plot::color::{Colormap, Rgb, Theme};
use serde::{Deserialize, Serialize};

use crate::timescale::band::{AgeScale, Band, RankSelection, bands};
use crate::timescale::theme::ChartColors;
use crate::timescale::{Chart, Rank};

/// Axis drawn below the tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum TreeAxisKind {
    None,
    /// A short bar of a round length.
    #[default]
    ScaleBar,
    /// A ruler across the whole tree.
    Ruler,
}

/// Where the scale bar sits across the tree drawing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum TreeScaleBarAlign {
    #[default]
    Left,
    Center,
    Right,
}

/// Corner of the tree drawing that holds the legend.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum TreeLegendCorner {
    #[default]
    BottomLeft,
    BottomRight,
    TopLeft,
    TopRight,
}

/// What the legend sits on: a filled card, an outline, or nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum TreeLegendBackground {
    #[default]
    Card,
    Outline,
    None,
}

/// Where legend rows put their names: before or after their keys, or
/// nowhere. Stacked rows line names and keys up in columns.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TreeLegendNames {
    #[default]
    First,
    Last,
    /// Keys only.
    Hidden,
}

/// A row of a [`TreeLegend`]: a name, such as the support value, and its
/// key.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum TreeLegendEntry {
    /// Support symbols: filled for `strong`, open for `weak` unless it is
    /// empty, named by the support value.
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
    /// Names and values in bold; the title is always bold.
    pub bold: bool,
    /// Names and values in italic.
    pub italic: bool,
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
            bold: false,
            italic: false,
        }
    }
}

/// Geologic timescale of a dated tree, drawn as one row of bands per
/// division below the axis. Only scenes with ages draw it.
#[derive(Debug, Clone, PartialEq)]
pub struct TreeTimescale {
    /// Intervals of every division that may be drawn, in any order.
    pub bands: Vec<Band>,
    /// Divisions drawn; auto picks the ones that fit the figure.
    pub ranks: RankSelection,
    /// How tree ages map to Ma.
    pub ages: AgeScale,
    /// Shades the finest division behind the tree.
    pub is_shaded: bool,
}

impl TreeTimescale {
    /// Intervals of `chart` for trees with ages up to `oldest`, in tree
    /// units.
    pub fn new(
        chart: &Chart,
        colors: &ChartColors,
        ranks: RankSelection,
        ages: AgeScale,
        oldest: f64,
    ) -> Self {
        let candidates = match &ranks {
            RankSelection::Auto => Rank::main(),
            RankSelection::Ranks(ranks) => ranks.as_slice(),
        };
        let (young_ma, old_ma) = (ages.to_ma(0.0), ages.to_ma(oldest.max(0.0)));
        let bands = candidates
            .iter()
            .flat_map(|rank| bands(chart, colors, *rank, young_ma, old_ma))
            .collect();
        Self {
            bands,
            ranks,
            ages,
            is_shaded: false,
        }
    }
}

/// Shape a [`TreeFigure`] draws the tree in.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub enum TreeFigureShape {
    /// Tips in rows, with the root on the left.
    #[default]
    Rectangular,
    /// Tips around a circle, or a fan when `open_angle` is below 360
    /// degrees, with the root in the middle. Draws branches, names,
    /// symbols, timescale rings, silhouettes, the scale bar, and the legend;
    /// highlighted and labeled clades, node values, node bars, the grid, and
    /// the ruler are left out.
    Circular { open_angle: f64 },
}

/// How a [`TreeFigure`] looks. Sizes are in Typst points.
#[derive(Debug, Clone, PartialEq)]
pub struct TreeFigureStyle {
    pub shape: TreeFigureShape,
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
    /// Geologic timescale of a dated tree; none draws no bands.
    pub timescale: Option<TreeTimescale>,
}

impl Default for TreeFigureStyle {
    fn default() -> Self {
        Self {
            shape: TreeFigureShape::Rectangular,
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
            timescale: None,
        }
    }
}
