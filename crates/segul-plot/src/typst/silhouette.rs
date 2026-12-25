//! Silhouettes of organisms, such as those of PhyloPic, drawn in one color.
//!
//! A [`Silhouette`] holds its SVG and where it came from, so figures that
//! record one can be drawn again without the internet, with its credit.
//!
//! ```rust
//! use segul_plot::typst::silhouette::Silhouette;
//!
//! let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 10">
//! <path d="M0 0h20v10z"/></svg>"#;
//! let mut rat = Silhouette::new("Rattus", svg).unwrap();
//! rat.attribution = Some("A. Name".into());
//! rat.license_url = Some("https://creativecommons.org/licenses/by/4.0/".into());
//! assert_eq!(rat.aspect_ratio().unwrap(), 2.0);
//! assert_eq!(rat.credit(), "Rattus by A. Name (CC BY 4.0)");
//! ```
use std::collections::BTreeSet;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::color::Rgb;
use crate::typst::items::ImageFormat;
use crate::typst::markup::{num, string};

/// Largest SVG accepted, in bytes.
pub const MAX_SILHOUETTE_BYTES: usize = 1024 * 1024;
/// Largest ratio of the longer to the shorter side.
const MAX_RATIO: f64 = 100.0;
/// Text no plain silhouette has: scripts, entities, and links to files.
const REFUSED: [&str; 5] = ["<script", "<!entity", "href", "<foreignobject", "@import"];

/// A one-color drawing with its source and license.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Silhouette {
    /// What it shows, such as a taxon.
    pub name: String,
    pub svg: String,
    /// Id at the source, such as a PhyloPic UUID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_id: Option<String>,
    /// Web page of the silhouette.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_url: Option<String>,
    /// Link to the license, or its name when it has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub license_url: Option<String>,
    /// Who to credit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attribution: Option<String>,
    /// Who uploaded it; credited when `attribution` is not set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contributor: Option<String>,
}

impl Silhouette {
    /// Wraps an SVG, checked by [`Self::validate`].
    pub fn new(name: impl Into<String>, svg: impl Into<String>) -> Result<Self> {
        let silhouette = Self {
            name: name.into(),
            svg: svg.into(),
            ..Self::default()
        };
        silhouette.validate()?;
        Ok(silhouette)
    }

    /// Fails unless the SVG is a plain drawing of a usable size.
    pub fn validate(&self) -> Result<()> {
        if self.svg.len() > MAX_SILHOUETTE_BYTES {
            bail!("The silhouette is larger than 1 MB");
        }
        if ImageFormat::detect(self.svg.as_bytes()) != Some(ImageFormat::Svg) {
            bail!("The silhouette is not an SVG image");
        }
        let lower = self.svg.to_ascii_lowercase();
        if REFUSED.iter().any(|text| lower.contains(text)) {
            bail!("The silhouette has scripts or links");
        }
        self.aspect_ratio().map(|_| ())
    }

    /// Width divided by height.
    pub fn aspect_ratio(&self) -> Result<f64> {
        let (start, end) = root_tag(&self.svg).context("The silhouette is not an SVG image")?;
        let tag = &self.svg[start..end];
        let from_box = attribute(tag, "viewBox").and_then(|value| {
            let sides: Vec<f64> = value
                .split(|c: char| c == ',' || c.is_whitespace())
                .filter(|part| !part.is_empty())
                .filter_map(|part| part.parse().ok())
                .collect();
            (sides.len() == 4).then(|| (sides[2], sides[3]))
        });
        let (width, height) = from_box
            .or_else(|| {
                let side = |name| attribute(tag, name).and_then(length);
                Some((side("width")?, side("height")?))
            })
            .context("The silhouette has no size")?;
        let ratio = width / height;
        if !(width > 0.0 && height > 0.0 && (1.0 / MAX_RATIO..=MAX_RATIO).contains(&ratio)) {
            bail!("The silhouette has no usable size");
        }
        Ok(ratio)
    }

    /// Whether it comes from PhyloPic rather than a file.
    pub fn is_from_phylopic(&self) -> bool {
        match &self.source_url {
            Some(url) => url.contains("phylopic.org"),
            None => self.source_id.is_some(),
        }
    }

