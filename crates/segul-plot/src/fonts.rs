//! Fonts for charts and figures.
//!
//! PDF, SVG, and PNG draw text with the fonts held here: font files supplied
//! by the caller (for example, a font bundled with an app), the system fonts,
//! or both. Fonts added by the caller take precedence over system fonts.
use std::path::Path;
use std::sync::Arc;
use std::sync::OnceLock;

use anyhow::{Context, Result, bail};
use fontdb::{self, Database};
use typst::foundations::Bytes;
use typst::text::{Font, FontBook};
use typst::utils::LazyHash;

// Common sans-serif families, tried in order when only system fonts are loaded.
const SYSTEM_SANS_SERIF: [&str; 7] = [
    "DejaVu Sans",
    "Noto Sans",
    "Liberation Sans",
    "Helvetica",
    "Arial",
    "Segoe UI",
    "Roboto",
];

#[derive(Debug)]
pub(crate) struct TypstFontSet {
    pub(crate) book: LazyHash<FontBook>,
    pub(crate) fonts: Vec<Font>,
}

/// Fonts used to draw text in charts and figures.
///
/// # Example
/// ```rust
/// use segul_plot::fonts::PlotFonts;
///
/// // In an app, pass the bytes of a bundled font instead.
/// let fonts = PlotFonts::system();
/// let mut custom = PlotFonts::new();
/// assert!(custom.is_empty());
/// assert!(custom.add_font_data(Vec::new()).is_err());
/// ```
#[derive(Debug, Clone, Default)]
pub struct PlotFonts {
    db: Arc<Database>,
    // Family used for text.
    family: Option<String>,
    typst_cache: Arc<OnceLock<Arc<TypstFontSet>>>,
}

impl PlotFonts {
    /// An empty font set. Add fonts before writing PDF, SVG, or PNG.
    pub fn new() -> Self {
        Self::default()
    }

    /// Fonts installed on the system.
    pub fn system() -> Self {
        let mut fonts = Self::new();
        fonts.add_system_fonts();
        fonts
    }

    /// Fonts from TrueType or OpenType file contents.
    /// The first font sets the family used for plot text.
    pub fn from_data(fonts: Vec<Vec<u8>>) -> Result<Self> {
        let mut plot_fonts = Self::new();
        for data in fonts {
            plot_fonts.add_font_data(data)?;
        }
        Ok(plot_fonts)
    }

    /// Add a font from TrueType or OpenType file contents.
    /// The first font added this way sets the family used for plot text.
    pub fn add_font_data(&mut self, data: Vec<u8>) -> Result<()> {
        let db = Arc::make_mut(&mut self.db);
        let ids = db.load_font_source(fontdb::Source::Binary(Arc::new(data)));
        let family = ids
            .first()
            .and_then(|id| db.face(*id))
            .and_then(|face| face.families.first())
            .map(|(name, _)| name.clone());
        match family {
            Some(family) => {
                if self.family.is_none() {
                    self.family = Some(family);
                }
                self.typst_cache = Arc::new(OnceLock::new());
                Ok(())
            }
            None => bail!("Failed reading font data. Use a TrueType or OpenType font"),
        }
    }

    /// Add a font from a TrueType or OpenType file.
    pub fn add_font_file(&mut self, path: &Path) -> Result<()> {
        let data =
            std::fs::read(path).with_context(|| format!("Failed reading {}", path.display()))?;
        self.add_font_data(data)
            .with_context(|| format!("Failed loading font {}", path.display()))
    }

    /// Add the fonts installed on the system.
    pub fn add_system_fonts(&mut self) {
        let db = Arc::make_mut(&mut self.db);
        db.load_system_fonts();
        if self.family.is_none() {
            let family = SYSTEM_SANS_SERIF
                .iter()
                .find(|name| has_family(db, name))
                .map(|name| name.to_string())
                .or_else(|| {
                    db.faces()
                        .next()
                        .and_then(|face| face.families.first())
                        .map(|(name, _)| name.clone())
                });
            self.family = family;
        }
        self.typst_cache = Arc::new(OnceLock::new());
    }

    pub fn is_empty(&self) -> bool {
        self.db.is_empty()
    }

