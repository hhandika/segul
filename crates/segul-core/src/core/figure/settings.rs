//! Settings of figure sources, as recipes store them.
//!
//! SEGUI writes these as JSON. Field and variant names are part of that
//! format, so renaming one breaks saved figures.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use segul_plot::color::{Rgb, argb};
use segul_plot::spec::LegendPosition;
use segul_plot::typst::recipe::RecipeSource;
use serde::{Deserialize, Deserializer, Serialize};

use crate::core::tree::figure::{
    TreeAxisKind, TreeLegendBackground, TreeLegendCorner, TreeLegendEntry, TreeScaleBarAlign,
};
use crate::core::tree::recipe::{CladeMark, TreeViewState};
use crate::core::tree::support::SupportScheme;
use crate::core::tree::tip_label::{ItalicRule, TipFormat, TipRename};
use crate::core::tree::view::TreeScale;
use crate::timescale::Rank;
use crate::timescale::band::AgeUnit;

/// Source kind of a tree.
pub const TREE_SOURCE: &str = "tree";
/// Source kind of two trees with lines between their tips.
pub const TANGLEGRAM_SOURCE: &str = "tanglegram";
/// Source kind of a report chart.
pub const CHART_SOURCE: &str = "chart";

/// How a figure places nodes across.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FigureScale {
    /// Distance from the root along branch lengths.
    Lengths,
    /// Node ages from `height` annotations.
    Heights,
    /// Equal steps per node.
    Cladogram,
}

impl From<FigureScale> for TreeScale {
    fn from(scale: FigureScale) -> Self {
        match scale {
            FigureScale::Lengths => Self::Length,
            FigureScale::Heights => Self::Height,
            FigureScale::Cladogram => Self::Cladogram,
        }
    }
}

/// Layer whose numbers color the branches, with its value range.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FigureColorBy {
    pub layer: u32,
    pub min: f64,
    pub max: f64,
}

/// Which layers and marks a tree figure draws.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FigureRows {
    pub scale: FigureScale,
    /// Layers written at the nodes, in order.
    pub layers: Vec<u32>,
    pub color: Option<FigureColorBy>,
    /// Layer whose intervals are drawn as node bars.
    pub bar_layer: Option<u32>,
    pub decimals: Option<u32>,
}

/// Cutoffs that sort node support into strong and weak.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SupportPreset {
    Bootstrap,
    UfBoot,
    Posterior,
    AlrtUfBoot,
    /// Custom weak and strong cutoffs, on the tree's own scale.
    Custom,
}

/// Support symbols of a tree.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SupportSymbols {
    pub preset: SupportPreset,
    pub weak: f64,
    pub strong: f64,
    /// Value the cutoffs read in labels such as `82.1/99`.
    pub part_index: Option<u32>,
}

impl SupportSymbols {
    /// Cutoffs of the symbols. Fails when weak is above strong.
    pub fn scheme(&self) -> Result<SupportScheme> {
        Ok(match self.preset {
            SupportPreset::Bootstrap => SupportScheme::Bootstrap,
            SupportPreset::UfBoot => SupportScheme::UfBoot,
            SupportPreset::Posterior => SupportScheme::Posterior,
            SupportPreset::AlrtUfBoot => SupportScheme::AlrtUfBoot,
            SupportPreset::Custom => SupportScheme::custom(self.weak, self.strong)?,
        })
    }
}

/// Which part of tip names is italic.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TipItalic {
    Off,
    GenusSpecies,
    WithSubspecies,
    /// The first `italic_words` words.
    FirstWords,
    /// Text matching `italic_pattern`.
    Pattern,
}

/// How tip names are shown. The tree keeps its names.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TipFormatSettings {
    /// Text or regex to find; empty leaves names as they are.
    pub find: String,
    /// Replacement; empty removes.
    pub replace: String,
    pub is_regex: bool,
    /// A regex replaces every match, not only the first.
    pub is_all: bool,
    /// Shows underscores as spaces.
    pub spaces: bool,
    pub italic: TipItalic,
    pub italic_words: u32,
    pub italic_pattern: String,
}