    /// Short license name, such as `CC BY 4.0`.
    pub fn license(&self) -> Option<String> {
        self.license_url.as_deref().map(license_name)
    }

    /// Credit of this silhouette, such as `Rattus by A. Name (CC BY 4.0)`.
    pub fn credit(&self) -> String {
        let text = |value: &Option<String>| {
            value
                .as_deref()
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(str::to_string)
        };
        let mut out = match self.name.trim() {
            "" => "Silhouette".to_string(),
            name => name.to_string(),
        };
        if let Some(who) = text(&self.attribution).or_else(|| text(&self.contributor)) {
            out.push_str(" by ");
            out.push_str(&who);
        }
        if let Some(license) = self.license() {
            out.push_str(&format!(" ({license})"));
        }
        out
    }

    /// The SVG painted in `color`, `opacity` from 0 to 1.
    pub fn painted_svg(&self, color: Rgb, opacity: f64) -> String {
        let hex = color.to_hex();
        let mut out = String::with_capacity(self.svg.len() + 64);
        let Some((start, end)) = root_tag(&self.svg) else {
            return self.svg.clone();
        };
        let tag = repaint(&self.svg[start..end], &hex);
        out.push_str(&self.svg[..start]);
        if attribute(&tag, "fill").is_none() {
            // Shapes without a fill take that of the root.
            out.push_str(&format!("<svg fill=\"{hex}\"{}", &tag[4..]));
        } else {
            out.push_str(&tag);
        }
        let body = &self.svg[end..];
        let opacity = opacity.clamp(0.0, 1.0);
        match body.rfind("</svg") {
            Some(close) if opacity < 1.0 => {
                out.push_str(&format!("<g opacity=\"{opacity:.3}\">"));
                out.push_str(&repaint(&body[..close], &hex));
                out.push_str("</g>");
                out.push_str(&body[close..]);
            }
            _ => out.push_str(&repaint(body, &hex)),
        }
        out
    }

    /// Typst image expression, `width_pt` by `height_pt`, that needs no
    /// file. The drawing keeps its proportions inside.
    pub fn typst_image(&self, look: &SilhouetteLook, width_pt: f64, height_pt: f64) -> String {
        Self::typst_image_of(&self.typst_bytes(look), look, width_pt, height_pt)
    }

    /// Typst expression of the painted drawing's bytes, to name once with
    /// `#let` and draw several times with [`Self::typst_image_of`].
    pub fn typst_bytes(&self, look: &SilhouetteLook) -> String {
        format!(
            "bytes({})",
            string(&self.painted_svg(look.color, look.opacity))
        )
    }

    /// Typst image expression as [`Self::typst_image`] makes, of the bytes
    /// that the expression `source` gives.
    pub fn typst_image_of(
        source: &str,
        look: &SilhouetteLook,
        width_pt: f64,
        height_pt: f64,
    ) -> String {
        let alt = look
            .alt
            .as_deref()
            .map(str::trim)
            .filter(|a| !a.is_empty())
            .map(|a| format!(", alt: {}", string(a)))
            .unwrap_or_default();
        let image = format!(
            "image({source}, format: \"svg\", width: {}pt, height: {}pt, fit: \"contain\"{alt})",
            num(width_pt),
            num(height_pt),
        );
        if look.flip {
            format!("scale(x: -100%, {image})")
        } else {
            image
        }
    }
}

/// How a silhouette is painted.
#[derive(Debug, Clone, PartialEq)]
pub struct SilhouetteLook {
    pub color: Rgb,
    /// From 0 to 1.
    pub opacity: f64,
    /// Faces the other side.
    pub flip: bool,
    /// Description for screen readers.
    pub alt: Option<String>,
}

