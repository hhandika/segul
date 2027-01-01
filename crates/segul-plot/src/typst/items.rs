//! Free items of a composed page: text, lines, shapes, images, and
//! silhouettes placed anywhere over the panels.
//!
//! Positions and sizes are millimeters from the top-left corner of the page.
//! Strokes and text sizes are points. Colors left out follow the page theme.
//!
//! ```rust
//! use segul_plot::typst::compose::{ComposedPage, Composition};
//! use segul_plot::typst::items::{PageItem, TextItem};
//!
//! let note = TextItem {
//!     text: "Root".into(),
//!     ..TextItem::default()
//! };
//! let page = ComposedPage::new(1, 1, Vec::new()).with_items(vec![PageItem::Text(note)]);
//! let composition = Composition::new(vec![page]);
//! assert!(composition.to_typst().unwrap().contains("\"Root\""));
//! ```
use std::collections::BTreeMap;
use std::fmt::Write;
use std::fs;
use std::path::Path;
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::color::Rgb;
use crate::color::ui::ChartTokens;
#[cfg(feature = "typst")]
use crate::layout::PX_TO_PT;
use crate::typst::compose::PT_PER_MM;
use crate::typst::markup::{num, rgb, rgba, string};
use crate::typst::silhouette::{Silhouette, SilhouetteLook};

/// Longest side of a photo or screenshot as a panel.
#[cfg(feature = "typst")]
const MAX_RASTER_MM: f64 = 180.0;

/// Pattern of a line or border.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum LineDash {
    #[default]
    Solid,
    Dashed,
    Dotted,
}

impl LineDash {
    fn keyword(self) -> &'static str {
        match self {
            Self::Solid => "solid",
            Self::Dashed => "dashed",
            Self::Dotted => "dotted",
        }
    }
}

/// How a line or border is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LineStroke {
    pub width_pt: f64,
    /// None uses the text color of the page.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<Rgb>,
    pub dash: LineDash,
}

impl Default for LineStroke {
    fn default() -> Self {
        Self {
            width_pt: 1.0,
            color: None,
            dash: LineDash::Solid,
        }
    }
}

impl LineStroke {
    /// Typst stroke, or `none` without a width.
    pub(crate) fn typst(&self, tokens: &ChartTokens) -> String {
        if self.width_pt <= 0.0 {
            return "none".to_string();
        }
        format!(
            "(paint: {}, thickness: {}pt, dash: \"{}\")",
            rgb(self.color.unwrap_or(tokens.text)),
            num(self.width_pt),
            self.dash.keyword()
        )
    }
}

/// Alignment of the lines of a text item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum ItemAlign {
    #[default]
    Left,
    Center,
    Right,
}

impl ItemAlign {
    fn keyword(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Center => "center",
            Self::Right => "right",
        }
    }
}

/// Text in a box, wrapped to its width from the top.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TextItem {
    pub text: String,
    pub x_mm: f64,
    pub y_mm: f64,
    pub width_mm: f64,
    pub height_mm: f64,
    pub size_pt: f64,
    pub bold: bool,
    pub italic: bool,
    pub align: ItemAlign,
    /// None uses the text color of the page.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<Rgb>,
}

impl Default for TextItem {
    fn default() -> Self {
        Self {
            text: String::new(),
            x_mm: 0.0,
            y_mm: 0.0,
            width_mm: 50.0,
            height_mm: 10.0,
            size_pt: 10.0,
            bold: false,
            italic: false,
            align: ItemAlign::Left,
            color: None,
        }
    }
}

/// A straight line, with an arrowhead on either end.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct LineItem {
    pub x1_mm: f64,
    pub y1_mm: f64,
    pub x2_mm: f64,
    pub y2_mm: f64,
    pub stroke: LineStroke,
    pub start_arrow: bool,
    pub end_arrow: bool,
}

/// Outline of a shape item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum ShapeKind {
    /// A square or rectangle.
    #[default]
    Rect,
    /// A circle or ellipse.
    Ellipse,
    Triangle,
    Diamond,
    /// A block arrow.
    Arrow,
    /// A speech bubble.
    Callout,
}

/// Side a block arrow or the pointer of a speech bubble points to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum ShapeDirection {
    #[default]
    Right,
    Left,
    Up,
    Down,
}

