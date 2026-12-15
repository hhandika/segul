//! Free items of a composed page: text, lines, rectangles, and images
//! placed anywhere over the panels.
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
use crate::typst::compose::PT_PER_MM;
use crate::typst::markup::{num, rgb, rgba, string};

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

/// A square or rectangle.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RectItem {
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
    /// Corner radius.
    pub radius_pt: f64,
}

impl Default for RectItem {
    fn default() -> Self {
        Self {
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

/// An item placed freely on a page.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum PageItem {
    Text(TextItem),
    Line(LineItem),
    Rect(RectItem),
    Image(ImageItem),
}

impl PageItem {
    /// Source id of an image item.
    pub fn source(&self) -> Option<&str> {
        match self {
            Self::Image(item) => Some(&item.source),
            _ => None,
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
            Self::Rect(i) => (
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
            Self::Rect(item) => emit_rect(out, item, tokens),
            Self::Image(item) => {
                if let Some(path) = image_path(&item.source) {
                    emit_image(out, item, &path, tokens);
                }
            }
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

fn emit_rect(out: &mut String, item: &RectItem, tokens: &ChartTokens) {
    let fill = item.fill.map_or_else(
        || "none".to_string(),
        |color| rgba(color, item.fill_opacity),
    );
    let _ = writeln!(
        out,
        "#place(top + left, dx: {}pt, dy: {}pt, rect(width: {}pt, height: {}pt, radius: {}pt, \
         fill: {}, stroke: {}))",
        mm(item.x_mm),
        mm(item.y_mm),
        mm(item.width_mm),
        mm(item.height_mm),
        num(item.radius_pt.max(0.0)),
        fill,
        item.stroke.typst(tokens)
    );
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
    /// Wraps the contents of a PNG, JPEG, GIF, WebP, or SVG file.
    pub fn new(bytes: Vec<u8>) -> Result<Self> {
        let format =
            ImageFormat::detect(&bytes).context("Not a PNG, JPEG, GIF, WebP, or SVG image")?;
        Ok(Self {
            bytes: bytes.into(),
            format,
        })
    }

    /// Reads the image at `path`.
    pub fn read(path: &Path) -> Result<Self> {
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

    #[cfg(feature = "typst")]
    pub(crate) fn shared_bytes(&self) -> Arc<[u8]> {
        Arc::clone(&self.bytes)
    }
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
    fn test_rect_fill_and_border() {
        let clear = emit(PageItem::Rect(RectItem::default()));
        assert!(clear.contains("fill: none"));
        let filled = emit(PageItem::Rect(RectItem {
            fill: Some(Rgb::new(255, 0, 0)),
            fill_opacity: 0.5,
            stroke: LineStroke {
                width_pt: 0.0,
                ..LineStroke::default()
            },
            ..RectItem::default()
        }));
        assert!(filled.contains("fill: rgb(\"#FF000080\")"));
        assert!(filled.contains("stroke: none"));
    }

    #[test]
    fn test_validate() {
        let flat = RectItem {
            height_mm: 0.0,
            ..RectItem::default()
        };
        assert!(PageItem::Rect(flat).validate().is_err());
        let lost = TextItem {
            x_mm: f64::NAN,
            ..TextItem::default()
        };
        assert!(PageItem::Text(lost).validate().is_err());
        assert!(PageItem::Text(TextItem::default()).validate().is_ok());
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
