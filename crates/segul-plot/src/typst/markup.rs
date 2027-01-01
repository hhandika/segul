//! Small Typst markup builders shared by the chart emitter and other figure
//! emitters, such as phylogenetic tree figures in `segul-core`.
//!
//! Every function writes absolute-positioned content (`#place(top + left, ...)`)
//! in Typst points, so callers can draw on a fixed-size block.
//!
//! ```rust
//! use segul_plot::color::Rgb;
//! use segul_plot::typst::markup;
//!
//! let mut out = String::new();
//! markup::hline(&mut out, 0.0, 10.0, 5.0, 1.0, Rgb::BLACK);
//! assert!(out.contains("line(length: 10.00pt"));
//! assert_eq!(markup::string("a\"b"), "\"a\\\"b\"");
//! ```
use std::fmt::Write;

use crate::color::Rgb;

/// Fallback fonts used when no font family is set.
pub const SYSTEM_FONTS: [&str; 7] = [
    "DejaVu Sans",
    "Noto Sans",
    "Liberation Sans",
    "Helvetica",
    "Arial",
    "Segoe UI",
    "Roboto",
];

/// Horizontal text alignment inside a text box.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextAlign {
    Left,
    Center,
    Right,
}

impl TextAlign {
    fn keyword(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Center => "center",
            Self::Right => "right",
        }
    }
}

/// Format a length or coordinate with two decimals, snapping tiny values to 0.
pub fn num(v: f64) -> String {
    let clean = if v.abs() < 0.005 { 0.0 } else { v };
    format!("{:.2}", clean)
}

/// Typst color literal, e.g. `rgb("#1B9E77")`.
pub fn rgb(color: Rgb) -> String {
    format!("rgb(\"{}\")", color.to_hex())
}

/// Typst color literal with transparency (`alpha` from 0 to 1).
pub fn rgba(color: Rgb, alpha: f64) -> String {
    let a = (alpha.clamp(0.0, 1.0) * 255.0).round() as u8;
    format!("rgb(\"{}{:02X}\")", color.to_hex(), a)
}

/// Quoted, escaped Typst string literal.
pub fn string(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 2);
    out.push('"');
    for ch in raw.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            _ => out.push(ch),
        }
    }
    out.push('"');
    out
}

/// `#set page(...)` rule for a page that grows to fit its content.
pub fn auto_page_rule(out: &mut String, margin_pt: f64, fill: Rgb) {
    let _ = writeln!(
        out,
        "#set page(width: auto, height: auto, margin: {}pt, fill: {})",
        num(margin_pt.max(0.0)),
        rgb(fill)
    );
}

/// `#set text(...)` rule using `family`, or the system fallback list.
pub fn text_rule(out: &mut String, family: Option<&str>, fill: Rgb, size_pt: f64) {
    let font_expr = match family {
        Some(family) => string(family),
        None => {
            let items: Vec<String> = SYSTEM_FONTS.iter().map(|f| string(f)).collect();
            format!("({})", items.join(", "))
        }
    };
    let _ = writeln!(
        out,
        "#set text(font: {}, fill: {}, size: {}pt)",
        font_expr,
        rgb(fill),
        num(size_pt)
    );
}

/// Writes the `#block(...)` in `block` as a function called `name`, then draws
/// it. Other documents can import the function without the page rule, which
/// Typst rejects inside a figure.
pub fn figure_function(out: &mut String, name: &str, block: &str) {
    let body = block.strip_prefix('#').unwrap_or(block);
    let _ = writeln!(out, "#let {name}() = {}\n\n#{name}()", body.trim_end());
}

/// Horizontal line from `x0` to `x1` at `y`. Lines shorter than 0.1 pt are skipped.
pub fn hline(out: &mut String, x0: f64, x1: f64, y: f64, stroke_pt: f64, color: Rgb) {
    let left = x0.min(x1);
    let len = (x1 - x0).abs();
    if len < 0.1 {
        return;
    }
    let _ = writeln!(
        out,
        "#place(top + left, dx: {}pt, dy: {}pt, line(length: {}pt, stroke: {}pt + {}))",
        num(left),
        num(y),
        num(len),
        num(stroke_pt),
        rgb(color)
    );
}

/// Vertical line from `y0` to `y1` at `x`. Lines shorter than 0.1 pt are skipped.
pub fn vline(out: &mut String, x: f64, y0: f64, y1: f64, stroke_pt: f64, color: Rgb) {
    let top = y0.min(y1);
    let len = (y1 - y0).abs();
    if len < 0.1 {
        return;
    }
    let _ = writeln!(
        out,
        "#place(top + left, dx: {}pt, dy: {}pt, line(angle: 90deg, length: {}pt, stroke: {}pt + {}))",
        num(x),
        num(top),
        num(len),
        num(stroke_pt),
        rgb(color)
    );
}

/// Filled circle centered on (`cx`, `cy`).
pub fn dot(out: &mut String, cx: f64, cy: f64, radius_pt: f64, fill: Rgb) {
    let _ = writeln!(
        out,
        "#place(top + left, dx: {}pt, dy: {}pt, circle(radius: {}pt, fill: {}, stroke: none))",
        num(cx - radius_pt),
        num(cy - radius_pt),
        num(radius_pt),
        rgb(fill)
    );
}

/// Text style for [`text_box`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextStyle {
    pub size_pt: f64,
    pub color: Rgb,
    pub bold: bool,
    pub italic: bool,
    pub align: TextAlign,
}

/// Single-line text in a `w` × `h` box whose top-left corner is (`x`, `y`),
/// vertically centered.
pub fn text_box(out: &mut String, x: f64, y: f64, w: f64, h: f64, content: &str, style: TextStyle) {
    let weight = if style.bold { ", weight: \"bold\"" } else { "" };
    let italic = if style.italic {
        ", style: \"italic\""
    } else {
        ""
    };
    let _ = writeln!(
        out,
        "#place(top + left, dx: {}pt, dy: {}pt, box(width: {}pt, height: {}pt, \
         align({} + horizon, text(size: {}pt{}{}, fill: {}, {}))))",
        num(x),
        num(y),
        num(w.max(0.0)),
        num(h.max(0.0)),
        style.align.keyword(),
        num(style.size_pt),
        weight,
        italic,
        rgb(style.color),
        string(content)
    );
}

#[cfg(test)]
mod test {
    use super::*;

    #[test]
    fn test_short_lines_skipped() {
        let mut out = String::new();
        hline(&mut out, 1.0, 1.05, 0.0, 1.0, Rgb::BLACK);
        vline(&mut out, 1.0, 1.0, 1.05, 1.0, Rgb::BLACK);
        assert!(out.is_empty());
    }

    #[test]
    fn test_text_box_italic() {
        let mut out = String::new();
        let style = TextStyle {
            size_pt: 8.0,
            color: Rgb::BLACK,
            bold: false,
            italic: true,
            align: TextAlign::Left,
        };
        text_box(&mut out, 0.0, 0.0, 50.0, 10.0, "Homo sapiens", style);
        assert!(out.contains("style: \"italic\""));
        assert!(out.contains("align(left + horizon"));
    }

    #[test]
    fn test_figure_function() {
        let mut out = String::new();
        figure_function(&mut out, "segul-tree", "#block(width: 9pt)[\n#line()\n]\n");
        assert_eq!(
            out,
            "#let segul-tree() = block(width: 9pt)[\n#line()\n]\n\n#segul-tree()\n"
        );
    }

    #[test]
    fn test_rgba() {
        assert_eq!(rgba(Rgb::BLACK, 0.5), "rgb(\"#00000080\")");
    }
}