/// A shape stretched to its box.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ShapeItem {
    pub shape: ShapeKind,
    /// Used by arrows and speech bubbles.
    pub direction: ShapeDirection,
    pub x_mm: f64,
    pub y_mm: f64,
    pub width_mm: f64,
    pub height_mm: f64,
    /// Border; a width of zero draws none.
    pub stroke: LineStroke,
    /// None leaves the inside clear.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fill: Option<Rgb>,
    /// Opacity of the fill, from 0 to 1.
    pub fill_opacity: f64,
    /// Corner radius. Ellipses have none, and the pointer of a speech bubble
    /// stays sharp.
    pub radius_pt: f64,
}

impl Default for ShapeItem {
    fn default() -> Self {
        Self {
            shape: ShapeKind::Rect,
            direction: ShapeDirection::Right,
            x_mm: 0.0,
            y_mm: 0.0,
            width_mm: 30.0,
            height_mm: 30.0,
            stroke: LineStroke::default(),
            fill: None,
            fill_opacity: 1.0,
            radius_pt: 0.0,
        }
    }
}

/// An image file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ImageItem {
    /// Key of the image in [`Composition::images`], which is the source id
    /// in a recipe.
    ///
    /// [`Composition::images`]: crate::typst::compose::Composition::images
    pub source: String,
    pub x_mm: f64,
    pub y_mm: f64,
    pub width_mm: f64,
    pub height_mm: f64,
    /// Fits the image inside its box; off stretches it to the box.
    pub keep_ratio: bool,
    /// Border around the box.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub border: Option<LineStroke>,
    /// Description for screen readers.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alt: Option<String>,
}

impl Default for ImageItem {
    fn default() -> Self {
        Self {
            source: String::new(),
            x_mm: 0.0,
            y_mm: 0.0,
            width_mm: 50.0,
            height_mm: 50.0,
            keep_ratio: true,
            border: None,
            alt: None,
        }
    }
}

/// A silhouette fitted inside its box in one color.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SilhouetteItem {
    pub silhouette: Silhouette,
    pub x_mm: f64,
    pub y_mm: f64,
    pub width_mm: f64,
    pub height_mm: f64,
    /// None uses the text color of the page.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<Rgb>,
    /// From 0 to 1.
    pub opacity: f64,
    /// Faces the other side.
    pub flip: bool,
    /// Description for screen readers; the name when not set.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alt: Option<String>,
}

impl Default for SilhouetteItem {
    fn default() -> Self {
        Self {
            silhouette: Silhouette::default(),
            x_mm: 0.0,
            y_mm: 0.0,
            width_mm: 30.0,
            height_mm: 30.0,
            color: None,
            opacity: 1.0,
            flip: false,
            alt: None,
        }
    }
}

/// An item placed freely on a page.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum PageItem {
    Text(TextItem),
    Line(LineItem),
    // Figures made before other shapes call it `rect`.
    #[serde(alias = "rect")]
    Shape(ShapeItem),
    Image(ImageItem),
    Silhouette(SilhouetteItem),
}

impl PageItem {
    /// Source id of an image item.
    pub fn source(&self) -> Option<&str> {
        match self {
            Self::Image(item) => Some(&item.source),
            _ => None,
        }
    }

    /// Right and bottom edges of the item, in millimeters.
    pub(crate) fn extent_mm(&self) -> (f64, f64) {
        match self {
            Self::Text(i) => (i.x_mm + i.width_mm, i.y_mm + i.height_mm),
            Self::Line(i) => (i.x1_mm.max(i.x2_mm), i.y1_mm.max(i.y2_mm)),
            Self::Shape(i) => (i.x_mm + i.width_mm, i.y_mm + i.height_mm),
            Self::Image(i) => (i.x_mm + i.width_mm, i.y_mm + i.height_mm),
            Self::Silhouette(i) => (i.x_mm + i.width_mm, i.y_mm + i.height_mm),
        }
    }

