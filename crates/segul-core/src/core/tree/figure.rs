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
//! Trees are drawn in rows, or around a circle or fan as
//! [`TreeFigureShape`] says.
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

use std::fmt::Write as _;
use std::path::Path;

use anyhow::{Result, bail};
use segul_plot::color::Rgb;
use segul_plot::color::ui::ChartTokens;
use segul_plot::typst::compose::PanelContent;
use segul_plot::typst::markup::{self, TextAlign, TextStyle};
#[cfg(feature = "typst")]
use segul_plot::{
    fonts::PlotFonts,
    spec::PlotFormat,
    typst::{TypstDocumentMode, TypstOptions, TypstPdfStandard},
};

use crate::core::tree::recipe::CladeLabelDirection;

mod axis;
mod circular;
mod draw;
mod layout;
mod scene;
mod style;
mod timescale;

pub use scene::{
    CladePlacement, LabelSpan, SceneBar, SceneBranch, SceneCladeBar, SceneCladeBox, SceneConnector,
    SceneHighlight, SceneNodeLabel, SceneSilhouette, SceneSymbol, SceneTip, TreeScene,
    fold_wedge_width, place_clade_marks,
};
pub use style::{
    TreeAxisKind, TreeFigureShape, TreeFigureStyle, TreeLegend, TreeLegendBackground,
    TreeLegendCorner, TreeLegendEntry, TreeLegendNames, TreeScaleBarAlign, TreeTimescale,
};

