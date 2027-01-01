//! Figure recipes: JSON that records how a composed figure was made, so it
//! can be drawn again from its source files.
//!
//! A recipe stores the [`CompositionLayout`], each page's grid, and every
//! panel as a reference to a source: a file, its checksum, and the settings
//! that turn it into a panel. Settings are free-form JSON owned by the source
//! kind (`tree`, `chart`, ...), so apps can add kinds without changing this
//! format. [`FigureRecipe::to_composition`] rebuilds the figure, asking the
//! caller to draw each source into the box it fills.
//!
//! ```rust
//! use segul_plot::typst::compose::PanelSlot;
//! use segul_plot::typst::recipe::{FigureRecipe, RecipePage, RecipePanel, RecipeSource};
//!
//! let mut recipe = FigureRecipe::default();
//! recipe.sources.insert(
//!     "tree-1".into(),
//!     RecipeSource::new("tree", "genes.nwk"),
//! );
//! recipe.pages.push(RecipePage::new(1, 1, vec![RecipePanel::new("tree-1")]));
//! let json = recipe.to_json().unwrap();
//! assert_eq!(FigureRecipe::from_json(&json).unwrap(), recipe);
//! ```
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::typst::compose::{
    ComposedPage, Composition, CompositionLayout, PageGrid, PageSize, PageStyle, Panel, PanelBox,
    PanelContent, PanelSlot, fit_page_size, panel_boxes,
};
use crate::typst::items::PageItem;
use crate::typst::write_bytes;

/// Value of the `schema` field.
pub const RECIPE_SCHEMA: &str = "segul-figure";
/// Newest recipe version this crate reads and writes.
pub const RECIPE_VERSION: u32 = 1;
/// File name ending of recipes, without the leading dot.
pub const RECIPE_EXTENSION: &str = "segul-figure.json";
/// Source kind of image files.
pub const IMAGE_SOURCE: &str = "image";
/// Source kind of Typst files. Its settings hold the `page` to draw,
/// counting from 1.
pub const TYPST_SOURCE: &str = "typst";

/// Export format remembered in a recipe.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum RecipeFormat {
    #[default]
    Pdf,
    Svg,
    Png,
    Typst,
}

/// How the figure was last exported.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RecipeExport {
    pub format: RecipeFormat,
    /// Archival PDF/A-2b.
    pub archival: bool,
    /// PNG pixels per point.
    pub png_scale: f64,
}

impl Default for RecipeExport {
    fn default() -> Self {
        Self {
            format: RecipeFormat::Pdf,
            archival: false,
            png_scale: 4.0,
        }
    }
}

/// A panel that draws the source named `source`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RecipePanel {
    pub source: String,
    #[serde(flatten)]
    pub slot: PanelSlot,
}

impl RecipePanel {
    pub fn new(source: impl Into<String>) -> Self {
        Self {
            source: source.into(),
            slot: PanelSlot::default(),
        }
    }
}

/// One page of a recipe.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RecipePage {
    #[serde(flatten)]
    pub grid: PageGrid,
    #[serde(flatten)]
    pub style: PageStyle,
    pub panels: Vec<RecipePanel>,
    /// Text, lines, shapes, and images over the panels, in drawing
    /// order. Images name a source of kind [`IMAGE_SOURCE`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub items: Vec<PageItem>,
}

impl RecipePage {
    pub fn new(columns: usize, rows: usize, panels: Vec<RecipePanel>) -> Self {
        Self {
            grid: PageGrid { columns, rows },
            style: PageStyle::default(),
            panels,
            items: Vec::new(),
        }
    }
}

/// A file a panel is drawn from and the settings that draw it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RecipeSource {
    /// Source kind, such as `tree` or `chart`.
    pub kind: String,
    /// Relative to the recipe file, or absolute.
    pub path: PathBuf,
    /// SHA-256 of the file when the panel was made.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    /// Display name, such as the file name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Settings owned by the source kind.
    #[serde(default)]
    pub settings: serde_json::Value,
}