    pub(crate) fn validate(&self) -> Result<()> {
        let (numbers, sizes) = match self {
            Self::Text(i) => (
                vec![i.x_mm, i.y_mm],
                vec![i.width_mm, i.height_mm, i.size_pt],
            ),
            Self::Line(i) => (
                vec![i.x1_mm, i.y1_mm, i.x2_mm, i.y2_mm],
                vec![i.stroke.width_pt],
            ),
            Self::Shape(i) => (
                vec![
                    i.x_mm,
                    i.y_mm,
                    i.stroke.width_pt,
                    i.fill_opacity,
                    i.radius_pt,
                ],
                vec![i.width_mm, i.height_mm],
            ),
            Self::Image(i) => (vec![i.x_mm, i.y_mm], vec![i.width_mm, i.height_mm]),
            Self::Silhouette(i) => {
                i.silhouette.validate()?;
                (
                    vec![i.x_mm, i.y_mm, i.opacity],
                    vec![i.width_mm, i.height_mm],
                )
            }
        };
        if numbers.iter().chain(&sizes).any(|v| !v.is_finite()) {
            bail!("Page items need finite positions and sizes");
        }
        if sizes.iter().any(|v| *v <= 0.0) {
            bail!("Page items need a size above zero");
        }
        Ok(())
    }

    /// Writes the item. `image_path` gives the file name of an image source.
    pub(crate) fn emit(
        &self,
        out: &mut String,
        tokens: &ChartTokens,
        image_path: impl Fn(&str) -> Option<String>,
    ) {
        match self {
            Self::Text(item) => emit_text(out, item, tokens),
            Self::Line(item) => emit_line(out, item, tokens),
            Self::Shape(item) => emit_shape(out, item, tokens),
            Self::Image(item) => {
                if let Some(path) = image_path(&item.source) {
                    emit_image(out, item, &path, tokens);
                }
            }
            Self::Silhouette(item) => emit_silhouette(out, item, tokens),
        }
    }
}

fn mm(v: f64) -> String {
    num(v * PT_PER_MM)
}

fn emit_text(out: &mut String, item: &TextItem, tokens: &ChartTokens) {
    let weight = if item.bold { ", weight: \"bold\"" } else { "" };
    let style = if item.italic {
        ", style: \"italic\""
    } else {
        ""
    };
    let _ = writeln!(
        out,
        "#place(top + left, dx: {}pt, dy: {}pt, block(width: {}pt, height: {}pt, \
         align({} + top, text(size: {}pt{}{}, fill: {}, {}))))",
        mm(item.x_mm),
        mm(item.y_mm),
        mm(item.width_mm),
        mm(item.height_mm),
        item.align.keyword(),
        num(item.size_pt),
        weight,
        style,
        rgb(item.color.unwrap_or(tokens.text)),
        string(&item.text)
    );
}

fn emit_line(out: &mut String, item: &LineItem, tokens: &ChartTokens) {
    let start = (item.x1_mm * PT_PER_MM, item.y1_mm * PT_PER_MM);
    let end = (item.x2_mm * PT_PER_MM, item.y2_mm * PT_PER_MM);
    let (dx, dy) = (end.0 - start.0, end.1 - start.1);
    let length = dx.hypot(dy);
    if length < 0.1 {
        return;
    }
    // Unit vector from start to end.
    let (ux, uy) = (dx / length, dy / length);
    let heads = usize::from(item.start_arrow) + usize::from(item.end_arrow);
    let mut head = item.stroke.width_pt * 3.0 + 3.0;
    if heads > 0 {
        head = head.min(length / heads as f64);
    }
    // The line stops inside the arrowheads, so their tips stay sharp.
    let cut = |has_arrow: bool| if has_arrow { head * 0.8 } else { 0.0 };
    let (from, to) = (cut(item.start_arrow), cut(item.end_arrow));
    let _ = writeln!(
        out,
        "#place(top + left, line(start: ({}pt, {}pt), end: ({}pt, {}pt), stroke: {}))",
        num(start.0 + ux * from),
        num(start.1 + uy * from),
        num(end.0 - ux * to),
        num(end.1 - uy * to),
        item.stroke.typst(tokens)
    );
    let color = rgb(item.stroke.color.unwrap_or(tokens.text));
    let mut arrow = |tip: (f64, f64), ux: f64, uy: f64| {
        let base = (tip.0 - ux * head, tip.1 - uy * head);
        let half = head * 0.4;
        let _ = writeln!(
            out,
            "#place(top + left, polygon(fill: {}, stroke: none, ({}pt, {}pt), ({}pt, {}pt), \
             ({}pt, {}pt)))",
            color,
            num(tip.0),
            num(tip.1),
            num(base.0 - uy * half),
            num(base.1 + ux * half),
            num(base.0 + uy * half),
            num(base.1 - ux * half)
        );
    };
    if item.start_arrow {
        arrow(start, -ux, -uy);
    }
    if item.end_arrow {
        arrow(end, ux, uy);
    }
}

