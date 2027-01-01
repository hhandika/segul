//! Turns figure recipes into pages.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use anyhow::{Context, Result, bail};
use segul_plot::color::{Rgb, Theme};
use segul_plot::fonts::PlotFonts;
use segul_plot::typst::compose::{Composition, PanelBox, PanelContent};
use segul_plot::typst::import::TypstImport;
use segul_plot::typst::items::ImageAsset;
use segul_plot::typst::recipe::{FigureRecipe, IMAGE_SOURCE, RecipeSource, TYPST_SOURCE};
use serde_json::Value;

use super::chart::chart_panel;
use super::settings::{
    CHART_SOURCE, PanelOverrides, TANGLEGRAM_SOURCE, TREE_SOURCE, TanglegramSourceSettings,
    TreeSourceSettings,
};
use super::tanglegram::tanglegram_style;
use super::tree::{FigureTree, tree_style};
use crate::core::tree::figure::{TreeFigure, TreeFigureStyle, TreeScene};
use crate::core::tree::tanglegram::{TanglegramFigure, TanglegramScene, TanglegramStyle};

/// Scenes of each kind a cache keeps.
const CACHED_SCENES: usize = 16;
/// Most rows the kept scenes of a kind hold together, about 1 GB: a scene
/// takes about 200 bytes a row. The newest scene is always kept.
const CACHED_ROWS: usize = 4_000_000;

/// Draws the pages of a [`FigureRecipe`].
#[derive(Clone, Copy, Default)]
pub struct FigureRenderer<'a> {
    recipe_dir: Option<&'a Path>,
    cache: Option<&'a FigureCache>,
    fonts: Option<&'a PlotFonts>,
    font_family: Option<&'a str>,
}

impl<'a> FigureRenderer<'a> {
    pub fn new() -> Self {
        Self::default()
    }

    /// Reads relative source paths from `dir`.
    pub fn with_recipe_dir(mut self, dir: Option<&'a Path>) -> Self {
        self.recipe_dir = dir;
        self
    }

    /// Keeps what is read in `cache`, to draw again without reading files.
    pub fn with_cache(mut self, cache: &'a FigureCache) -> Self {
        self.cache = Some(cache);
        self
    }

    /// Draws imported Typst files with `fonts`. Uses the system fonts
    /// otherwise.
    pub fn with_fonts(mut self, fonts: &'a PlotFonts) -> Self {
        self.fonts = Some(fonts);
        self
    }

    /// Family of text in Typst files when neither they nor the recipe name
    /// a font.
    pub fn with_font_family(mut self, family: Option<&'a str>) -> Self {
        self.font_family = family;
        self
    }

    /// The pages of `recipe` with every source drawn.
    pub fn compose(&self, recipe: &FigureRecipe) -> Result<Composition> {
        // Pages are measured before they are drawn, so keep what is read.
        let read = FigureCache::new();
        let this = match self.cache {
            Some(_) => *self,
            None => self.with_cache(&read),
        };
        this.compose_cached(recipe)
    }

    fn compose_cached(&self, recipe: &FigureRecipe) -> Result<Composition> {
        let pictures = self.pictures(recipe)?;
        let fitted = self.fit_pages(recipe)?;
        let composition = fitted.to_composition(|id, source, b| {
            // Trees take the theme and background of their own page.
            let (theme, background) = recipe.pages.get(b.page).map_or(
                (recipe.layout.theme, recipe.layout.background),
                |page| {
                    let layout = recipe.layout.for_page(&page.style);
                    (layout.theme, layout.background)
                },
            );
            // Trees on a fit page keep the width the page was sized for.
            let width_pt = (!recipe.is_fit_page(b.page)).then_some(b.width_pt);
            match source.kind.as_str() {
                TREE_SOURCE => {
                    let (scene, style) = self.tree_panel(source, theme, width_pt)?;
                    draw_tree(&scene, style, b, background)
                }
                TANGLEGRAM_SOURCE => {
                    let (scene, style) = self.tanglegram_panel(source, theme, width_pt)?;
                    draw_tanglegram(&scene, style, b, background)
                }
                CHART_SOURCE => chart_panel(source),
                IMAGE_SOURCE | TYPST_SOURCE => {
                    let picture = pictures.get(id).context("Failed finding the image")?;
                    Ok(PanelContent::Image {
                        source: id.to_string(),
                        width_pt: picture.width_pt,
                        height_pt: picture.height_pt,
                    })
                }
                other => bail!("Unknown figure source {other}"),
            }
        })?;
        Ok(pictures.into_iter().fold(composition, |c, (id, picture)| {
            c.with_image(id, picture.image.clone())
        }))
    }