impl RecipeSource {
    pub fn new(kind: impl Into<String>, path: impl Into<PathBuf>) -> Self {
        Self {
            kind: kind.into(),
            path: path.into(),
            sha256: None,
            name: None,
            settings: serde_json::Value::Null,
        }
    }

    /// Whether the source is drawn as an image: an image or Typst file.
    pub fn is_image(&self) -> bool {
        matches!(self.kind.as_str(), IMAGE_SOURCE | TYPST_SOURCE)
    }

    /// Page of a Typst file to draw, counting from 1.
    pub fn page(&self) -> usize {
        self.settings["page"]
            .as_u64()
            .map_or(1, |page| page as usize)
    }
}

/// Whether a source file still matches its recipe.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SourceStatus {
    /// Found, with the recorded checksum.
    Ok,
    /// Found, but its contents differ.
    Changed,
    /// Not found.
    Missing,
    /// Found; no checksum was recorded.
    Unchecked,
}

/// How to draw a composed figure again.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FigureRecipe {
    pub schema: String,
    pub version: u32,
    /// When the recipe was written, as RFC 3339.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created: Option<String>,
    /// Programs and versions that wrote the recipe.
    #[serde(default)]
    pub generator: BTreeMap<String, String>,
    #[serde(default)]
    pub layout: CompositionLayout,
    #[serde(default)]
    pub export: RecipeExport,
    pub pages: Vec<RecipePage>,
    pub sources: BTreeMap<String, RecipeSource>,
}

impl Default for FigureRecipe {
    fn default() -> Self {
        let mut generator = BTreeMap::new();
        generator.insert(
            "segul-plot".to_string(),
            env!("CARGO_PKG_VERSION").to_string(),
        );
        Self {
            schema: RECIPE_SCHEMA.to_string(),
            version: RECIPE_VERSION,
            created: None,
            generator,
            layout: CompositionLayout::default(),
            export: RecipeExport::default(),
            pages: Vec::new(),
            sources: BTreeMap::new(),
        }
    }
}

impl FigureRecipe {
    /// Parses and checks a recipe.
    pub fn from_json(json: &str) -> Result<Self> {
        let recipe: Self =
            serde_json::from_str(json).context("Failed reading the figure recipe")?;
        recipe.check()?;
        Ok(recipe)
    }

    /// The recipe as indented JSON.
    pub fn to_json(&self) -> Result<String> {
        self.check()?;
        serde_json::to_string_pretty(self).context("Failed writing the figure recipe")
    }

    /// Reads the recipe at `path`. Source paths stay as written; resolve
    /// them with [`Self::source_path`].
    pub fn read(path: &Path) -> Result<Self> {
        let json = fs::read_to_string(path)
            .with_context(|| format!("Failed reading {}", path.display()))?;
        Self::from_json(&json)
    }

    /// Writes the recipe to `path`, storing source paths inside the
    /// recipe's folder relative to it.
    pub fn write(&self, path: &Path) -> Result<()> {
        let mut recipe = self.clone();
        if let Some(dir) = path.parent() {
            recipe.relativize_paths(dir);
        }
        write_bytes(path, recipe.to_json()?.as_bytes())
    }

    /// Path of source `id`, resolved against `recipe_dir` when relative.
    pub fn source_path(&self, id: &str, recipe_dir: Option<&Path>) -> Option<PathBuf> {
        let source = self.sources.get(id)?;
        Some(resolve(&source.path, recipe_dir))
    }

    /// Makes source paths inside `dir` relative to it.
    pub fn relativize_paths(&mut self, dir: &Path) {
        for source in self.sources.values_mut() {
            if let Ok(rel) = source.path.strip_prefix(dir) {
                source.path = rel.to_path_buf();
            }
        }
    }

    /// Makes relative source paths absolute against `dir`. Sources without
    /// a file, such as charts, keep none.
    pub fn absolutize_paths(&mut self, dir: &Path) {
        for source in self.sources.values_mut() {
            if !source.path.as_os_str().is_empty() {
                source.path = resolve(&source.path, Some(dir));
            }
        }
    }