impl TipFormatSettings {
    /// The format, or why it is invalid, such as a bad regex.
    pub fn format(&self) -> Result<TipFormat> {
        let (find, replace) = (self.find.clone(), self.replace.clone());
        let rename = match (find.is_empty(), self.is_regex, replace.is_empty()) {
            (true, _, _) => TipRename::None,
            (_, true, true) => TipRename::RemoveRegex(find, self.is_all),
            (_, true, false) => TipRename::ReplaceRegex(find, replace, self.is_all),
            (_, false, true) => TipRename::Remove(find),
            (_, false, false) => TipRename::Replace(find, replace),
        };
        let italic = match self.italic {
            TipItalic::Off => ItalicRule::Off,
            TipItalic::GenusSpecies => ItalicRule::GenusSpecies,
            TipItalic::WithSubspecies => ItalicRule::WithSubspecies,
            TipItalic::FirstWords => ItalicRule::FirstWords(self.italic_words as usize),
            TipItalic::Pattern if self.italic_pattern.is_empty() => ItalicRule::Off,
            TipItalic::Pattern => ItalicRule::Pattern(self.italic_pattern.clone()),
        };
        TipFormat::new(rename, self.spaces, italic)
    }
}

/// Tips grouped under labels of shared text, and how to find that text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TipGroups {
    /// Words of a name the group shares.
    pub words: u32,
    /// Regex whose first capture group is the shared text; empty uses
    /// `words`.
    #[serde(default)]
    pub pattern: String,
    /// Leaves the shared text off the tip names.
    pub hide: bool,
    /// Grouped tips, named as in the file.
    pub tips: Vec<String>,
}

/// Rank of a timescale division.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FigureRank {
    SuperEon,
    Eon,
    Era,
    Period,
    SubPeriod,
    Epoch,
    Age,
}

impl From<FigureRank> for Rank {
    fn from(rank: FigureRank) -> Self {
        match rank {
            FigureRank::SuperEon => Self::SuperEon,
            FigureRank::Eon => Self::Eon,
            FigureRank::Era => Self::Era,
            FigureRank::Period => Self::Period,
            FigureRank::SubPeriod => Self::SubPeriod,
            FigureRank::Epoch => Self::Epoch,
            FigureRank::Age => Self::Age,
        }
    }
}

/// Unit of node ages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FigureAgeUnit {
    Ma,
    Ka,
    Years,
}

impl From<FigureAgeUnit> for AgeUnit {
    fn from(unit: FigureAgeUnit) -> Self {
        match unit {
            FigureAgeUnit::Ma => Self::Ma,
            FigureAgeUnit::Ka => Self::Ka,
            FigureAgeUnit::Years => Self::Years,
        }
    }
}

/// One interval of a figure's timescale.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FigureBand {
    pub rank: FigureRank,
    pub name: String,
    pub young_ma: f64,
    pub old_ma: f64,
    /// Fill and label colors as `0xAARRGGBB`.
    #[serde(with = "argb")]
    pub fill: u32,
    #[serde(with = "argb")]
    pub text: u32,
}

/// Geologic timescale of a tree figure, with its intervals, so the figure
/// draws the same without the chart.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FigureTimescale {
    /// Divisions drawn; empty picks the ones that fit the figure.
    pub ranks: Vec<FigureRank>,
    pub unit: FigureAgeUnit,
    /// Age of the youngest tip in Ma.
    pub tip_age_ma: f64,
    /// Shades the finest division behind the tree.
    pub is_shaded: bool,
    pub bands: Vec<FigureBand>,
}

