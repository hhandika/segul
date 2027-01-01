//! One tree, tanglegram, or chart without a page around it.

use anyhow::{Context, Result, bail};
use segul_plot::fonts::PlotFonts;
use segul_plot::typst::recipe::{FigureRecipe, RecipeSource};
use segul_plot::typst::{TypstExporter, TypstOptions};

use super::chart::chart_spec;
use super::export::{pdf_standard, plot_format};
use super::render::FigureRenderer;
use super::settings::{
    CHART_SOURCE, ChartSourceSettings, PanelOverrides, TANGLEGRAM_SOURCE, TREE_SOURCE,
};
use crate::core::tree::figure::TreeFigure;
use crate::core::tree::tanglegram::TanglegramFigure;

const PT_PER_MM: f64 = 72.0 / 25.4;
/// Chart height as a share of its width.
const CHART_ASPECT: f64 = 0.625;

pub(super) struct StandaloneDrawing<'a> {
    pub recipe: &'a FigureRecipe,
    pub renderer: &'a FigureRenderer<'a>,
    pub fonts: &'a PlotFonts,
    pub font_family: Option<&'a str>,
    /// None sizes the figure to its content.
    pub width_mm: Option<f64>,
}

impl StandaloneDrawing<'_> {
    /// `source` in the format of the recipe. Stops with the error of
    /// `check`, asked before compiling.
    pub fn render(
        &self,
        source: &RecipeSource,
        check: &impl Fn() -> Result<()>,
    ) -> Result<Vec<u8>> {
        let layout = &self.recipe.layout;
        let export = &self.recipe.export;
        let format = plot_format(export.format);
        let pdf_standard = pdf_standard(export);
        let png_scale = export.png_scale.clamp(0.5, 8.0) as f32;
        let width_pt = self.width_mm.map(|mm| mm * PT_PER_MM);
        let font_family = self.font_family.map(str::to_string);
        match source.kind.as_str() {
            TREE_SOURCE => {
                let (scene, mut style) =
                    self.renderer.tree_panel(source, layout.theme, width_pt)?;
                style.background = layout.background;
                style.font_family = font_family;
                check()?;
                TreeFigure::new(&scene, &style).render_bytes(
                    &format,
                    self.fonts,
                    pdf_standard,
                    png_scale,
                )
            }
            TANGLEGRAM_SOURCE => {
                let (scene, mut style) =
                    self.renderer
                        .tanglegram_panel(source, layout.theme, width_pt)?;
                style.tree.background = layout.background;
                style.tree.font_family = font_family;
                check()?;
                TanglegramFigure::new(&scene, &style).render_bytes(
                    &format,
                    self.fonts,
                    pdf_standard,
                    png_scale,
                )
            }
            CHART_SOURCE => {
                let settings = ChartSourceSettings::of(source)?;
                let mut spec = chart_spec(settings.data, export.png_scale);
                PanelOverrides::of(source).apply_to_chart(&mut spec);
                spec.validate().context("Failed exporting the chart")?;
                let options = TypstOptions {
                    theme: layout.theme,
                    background: layout.background,
                    font_family,
                    width_pt,
                    height_pt: width_pt.map(|w| w * CHART_ASPECT),
                    pdf_standard,
                    ..TypstOptions::default()
                };
                check()?;
                TypstExporter::new(&spec)
                    .with_options(options)
                    .render_bytes(&format, self.fonts)
            }
            other => bail!("Unknown figure source {other}"),
        }
    }
}
