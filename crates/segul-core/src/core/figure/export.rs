//! Writes figures with a report that draws them again.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use segul_plot::color::{Rgb, Theme};
use segul_plot::fonts::PlotFonts;
use segul_plot::spec::PlotFormat;
use segul_plot::typst::TypstPdfStandard;
use segul_plot::typst::compose::PageSize;
use segul_plot::typst::recipe::{
    FigureRecipe, RecipeExport, RecipeFormat, RecipePage, RecipePanel, RecipeSource, TYPST_SOURCE,
};

use super::colors::with_hex_colors;
use super::render::FigureRenderer;
use super::settings::{TANGLEGRAM_SOURCE, TanglegramSourceSettings};
use super::standalone::StandaloneDrawing;
use crate::report::edit::report_path_beside;
use crate::report::paths::{resolve_base_dir, resolve_portable_path};
use crate::report::spec::{
    FigureComposeParams, FigureSourceInputs, StandaloneFigure, TaskKind, TaskParameters,
};
use crate::report::stats::TaskCounts;
use crate::report::{ReportContext, RunReport, RunReportBuilder, WrittenReport, report_path};

/// Files a [`FigureExport`] wrote.
#[derive(Debug, Clone, PartialEq)]
pub struct FigureFiles {
    /// The figure, one file per page for SVG and PNG.
    pub files: Vec<PathBuf>,
    pub report: WrittenReport,
}

/// Exports a figure in the format its recipe names, with a report beside it.
pub struct FigureExport<'a> {
    recipe: &'a FigureRecipe,
    renderer: FigureRenderer<'a>,
    fonts: &'a PlotFonts,
    font_family: Option<&'a str>,
    standalone: Option<StandaloneFigure>,
    context: ReportContext,
}

impl<'a> FigureExport<'a> {
    /// Source paths of `recipe` must be absolute, or relative to the working
    /// directory.
    pub fn new(recipe: &'a FigureRecipe, fonts: &'a PlotFonts) -> Self {
        Self {
            recipe,
            renderer: FigureRenderer::new(),
            fonts,
            font_family: None,
            standalone: None,
            context: ReportContext::default(),
        }
    }

    pub fn with_renderer(mut self, renderer: FigureRenderer<'a>) -> Self {
        self.renderer = renderer;
        self
    }

    pub fn with_report_context(mut self, context: ReportContext) -> Self {
        self.context = context;
        self
    }

    /// Draws text in `family` when the recipe names no font.
    pub fn with_font_family(mut self, family: Option<&'a str>) -> Self {
        self.font_family = family;
        self
    }

    /// Draws the only source of the recipe alone, without a page around it.
    /// The recipe still gives its theme, background, and format. Use
    /// [`standalone_recipe`] to make one.
    pub fn with_standalone(mut self, figure: Option<StandaloneFigure>) -> Self {
        self.standalone = figure;
        self
    }

    /// Writes the figure to `output`, and its report as
    /// `<name>_report.json`.
    pub fn write(&self, output: &Path) -> Result<FigureFiles> {
        self.write_unless(output, || Ok(()))
    }

    /// Like [`Self::write`], but stops with the error of `check`, asked
    /// between steps, and removes what was written.
    pub fn write_unless(
        &self,
        output: &Path,
        check: impl Fn() -> Result<()>,
    ) -> Result<FigureFiles> {
        let name = output
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .context("Failed reading the figure file name")?;
        let builder = RunReportBuilder::new(TaskKind::FigureCompose, &self.context);
        let drawn = match &self.standalone {
            Some(figure) => self.draw_alone(figure, output, &check)?,
            None => self.draw_pages(output, &check)?,
        };
        let files = drawn.files;
        let (inputs, sources) = self.inputs()?;
        let params = FigureComposeParams {
            file_name: output
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
            font_family: drawn
                .font_family
                .or_else(|| self.fonts.family().map(str::to_string)),
            sources,
            standalone: self.standalone,
            figure: with_hex_colors(self.recipe),
        };
        let counts = TaskCounts {
            files_read: inputs.len(),
            files_written: files.len(),
            items_processed: Some(self.recipe.pages.iter().map(|p| p.panels.len()).sum()),
            items_skipped: None,
        };
        let dir = output
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        // Trees and their edits are often saved beside each other.
        let path = match self.standalone {
            Some(_) => report_path_beside(output, false)?,
            None => report_path(dir, Some(&name)),
        };
        let report = builder
            .primary_inputs(&inputs)
            .parameters(&params)?
            .statistics(&counts)?
            .outputs(dir, files.iter().map(|f| ("figure", f.clone())))
            .write_report(&path)?;
        Ok(FigureFiles { files, report })
    }