    /// Status of every source. `sha256` hashes a file.
    pub fn check_sources(
        &self,
        recipe_dir: Option<&Path>,
        sha256: impl Fn(&Path) -> Result<String>,
    ) -> BTreeMap<String, SourceStatus> {
        self.sources
            .iter()
            .map(|(id, source)| {
                let path = resolve(&source.path, recipe_dir);
                let status = if !path.is_file() {
                    SourceStatus::Missing
                } else {
                    match (&source.sha256, sha256(&path)) {
                        (None, _) => SourceStatus::Unchecked,
                        (Some(want), Ok(got)) if want.eq_ignore_ascii_case(&got) => {
                            SourceStatus::Ok
                        }
                        (Some(_), Ok(_)) => SourceStatus::Changed,
                        (Some(_), Err(_)) => SourceStatus::Missing,
                    }
                };
                (id.clone(), status)
            })
            .collect()
    }

    /// Boxes every panel fills, page by page.
    pub fn panel_boxes(&self) -> Result<Vec<Vec<PanelBox>>> {
        let slots: Vec<_> = self
            .pages
            .iter()
            .map(|p| {
                let slots = p.panels.iter().map(|x| x.slot.clone()).collect();
                (p.grid, p.style.clone(), slots)
            })
            .collect();
        panel_boxes(&self.layout, &slots)
    }

    /// Whether page `index` is sized to its panels.
    pub fn is_fit_page(&self, index: usize) -> bool {
        self.pages
            .get(index)
            .is_some_and(|p| p.style.page.unwrap_or(self.layout.page) == PageSize::Fit)
    }

    /// This recipe with pages of [`PageSize::Fit`] as large as their panels
    /// need, up to [`MAX_FIT_PAGE_MM`]. `measure` gives the width and height
    /// of a source at full size in points, as
    /// [`PanelContent::natural_size_pt`] does for drawn content.
    ///
    /// [`MAX_FIT_PAGE_MM`]: crate::typst::compose::MAX_FIT_PAGE_MM
    pub fn fit_pages(
        &self,
        mut measure: impl FnMut(&str, &RecipeSource) -> Result<(f64, f64)>,
    ) -> Result<Self> {
        self.check()?;
        let mut fitted = self.clone();
        for (index, page) in fitted.pages.iter_mut().enumerate() {
            if !self.is_fit_page(index) {
                continue;
            }
            let sizes = page
                .panels
                .iter()
                .map(|panel| {
                    measure(&panel.source, &self.sources[&panel.source])
                        .with_context(|| format!("Failed measuring {}", panel.source))
                })
                .collect::<Result<Vec<_>>>()?;
            let slots: Vec<_> = page.panels.iter().map(|p| p.slot.clone()).collect();
            let layout = self.layout.for_page(&page.style);
            let has_title = index == 0 && layout.title().is_some();
            page.style.page = Some(fit_page_size(
                &layout,
                &page.grid,
                &slots,
                &page.items,
                &sizes,
                has_title,
            ));
            page.style.landscape = Some(false);
        }
        Ok(fitted)
    }

    /// Builds the figure. `draw` turns a source into the content of the box
    /// a panel fills, such as a tree as wide as its cell. Images are not
    /// read here; add those of [`Self::image_sources`] with
    /// [`Composition::with_image`].
    pub fn to_composition(
        &self,
        mut draw: impl FnMut(&str, &RecipeSource, &PanelBox) -> Result<PanelContent>,
    ) -> Result<Composition> {
        self.check()?;
        let boxes = self.panel_boxes()?;
        let mut pages = Vec::with_capacity(self.pages.len());
        for (page, page_boxes) in self.pages.iter().zip(&boxes) {
            let mut panels = Vec::with_capacity(page.panels.len());
            for (panel, b) in page.panels.iter().zip(page_boxes) {
                let source = &self.sources[&panel.source];
                let content = draw(&panel.source, source, b)
                    .with_context(|| format!("Failed drawing {}", panel.source))?;
                panels.push(Panel {
                    content,
                    slot: panel.slot.clone(),
                });
            }
            pages.push(ComposedPage {
                grid: page.grid,
                style: page.style.clone(),
                panels,
                items: page.items.clone(),
            });
        }
        Ok(Composition {
            layout: self.layout.clone(),
            pages,
            images: BTreeMap::new(),
        })
    }