/// Width of one character as a share of the font size, to size text boxes.
const CHAR_SHARE: f64 = 0.6;
/// How far a clade bar, and its shaded band, reach past the centers of its
/// first and last rows, in rows.
const CLADE_BAR_REACH: f64 = 0.4;
/// Space between a tip and its label, in points.
const LABEL_GAP: f64 = 3.0;
/// Space between the tree and the axis, in points.
const AXIS_GAP: f64 = 6.0;
/// Average width a division's intervals need to be picked, in points.
const TIMESCALE_MIN_BAND: f64 = 42.0;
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
        match self.circle() {
            Some(circle) => circle.emit(),
            None => Layout::new(self.scene, self.style).emit(),
        }
    }

    /// Number of lines, labels, and symbols the figure draws, after merging
    /// lines of a shrunken figure.
    pub fn drawn_items(&self) -> usize {
        match self.circle() {
            Some(circle) => circle.drawn_items(),
            None => Layout::new(self.scene, self.style).drawn_items(),
        }
    }

    /// Fails when the figure draws more than [`MAX_FIGURE_ITEMS`], with how
    /// many tips of this tree fit, before any memory is used for it.
    pub fn check_size(&self) -> Result<()> {
        let items = self.drawn_items();
        if items <= MAX_FIGURE_ITEMS {
            return Ok(());
        }
        let tips = self.scene.tips.len();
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
        if let Some(circle) = self.circle() {
            return circle.size();
        }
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

    fn circle(&self) -> Option<circular::Circle<'a>> {
        match self.style.shape {
            TreeFigureShape::Rectangular => None,
            TreeFigureShape::Circular { open_angle } => {
                Some(circular::Circle::new(self.scene, self.style, open_angle))
            }
        }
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
    // Left edge of each silhouette, in the order of `scene.silhouettes`.
    silhouette_xs: Vec<f64>,
    // Where the name of each tip starts when a silhouette sits before it, in
    // the order of `scene.tips`.
    pushed_names: Vec<Option<f64>>,
    // Timescale rows, coarse to fine; empty without a timescale.
    timescale: Vec<Vec<timescale::Cell<'a>>>,
    // Bottom of the tree drawing, when it is not in rows.
    bottom: Option<f64>,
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

    pub(super) fn emit(&self) -> String {
        let mut out = String::with_capacity(128 + self.scene.row_count * 400);
        self.open_block(&mut out);
        // Written straight into the block, unindented, so large trees keep
        // one copy of the source.
        self.emit_title(&mut out);
        self.emit_timescale_shades(&mut out);
        if self.style.grid && self.style.axis == TreeAxisKind::Ruler {
            self.emit_grid(&mut out);
        }
        self.emit_clade_boxes(&mut out);
        self.emit_clade_shades(&mut out);
        self.emit_bars(&mut out);
        self.emit_branches(&mut out);
        self.emit_highlights(&mut out);
        self.emit_symbols(&mut out);
        self.emit_node_labels(&mut out);
        self.emit_tips(&mut out);
        self.emit_clade_bars(&mut out);
        self.emit_silhouettes(&mut out);
        self.emit_axis(&mut out);
        self.emit_timescale(&mut out);
        self.emit_legend(&mut out);
        out.push_str("]\n");
        out
    }

    fn open_block(&self, out: &mut String) {
        let _ = writeln!(
            out,
            "#block(width: {}pt, height: {}pt, fill: {}, breakable: false)[",
            markup::num(self.width),
            markup::num(self.height),
            markup::rgb(self.tokens.background)
        );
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

    // Wraps text so it reads left to right on a mirrored figure.
    fn flip_marks(&self) -> (&'static str, &'static str) {
        if self.flip_text {
            ("scale(x: -100%, ", ")")
        } else {
            ("", "")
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

/// Corner radius of a `width` by `height` box rounded by `percent` of half
/// its shorter side.
pub fn clade_box_radius(width: f64, height: f64, percent: u8) -> f64 {
    width.min(height) * 0.5 * f64::from(percent.min(100)) / 100.0
}

// Line width of a clade bar: twice the branches, at least 1.5 pt, scaled by
// the bar's own width.
fn clade_bar_stroke(style: &TreeFigureStyle, bar: &SceneCladeBar) -> f64 {
    (style.branch_width_pt * 2.0).max(1.5) * bar.style.bar_scale()
}

// Width of a silhouette in points.
fn silhouette_width(style: &TreeFigureStyle, item: &SceneSilhouette) -> f64 {
    (item.draw_bottom - item.draw_top) * style.row_pt * item.ratio
}

// Text size of a clade bar's label, scaled from the tip names.
fn clade_label_size(style: &TreeFigureStyle, bar: &SceneCladeBar) -> f64 {
    style.tip_size_pt * bar.style.text_scale()
}

// Length of a clade bar's label; bold text runs a little wider.
fn clade_text_width(style: &TreeFigureStyle, bar: &SceneCladeBar) -> f64 {
    let bold = if bar.style.bold { 1.1 } else { 1.0 };
    text_width(&bar.label, clade_label_size(style, bar)) * bold
}

// Whether a clade bar's label reads along the bar, which must be as long as
// the text.
fn clade_label_is_vertical(style: &TreeFigureStyle, bar: &SceneCladeBar) -> bool {
    let length = (bar.bottom_y - bar.top_y + CLADE_BAR_REACH * 2.0) * style.row_pt;
    bar.style.direction == CladeLabelDirection::Up && clade_text_width(style, bar) <= length
}

// Room a clade bar's label takes after the bar, with its gap.
fn clade_label_width(style: &TreeFigureStyle, bar: &SceneCladeBar) -> f64 {
    if bar.label.is_empty() {
        return 0.0;
    }
    if clade_label_is_vertical(style, bar) {
        return LABEL_GAP + clade_label_size(style, bar) * 1.2;
    }
    LABEL_GAP + clade_text_width(style, bar) + 2.0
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

#[cfg(test)]
mod test {
    use super::axis::{nice_step, step_decimals};
    use super::draw::merge_spans;
    use super::*;
    use crate::core::tree::recipe::CladeMarkAlign;
    use crate::core::tree::recipe::{
        CladeBoxReach, CladeLabelAlign, CladeLabelStyle, CladeMark, CladeMarkKind, SilhouetteSide,
    };
    use crate::core::tree::view::{TreeScale, TreeView};
    use crate::parser::tree::parse_tree_str;
    use segul_plot::color::Theme;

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
    fn test_folded_clade_keeps_rows() {
        let newick = "(((A:1,B:2):1,(C:1,D:1):1)95:1,E:3);";
        let mut view = TreeView::new(parse_tree_str(newick).unwrap());
        let open = TreeScene::from_view(&view, TreeScale::Length);
        view.set_keeps_folded_rows(true);
        let tree = view.tree();
        let clade = tree.parent(tree.parent(view.row_node(0)).unwrap()).unwrap();
        view.toggle_fold(clade);
        let scene = TreeScene::from_view(&view, TreeScale::Length);
        assert_eq!(scene.row_count, open.row_count);
        assert_eq!(scene.tips.len(), 2);
        // As tall as the line joining its children, not all of its tips.
        assert_eq!(scene.tips[0].fold_span, Some((0.5, 2.5)));
        assert!(scene.connectors.iter().all(|c| open.connectors.contains(c)));
        assert_eq!(scene.connectors.len(), 1);
        let style = TreeFigureStyle::default();
        let size = |scene| TreeFigure::new(scene, &style).size_pt().1;
        assert_eq!(size(&scene), size(&open));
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
                fold_span: None,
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
    fn test_legend_names_first_last_or_hidden() {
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

        // Hidden names leave the title and keys in one column.
        for is_row in [false, true] {
            let hidden = source(TreeLegend {
                is_row,
                names: TreeLegendNames::Hidden,
                ..legend()
            });
            for name in ["UFboot", "rate", "height_95%_HPD", "Collapsed"] {
                assert!(!hidden.contains(name), "{name} shown");
            }
            for key in ["\"≥95\"", "\"0.1\"", "\"< 50\"", "Key \\\"A"] {
                assert!(hidden.contains(key), "{key} missing");
            }
            assert!(!hidden.contains("grid(columns: 2, column-gutter"));
        }
    }

    #[test]
    fn test_legend_without_weak_symbol() {
        let scene = scene("((A:1,B:2)95:1,C:3);", TreeScale::Length);
        let circles = |weak: &str| {
            let style = TreeFigureStyle {
                legend: Some(TreeLegend {
                    entries: vec![TreeLegendEntry::Symbols {
                        strong: "≥95".to_string(),
                        weak: weak.to_string(),
                        label: "UFboot".to_string(),
                    }],
                    ..TreeLegend::default()
                }),
                ..TreeFigureStyle::default()
            };
            let source = TreeFigure::new(&scene, &style).to_typst();
            source.matches("circle(radius").count()
        };
        assert_eq!(circles("70–95"), circles("") + 1);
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
            style: CladeLabelStyle::default(),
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
                    style: CladeLabelStyle::default(),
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

    #[test]
    fn test_label_style() {
        let styled = |style: CladeLabelStyle| {
            let scene = marked(&[mark(&["A", "B", "C"], label("Clade X")).with_label_style(style)]);
            let figure_style = TreeFigureStyle::default();
            let layout = Layout::new(&scene, &figure_style);
            let source = TreeFigure::new(&scene, &figure_style).to_typst();
            (
                source,
                layout.width,
                layout::clade_bar_widths(&scene, &figure_style)[0],
            )
        };
        let (plain, plain_width, plain_column) = styled(CladeLabelStyle::default());
        let (big, big_width, big_column) = styled(CladeLabelStyle {
            text_size: 200,
            bold: true,
            italic: true,
            bar_width: 300,
            shade: false,
            direction: CladeLabelDirection::Horizontal,
        });
        let line = |source: &str| {
            source
                .lines()
                .find(|l| l.contains("\"Clade X\""))
                .unwrap()
                .to_string()
        };
        assert!(!line(&plain).contains("weight"));
        assert!(line(&big).contains("weight: \"bold\""));
        assert!(line(&big).contains("style: \"italic\""));
        let size = TreeFigureStyle::default().tip_size_pt;
        assert!(line(&big).contains(&format!("size: {}pt", markup::num(size * 2.0))));
        // Larger text and a wider bar take more room.
        assert!(big_column > plain_column);
        assert!(big_width >= plain_width);
    }

    #[test]
    fn test_label_direction() {
        let figure_style = TreeFigureStyle::default();
        let scene = |text: &str, direction, align| {
            let style = CladeLabelStyle {
                direction,
                ..CladeLabelStyle::default()
            };
            let kind = CladeMarkKind::Label {
                text: text.to_string(),
                align,
                align_to: CladeMarkAlign::Clade,
                style,
            };
            marked(&[mark(&["A", "B", "C"], kind)])
        };
        let source = |scene: &TreeScene| TreeFigure::new(scene, &figure_style).to_typst();
        let column = |scene: &TreeScene| layout::clade_bar_widths(scene, &figure_style)[0];
        let (up, across) = (CladeLabelDirection::Up, CladeLabelDirection::Horizontal);
        let center = CladeLabelAlign::Center;

        let fits = scene("Mus", up, center);
        assert!(source(&fits).contains("rotate(-90deg"));
        // Text as long as the bar takes one line of room, whatever its length.
        assert!(column(&fits) < column(&scene("Mus", across, center)));
        // Text longer than its bar reads horizontally.
        let long = "Murinae of the Sunda Shelf";
        let too_long = scene(long, up, center);
        assert!(!source(&too_long).contains("rotate(-90deg"));
        assert_eq!(column(&too_long), column(&scene(long, across, center)));

        for (align, along) in [
            (CladeLabelAlign::Top, "center + top"),
            (CladeLabelAlign::Center, "center + horizon"),
            (CladeLabelAlign::Bottom, "center + bottom"),
        ] {
            let source = source(&scene("Mus", up, align));
            let line = source.lines().find(|l| l.contains("\"Mus\"")).unwrap();
            assert!(line.contains(along));
        }
        // Mirrored figures flip the text back.
        let mut out = String::new();
        Layout::with_flip(&fits, &figure_style, true).emit_clade_bars(&mut out);
        let line = out.lines().find(|l| l.contains("rotate(")).unwrap();
        assert!(line.contains("scale(x: -100%"));
    }

    #[cfg(feature = "typst")]
    #[test]
    fn tmp_draw() {
        let nwk = "(((A:1,B:1,C:1,D:1,E:1,F:1):1,(G:1,H:1,I:1,J:1,K:1,L:1):1):1,(M:1,N:1,O:1,P:1,Q:1,R:1):1,(S:1,T:1):1);";
        let view = TreeView::new(parse_tree_str(nwk).unwrap());
        let mut scene = TreeScene::from_view(&view, TreeScale::Length);
        let m = |tips: &[&str], text: &str, align| {
            mark(tips, CladeMarkKind::Label { text: text.into(), align, align_to: CladeMarkAlign::Clade,
                style: CladeLabelStyle { direction: CladeLabelDirection::Up, shade: true, italic: true, bold: true, ..Default::default() } })
        };
        scene.add_clade_marks(&view, TreeScale::Length, &[
            m(&["A","B","C","D","E","F"], "MMM WWW top", CladeLabelAlign::Top),
            m(&["G","H","I","J","K","L"], "Mid gap", CladeLabelAlign::Center),
            m(&["M","N","O","P","Q","R"], "Bottom gy", CladeLabelAlign::Bottom),
            m(&["S","T"], "Too long for it", CladeLabelAlign::Center),
            m(&["A","B","C","D","E","F","G","H","I","J","K","L"], "Outer clade", CladeLabelAlign::Center),
        ]);
        let style = TreeFigureStyle::default();
        let mut fonts = PlotFonts::new(); fonts.add_system_fonts();
        for (n, png) in [("a", PlotFormat::Png)] {
            let b = TreeFigure::new(&scene, &style).render_bytes(&png, &fonts, TypstPdfStandard::Default, 3.0).unwrap();
            std::fs::write(format!("/tmp/claude-1000/s/988578525110/scratchpad/lab-{n}.png"), b).unwrap();
        }
        let t = crate::core::tree::tanglegram::TanglegramFigure::new(&scene, &scene, &[], &style);
        let b = t.render_bytes(&PlotFormat::Png, &fonts, TypstPdfStandard::Default, 3.0).unwrap();
        std::fs::write("/tmp/claude-1000/s/988578525110/scratchpad/lab-t.png", b).unwrap();
    }

    #[test]
    fn test_label_shade() {
        let source = |shade: bool| {
            let style = CladeLabelStyle {
                shade,
                ..CladeLabelStyle::default()
            };
            let scene = marked(&[mark(&["A", "B"], label("AB")).with_label_style(style)]);
            TreeFigure::new(&scene, &TreeFigureStyle::default()).to_typst()
        };
        // The band is the only rect with the box tint's alpha.
        let tint = format!("{:02X}\")", (CLADE_BOX_OPACITY * 255.0).round() as u8);
        let bands = |s: &str| {
            s.lines()
                .filter(|l| l.contains("rect(") && l.contains(&tint))
                .count()
        };
        assert_eq!(bands(&source(false)), 0);
        assert_eq!(bands(&source(true)), 1);
        // It fades out toward the tips and is as tall as the bar.
        let shaded = source(true);
        assert!(shaded.contains("gradient.linear("));
        let extent = |line: &str| -> (String, String) {
            let field = |key: &str| {
                let start = line.find(key).expect("Failed finding field") + key.len();
                line[start..]
                    .split("pt")
                    .next()
                    .unwrap_or_default()
                    .to_string()
            };
            (field("dy: "), field("height: "))
        };
        let band = shaded
            .lines()
            .find(|l| l.contains("gradient.linear("))
            .expect("Failed finding the band");
        let bar = shaded
            .lines()
            .find(|l| l.contains("rect(") && !l.contains("gradient") && !l.contains(&tint))
            .expect("Failed finding the bar");
        assert_eq!(extent(band), extent(bar));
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
            style: CladeLabelStyle::default(),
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
    fn test_legend_text_style() {
        let scene = scene("((A:1,B:2)95:1,C:3);", TreeScale::Length);
        let source = |bold: bool, italic: bool| {
            let style = TreeFigureStyle {
                legend: Some(TreeLegend {
                    bold,
                    italic,
                    ..legend()
                }),
                ..TreeFigureStyle::default()
            };
            TreeFigure::new(&scene, &style).to_typst()
        };
        let line = |source: String| {
            source
                .lines()
                .find(|l| l.contains("\"UFboot\""))
                .unwrap()
                .to_string()
        };
        let plain = line(source(false, false));
        assert!(!plain.contains("style: \"italic\""));
        // Only the title is bold in a plain legend.
        assert_eq!(plain.matches("weight: \"bold\"").count(), 1);
        let styled = line(source(true, true));
        assert!(styled.contains("style: \"italic\""));
        assert!(styled.matches("weight: \"bold\"").count() > 1);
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

    fn silhouette(side: SilhouetteSide, size: u16) -> CladeMarkKind {
        use segul_plot::typst::silhouette::Silhouette;

        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 2 1">
<path d="M0 0h2v1z" fill="#000000"/></svg>"##;
        CladeMarkKind::Silhouette {
            silhouette: Silhouette::new("Rattus", svg).unwrap(),
            side,
            size,
            flip: false,
            align_to: CladeMarkAlign::Clade,
            opacity: 100,
            each_tip: false,
        }
    }

    fn each_tip(side: SilhouetteSide) -> CladeMarkKind {
        let mut kind = silhouette(side, 200);
        if let CladeMarkKind::Silhouette { each_tip, .. } = &mut kind {
            *each_tip = true;
        }
        kind
    }

    #[test]
    fn test_silhouette_after_names() {
        let scene = marked(&[
            mark(&["A", "B"], label("AB")),
            mark(&["B"], silhouette(SilhouetteSide::After, 200)),
            mark(&["E"], silhouette(SilhouetteSide::After, 200)),
        ]);
        let [b, e] = &scene.silhouettes[..] else {
            panic!("Expected two silhouettes");
        };
        // Two rows tall, centered on the row of B, over the label's rows.
        assert_eq!((b.draw_top, b.draw_bottom), (0.0, 2.0));
        assert_ne!(b.column, scene.clade_bars[0].column);
        // The last row keeps the drawing on the tree.
        assert_eq!((e.draw_top, e.draw_bottom), (2.5, 4.5));
        assert_eq!(e.column, 0);
        let style = TreeFigureStyle::default();
        let layout = Layout::new(&scene, &style);
        let end =
            |i: usize| layout.silhouette_xs[i] + silhouette_width(&style, &scene.silhouettes[i]);
        assert!(layout.width >= end(0).max(end(1)));
        assert!(layout.silhouette_xs[0] > layout.name_end(0.0, 2.0));
        let source = TreeFigure::new(&scene, &style).to_typst();
        // Both draw the same file, written once.
        assert_eq!(source.matches("bytes(").count(), 1);
        assert_eq!(source.matches("image(silhouette-1").count(), 2);
        // Marks stay on their tips when a recipe is read back.
        let kind = silhouette(SilhouetteSide::Before, 100);
        let json = serde_json::to_string(&mark(&["A"], kind.clone())).unwrap();
        assert!(json.contains("\"side\":\"before\""));
        assert_eq!(serde_json::from_str::<CladeMark>(&json).unwrap().kind, kind);
    }

    #[test]
    fn test_silhouette_before_names() {
        let marks = [
            mark(&["A", "B"], silhouette(SilhouetteSide::Before, 1000)),
            mark(&["A"], silhouette(SilhouetteSide::Before, 100)),
        ];
        let scene = marked(&marks);
        // No taller than its rows, so it covers no other name.
        let first = &scene.silhouettes[0];
        assert_eq!((first.draw_top, first.draw_bottom), (-0.5, 1.5));
        for align_tips in [false, true] {
            let style = TreeFigureStyle {
                align_tips,
                width_pt: Some(400.0),
                ..TreeFigureStyle::default()
            };
            let layout = Layout::new(&scene, &style);
            let end = |i: usize| {
                layout.silhouette_xs[i] + silhouette_width(&style, &scene.silhouettes[i])
            };
            // Tip, then the smaller silhouette, the larger one, and the name.
            let tip = layout.px(scene.tips[0].x);
            assert!(tip < layout.silhouette_xs[1]);
            assert!(end(1) < layout.silhouette_xs[0]);
            assert!(end(0) < layout.name_start(0.0, 0.0));
            assert_eq!(layout.name_start(0.0, 0.0), layout.name_start(1.0, 1.0));
            let others = layout.name_start(3.0, 3.0);
            if align_tips {
                assert_eq!(others, layout.name_start(0.0, 0.0));
            } else {
                assert_eq!(others, layout.px(scene.tips[3].x) + LABEL_GAP);
            }
            assert_eq!(layout.width, 400.0);
        }
    }

    #[test]
    fn test_silhouette_at_node() {
        // The clade A, B sits on row 0.5 of 5, one unit from its parent.
        for (side, size, edges) in [
            (SilhouetteSide::Above, 50, (0.5 - 0.12 - 0.5, 0.5 - 0.12)),
            // No room above the first row.
            (SilhouetteSide::Above, 900, (-0.5, 0.5 - 0.12)),
            (SilhouetteSide::Below, 200, (0.62, 2.62)),
            (SilhouetteSide::Below, 900, (0.62, 4.5)),
            (SilhouetteSide::Node, 100, (0.0, 1.0)),
            (SilhouetteSide::Node, 900, (-0.5, 1.5)),
        ] {
            let scene = marked(&[
                mark(&["A", "B"], label("AB")),
                mark(&["A", "B"], silhouette(side, size)),
            ]);
            let item = &scene.silhouettes[0];
            assert!((item.draw_top - edges.0).abs() < 1e-9, "{side:?} {size}");
            assert!((item.draw_bottom - edges.1).abs() < 1e-9, "{side:?} {size}");
            // It moves neither names nor bars.
            assert_eq!(scene.clade_bars[0].column, 0);
            let style = TreeFigureStyle::default();
            let layout = Layout::new(&scene, &style);
            let plain = marked(&[mark(&["A", "B"], label("AB"))]);
            let without = Layout::new(&plain, &style);
            assert_eq!(layout.name_start(0.0, 4.0), without.name_start(0.0, 4.0));
            assert_eq!(layout.bar_xs, without.bar_xs);
            let x = layout.silhouette_xs[0];
            let width = silhouette_width(&style, item);
            let node = layout.px(item.x);
            let wanted = match side {
                SilhouetteSide::Node => node - width / 2.0,
                _ => node - width,
            };
            assert!((x - wanted.max(layout.left)).abs() < 1e-9);
        }
        // At the root it starts at the left edge instead of outside.
        let scene = marked(&[mark(
            &["A", "B", "C", "D", "E"],
            silhouette(SilhouetteSide::Above, 100),
        )]);
        let style = TreeFigureStyle::default();
        let layout = Layout::new(&scene, &style);
        assert_eq!(layout.silhouette_xs[0], layout.left);
        // Tips that form no clade have no node to sit at.
        let split = mark(&["A", "C"], silhouette(SilhouetteSide::Node, 100));
        assert!(marked(&[split]).silhouettes.is_empty());
    }

    #[test]
    fn test_silhouette_hidden_in_folded_clade() {
        let mut view = TreeView::new(parse_tree_str("(((A:1,B:1):1,C:2):1,D:1);").unwrap());
        let marks = [
            mark(&["A", "B"], silhouette(SilhouetteSide::Above, 100)),
            mark(&["A", "B", "C", "D"], each_tip(SilhouetteSide::Before)),
        ];
        assert_eq!(
            place_clade_marks(&view, TreeScale::Length, &marks).len(),
            1 + 4
        );
        let a = view.find_tips("A")[0];
        let ab = view.tree().parent(a).unwrap();
        let abc = view.tree().parent(ab).unwrap();
        view.toggle_fold(ab);
        let placed = place_clade_marks(&view, TreeScale::Length, &marks);
        // The folded clade shows its node, and one repeated drawing.
        let nodes: Vec<_> = placed.iter().map(|p| p.node).collect();
        assert_eq!(nodes[..2], [ab, ab]);
        assert_eq!(placed.len(), 1 + 3);
        view.toggle_fold(abc);
        let placed = place_clade_marks(&view, TreeScale::Length, &marks);
        assert!(placed.iter().all(|p| p.index == 1));
        assert_eq!(placed.len(), 2);
    }

    #[test]
    fn test_silhouette_each_tip() {
        let tips = ["A", "B", "C"];
        let scene = marked(&[
            mark(&["A", "B"], label("AB")),
            mark(&tips, each_tip(SilhouetteSide::After)),
            mark(&tips, each_tip(SilhouetteSide::Before)),
        ]);
        assert_eq!(scene.silhouettes.len(), 6);
        for (i, item) in scene.silhouettes[..3].iter().enumerate() {
            // One row tall, on the row of its tip, in one column.
            assert_eq!((item.top_y, item.bottom_y), (i as f64, i as f64));
            assert_eq!(item.draw_bottom - item.draw_top, 1.0);
            assert_eq!(item.column, 0);
        }
        assert_eq!(scene.clade_bars[0].column, 1);
        for align_tips in [false, true] {
            let style = TreeFigureStyle {
                align_tips,
                ..TreeFigureStyle::default()
            };
            let layout = Layout::new(&scene, &style);
            // After the names they line up; before, each is by its tip.
            let xs = &layout.silhouette_xs;
            assert!(xs[0] == xs[1] && xs[1] == xs[2]);
            assert!(xs[0] > layout.name_end(0.0, 2.0));
            for (i, x) in xs[3..].iter().enumerate() {
                let y = i as f64;
                assert!(*x > layout.px(scene.tips[i].x));
                assert!(x + style.row_pt * 2.0 < layout.name_start(y, y));
            }
            let source = TreeFigure::new(&scene, &style).to_typst();
            assert_eq!(source.matches("bytes(").count(), 1);
            assert_eq!(source.matches("image(silhouette-1").count(), 6);
        }
    }

    #[test]
    fn test_silhouette_recipe_defaults() {
        let kind = silhouette(SilhouetteSide::Node, 100);
        let json = serde_json::to_string(&mark(&["A"], kind.clone())).unwrap();
        // Usual settings are left out, so older recipes read the same.
        assert!(json.contains("\"side\":\"node\""));
        assert!(!json.contains("opacity") && !json.contains("each_tip"));
        assert_eq!(serde_json::from_str::<CladeMark>(&json).unwrap().kind, kind);
        let mut faded = each_tip(SilhouetteSide::Before);
        if let CladeMarkKind::Silhouette { opacity, .. } = &mut faded {
            *opacity = 40;
        }
        let json = serde_json::to_string(&mark(&["A"], faded.clone())).unwrap();
        assert_eq!(
            serde_json::from_str::<CladeMark>(&json).unwrap().kind,
            faded
        );
        let source = TreeFigure::new(&marked(&[mark(&["A"], faded)]), &TreeFigureStyle::default())
            .to_typst();
        assert!(source.contains("0.400"));
    }

    #[cfg(feature = "typst")]
    #[test]
    fn test_render_clade_marks() {
        let scene = marked(&[
            mark(&["A", "B", "C"], each_tip(SilhouetteSide::Before)),
            mark(&["A", "B", "C"], silhouette(SilhouetteSide::Above, 200)),
            mark(&["A", "B"], silhouette(SilhouetteSide::Below, 100)),
            mark(&["D", "E"], silhouette(SilhouetteSide::Node, 100)),
            mark(&["C"], silhouette(SilhouetteSide::Before, 100)),
            mark(&["D", "E"], silhouette(SilhouetteSide::After, 300)),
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
            (false, TreeLegendBackground::Card, TreeLegendNames::Hidden),
            (true, TreeLegendBackground::Card, TreeLegendNames::Hidden),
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