/// Legend of a tree figure.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FigureLegend {
    pub title: Option<String>,
    pub entries: Vec<TreeLegendEntry>,
    pub corner: TreeLegendCorner,
    pub background: TreeLegendBackground,
    /// Rows side by side on one line instead of stacked.
    pub is_row: bool,
    /// Names after their keys instead of before.
    #[serde(default)]
    pub names_last: bool,
    /// Keys without their names.
    #[serde(default)]
    pub names_hidden: bool,
    /// Text size in logical pixels.
    pub font_size: f64,
    #[serde(default)]
    pub bold: bool,
    #[serde(default)]
    pub italic: bool,
}

/// How a tree figure looks. Sizes are logical pixels.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TreeFigureSettings {
    pub title: Option<String>,
    pub row_height: f64,
    pub branch_width: f64,
    pub tip_font_size: f64,
    pub show_tip_names: bool,
    pub bold_tips: bool,
    pub align_tips: bool,
    pub show_node_labels: bool,
    pub axis: TreeAxisKind,
    pub grid: bool,
    /// Scale bar length in tree units; none picks a round one.
    pub scale_bar_length: Option<f64>,
    /// Figures recorded before this setting drew the bar on the left.
    #[serde(default)]
    pub scale_bar_align: TreeScaleBarAlign,
    pub axis_unit: String,
    pub axis_label: Option<String>,
    pub axis_decimals: Option<u32>,
    /// Colormap of colored branches, such as `viridis`.
    pub colormap: Option<String>,
    /// Node bar color as `0xAARRGGBB`.
    #[serde(default, with = "argb::option")]
    pub bar_color: Option<u32>,
    pub bar_opacity: f64,
    /// Node bar height as a share of the row.
    pub bar_thickness: f64,
    /// Key to symbols, colors, and bars; none draws no legend.
    #[serde(default)]
    pub legend: Option<FigureLegend>,
    /// None draws no bands.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timescale: Option<FigureTimescale>,
    /// How far around a circular tree goes, in degrees; none draws the tree
    /// in rows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open_angle: Option<f64>,
}

/// Settings of a tree source: how the tree is opened, shown, and drawn.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TreeSourceSettings {
    /// Zero-based index of the tree in its file.
    pub tree_index: usize,
    pub view: TreeViewState,
    #[serde(default)]
    pub support_names: Vec<String>,
    #[serde(default)]
    pub tip_format: Option<TipFormatSettings>,
    #[serde(default)]
    pub symbols: Option<SupportSymbols>,
    /// Tip names edited by hand, keyed by the name in the file.
    #[serde(default)]
    pub tip_names: BTreeMap<String, String>,
    pub rows: FigureRows,
    pub figure: TreeFigureSettings,
    /// Highlighted and labeled clades.
    #[serde(default)]
    pub marks: Vec<CladeMark>,
    /// Tips of the clade drawn alone; none draws the whole tree.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clade: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tip_groups: Option<TipGroups>,
}

impl TreeSourceSettings {
    /// Settings of the tree `source`.
    pub fn of(source: &RecipeSource) -> Result<Self> {
        serde_json::from_value(source.settings.clone()).context("Failed reading the tree settings")
    }
}

/// Settings of a tanglegram source, whose path is the left tree.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TanglegramSourceSettings {
    pub left: TreeSourceSettings,
    pub right: TreeSourceSettings,
    /// The right tree file, relative to the left tree's folder when inside
    /// it.
    pub right_path: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub right_sha256: Option<String>,
    pub links: Vec<TanglegramSourceLink>,
    /// The table that linked the tips; none links tips with the same name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub association_path: Option<PathBuf>,
    /// Whether the trees were untangled.
    #[serde(default = "default_untangle")]
    pub untangle: bool,
}

// Trees are untangled unless turned off.
fn default_untangle() -> bool {
    true
}

impl TanglegramSourceSettings {
    /// Settings of the tanglegram `source`.
    pub fn of(source: &RecipeSource) -> Result<Self> {
        serde_json::from_value(source.settings.clone())
            .context("Failed reading the tanglegram settings")
    }