fn emit_shape(out: &mut String, item: &ShapeItem, tokens: &ChartTokens) {
    let fill = item.fill.map_or_else(
        || "none".to_string(),
        |color| rgba(color, item.fill_opacity),
    );
    let paint = format!("fill: {}, stroke: {}", fill, item.stroke.typst(tokens));
    let size = format!(
        "width: {}pt, height: {}pt",
        mm(item.width_mm),
        mm(item.height_mm)
    );
    let radius = item.radius_pt.max(0.0);
    let body = match item.shape {
        ShapeKind::Rect => format!("rect({size}, radius: {}pt, {paint})", num(radius)),
        ShapeKind::Ellipse => format!("ellipse({size}, {paint})"),
        _ => format!("curve({paint}, {})", curve_segments(&corners(item), radius)),
    };
    let _ = writeln!(
        out,
        "#place(top + left, dx: {}pt, dy: {}pt, {})",
        mm(item.x_mm),
        mm(item.y_mm),
        body
    );
}

/// A corner of a shape in points from the top left of its box.
struct Corner {
    at: (f64, f64),
    /// Whether the corner radius applies.
    is_rounded: bool,
}

/// Corners of a triangle, diamond, arrow, or speech bubble. SEGUI outlines
/// the same corners to select shapes.
fn corners(item: &ShapeItem) -> Vec<Corner> {
    let width = item.width_mm * PT_PER_MM;
    let height = item.height_mm * PT_PER_MM;
    let round = |x: f64, y: f64| Corner {
        at: (x, y),
        is_rounded: true,
    };
    // Arrows and bubbles are laid out pointing right, then turned.
    let (along, across) = match item.direction {
        ShapeDirection::Right | ShapeDirection::Left => (width, height),
        ShapeDirection::Up | ShapeDirection::Down => (height, width),
    };
    let turned = |(a, c): (f64, f64), is_rounded: bool| Corner {
        at: match item.direction {
            ShapeDirection::Right => (a, c),
            ShapeDirection::Left => (along - a, c),
            ShapeDirection::Down => (c, a),
            ShapeDirection::Up => (c, along - a),
        },
        is_rounded,
    };
    match item.shape {
        ShapeKind::Rect | ShapeKind::Ellipse => Vec::new(),
        ShapeKind::Triangle => vec![
            round(width / 2.0, 0.0),
            round(width, height),
            round(0.0, height),
        ],
        ShapeKind::Diamond => vec![
            round(width / 2.0, 0.0),
            round(width, height / 2.0),
            round(width / 2.0, height),
            round(0.0, height / 2.0),
        ],
        ShapeKind::Arrow => {
            let neck = along - (across / 2.0).min(along / 2.0);
            [
                (0.0, across * 0.25),
                (neck, across * 0.25),
                (neck, 0.0),
                (along, across / 2.0),
                (neck, across),
                (neck, across * 0.75),
                (0.0, across * 0.75),
            ]
            .into_iter()
            .map(|at| turned(at, true))
            .collect()
        }
        ShapeKind::Callout => {
            let edge = along * 0.75;
            [
                (0.0, 0.0, true),
                (edge, 0.0, true),
                (edge, across * 0.25, false),
                (along, across * 0.25, false),
                (edge, across * 0.5, false),
                (edge, across, true),
                (0.0, across, true),
            ]
            .into_iter()
            .map(|(a, c, is_rounded)| turned((a, c), is_rounded))
            .collect()
        }
    }
}

