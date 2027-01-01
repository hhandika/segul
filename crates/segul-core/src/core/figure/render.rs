//! Turns figure recipes into pages.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use anyhow::{Context, Result, bail};
use segul_plot::color::{Rgb, Theme};
use segul_plot::typst::compose::{Composition, PanelBox, PanelContent};
use segul_plot::typst::items::ImageAsset;
use segul_plot::typst::recipe::{FigureRecipe, RecipeSource};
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

    /// The pages of `recipe` with every source drawn.
    pub fn compose(&self, recipe: &FigureRecipe) -> Result<Composition> {
        let fitted = self.fit_pages(recipe)?;
        let composition = fitted.to_composition(|_, source, b| {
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
                other => bail!("Unknown figure source {other}"),
            }
        })?;
        let images = self.images(recipe)?;
        Ok(images
            .into_iter()
            .fold(composition, |c, (id, image)| c.with_image(id, image)))
    }

    /// `recipe` with fit pages sized to their panels.
    pub fn fit_pages(&self, recipe: &FigureRecipe) -> Result<FigureRecipe> {
        // The theme changes colors only, never the size.
        let theme = recipe.layout.theme;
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
    fn images(&self, recipe: &FigureRecipe) -> Result<Vec<(String, ImageAsset)>> {
        let sources: Vec<(String, PathBuf)> = recipe
            .image_sources()
            .into_iter()
            .map(|(id, source)| (id.to_string(), self.path(source)))
            .collect();
        match self.cache {
            Some(cache) => cache.images(sources),
            None => sources
                .into_iter()
                .map(|(id, path)| Ok((id, ImageAsset::read(&path)?)))
                .collect(),
        }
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
    images: Mutex<HashMap<PathBuf, (FileStamp, ImageAsset)>>,
}

impl FigureCache {
    pub fn new() -> Self {
        Self::default()
    }

    // Images at the paths of `sources`. Only those of the last recipe are
    // kept, while their files stay the same.
    fn images(&self, sources: Vec<(String, PathBuf)>) -> Result<Vec<(String, ImageAsset)>> {
        let mut kept = HashMap::new();
        let mut images = Vec::with_capacity(sources.len());
        for (id, path) in sources {
            let stamp = FileStamp::of(&path)?;
            let known = self
                .images
                .lock()
                .ok()
                .and_then(|c| c.get(&path).cloned())
                .filter(|(known, _)| *known == stamp);
            let image = match known {
                Some((_, image)) => image,
                None => ImageAsset::read(&path)?,
            };
            kept.insert(path, (stamp, image.clone()));
            images.push((id, image));
        }
        if let Ok(mut cache) = self.images.lock() {
            *cache = kept;
        }
        Ok(images)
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