    /// The right tree file of a tanglegram whose left tree is `left_path`.
    pub fn right_path(&self, left_path: &Path) -> PathBuf {
        match left_path.parent() {
            Some(dir) if self.right_path.is_relative() => dir.join(&self.right_path),
            _ => self.right_path.clone(),
        }
    }
}

/// A line between tips, named as in their files.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TanglegramSourceLink {
    pub left: String,
    pub right: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<Rgb>,
    /// Times the width of other lines; none is 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<f64>,
}

/// Kinds of report charts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FigureChartKind {
    /// Bars grouped by category.
    Bar,
    /// Lines over numeric x values.
    Line,
}

/// One series of a chart.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FigureSeries {
    pub name: String,
    /// Numeric x values of a line; empty for bars.
    #[serde(deserialize_with = "values")]
    pub x: Vec<f64>,
    /// NaN where a value is missing, which JSON has as null.
    #[serde(deserialize_with = "values")]
    pub y: Vec<f64>,
    /// Edges of a shaded band around a line.
    #[serde(default, deserialize_with = "optional_values")]
    pub lower: Option<Vec<f64>>,
    #[serde(default, deserialize_with = "optional_values")]
    pub upper: Option<Vec<f64>>,
    /// Color as `0xAARRGGBB`.
    #[serde(with = "argb")]
    pub color: u32,
    pub dashed: bool,
}

fn values<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<f64>, D::Error> {
    let values = Vec::<Option<f64>>::deserialize(deserializer)?;
    Ok(or_nan(values))
}

fn optional_values<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Vec<f64>>, D::Error> {
    let values = Option::<Vec<Option<f64>>>::deserialize(deserializer)?;
    Ok(values.map(or_nan))
}

fn or_nan(values: Vec<Option<f64>>) -> Vec<f64> {
    values.into_iter().map(|v| v.unwrap_or(f64::NAN)).collect()
}

/// Band behind a chart between two y values. The color's alpha sets its
/// opacity.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FigureZone {
    pub from: f64,
    pub to: f64,
    /// Color as `0xAARRGGBB`.
    #[serde(with = "argb")]
    pub color: u32,
}

/// A report chart with its values.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FigureChart {
    pub kind: FigureChartKind,
    pub title: String,
    pub x_label: String,
    pub y_label: String,
    /// Bar categories; empty for lines.
    pub categories: Vec<String>,
    pub series: Vec<FigureSeries>,
    pub y_min: Option<f64>,
    pub y_max: Option<f64>,
    pub zones: Vec<FigureZone>,
}

/// Settings of a chart source: the report it shows and its values.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChartSourceSettings {
    /// Report kind, such as `read-summary`.
    pub report: String,
    /// Chart name within the report.
    pub chart: String,
    /// Sample or file the chart shows, when the report has several.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sample: Option<String>,
    /// Color palette of the series, such as `dark2`; none when unknown or
    /// when no series uses one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub palette: Option<String>,
    pub data: FigureChart,
}

impl ChartSourceSettings {
    /// Settings of the chart `source`.
    pub fn of(source: &RecipeSource) -> Result<Self> {
        serde_json::from_value(source.settings.clone()).context("Failed reading the chart settings")
    }
}

/// What a panel changes in how its source draws, kept in the source's
/// settings under `overrides`: text in place of the source's, where empty
/// text draws none, and where the legend sits. Unset fields keep the
/// source's.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct PanelOverrides {
    pub title: Option<String>,
    /// Chart x axis or tree axis title.
    pub x_label: Option<String>,
    /// Chart y axis title.
    pub y_label: Option<String>,
    pub legend: Option<LegendPosition>,
}

impl PanelOverrides {
    /// The overrides of `source`; none when unset or unreadable.
    pub fn of(source: &RecipeSource) -> Self {
        source
            .settings
            .get("overrides")
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_default()
    }
}