/// Closed Typst curve through `corners`, rounded by up to `radius`.
fn curve_segments(corners: &[Corner], radius: f64) -> String {
    let point = |(x, y): (f64, f64)| format!("({}pt, {}pt)", num(x), num(y));
    let mut segments: Vec<String> = Vec::new();
    let add_line = |segments: &mut Vec<String>, at: (f64, f64)| {
        let command = if segments.is_empty() { "move" } else { "line" };
        segments.push(format!("curve.{command}({})", point(at)));
    };
    for (i, corner) in corners.iter().enumerate() {
        let at = corner.at;
        let previous = corners[(i + corners.len() - 1) % corners.len()].at;
        let next = corners[(i + 1) % corners.len()].at;
        let (before, after) = (offset(at, previous), offset(at, next));
        let (before_len, after_len) = (before.0.hypot(before.1), after.0.hypot(after.1));
        let cos = (before.0 * after.0 + before.1 * after.1) / (before_len * after_len);
        let half_angle = cos.clamp(-1.0, 1.0).acos() / 2.0;
        let is_flat = !half_angle.is_finite() || half_angle.cos() < 1e-6;
        if !corner.is_rounded || radius <= 0.0 || is_flat {
            add_line(&mut segments, at);
            continue;
        }
        // Rounding takes at most half of either side.
        let trim = (radius / half_angle.tan()).min(before_len.min(after_len) / 2.0);
        let arc = std::f64::consts::PI - 2.0 * half_angle;
        let handle = 4.0 / 3.0 * (arc / 4.0).tan() * trim * half_angle.tan();
        let toward = |side: (f64, f64), length: f64, distance: f64| {
            (
                at.0 + side.0 / length * distance,
                at.1 + side.1 / length * distance,
            )
        };
        add_line(&mut segments, toward(before, before_len, trim));
        segments.push(format!(
            "curve.cubic({}, {}, {})",
            point(toward(before, before_len, trim - handle)),
            point(toward(after, after_len, trim - handle)),
            point(toward(after, after_len, trim))
        ));
    }
    segments.push("curve.close()".to_string());
    segments.join(", ")
}

fn offset(from: (f64, f64), to: (f64, f64)) -> (f64, f64) {
    (to.0 - from.0, to.1 - from.1)
}

fn emit_image(out: &mut String, item: &ImageItem, path: &str, tokens: &ChartTokens) {
    let alt = item
        .alt
        .as_deref()
        .map(str::trim)
        .filter(|a| !a.is_empty())
        .map(|a| format!(", alt: {}", string(a)))
        .unwrap_or_default();
    let border = item
        .border
        .map_or_else(|| "none".to_string(), |b| b.typst(tokens));
    let fit = if item.keep_ratio {
        "contain"
    } else {
        "stretch"
    };
    let _ = writeln!(
        out,
        "#place(top + left, dx: {}pt, dy: {}pt, box(width: {}pt, height: {}pt, stroke: {}, \
         image({}, width: 100%, height: 100%, fit: \"{}\"{})))",
        mm(item.x_mm),
        mm(item.y_mm),
        mm(item.width_mm),
        mm(item.height_mm),
        border,
        string(path),
        fit,
        alt
    );
}

fn emit_silhouette(out: &mut String, item: &SilhouetteItem, tokens: &ChartTokens) {
    let look = SilhouetteLook {
        color: item.color.unwrap_or(tokens.text),
        opacity: item.opacity,
        flip: item.flip,
        alt: item
            .alt
            .clone()
            .or_else(|| Some(item.silhouette.name.clone())),
    };
    let _ = writeln!(
        out,
        "#place(top + left, dx: {}pt, dy: {}pt, {})",
        mm(item.x_mm),
        mm(item.y_mm),
        item.silhouette
            .typst_image(&look, item.width_mm * PT_PER_MM, item.height_mm * PT_PER_MM)
    );
}

/// File format of an image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageFormat {
    Png,
    Jpeg,
    Gif,
    Webp,
    Svg,
}

impl ImageFormat {
    /// Format of an image file from its first bytes.
    pub fn detect(bytes: &[u8]) -> Option<Self> {
        const SVG_NAMESPACE: &[u8] = b"http://www.w3.org/2000/svg";
        if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            return Some(Self::Png);
        }
        if bytes.starts_with(b"\xFF\xD8\xFF") {
            return Some(Self::Jpeg);
        }
        if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
            return Some(Self::Gif);
        }
        if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
            return Some(Self::Webp);
        }
        let head = &bytes[..bytes.len().min(2048)];
        head.windows(SVG_NAMESPACE.len())
            .any(|w| w == SVG_NAMESPACE)
            .then_some(Self::Svg)
    }

    /// File extension, without the dot.
    pub fn extension(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpg",
            Self::Gif => "gif",
            Self::Webp => "webp",
            Self::Svg => "svg",
        }
    }
}