    fn renderer(&self) -> FigureRenderer<'_> {
        self.renderer
            .with_fonts(self.fonts)
            .with_font_family(self.font_family)
    }

    // Writes the only source of the recipe.
    fn draw_alone(
        &self,
        figure: &StandaloneFigure,
        output: &Path,
        check: &impl Fn() -> Result<()>,
    ) -> Result<DrawnFigure> {
        let source = only_source(self.recipe)?;
        let drawing = StandaloneDrawing {
            recipe: self.recipe,
            renderer: &self.renderer,
            fonts: self.fonts,
            font_family: self.font_family,
            width_mm: figure.width_mm,
        };
        let bytes = drawing.render(source, check)?;
        // Compiling cannot stop midway.
        check()?;
        if let Some(parent) = output.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent)
                .with_context(|| format!("Failed creating {}", parent.display()))?;
        }
        fs::write(output, bytes).with_context(|| format!("Failed writing {}", output.display()))?;
        Ok(DrawnFigure {
            files: vec![output.to_path_buf()],
            font_family: self.font_family.map(str::to_string),
        })
    }

    // Writes the pages of the recipe.
    fn draw_pages(&self, output: &Path, check: &impl Fn() -> Result<()>) -> Result<DrawnFigure> {
        let mut composition = self.renderer().compose(self.recipe)?;
        if composition.layout.font_family.is_none() {
            composition.layout.font_family = self.font_family.map(str::to_string);
        }
        check()?;
        let export = &self.recipe.export;
        let files = composition.render(
            output,
            &plot_format(export.format),
            self.fonts,
            pdf_standard(export),
            export.png_scale.clamp(0.5, 8.0) as f32,
        )?;
        // Compiling cannot stop midway.
        if let Err(err) = check() {
            for file in &files {
                let _ = fs::remove_file(file);
            }
            return Err(err);
        }
        Ok(DrawnFigure {
            files,
            font_family: composition.layout.font_family,
        })
    }

    // Every file the figure reads, in report order, and which of them each
    // source reads.
    fn inputs(&self) -> Result<(Vec<PathBuf>, BTreeMap<String, FigureSourceInputs>)> {
        let used = self.used_sources();
        let mut files: Vec<PathBuf> = used
            .values()
            .flat_map(|(path, right)| std::iter::once(path).chain(right))
            // Charts keep their values, so their report may be gone.
            .filter(|path| path.is_file())
            .cloned()
            .collect();
        // Typst files may read others in their folder.
        let family = self.recipe.layout.font_family.as_deref();
        let renderer = self.renderer();
        for source in self.recipe.image_sources().into_values() {
            if source.kind == TYPST_SOURCE {
                let picture = renderer.picture(source, family)?;
                files.extend(picture.files().map(Path::to_path_buf));
            }
        }
        files.sort();
        files.dedup();
        alphanumeric_sort::sort_path_slice(&mut files);
        let index = |path: &PathBuf| files.iter().position(|f| f == path);
        let sources = used
            .iter()
            .filter_map(|(id, (path, right))| {
                let inputs = FigureSourceInputs {
                    file: index(path)?,
                    right: right.as_ref().and_then(index),
                };
                Some((id.to_string(), inputs))
            })
            .collect();
        Ok((files, sources))
    }

    // Path of each source on a page, and of its right tree.
    fn used_sources(&self) -> BTreeMap<&str, (PathBuf, Option<PathBuf>)> {
        let panels = self
            .recipe
            .pages
            .iter()
            .flat_map(|p| &p.panels)
            .map(|p| p.source.as_str());
        let images = self.recipe.image_sources().into_keys();
        panels
            .chain(images)
            .filter_map(|id| {
                let source = self.recipe.sources.get(id)?;
                let path = self.renderer.path(source);
                let right = right_tree(source, &path);
                Some((id, (path, right)))
            })
            .collect()
    }
}