    /// Sources drawn as images by the panels and items of all pages, by id.
    pub fn image_sources(&self) -> BTreeMap<&str, &RecipeSource> {
        let panels = self
            .pages
            .iter()
            .flat_map(|p| &p.panels)
            .filter_map(|p| Some((p.source.as_str(), self.sources.get(&p.source)?)))
            .filter(|(_, source)| source.is_image());
        self.item_sources()
            .filter_map(|id| Some((id, self.sources.get(id)?)))
            .chain(panels)
            .collect()
    }

    fn item_sources(&self) -> impl Iterator<Item = &str> {
        self.pages
            .iter()
            .flat_map(|p| &p.items)
            .filter_map(PageItem::source)
    }

    fn check(&self) -> Result<()> {
        if self.schema != RECIPE_SCHEMA {
            bail!("Not a SEGUL figure recipe");
        }
        if self.version > RECIPE_VERSION {
            bail!(
                "Figure recipe version {} is newer than this version reads ({})",
                self.version,
                RECIPE_VERSION
            );
        }
        let panels = self.pages.iter().flat_map(|p| &p.panels);
        for source in panels.map(|p| p.source.as_str()).chain(self.item_sources()) {
            if !self.sources.contains_key(source) {
                bail!("Figure recipe has no source named {source}");
            }
        }
        Ok(())
    }
}

fn resolve(path: &Path, dir: Option<&Path>) -> PathBuf {
    match dir {
        Some(dir) if path.is_relative() => dir.join(path),
        _ => path.to_path_buf(),
    }
}

#[cfg(test)]
mod test {
    use super::*;
    use crate::typst::items::{ImageItem, LineItem, ShapeItem, TextItem};

    fn recipe(dir: &Path) -> FigureRecipe {
        let mut recipe = FigureRecipe::default();
        let mut tree = RecipeSource::new("tree", dir.join("data").join("genes.nwk"));
        tree.settings = serde_json::json!({ "tree_index": 0 });
        recipe.sources.insert("tree-1".into(), tree);
        recipe
            .sources
            .insert("chart-1".into(), RecipeSource::new("chart", "report.json"));
        recipe.pages.push(RecipePage::new(
            2,
            1,
            vec![RecipePanel::new("tree-1"), RecipePanel::new("chart-1")],
        ));
        recipe
    }