/// An image file held in memory. Cheap to clone.
#[derive(Clone, PartialEq)]
pub struct ImageAsset {
    bytes: Arc<[u8]>,
    format: ImageFormat,
}

impl ImageAsset {
    /// Wraps the contents of a PNG, JPEG, GIF, WebP, or SVG file. The first
    /// page of a TIFF file is converted to PNG.
    pub fn new(bytes: Vec<u8>) -> Result<Self> {
        #[cfg(feature = "typst")]
        let bytes = if is_tiff(&bytes) {
            tiff_to_png(&bytes)?
        } else {
            bytes
        };
        let format = ImageFormat::detect(&bytes)
            .context("Not a PNG, JPEG, TIFF, GIF, WebP, or SVG image. Export it as SVG")?;
        Ok(Self {
            bytes: bytes.into(),
            format,
        })
    }

    /// Reads the image at `path`.
    pub fn read(path: &Path) -> Result<Self> {
        if let Some(name) = path.file_name().filter(|_| is_page_format(path)) {
            bail!("{} cannot be placed. Export it as SVG", name.display());
        }
        let bytes = fs::read(path).with_context(|| format!("Failed reading {}", path.display()))?;
        Self::new(bytes).with_context(|| format!("Failed reading {}", path.display()))
    }

    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub fn format(&self) -> ImageFormat {
        self.format
    }

    /// Decodes the image and returns its width and height in pixels.
    #[cfg(feature = "typst")]
    pub fn size_px(&self) -> Result<(f64, f64)> {
        crate::typst::compile::image_size(self.shared_bytes())
    }

    /// Width and height as a figure panel, in points. Photos hold many more
    /// pixels than they need, so their longest side is limited.
    #[cfg(feature = "typst")]
    pub fn panel_size_pt(&self) -> Result<(f64, f64)> {
        let (width, height) = self.size_px()?;
        let scale = match self.format {
            ImageFormat::Svg => PX_TO_PT,
            _ => PX_TO_PT.min(MAX_RASTER_MM * PT_PER_MM / width.max(height).max(1.0)),
        };
        Ok((width * scale, height * scale))
    }

    #[cfg(feature = "typst")]
    pub(crate) fn shared_bytes(&self) -> Arc<[u8]> {
        Arc::clone(&self.bytes)
    }
}

// Vector files that Typst does not place, but that drawing programs export
// as SVG.
fn is_page_format(path: &Path) -> bool {
    const EXTENSIONS: [&str; 6] = ["pdf", "eps", "ps", "ai", "emf", "wmf"];
    path.extension()
        .is_some_and(|ext| EXTENSIONS.iter().any(|name| ext.eq_ignore_ascii_case(name)))
}

#[cfg(feature = "typst")]
fn is_tiff(bytes: &[u8]) -> bool {
    const MAGIC: [&[u8]; 4] = [b"II*\0", b"MM\0*", b"II+\0", b"MM\0+"];
    MAGIC.iter().any(|magic| bytes.starts_with(magic))
}

// Typst reads no TIFF. Channels deeper than 8 bits are scaled to 8.
#[cfg(feature = "typst")]
fn tiff_to_png(bytes: &[u8]) -> Result<Vec<u8>> {
    use image::{DynamicImage, ImageFormat as Format};

    let decoded = image::load_from_memory_with_format(bytes, Format::Tiff)
        .context("Failed reading the TIFF image. Save it as PNG")?;
    let color = decoded.color();
    let small = match (color.has_color(), color.has_alpha()) {
        (false, false) => DynamicImage::ImageLuma8(decoded.into_luma8()),
        (false, true) => DynamicImage::ImageLumaA8(decoded.into_luma_alpha8()),
        (true, false) => DynamicImage::ImageRgb8(decoded.into_rgb8()),
        (true, true) => DynamicImage::ImageRgba8(decoded.into_rgba8()),
    };
    let mut png = std::io::Cursor::new(Vec::new());
    small
        .write_to(&mut png, Format::Png)
        .context("Failed converting the TIFF image")?;
    Ok(png.into_inner())
}