// The right tree file of a tanglegram.
fn right_tree(source: &RecipeSource, path: &Path) -> Option<PathBuf> {
    if source.kind != TANGLEGRAM_SOURCE {
        return None;
    }
    let settings = TanglegramSourceSettings::of(source).ok()?;
    Some(settings.right_path(path))
}

// Files of a figure and the font it names, if any.
struct DrawnFigure {
    files: Vec<PathBuf>,
    font_family: Option<String>,
}

/// A recipe of `source` alone, for [`FigureExport::with_standalone`]. The
/// composer opens it as one panel on a page that fits it.
pub fn standalone_recipe(
    source: RecipeSource,
    theme: Theme,
    background: Option<Rgb>,
    export: RecipeExport,
) -> FigureRecipe {
    let id = format!("{}-1", source.kind);
    let mut panel = RecipePanel::new(id.clone());
    panel.slot.hide_label = true;
    let mut recipe = FigureRecipe {
        export,
        ..FigureRecipe::default()
    };
    recipe.layout.page = PageSize::Fit;
    recipe.layout.theme = theme;
    recipe.layout.background = background;
    recipe.pages = vec![RecipePage::new(1, 1, vec![panel])];
    recipe.sources.insert(id, source);
    recipe
}

fn only_source(recipe: &FigureRecipe) -> Result<&RecipeSource> {
    let mut sources = recipe.sources.values();
    match (sources.next(), sources.next()) {
        (Some(source), None) => Ok(source),
        _ => bail!("A figure without a page needs one source"),
    }
}

pub(super) fn pdf_standard(export: &RecipeExport) -> TypstPdfStandard {
    if export.archival && export.format == RecipeFormat::Pdf {
        TypstPdfStandard::PdfA2b
    } else {
        TypstPdfStandard::Default
    }
}

pub(super) fn plot_format(format: RecipeFormat) -> PlotFormat {
    match format {
        RecipeFormat::Pdf => PlotFormat::Pdf,
        RecipeFormat::Svg => PlotFormat::Svg,
        RecipeFormat::Png => PlotFormat::Png,
        RecipeFormat::Typst => PlotFormat::Typst,
    }
}

/// Draws the figure of a report again into `output_dir`, from `inputs` in
/// report order.
pub fn redraw(
    params: &FigureComposeParams,
    inputs: &[PathBuf],
    output_dir: &Path,
    context: &ReportContext,
) -> Result<RunReport> {
    let recipe = params.recipe(inputs)?;
    let fonts = PlotFonts::system();
    let family = params.font_family.as_deref();
    let is_installed = family.is_some_and(|f| fonts.has_family(f));
    if let Some(family) = family.filter(|_| !is_installed) {
        log::warn!("Font {family} not found. Text may differ from the original figure.");
    }
    // The name may come from a report someone else wrote.
    let name = Path::new(&params.file_name)
        .file_name()
        .context("Failed reading the figure file name")?;
    // Exports in the usual font name none, so their Typst source stays the
    // same.
    let is_usual = params.standalone.is_some() && family == fonts.family();
    let files = FigureExport::new(&recipe, &fonts)
        .with_font_family(family.filter(|_| is_installed && !is_usual))
        .with_standalone(params.standalone)
        .with_report_context(context.clone())
        .write(&output_dir.join(name))?;
    Ok(files.report.report)
}