    #[test]
    fn test_json_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let recipe = recipe(dir.path());
        let json = recipe.to_json().unwrap();
        assert!(json.contains("\"schema\": \"segul-figure\""));
        assert!(json.contains("\"col_span\": 1"));
        assert_eq!(FigureRecipe::from_json(&json).unwrap(), recipe);
    }

    #[test]
    fn test_newer_version() {
        let recipe = FigureRecipe {
            version: RECIPE_VERSION + 1,
            ..FigureRecipe::default()
        };
        let json = serde_json::to_string(&recipe).unwrap();
        assert!(FigureRecipe::from_json(&json).is_err());
    }

    #[test]
    fn test_unknown_source() {
        let mut recipe = FigureRecipe::default();
        recipe
            .pages
            .push(RecipePage::new(1, 1, vec![RecipePanel::new("none")]));
        assert!(recipe.to_json().is_err());
    }

    #[test]
    fn test_items_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let mut recipe = recipe(dir.path());
        // Recipes without items keep their JSON.
        assert!(!recipe.to_json().unwrap().contains("\"items\""));
        let image = ImageItem {
            source: "image-1".into(),
            ..ImageItem::default()
        };
        recipe.pages[0].items = vec![
            PageItem::Text(TextItem::default()),
            PageItem::Line(LineItem {
                x2_mm: 10.0,
                ..LineItem::default()
            }),
            PageItem::Shape(ShapeItem::default()),
            PageItem::Image(image),
        ];
        assert!(recipe.to_json().is_err());
        recipe.sources.insert(
            "image-1".into(),
            RecipeSource::new(IMAGE_SOURCE, "photo.png"),
        );
        let json = recipe.to_json().unwrap();
        assert!(json.contains("\"kind\": \"shape\""));
        assert_eq!(FigureRecipe::from_json(&json).unwrap(), recipe);
        assert_eq!(recipe.image_sources().len(), 1);
    }

    #[test]
    fn test_write_relative_paths() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("figure.segul-figure.json");
        recipe(dir.path()).write(&path).unwrap();
        let read = FigureRecipe::read(&path).unwrap();
        assert_eq!(
            read.sources["tree-1"].path,
            Path::new("data").join("genes.nwk")
        );
        assert_eq!(
            read.source_path("tree-1", Some(dir.path())).unwrap(),
            dir.path().join("data").join("genes.nwk")
        );
    }

    #[test]
    fn test_check_sources() {
        let dir = tempfile::tempdir().unwrap();
        let mut recipe = recipe(dir.path());
        fs::create_dir_all(dir.path().join("data")).unwrap();
        fs::write(dir.path().join("data").join("genes.nwk"), "(A,B);").unwrap();
        let hash = |p: &Path| -> Result<String> { Ok(fs::read_to_string(p)?) };
        recipe.sources.get_mut("tree-1").unwrap().sha256 = Some("(A,B);".into());
        let status = recipe.check_sources(Some(dir.path()), hash);
        assert_eq!(status["tree-1"], SourceStatus::Ok);
        assert_eq!(status["chart-1"], SourceStatus::Missing);
        fs::write(dir.path().join("data").join("genes.nwk"), "(A,C);").unwrap();
        let status = recipe.check_sources(Some(dir.path()), hash);
        assert_eq!(status["tree-1"], SourceStatus::Changed);
    }

    #[test]
    fn test_fit_pages() {
        let dir = tempfile::tempdir().unwrap();
        let mut recipe = recipe(dir.path());
        recipe.layout.page = PageSize::Fit;
        recipe.layout.landscape = true;
        let mut fixed = RecipePage::new(1, 1, vec![RecipePanel::new("tree-1")]);
        fixed.style.page = Some(PageSize::UsLetter);
        recipe.pages.push(fixed);
        assert!(recipe.is_fit_page(0) && !recipe.is_fit_page(1));
        let json = recipe.to_json().unwrap();
        assert!(json.contains("\"page\": \"fit\""));
        assert_eq!(FigureRecipe::from_json(&json).unwrap(), recipe);

        let fitted = recipe.fit_pages(|_, _| Ok((200.0, 500.0))).unwrap();
        let layout = |i: usize| fitted.layout.for_page(&fitted.pages[i].style);
        let (width, height) = layout(0).page_size_pt();
        assert!(width < height);
        let boxes = fitted.panel_boxes().unwrap();
        assert!((boxes[0][0].width_pt - 200.0).abs() < 0.1);
        assert!((boxes[0][0].height_pt - 500.0).abs() < 0.1);
        assert_eq!(layout(1).page_size_pt(), (792.0, 612.0));
        assert!(recipe.fit_pages(|_, _| bail!("missing")).is_err());
    }

    #[test]
    fn test_to_composition() {
        let dir = tempfile::tempdir().unwrap();
        let recipe = recipe(dir.path());
        let mut widths = Vec::new();
        let composition = recipe
            .to_composition(|_, _, b| {
                widths.push(b.width_pt);
                Ok(PanelContent::Block {
                    typst: "#block(width: 10pt, height: 10pt)[]".into(),
                    width_pt: b.width_pt,
                    height_pt: 10.0,
                })
            })
            .unwrap();
        assert_eq!(widths.len(), 2);
        assert_eq!(composition.pages[0].panels.len(), 2);
        assert!(composition.to_typst().is_ok());
    }
}
