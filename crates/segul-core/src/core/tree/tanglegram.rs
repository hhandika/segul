//! Draw two trees side by side as a tanglegram figure with Typst.
//!
//! The left tree is drawn as a [`TreeFigure`] draws it; the right tree is
//! mirrored, its root on the right and its names still reading left to
//! right. Lines join linked tips, from the end of each left tip name to the
//! start of the matching right tip name.
//!
//! # Example
//!
//! ```
//! use segul_core::core::tree::figure::{TreeFigureStyle, TreeScene};
//! use segul_core::core::tree::tanglegram::{
//!     TanglegramFigure, TanglegramLink, TanglegramScene, TanglegramStyle,
//! };
//! use segul_core::core::tree::view::{TreeScale, TreeView};
//! use segul_core::parser::tree::parse_tree_str;
//!
//! let left = TreeView::new(parse_tree_str("((A:1,B:2):1,C:3);").unwrap());
//! let right = TreeView::new(parse_tree_str("(A:1,(B:1,C:1):2);").unwrap());
//! let scene = TanglegramScene {
//!     left: TreeScene::from_view(&left, TreeScale::Length),
//!     right: TreeScene::from_view(&right, TreeScale::Length),
//!     links: vec![TanglegramLink { left_y: 0.0, right_y: 0.0, color: None, width: None }],
//! };
//! let style = TanglegramStyle::default();
//! let source = TanglegramFigure::new(&scene, &style).to_typst();
//! assert!(source.contains("curve("));
//! assert!(source.contains("scale(x: -100%"));
//! ```

use std::fmt::Write as _;
use std::path::Path;

use anyhow::{Result, bail};
use segul_plot::color::ui::ChartTokens;
use segul_plot::color::{Rgb, blend};
use segul_plot::typst::compose::PanelContent;
use segul_plot::typst::markup::{self, TextAlign, TextStyle};
#[cfg(feature = "plot")]
use segul_plot::{
    fonts::PlotFonts,
    spec::PlotFormat,
    typst::{TypstDocumentMode, TypstOptions, TypstPdfStandard},
};

use crate::core::tree::figure::{
    Layout, MAX_FIGURE_ITEMS, TreeFigureStyle, TreeScaleBarAlign, TreeScene, group_digits,
    round_down, write_bytes,
};

/// A line between a tip of the left tree and a tip of the right tree, at
/// their heights in rows.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TanglegramLink {
    pub left_y: f64,
    pub right_y: f64,
    /// Line color; none uses [`TanglegramStyle::link_color`].
    pub color: Option<Rgb>,
    /// Line width as a multiple of [`TanglegramStyle::link_width_pt`]; none
    /// is 1.
    pub width: Option<f64>,
}

/// Both trees and the lines between their linked tips.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TanglegramScene {
    pub left: TreeScene,
    pub right: TreeScene,
    pub links: Vec<TanglegramLink>,
}

/// How a [`TanglegramFigure`] looks. Sizes are in Typst points.
#[derive(Debug, Clone, PartialEq)]
pub struct TanglegramStyle {
    /// Style of both trees. Its title spans the figure, and its legend sits
    /// on the left tree only. A set width is split between the trees.
    pub tree: TreeFigureStyle,
    /// Space between the trees, where lines cross over.
    pub gutter_pt: f64,
    pub link_width_pt: f64,
    /// Color of lines without their own; none uses a muted text color.
    pub link_color: Option<Rgb>,
}

impl Default for TanglegramStyle {
    fn default() -> Self {
        Self {
            tree: TreeFigureStyle::default(),
            gutter_pt: 72.0,
            link_width_pt: 0.6,
            link_color: None,
        }
    }
}

/// Typst figure of a [`TanglegramScene`].
pub struct TanglegramFigure<'a> {
    scene: &'a TanglegramScene,
    style: &'a TanglegramStyle,
}

impl<'a> TanglegramFigure<'a> {
    pub fn new(scene: &'a TanglegramScene, style: &'a TanglegramStyle) -> Self {
        Self { scene, style }
    }