/// Reads the figure in the report or saved figure at `path`, with source
/// paths made absolute.
pub fn read_figure(path: &Path) -> Result<FigureRecipe> {
    if let Ok(report) = RunReport::from_path(path) {
        if report.kind != TaskKind::FigureCompose {
            bail!("No figure in this report");
        }
        let TaskParameters::FigureCompose(params) = report.typed_parameters()? else {
            bail!("No figure in this report");
        };
        let base_dir = resolve_base_dir(&report.inputs.base_dir, path.parent());
        let inputs: Vec<PathBuf> = report
            .inputs
            .primary
            .iter()
            .map(|f| resolve_portable_path(&base_dir, &f.path))
            .collect();
        return params.recipe(&inputs);
    }
    let mut recipe = FigureRecipe::read(path)?;
    if let Some(dir) = path.parent() {
        recipe.absolutize_paths(dir);
    }
    Ok(recipe)
}

#[cfg(test)]
mod test {
    use tempfile::TempDir;

    use super::*;
    use crate::report::checksum::ChecksumMode;
    use crate::report::rerun::{RerunOptions, rerun_report};
    use crate::report::{FrontendInfo, ReportContext};

    // Font the expected Typst source names.
    const FONT: &str = "DejaVu Sans";

    fn fixture(name: &str) -> PathBuf {
        Path::new("..")
            .join("..")
            .join("tests")
            .join("files")
            .join("figure")
            .join(name)
    }

    fn context() -> ReportContext {
        ReportContext::new(FrontendInfo::core(), ChecksumMode::All)
    }

    #[test]
    fn test_charts_without_a_file_keep_none() {
        let recipe = read_figure(&fixture("figure.segul-figure.json")).unwrap();
        assert_eq!(recipe.sources["chart-1"].path, PathBuf::new());
    }

    // The fixture with its files copied to `dir`.
    fn copied(dir: &Path) -> FigureRecipe {
        for entry in fs::read_dir(fixture("")).unwrap() {
            let entry = entry.unwrap();
            fs::copy(entry.path(), dir.join(entry.file_name())).unwrap();
        }
        let mut recipe = read_figure(&dir.join("figure.segul-figure.json")).unwrap();
        recipe.export.format = RecipeFormat::Typst;
        recipe
    }

    fn write(recipe: &FigureRecipe, output: &Path) -> FigureFiles {
        FigureExport::new(recipe, &PlotFonts::new())
            .with_font_family(Some(FONT))
            .with_report_context(context())
            .write(output)
            .unwrap()
    }

    fn expected() -> String {
        let text = fs::read_to_string(fixture("figure.typ")).unwrap();
        text.replace("\r\n", "\n")
    }

    #[test]
    fn test_draws_saved_figure() {
        let dir = TempDir::new().unwrap();
        let recipe = copied(dir.path());
        let output = dir.path().join("out").join("figure.typ");
        let written = write(&recipe, &output);
        assert_eq!(fs::read_to_string(&output).unwrap(), expected());
        assert_eq!(written.files.len(), 2);
        assert_eq!(
            written.report.path,
            output.with_file_name("figure_report.json")
        );
        let report = &written.report.report;
        // A tree on two panels is one input.
        assert_eq!(report.inputs.primary.len(), 6);
        assert!(report.inputs.primary.iter().all(|f| f.checksum().is_some()));
        assert_eq!(report.outputs.files.len(), 2);
    }

    // The fixture keeps colors as numbers and channels, as figures did.
    #[test]
    fn test_report_colors_are_hex() {
        let dir = TempDir::new().unwrap();
        let recipe = copied(dir.path());
        let written = write(&recipe, &dir.path().join("out").join("figure.typ"));
        let read = read_figure(&written.report.path).unwrap();
        let at = |id: &str, pointer: &str| read.sources[id].settings.pointer(pointer).cloned();
        for (id, pointer, hex) in [
            ("chart-1", "/data/series/0/color", "#1B9E77"),
            ("chart-1", "/data/zones/0/color", "#E7298A40"),
            ("tree-1", "/marks/0/color", "#D95F02"),
            ("tree-4", "/figure/timescale/bands/0/fill", "#FEEBD2"),
            ("tanglegram-1", "/links/0/color", "#D95F02"),
            ("tanglegram-1", "/right/figure/bar_color", "#D95F02"),
        ] {
            assert_eq!(at(id, pointer), Some(hex.into()), "{id}{pointer}");
        }
        let again = dir.path().join("again").join("figure.typ");
        write(&read, &again);
        assert_eq!(fs::read_to_string(&again).unwrap(), expected());
    }