/// One credit for `silhouettes`, each named once: first those of PhyloPic,
/// then the others. None without any.
pub fn credits<'a>(silhouettes: impl IntoIterator<Item = &'a Silhouette>) -> Option<String> {
    let mut seen = BTreeSet::new();
    let (mut phylopic, mut others) = (Vec::new(), Vec::new());
    for silhouette in silhouettes {
        let is_phylopic = silhouette.is_from_phylopic();
        let credit = silhouette.credit();
        if !seen.insert((is_phylopic, credit.clone())) {
            continue;
        }
        if is_phylopic {
            phylopic.push(credit);
        } else {
            others.push(credit);
        }
    }
    let mut lines = Vec::new();
    if !phylopic.is_empty() {
        let names = phylopic.join("; ");
        lines.push(format!(
            "Silhouettes from PhyloPic (www.phylopic.org): {names}."
        ));
    }
    if !others.is_empty() {
        let start = if lines.is_empty() {
            "Silhouettes"
        } else {
            "Other silhouettes"
        };
        lines.push(format!("{start}: {}.", others.join("; ")));
    }
    (!lines.is_empty()).then(|| lines.join(" "))
}

/// Name of the Creative Commons license at `url`, or `url` itself.
pub fn license_name(url: &str) -> String {
    let path = url.split("creativecommons.org/").nth(1).unwrap_or_default();
    let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    match parts.as_slice() {
        ["publicdomain", "zero", version, ..] => format!("CC0 {version}"),
        ["publicdomain", "mark", version, ..] => format!("Public Domain Mark {version}"),
        ["licenses", kind, version, ..] => format!("CC {} {version}", kind.to_uppercase()),
        _ => url.to_string(),
    }
}

// Start and end of the opening `<svg ...>` tag.
fn root_tag(svg: &str) -> Option<(usize, usize)> {
    let start = svg.find("<svg")?;
    let mut quote = None;
    for (i, c) in svg[start..].char_indices() {
        match (quote, c) {
            (Some(q), _) if q == c => quote = None,
            (None, '"' | '\'') => quote = Some(c),
            (None, '>') => return Some((start, start + i + 1)),
            _ => {}
        }
    }
    None
}

fn attribute<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let (from, to) = values(tag, name, '=').into_iter().next()?;
    Some(&tag[from..to])
}

// Number of a length, such as `710.0pt`.
fn length(value: &str) -> Option<f64> {
    value
        .trim()
        .trim_end_matches(|c: char| c.is_ascii_alphabetic())
        .parse()
        .ok()
}

// Sets every fill and stroke but `none` in `svg` to `hex`.
fn repaint(svg: &str, hex: &str) -> String {
    let mut found: Vec<(usize, usize)> = [
        ("fill", '='),
        ("stroke", '='),
        ("fill", ':'),
        ("stroke", ':'),
    ]
    .into_iter()
    .flat_map(|(name, sign)| values(svg, name, sign))
    .filter(|&(from, to)| svg[from..to].trim() != "none")
    .collect();
    found.sort_unstable();
    let mut out = String::with_capacity(svg.len());
    let mut at = 0;
    for (from, to) in found {
        out.push_str(&svg[at..from]);
        out.push_str(hex);
        at = to;
    }
    out.push_str(&svg[at..]);
    out
}

// Ranges of the values of attributes (`=`) or style properties (`:`) called
// exactly `name`.
fn values(svg: &str, name: &str, sign: char) -> Vec<(usize, usize)> {
    let bytes = svg.as_bytes();
    let mut found = Vec::new();
    for (i, _) in svg.match_indices(name) {
        let starts_name = i > 0
            && (bytes[i - 1].is_ascii_whitespace() || matches!(bytes[i - 1], b'"' | b'\'' | b';'));
        if !starts_name {
            continue;
        }
        let after = &svg[i + name.len()..];
        let Some(rest) = after.trim_start().strip_prefix(sign) else {
            continue;
        };
        let rest = rest.trim_start();
        let from = svg.len() - rest.len();
        if sign == '=' {
            let Some(quote) = rest.chars().next().filter(|c| matches!(c, '"' | '\'')) else {
                continue;
            };
            if let Some(len) = rest[1..].find(quote) {
                found.push((from + 1, from + 1 + len));
            }
        } else if let Some(len) = rest.find([';', '"', '\'', '}', '<']) {
            found.push((from, from + len));
        }
    }
    found
}

#[cfg(test)]
mod test {
    use super::*;