    /// Self-contained Typst source on a page that fits the figure. Other
    /// documents can import its `segul-tanglegram` function:
    ///
    /// ```typst
    /// #import "tanglegram.typ": segul-tanglegram
    /// #figure(segul-tanglegram(), caption: [Two trees])
    /// ```
    pub fn to_typst(&self) -> String {
        let tree = &self.style.tree;
        let tokens = ChartTokens::with_background(&tree.theme, tree.background);
        let mut out = String::with_capacity(
            256 + (self.scene.left.row_count + self.scene.right.row_count) * 400,
        );
        markup::auto_page_rule(&mut out, 0.0, tokens.background);
        markup::text_rule(
            &mut out,
            tree.font_family.as_deref(),
            tokens.text,
            tree.tip_size_pt,
        );
        out.push('\n');
        markup::figure_function(&mut out, "segul-tanglegram", &self.to_typst_block());
        out
    }

    /// Typst `block` of the figure without page rules.
    pub fn to_typst_block(&self) -> String {
        let styles = SideStyles::new(self.style);
        Parts::new(self.scene, self.style, &styles).emit()
    }

    /// Width and height of the figure in points.
    pub fn size_pt(&self) -> (f64, f64) {
        let styles = SideStyles::new(self.style);
        let parts = Parts::new(self.scene, self.style, &styles);
        (parts.width, parts.height)
    }

    /// Fails when the figure draws more than [`MAX_FIGURE_ITEMS`].
    pub fn check_size(&self) -> Result<()> {
        let styles = SideStyles::new(self.style);
        let parts = Parts::new(self.scene, self.style, &styles);
        let items = parts.left.drawn_items() + parts.right.drawn_items() + self.scene.links.len();
        if items <= MAX_FIGURE_ITEMS {
            return Ok(());
        }
        let tips = self.scene.left.row_count + self.scene.right.row_count;
        let fit = (tips as f64 * MAX_FIGURE_ITEMS as f64 / items as f64) as usize;
        bail!(
            "Trees too large for a figure: {} tips. Figures fit about {} tips of these trees. \
             Fold clades or hide labels first",
            group_digits(tips),
            group_digits(round_down(fit))
        );
    }

    /// The figure as a panel of a composed figure. Set `width_pt` in the
    /// tree style to the panel width so text keeps its size.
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
    #[cfg(feature = "plot")]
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
            let (width_pt, height_pt) = self.size_pt();
            segul_plot::typst::check_png_page(width_pt, height_pt, png_scale)?;
        }
        let tree = &self.style.tree;
        let options = TypstOptions {
            mode: TypstDocumentMode::Standalone,
            theme: tree.theme,
            background: tree.background,
            font_family: tree
                .font_family
                .clone()
                .or_else(|| fonts.family().map(str::to_string)),
            pdf_standard,
            ..TypstOptions::default()
        };
        let mut style = self.style.clone();
        style.tree.font_family = options.font_family.clone();
        let source = TanglegramFigure::new(self.scene, &style).to_typst();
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
    #[cfg(feature = "plot")]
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
        if self.scene.left.is_empty() || self.scene.right.is_empty() {
            bail!("The trees have nothing to draw");
        }
        let tree = &self.style.tree;
        if !(tree.tree_width_pt > 0.0 && tree.row_pt > 0.0) {
            bail!("Tree width and row height must be above zero");
        }
        self.check_size()
    }
}

// Styles of each tree: no title, the legend on the left only, and a set
// width split between them.
struct SideStyles {
    left: TreeFigureStyle,
    right: TreeFigureStyle,
}

impl SideStyles {
    fn new(style: &TanglegramStyle) -> Self {
        let mut left = style.tree.clone();
        left.title = None;
        left.width_pt = style
            .tree
            .width_pt
            .map(|w| ((w - style.gutter_pt.max(0.0)) / 2.0).max(1.0));
        let mut right = left.clone();
        right.legend = None;
        // The right tree is drawn mirrored, so its bar sits on the side
        // the style names as seen.
        right.scale_bar_align = match left.scale_bar_align {
            TreeScaleBarAlign::Left => TreeScaleBarAlign::Right,
            TreeScaleBarAlign::Center => TreeScaleBarAlign::Center,
            TreeScaleBarAlign::Right => TreeScaleBarAlign::Left,
        };
        Self { left, right }
    }
}

// Both tree layouts and where they sit, in points.
struct Parts<'a> {
    scene: &'a TanglegramScene,
    style: &'a TanglegramStyle,
    left: Layout<'a>,
    right: Layout<'a>,
    tokens: ChartTokens,
    title_h: f64,
    gutter: f64,
    width: f64,
    height: f64,
}