    /// Family used for plot text, if any font is loaded.
    pub fn family(&self) -> Option<&str> {
        self.family.as_deref()
    }

    /// Whether fonts of `family` are loaded.
    pub fn has_family(&self, family: &str) -> bool {
        has_family(&self.db, family)
    }

    pub(crate) fn typst_fonts(&self, requested_family: Option<&str>) -> Result<Arc<TypstFontSet>> {
        let matches_default = requested_family.is_none()
            || requested_family
                .zip(self.family.as_deref())
                .is_some_and(|(req, def)| req.eq_ignore_ascii_case(def));
        if matches_default {
            if let Some(cached) = self.typst_cache.get() {
                return Ok(Arc::clone(cached));
            }
            let built = Arc::new(self.build_typst_fonts(requested_family)?);
            let _ = self.typst_cache.set(Arc::clone(&built));
            return Ok(built);
        }
        Ok(Arc::new(self.build_typst_fonts(requested_family)?))
    }

    fn build_typst_fonts(&self, requested_family: Option<&str>) -> Result<TypstFontSet> {
        let mut selected = Vec::new();
        let mut seen = std::collections::HashSet::new();

        for face in self.db.faces() {
            if matches!(face.source, fontdb::Source::Binary(_)) {
                push_unique_id(&mut selected, &mut seen, face.id);
            }
        }
        if let Some(req) = requested_family {
            for face in self.db.faces() {
                if face_has_family(face, req) {
                    push_unique_id(&mut selected, &mut seen, face.id);
                }
            }
        }
        if let Some(def) = &self.family {
            for face in self.db.faces() {
                if face_has_family(face, def) {
                    push_unique_id(&mut selected, &mut seen, face.id);
                }
            }
        }
        if let Some(fallback) = SYSTEM_SANS_SERIF
            .iter()
            .find(|name| has_family(&self.db, name))
        {
            for face in self.db.faces() {
                if face_has_family(face, fallback) {
                    push_unique_id(&mut selected, &mut seen, face.id);
                }
            }
        }
        if selected.is_empty()
            && let Some(first_family) = self
                .db
                .faces()
                .next()
                .and_then(|f| f.families.first())
                .map(|(n, _)| n.as_str())
        {
            for face in self.db.faces() {
                if face_has_family(face, first_family) {
                    push_unique_id(&mut selected, &mut seen, face.id);
                }
            }
        }

        let mut book = FontBook::new();
        let mut fonts = Vec::new();
        for id in selected {
            self.db.with_face_data(id, |data, face_index| {
                let bytes = Bytes::new(data.to_vec());
                if let Some(font) = Font::new(bytes, face_index) {
                    book.push(font.info().clone());
                    fonts.push(font);
                }
            });
        }

        if fonts.is_empty() {
            bail!("No fonts available for plot text. Add a font file or the system fonts");
        }

        Ok(TypstFontSet {
            book: LazyHash::new(book),
            fonts,
        })
    }
}

fn push_unique_id(
    selected: &mut Vec<fontdb::ID>,
    seen: &mut std::collections::HashSet<fontdb::ID>,
    id: fontdb::ID,
) {
    if seen.insert(id) {
        selected.push(id);
    }
}

fn face_has_family(face: &fontdb::FaceInfo, name: &str) -> bool {
    face.families
        .iter()
        .any(|(family, _)| family.eq_ignore_ascii_case(name))
}

fn has_family(db: &Database, name: &str) -> bool {
    db.faces()
        .any(|face| face.families.iter().any(|(family, _)| family == name))
}

#[cfg(test)]
mod test {
    use super::*;

    #[test]
    fn test_empty_fonts() {
        let fonts = PlotFonts::new();
        assert!(fonts.is_empty());
        assert!(fonts.family().is_none());
        assert!(fonts.typst_fonts(None).is_err());
    }

    #[test]
    fn test_invalid_font_data() {
        assert!(PlotFonts::from_data(vec![b"not a font".to_vec()]).is_err());
    }

    #[test]
    fn test_system_fonts() {
        let fonts = PlotFonts::system();
        if !fonts.is_empty() {
            assert!(fonts.family().is_some());
            assert!(!fonts.typst_fonts(None).unwrap().fonts.is_empty());
        }
    }
}