impl std::fmt::Debug for ImageAsset {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ImageAsset")
            .field("format", &self.format)
            .field("bytes", &self.bytes.len())
            .finish()
    }
}

/// File name of each image in `images`, such as `image-1.png`. Source ids
/// may hold characters file names cannot.
pub(crate) fn image_names(images: &BTreeMap<String, ImageAsset>) -> BTreeMap<&str, String> {
    images
        .iter()
        .enumerate()
        .map(|(i, (id, image))| {
            let name = format!("image-{}.{}", i + 1, image.format.extension());
            (id.as_str(), name)
        })
        .collect()
}

#[cfg(test)]
mod test {
    use super::*;
    use crate::color::Theme;

    fn emit(item: PageItem) -> String {
        let mut out = String::new();
        item.emit(&mut out, &ChartTokens::new(&Theme::Light), |id| {
            Some(format!("images/{id}.png"))
        });
        out
    }

    #[test]
    fn test_text_is_escaped() {
        let out = emit(PageItem::Text(TextItem {
            text: "#panic(\"x\")\n*b* \\".into(),
            bold: true,
            ..TextItem::default()
        }));
        assert!(out.contains(r##""#panic(\"x\")\n*b* \\""##));
        assert!(out.contains("weight: \"bold\""));
        assert_eq!(out.lines().count(), 1);
    }

    #[test]
    fn test_line_arrowheads() {
        let mut line = LineItem {
            x2_mm: 20.0,
            ..LineItem::default()
        };
        assert!(!emit(PageItem::Line(line.clone())).contains("polygon"));
        line.end_arrow = true;
        line.stroke.dash = LineDash::Dashed;
        let one = emit(PageItem::Line(line.clone()));
        assert_eq!(one.matches("polygon").count(), 1);
        assert!(one.contains("dash: \"dashed\""));
        line.start_arrow = true;
        assert_eq!(emit(PageItem::Line(line)).matches("polygon").count(), 2);
    }

    #[test]
    fn test_shape_fill_and_border() {
        let clear = emit(PageItem::Shape(ShapeItem::default()));
        assert!(clear.contains("fill: none"));
        let filled = emit(PageItem::Shape(ShapeItem {
            fill: Some(Rgb::new(255, 0, 0)),
            fill_opacity: 0.5,
            stroke: LineStroke {
                width_pt: 0.0,
                ..LineStroke::default()
            },
            ..ShapeItem::default()
        }));
        assert!(filled.contains("fill: rgb(\"#FF000080\")"));
        assert!(filled.contains("stroke: none"));
    }

    #[test]
    fn test_shape_outlines() {
        let draw = |shape, radius_pt| {
            emit(PageItem::Shape(ShapeItem {
                shape,
                radius_pt,
                ..ShapeItem::default()
            }))
        };
        assert!(draw(ShapeKind::Ellipse, 0.0).contains("ellipse("));
        for (shape, corners, rounded) in [
            (ShapeKind::Triangle, 3, 3),
            (ShapeKind::Diamond, 4, 4),
            (ShapeKind::Arrow, 7, 7),
            (ShapeKind::Callout, 7, 4),
        ] {
            let sharp = draw(shape, 0.0);
            assert_eq!(sharp.matches("curve.line").count(), corners - 1);
            assert!(!sharp.contains("cubic"));
            let round = draw(shape, 2.0);
            assert_eq!(round.matches("curve.cubic").count(), rounded);
            assert!(!round.contains("NaN"));
        }
    }

    #[test]
    fn test_shape_direction_stays_in_box() {
        for shape in [ShapeKind::Arrow, ShapeKind::Callout] {
            for (direction, tip) in [
                (ShapeDirection::Right, (20.0, None)),
                (ShapeDirection::Left, (0.0, None)),
                (ShapeDirection::Up, (0.0, Some(()))),
                (ShapeDirection::Down, (10.0, Some(()))),
            ] {
                let item = ShapeItem {
                    shape,
                    direction,
                    width_mm: 20.0 / PT_PER_MM,
                    height_mm: 10.0 / PT_PER_MM,
                    ..ShapeItem::default()
                };
                let corners = corners(&item);
                assert!(corners.iter().all(|c| {
                    (-1e-9..=20.0 + 1e-9).contains(&c.at.0)
                        && (-1e-9..=10.0 + 1e-9).contains(&c.at.1)
                }));
                let at = corners[3].at;
                let reached = if tip.1.is_some() { at.1 } else { at.0 };
                assert!((reached - tip.0).abs() < 1e-9);
            }
        }
    }

    #[test]
    fn test_reads_rect_as_shape() {
        let item: PageItem = serde_json::from_str(r#"{"kind":"rect","radius_pt":2}"#).unwrap();
        let PageItem::Shape(shape) = &item else {
            panic!("Expected a shape");
        };
        assert_eq!((shape.shape, shape.radius_pt), (ShapeKind::Rect, 2.0));
        assert!(
            serde_json::to_string(&item)
                .unwrap()
                .contains("\"kind\":\"shape\"")
        );
    }

    #[test]
    fn test_validate() {
        let flat = ShapeItem {
            height_mm: 0.0,
            ..ShapeItem::default()
        };
        assert!(PageItem::Shape(flat).validate().is_err());
        let lost = TextItem {
            x_mm: f64::NAN,
            ..TextItem::default()
        };
        assert!(PageItem::Text(lost).validate().is_err());
        assert!(PageItem::Text(TextItem::default()).validate().is_ok());
    }

    #[test]
    fn test_silhouette_needs_no_file() {
        let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 2 1"/>"#;
        let item = PageItem::Silhouette(SilhouetteItem {
            silhouette: Silhouette::new("Rattus", svg).unwrap(),
            flip: true,
            ..SilhouetteItem::default()
        });
        assert!(item.validate().is_ok());
        assert!(item.source().is_none());
        let json = serde_json::to_string(&item).unwrap();
        assert!(json.contains("\"kind\":\"silhouette\""));
        assert_eq!(serde_json::from_str::<PageItem>(&json).unwrap(), item);
        let out = emit(item);
        assert_eq!(out.lines().count(), 1);
        assert!(out.contains("scale(x: -100%, image(bytes("));
        assert!(out.contains("alt: \"Rattus\""));
        let empty = PageItem::Silhouette(SilhouetteItem::default());
        assert!(empty.validate().is_err());
    }

    #[cfg(feature = "typst")]
    #[test]
    fn test_page_formats_need_svg() {
        for name in ["plot.pdf", "plot.EPS", "plot.emf"] {
            let error = ImageAsset::read(Path::new(name)).unwrap_err();
            assert_eq!(
                error.to_string(),
                format!("{name} cannot be placed. Export it as SVG")
            );
        }
    }

    #[test]
    fn test_reads_tiff() {
        use image::{DynamicImage, ImageFormat as Format};

        for image in [
            DynamicImage::new_luma8(40, 20),
            DynamicImage::new_luma16(40, 20),
            DynamicImage::new_rgb8(40, 20),
            DynamicImage::new_rgba16(40, 20),
        ] {
            let mut tiff = std::io::Cursor::new(Vec::new());
            image.write_to(&mut tiff, Format::Tiff).unwrap();
            let asset = ImageAsset::new(tiff.into_inner()).unwrap();
            assert_eq!(asset.format(), ImageFormat::Png);
            assert_eq!(asset.size_px().unwrap(), (40.0, 20.0));
            assert_eq!(asset.panel_size_pt().unwrap(), (30.0, 15.0));
        }
        assert!(ImageAsset::new(b"II*\0broken".to_vec()).is_err());
    }

    #[test]
    fn test_detect_format() {
        let detect = ImageFormat::detect;
        assert_eq!(detect(b"\x89PNG\r\n\x1a\nrest"), Some(ImageFormat::Png));
        assert_eq!(detect(b"\xFF\xD8\xFF\xE0"), Some(ImageFormat::Jpeg));
        assert_eq!(detect(b"RIFF\0\0\0\0WEBPVP8 "), Some(ImageFormat::Webp));
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg"/>"#;
        assert_eq!(detect(svg), Some(ImageFormat::Svg));
        assert!(detect(b"tree").is_none());
        assert!(ImageAsset::new(b"tree".to_vec()).is_err());
    }
}