    /// `recipe` with fit pages sized to their panels.
    pub fn fit_pages(&self, recipe: &FigureRecipe) -> Result<FigureRecipe> {
        // The theme changes colors only, never the size.
        let theme = recipe.layout.theme;
        let family = recipe.layout.font_family.as_deref();
        recipe.fit_pages(|_, source| match source.kind.as_str() {
            TREE_SOURCE => {
                let (scene, style) = self.tree_panel(source, theme, None)?;
                Ok(TreeFigure::new(&scene, &style).size_pt())
            }
            TANGLEGRAM_SOURCE => {
                let (scene, style) = self.tanglegram_panel(source, theme, None)?;
                Ok(TanglegramFigure::new(&scene, &style).size_pt())
            }
            CHART_SOURCE => Ok(chart_panel(source)?.natural_size_pt()),
            IMAGE_SOURCE | TYPST_SOURCE => {
                let picture = self.picture(source, family)?;
                Ok((picture.width_pt, picture.height_pt))
            }
            other => bail!("Unknown figure source {other}"),
        })
    }

    // Scene and style of a tree panel `width_pt` wide, or sized to the tree.
    pub(super) fn tree_panel(
        &self,
        source: &RecipeSource,
        theme: Theme,
        width_pt: Option<f64>,
    ) -> Result<(Arc<TreeScene>, TreeFigureStyle)> {
        let settings = TreeSourceSettings::of(source)?;
        let path = self.path(source);
        let draw = || {
            check_file(&path)?;
            FigureTree::open(&path, &settings)?.scene(&settings)
        };
        let scene = match self.cache {
            Some(cache) => cache.trees.get(scene_key(source, &path), draw)?,
            None => Arc::new(draw()?),
        };
        let mut style = tree_style(settings.figure, theme, width_pt)?;
        PanelOverrides::of(source).apply_to_tree(&mut style);
        Ok((scene, style))
    }

    // Scene and style of a tanglegram panel `width_pt` wide, or sized to
    // the trees.
    pub(super) fn tanglegram_panel(
        &self,
        source: &RecipeSource,
        theme: Theme,
        width_pt: Option<f64>,
    ) -> Result<(Arc<TanglegramScene>, TanglegramStyle)> {
        let settings = TanglegramSourceSettings::of(source)?;
        let path = self.path(source);
        let draw = || {
            check_file(&path)?;
            settings.scene(&path)
        };
        let scene = match self.cache {
            Some(cache) => cache.pairs.get(scene_key(source, &path), draw)?,
            None => Arc::new(draw()?),
        };
        let mut tree = tree_style(settings.left.figure, theme, width_pt)?;
        PanelOverrides::of(source).apply_to_tree(&mut tree);
        Ok((scene, tanglegram_style(tree)))
    }

    // Images of the recipe by source id.
    fn pictures(&self, recipe: &FigureRecipe) -> Result<BTreeMap<String, Arc<Picture>>> {
        let family = recipe.layout.font_family.as_deref();
        let pictures = recipe
            .image_sources()
            .into_iter()
            .map(|(id, source)| Ok((id.to_string(), self.picture(source, family)?)))
            .collect::<Result<BTreeMap<_, _>>>()?;
        if let Some(cache) = self.cache {
            cache.keep_pictures(pictures.values());
        }
        Ok(pictures)
    }