impl<'a> Parts<'a> {
    fn new(scene: &'a TanglegramScene, style: &'a TanglegramStyle, styles: &'a SideStyles) -> Self {
        let left = Layout::new(&scene.left, &styles.left);
        let right = Layout::mirrored(&scene.right, &styles.right);
        let tree = &style.tree;
        let tokens = ChartTokens::with_background(&tree.theme, tree.background);
        // The trees keep their own margins below the title.
        let title_h = match &tree.title {
            Some(title) if !title.is_empty() => tree.margin_pt.max(0.0) + title_size(tree) * 1.4,
            _ => 0.0,
        };
        let gutter = style.gutter_pt.max(0.0);
        let width = left.width + gutter + right.width;
        let height = title_h + left.height.max(right.height);
        Self {
            scene,
            style,
            left,
            right,
            tokens,
            title_h,
            gutter,
            width,
            height,
        }
    }

    fn emit(&self) -> String {
        let mut out = String::new();
        let _ = writeln!(
            out,
            "#block(width: {}pt, height: {}pt, fill: {}, breakable: false)[",
            markup::num(self.width),
            markup::num(self.height),
            markup::rgb(self.tokens.background)
        );
        self.emit_title(&mut out);
        let _ = writeln!(
            out,
            "#place(top + left, dx: 0pt, dy: {}pt)[",
            markup::num(self.title_h)
        );
        out.push_str(&self.left.emit());
        out.push_str("]\n");
        let _ = writeln!(
            out,
            "#place(top + left, dx: {}pt, dy: {}pt, scale(x: -100%)[",
            markup::num(self.left.width + self.gutter),
            markup::num(self.title_h)
        );
        out.push_str(&self.right.emit());
        out.push_str("])\n");
        // Over the trees, whose blocks fill their backgrounds.
        self.emit_links(&mut out);
        out.push_str("]\n");
        out
    }