    #[test]
    fn test_imported_files_are_inputs() {
        let dir = TempDir::new().unwrap();
        let data = dir.path().join("data");
        fs::create_dir(&data).unwrap();
        let svg = "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"80\" height=\"40\">\
            <rect width=\"80\" height=\"40\" fill=\"#1b9e77\"/></svg>";
        fs::write(data.join("plot.svg"), svg).unwrap();
        fs::write(data.join("style.typ"), "#let width = 90pt").unwrap();
        fs::write(
            data.join("figure.typ"),
            "#import \"style.typ\": width\n\
             #set page(width: width, height: 45pt, margin: 0pt)\nA#pagebreak()B",
        )
        .unwrap();
        let mut recipe = FigureRecipe::default();
        recipe.layout.page = PageSize::Fit;
        recipe.export.format = RecipeFormat::Typst;
        let mut typst = RecipeSource::new(TYPST_SOURCE, data.join("figure.typ"));
        typst.settings = serde_json::json!({ "page": 2 });
        recipe.sources.insert("typst-1".into(), typst);
        let svg = RecipeSource::new("image", data.join("plot.svg"));
        recipe.sources.insert("image-1".into(), svg);
        let panels = vec![RecipePanel::new("typst-1"), RecipePanel::new("image-1")];
        recipe.pages.push(RecipePage::new(2, 1, panels));

        let fonts = PlotFonts::system();
        let files = FigureExport::new(&recipe, &fonts)
            .with_report_context(context())
            .write(&dir.path().join("out").join("figure.typ"))
            .unwrap();
        // The source and two images.
        assert_eq!(files.files.len(), 3);
        let report = &files.report.report;
        assert_eq!(report.inputs.primary.len(), 3);

        // Folders that move together draw the same figure.
        let moved = dir.path().join("moved");
        fs::rename(&data, &moved).unwrap();
        let opts = RerunOptions {
            input_base: Some(moved.clone()),
            output_dir: Some(dir.path().join("again")),
            verify_inputs: true,
            ..RerunOptions::default()
        };
        rerun_report(&files.report.path, &opts).unwrap();
        let text =
            |folder: &str| fs::read_to_string(dir.path().join(folder).join("figure.typ")).unwrap();
        assert_eq!(text("out"), text("again"));
        fs::write(moved.join("style.typ"), "#let width = 10pt").unwrap();
        assert!(rerun_report(&files.report.path, &opts).is_err());
    }

    #[test]
    fn test_rerun_from_moved_inputs() {
        let dir = TempDir::new().unwrap();
        let data = dir.path().join("data");
        fs::create_dir(&data).unwrap();
        let recipe = copied(&data);
        let first = write(&recipe, &dir.path().join("out").join("figure.typ"));
        let moved = dir.path().join("moved");
        fs::rename(&data, &moved).unwrap();

        let options = RerunOptions {
            input_base: Some(moved.clone()),
            output_dir: Some(dir.path().join("again")),
            verify_inputs: true,
            ..RerunOptions::default()
        };
        let report = rerun_report(&first.report.path, &options).unwrap();
        assert_eq!(report.kind, TaskKind::FigureCompose);
        let text = fs::read_to_string(dir.path().join("again").join("figure.typ")).unwrap();
        if PlotFonts::system().has_family(FONT) {
            assert_eq!(text, expected());
        }
        let paths = |r: &RunReport| -> Vec<String> {
            r.inputs.primary.iter().map(|f| f.path.clone()).collect()
        };
        assert_eq!(paths(&report), paths(&first.report.report));
    }

    #[test]
    fn test_read_figure_from_report() {
        let dir = TempDir::new().unwrap();
        let recipe = copied(dir.path());
        let written = write(&recipe, &dir.path().join("out").join("figure.typ"));
        let read = read_figure(&written.report.path).unwrap();
        assert_eq!(read.pages, recipe.pages);
        assert_eq!(read.layout, recipe.layout);
        for (id, source) in &read.sources {
            assert_eq!(source.kind, recipe.sources[id].kind);
            if source.kind != "chart" {
                assert!(source.path.is_file(), "{}", source.path.display());
            }
        }
    }