    const SVG: &str = r##"<?xml version="1.0"?>
<svg width="40pt" height="10pt" viewBox="0 0 40.0 10.0" xmlns="http://www.w3.org/2000/svg">
<g transform="translate(0,10) scale(0.1,-0.1)"
fill="#000000" stroke="none"><path d="M0 0h400v100z"/></g></svg>"##;

    fn rat() -> Silhouette {
        Silhouette::new("Rattus", SVG).unwrap()
    }

    #[test]
    fn test_paint() {
        let red = Rgb::new(255, 0, 0);
        let svg = rat().painted_svg(red, 1.0);
        assert_eq!(svg.matches(&red.to_hex()).count(), 2);
        assert!(svg.contains("stroke=\"none\""));
        assert!(!svg.contains("opacity"));
        let faded = rat().painted_svg(red, 0.5);
        assert!(faded.contains("<g opacity=\"0.500\">"));
        assert!(faded.trim_end().ends_with("</g></svg>"));
        let styled = SVG.replace("fill=\"#000000\"", "style=\"fill:#000;fill-rule:evenodd\"");
        let svg = Silhouette::new("", styled).unwrap().painted_svg(red, 1.0);
        assert!(svg.contains(&format!("fill:{};fill-rule:evenodd", red.to_hex())));
    }

    #[test]
    fn test_size() {
        assert_eq!(rat().aspect_ratio().unwrap(), 4.0);
        let no_box = SVG.replace("viewBox=\"0 0 40.0 10.0\"", "");
        assert_eq!(
            Silhouette::new("", no_box).unwrap().aspect_ratio().unwrap(),
            4.0
        );
        assert!(Silhouette::new("", SVG.replace("40.0 10.0", "0 10")).is_err());
        assert!(Silhouette::new("", SVG.replace("40.0 10.0", "4000 1")).is_err());
    }

    #[test]
    fn test_refuses_unsafe_files() {
        for bad in [
            "<script>x</script>",
            "<image xlink:href=\"file.png\"/>",
            "<foreignObject/>",
        ] {
            let svg = SVG.replace("<path", &format!("{bad}<path"));
            assert!(Silhouette::new("", svg).is_err(), "{bad}");
        }
        assert!(Silhouette::new("", "tree").is_err());
        let large = format!("{SVG}<!--{}-->", "x".repeat(MAX_SILHOUETTE_BYTES));
        assert!(Silhouette::new("", large).is_err());
    }

    #[test]
    fn test_credits() {
        assert!(credits([]).is_none());
        let mut by = rat();
        by.contributor = Some("Uploader".into());
        assert_eq!(by.credit(), "Rattus by Uploader");
        by.attribution = Some("A. Name".into());
        by.license_url = Some("https://creativecommons.org/licenses/by-nc-sa/3.0/".into());
        by.source_id = Some("a1".into());
        let mut plain = rat();
        plain.source_url = Some("https://www.phylopic.org/images/b2".into());
        let line = credits([&by, &by, &plain]).unwrap();
        assert_eq!(line.matches("A. Name (CC BY-NC-SA 3.0)").count(), 1);
        assert!(line.starts_with("Silhouettes from PhyloPic"));
        assert!(line.ends_with("; Rattus."));
        // Files are never credited to PhyloPic.
        let mut own = rat();
        own.name = "My rat".into();
        own.attribution = Some("B. Name".into());
        own.license_url = Some("CC BY 4.0".into());
        assert_eq!(
            credits([&own]).unwrap(),
            "Silhouettes: My rat by B. Name (CC BY 4.0)."
        );
        let both = credits([&own, &plain]).unwrap();
        assert!(both.ends_with("Rattus. Other silhouettes: My rat by B. Name (CC BY 4.0)."));
        let zero = "https://creativecommons.org/publicdomain/zero/1.0/";
        assert_eq!(license_name(zero), "CC0 1.0");
        assert_eq!(license_name("https://example.org"), "https://example.org");
    }

    #[test]
    fn test_json() {
        let json = serde_json::to_string(&rat()).unwrap();
        assert!(!json.contains("license_url"));
        assert_eq!(serde_json::from_str::<Silhouette>(&json).unwrap(), rat());
    }
}