    fn emit_title(&self, out: &mut String) {
        let tree = &self.style.tree;
        let Some(title) = tree.title.as_deref().filter(|t| !t.is_empty()) else {
            return;
        };
        let size = title_size(tree);
        markup::text_box(
            out,
            tree.margin_pt,
            tree.margin_pt,
            self.width - 2.0 * tree.margin_pt,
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

    fn emit_links(&self, out: &mut String) {
        let default = self
            .style
            .link_color
            .unwrap_or_else(|| blend(self.tokens.axis, self.tokens.background, 0.7));
        let edge = self.left.width;
        let far = edge + self.gutter;
        let mid = edge + self.gutter * 0.5;
        for link in &self.scene.links {
            let y1 = self.title_h + self.left.py(link.left_y);
            let y2 = self.title_h + self.right.py(link.right_y);
            let x1 = self.left.tip_end(link.left_y).min(edge);
            let x2 = (far + self.right.width - self.right.tip_end(link.right_y)).max(far);
            let color = markup::rgb(link.color.unwrap_or(default));
            let scale = link
                .width
                .filter(|w| w.is_finite() && *w > 0.0)
                .unwrap_or(1.0);
            let thickness = markup::num((self.style.link_width_pt * scale).max(0.1));
            let _ = writeln!(
                out,
                "#place(top + left, curve(stroke: {thickness}pt + {color}, \
                 curve.move(({}pt, {}pt)), curve.line(({}pt, {}pt)), \
                 curve.cubic(({}pt, {}pt), ({}pt, {}pt), ({}pt, {}pt)), \
                 curve.line(({}pt, {}pt))))",
                markup::num(x1),
                markup::num(y1),
                markup::num(edge),
                markup::num(y1),
                markup::num(mid),
                markup::num(y1),
                markup::num(mid),
                markup::num(y2),
                markup::num(far),
                markup::num(y2),
                markup::num(x2),
                markup::num(y2),
            );
        }
    }
}

fn title_size(style: &TreeFigureStyle) -> f64 {
    style.tip_size_pt * 1.4
}

#[cfg(test)]
mod test {
    use super::*;
    use crate::core::tree::view::{TreeScale, TreeView};
    use crate::parser::tree::parse_tree_str;

    fn scene() -> TanglegramScene {
        let left = TreeView::new(parse_tree_str("((A:1,B:2):1,C:3);").unwrap());
        let right = TreeView::new(parse_tree_str("(A:1,(B:1,C:1):2);").unwrap());
        TanglegramScene {
            left: TreeScene::from_view(&left, TreeScale::Length),
            right: TreeScene::from_view(&right, TreeScale::Length),
            links: (0..3)
                .map(|i| TanglegramLink {
                    left_y: i as f64,
                    right_y: (2 - i) as f64,
                    color: (i == 1).then(|| Rgb::new(0xD9, 0x5F, 0x02)),
                    width: None,
                })
                .collect(),
        }
    }

    #[test]
    fn test_size_adds_both_trees_and_gutter() {
        let scene = scene();
        let style = TanglegramStyle::default();
        let (width, _) = TanglegramFigure::new(&scene, &style).size_pt();
        let left = crate::core::tree::figure::TreeFigure::new(&scene.left, &style.tree).size_pt();
        let right = crate::core::tree::figure::TreeFigure::new(&scene.right, &style.tree).size_pt();
        assert!((width - (left.0 + right.0 + style.gutter_pt)).abs() < 1e-6);
    }

    #[test]
    fn test_links_and_mirror_in_source() {
        let scene = scene();
        let style = TanglegramStyle {
            tree: TreeFigureStyle {
                title: Some(String::from("Hosts and parasites")),
                ..TreeFigureStyle::default()
            },
            ..TanglegramStyle::default()
        };
        let source = TanglegramFigure::new(&scene, &style).to_typst();
        assert_eq!(
            source.matches("#let segul-tanglegram() = block(").count(),
            1
        );
        assert!(source.ends_with("]\n\n#segul-tanglegram()\n"));
        assert_eq!(source.matches("curve(").count(), 3);
        assert!(source.contains("#D95F02") || source.contains("#d95f02"));
        assert_eq!(source.matches("Hosts and parasites").count(), 1);
        // Right tree names turn back to read left to right.
        assert!(source.contains("scale(x: -100%, box("));
    }

    #[test]
    fn test_link_widths() {
        let mut scene = scene();
        scene.links[1].width = Some(4.0);
        // Widths that cannot be drawn keep the default.
        scene.links[2].width = Some(f64::NAN);
        let style = TanglegramStyle {
            link_width_pt: 0.5,
            ..TanglegramStyle::default()
        };
        let source = TanglegramFigure::new(&scene, &style).to_typst();
        assert_eq!(source.matches("curve(stroke: 0.50pt").count(), 2);
        assert_eq!(source.matches("curve(stroke: 2.00pt").count(), 1);
    }

    #[test]
    fn test_panel_content_size() {
        let scene = scene();
        let style = TanglegramStyle::default();
        let figure = TanglegramFigure::new(&scene, &style);
        let PanelContent::Block {
            typst,
            width_pt,
            height_pt,
        } = figure.to_panel_content().unwrap()
        else {
            panic!("Expected a block");
        };
        assert_eq!((width_pt, height_pt), figure.size_pt());
        assert!(typst.starts_with("#block("));
        let empty = TanglegramScene::default();
        assert!(
            TanglegramFigure::new(&empty, &style)
                .to_panel_content()
                .is_err()
        );
    }

    #[test]
    fn test_empty_tree_fails() {
        let mut scene = scene();
        scene.right = TreeScene::default();
        let style = TanglegramStyle::default();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tangle.typ");
        assert!(
            TanglegramFigure::new(&scene, &style)
                .write_typst(&path)
                .is_err()
        );
    }

    #[cfg(feature = "plot")]
    #[test]
    fn test_render_pdf_svg() {
        let scene = scene();
        let style = TanglegramStyle::default();
        let figure = TanglegramFigure::new(&scene, &style);
        let mut fonts = PlotFonts::new();
        fonts.add_system_fonts();
        if fonts.is_empty() {
            return;
        }
        let pdf = figure
            .render_bytes(&PlotFormat::Pdf, &fonts, TypstPdfStandard::Default, 1.0)
            .unwrap();
        assert!(pdf.starts_with(b"%PDF"));
        let svg = figure
            .render_bytes(&PlotFormat::Svg, &fonts, TypstPdfStandard::Default, 1.0)
            .unwrap();
        assert!(String::from_utf8(svg).unwrap().contains("<svg"));
    }
}