    #[test]
    fn test_other_reports_have_no_figure() {
        let dir = TempDir::new().unwrap();
        let path = report_path(dir.path(), None);
        RunReportBuilder::new(TaskKind::TreeConvert, &context())
            .write_to(&path)
            .unwrap();
        let err = read_figure(&path).unwrap_err();
        assert_eq!(err.to_string(), "No figure in this report");
    }

    #[test]
    fn test_stopped_export_leaves_nothing() {
        let dir = TempDir::new().unwrap();
        let recipe = copied(dir.path());
        let out = dir.path().join("out");
        fs::create_dir(&out).unwrap();
        let steps = std::cell::Cell::new(0);
        let result = FigureExport::new(&recipe, &PlotFonts::new())
            .with_font_family(Some(FONT))
            .with_report_context(context())
            .write_unless(&out.join("figure.typ"), || {
                steps.set(steps.get() + 1);
                if steps.get() > 1 {
                    bail!("Stopped");
                }
                Ok(())
            });
        assert!(result.is_err());
        assert!(!out.join("figure.typ").exists());
        assert!(!out.join("figure_report.json").exists());
    }

    // A source of the fixture drawn alone in Typst.
    fn alone(recipe: &FigureRecipe, id: &str, width_mm: Option<f64>) -> FigureRecipe {
        let export = RecipeExport {
            format: RecipeFormat::Typst,
            ..RecipeExport::default()
        };
        let (theme, background) = match width_mm {
            Some(_) => (Theme::Dark, Some(Rgb::new(10, 20, 30))),
            None => (Theme::Light, None),
        };
        standalone_recipe(recipe.sources[id].clone(), theme, background, export)
    }

    #[test]
    fn test_figure_alone_reruns_the_same() {
        let dir = TempDir::new().unwrap();
        let recipe = copied(dir.path());
        let fonts = PlotFonts::system();
        for id in ["tree-1", "tree-4", "tanglegram-1", "chart-1"] {
            for width_mm in [None, Some(120.0)] {
                let source = alone(&recipe, id, width_mm);
                let name = format!("{id}-{}.typ", width_mm.is_some());
                let output = dir.path().join("out").join(&name);
                let written = FigureExport::new(&source, &fonts)
                    .with_standalone(Some(StandaloneFigure { width_mm }))
                    .with_report_context(context())
                    .write(&output)
                    .unwrap();
                // Its source names no font, as the page around it would.
                let text = fs::read_to_string(&output).unwrap();
                assert!(text.contains("#set page"), "{name}");
                let again = dir.path().join("again");
                let options = RerunOptions {
                    output_dir: Some(again.clone()),
                    ..RerunOptions::default()
                };
                rerun_report(&written.report.path, &options).unwrap();
                assert_eq!(fs::read_to_string(again.join(&name)).unwrap(), text);
                // The composer opens it as a page.
                let page = read_figure(&written.report.path).unwrap();
                assert_eq!(page.pages[0].panels.len(), 1);
                assert!(FigureRenderer::new().compose(&page).is_ok());
            }
        }
    }

    #[test]
    fn test_figure_alone_keeps_other_reports() {
        let dir = TempDir::new().unwrap();
        let recipe = copied(dir.path());
        let source = alone(&recipe, "tree-1", None);
        let fonts = PlotFonts::new();
        let export = FigureExport::new(&source, &fonts)
            .with_standalone(Some(StandaloneFigure::default()))
            .with_report_context(context());
        let out = dir.path().join("out");
        let report = |name: &str| export.write(&out.join(name)).unwrap().report.path;
        assert_eq!(report("a.typ"), out.join("a_report.json"));
        // The same figure again takes the place of its report.
        assert_eq!(report("a.typ"), out.join("a_report.json"));
        assert_eq!(report("a.txt"), out.join("a-2_report.json"));
        let stopped = export.write_unless(&out.join("b.typ"), || bail!("Stopped"));
        assert!(stopped.is_err());
        assert!(!out.join("b.typ").exists() && !out.join("b_report.json").exists());
    }
}