    /// Draws an image or Typst `source`. Text in Typst files takes `family`
    /// unless they name a font.
    pub fn picture(&self, source: &RecipeSource, family: Option<&str>) -> Result<Arc<Picture>> {
        let path = self.path(source);
        let family = family.or(self.font_family);
        let is_typst = source.kind == TYPST_SOURCE;
        let key = if is_typst {
            format!("{}\n{}\n{family:?}", path.display(), source.page())
        } else {
            path.display().to_string()
        };
        if let Some(picture) = self.cache.and_then(|cache| cache.picture(&key)) {
            return Ok(picture);
        }
        check_file(&path)?;
        let picture = if is_typst {
            let system;
            let fonts = match self.fonts {
                Some(fonts) => fonts,
                None => {
                    system = PlotFonts::system();
                    &system
                }
            };
            Picture::typst(&path, source.page(), fonts, family)?
        } else {
            Picture::image(&path)?
        };
        let picture = Arc::new(picture);
        if let Some(cache) = self.cache {
            cache.add_picture(key, &picture);
        }
        Ok(picture)
    }

    pub(super) fn path(&self, source: &RecipeSource) -> PathBuf {
        match self.recipe_dir {
            Some(dir) if source.path.is_relative() => dir.join(&source.path),
            _ => source.path.clone(),
        }
    }
}

/// Scenes and images of figures drawn lately, so edits do not read files
/// again.
#[derive(Default)]
pub struct FigureCache {
    trees: SceneCache<TreeScene>,
    pairs: SceneCache<TanglegramScene>,
    pictures: Mutex<HashMap<String, Arc<Picture>>>,
}

/// An image or a page of a Typst file, with its size as a panel.
#[derive(Debug)]
pub struct Picture {
    pub image: ImageAsset,
    pub width_pt: f64,
    pub height_pt: f64,
    /// Pages in the file.
    pub page_count: usize,
    files: Vec<(PathBuf, FileStamp)>,
}

impl Picture {
    fn image(path: &Path) -> Result<Self> {
        let stamp = FileStamp::of(path)?;
        let image = ImageAsset::read(path)?;
        let (width_pt, height_pt) = image
            .panel_size_pt()
            .with_context(|| format!("Failed reading {}", path.display()))?;
        Ok(Self {
            image,
            width_pt,
            height_pt,
            page_count: 1,
            files: vec![(path.to_path_buf(), stamp)],
        })
    }

    fn typst(path: &Path, page: usize, fonts: &PlotFonts, family: Option<&str>) -> Result<Self> {
        let import = TypstImport::read(path, page, fonts, family)?;
        let files = import
            .files
            .into_iter()
            .map(|file| FileStamp::of(&file).map(|stamp| (file, stamp)))
            .collect::<Result<_>>()?;
        Ok(Self {
            image: import.image,
            width_pt: import.width_pt,
            height_pt: import.height_pt,
            page_count: import.page_count,
            files,
        })
    }

    /// Files the picture was read from: one, or a Typst file and those it
    /// reads.
    pub fn files(&self) -> impl Iterator<Item = &Path> {
        self.files.iter().map(|(path, _)| path.as_path())
    }

    fn is_current(&self) -> bool {
        self.files
            .iter()
            .all(|(path, stamp)| FileStamp::of(path).is_ok_and(|now| now == *stamp))
    }
}

impl FigureCache {
    pub fn new() -> Self {
        Self::default()
    }

    // The picture of `key`, while its files stay the same.
    fn picture(&self, key: &str) -> Option<Arc<Picture>> {
        let picture = self.pictures.lock().ok()?.get(key).cloned()?;
        picture.is_current().then_some(picture)
    }

    fn add_picture(&self, key: String, picture: &Arc<Picture>) {
        if let Ok(mut pictures) = self.pictures.lock() {
            pictures.insert(key, Arc::clone(picture));
        }
    }

    // Drops pictures the last recipe does not use.
    fn keep_pictures<'p>(&self, used: impl Iterator<Item = &'p Arc<Picture>> + Clone) {
        if let Ok(mut pictures) = self.pictures.lock() {
            pictures.retain(|_, picture| used.clone().any(|p| Arc::ptr_eq(p, picture)));
        }
    }
}

/// Size and time of last change of a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileStamp {
    len: u64,
    modified: Option<SystemTime>,
}

impl FileStamp {
    pub fn of(path: &Path) -> Result<Self> {
        let meta = std::fs::metadata(path)
            .with_context(|| format!("Failed reading {}", path.display()))?;
        Ok(Self {
            len: meta.len(),
            modified: meta.modified().ok(),
        })
    }
}

// Rows of a scene, to limit how much is kept.
trait SceneRows {
    fn rows(&self) -> usize;
}

impl SceneRows for TreeScene {
    fn rows(&self) -> usize {
        self.row_count
    }
}

impl SceneRows for TanglegramScene {
    fn rows(&self) -> usize {
        self.left.row_count + self.right.row_count
    }
}

struct SceneCache<T> {
    scenes: Mutex<HashMap<String, Arc<T>>>,
}

impl<T> Default for SceneCache<T> {
    fn default() -> Self {
        Self {
            scenes: Mutex::new(HashMap::new()),
        }
    }
}

impl<T: SceneRows> SceneCache<T> {
    fn get(&self, key: String, draw: impl FnOnce() -> Result<T>) -> Result<Arc<T>> {
        if let Some(scene) = self.scenes.lock().ok().and_then(|c| c.get(&key).cloned()) {
            return Ok(scene);
        }
        let scene = Arc::new(draw()?);
        if let Ok(mut scenes) = self.scenes.lock() {
            let rows: usize = scenes.values().map(|s| s.rows()).sum();
            if scenes.len() >= CACHED_SCENES || rows + scene.rows() > CACHED_ROWS {
                scenes.clear();
            }
            scenes.insert(key, Arc::clone(&scene));
        }
        Ok(scene)
    }
}

// What changes the scene of `source`: its file and every setting but its
// figure styling and panel overrides.
fn scene_key(source: &RecipeSource, path: &Path) -> String {
    let mut settings = source.settings.clone();
    if let Some(map) = settings.as_object_mut() {
        map.remove("overrides");
        map.remove("figure");
        for side in ["left", "right"] {
            if let Some(tree) = map.get_mut(side).and_then(Value::as_object_mut) {
                tree.remove("figure");
            }
        }
    }
    let sha256 = source.sha256.as_deref().unwrap_or_default();
    format!("{}\n{sha256}\n{settings}", path.display())
}

fn check_file(path: &Path) -> Result<()> {
    if !path.is_file() {
        bail!("Failed finding {}", path.display());
    }
    Ok(())
}

fn draw_tree(
    scene: &TreeScene,
    mut style: TreeFigureStyle,
    b: &PanelBox,
    background: Option<Rgb>,
) -> Result<PanelContent> {
    // Panels sit on the page, so they take its background.
    style.background = background;
    style.display_scale = shrink(TreeFigure::new(scene, &style).size_pt(), b);
    TreeFigure::new(scene, &style).to_panel_content()
}

fn draw_tanglegram(
    scene: &TanglegramScene,
    mut style: TanglegramStyle,
    b: &PanelBox,
    background: Option<Rgb>,
) -> Result<PanelContent> {
    style.tree.background = background;
    style.tree.display_scale = shrink(TanglegramFigure::new(scene, &style).size_pt(), b);
    TanglegramFigure::new(scene, &style).to_panel_content()
}

// How much the panel shrinks a drawing to fit. Drawing at that scale skips
// text and lines too small to see.
fn shrink((width_pt, height_pt): (f64, f64), b: &PanelBox) -> f64 {
    (b.width_pt / width_pt)
        .min(b.height_pt / height_pt)
        .min(1.0)
}
