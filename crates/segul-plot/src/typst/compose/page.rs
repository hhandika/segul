//! Page sizes, panel labels, and the layout of composed pages.

use serde::{Deserialize, Serialize};

use super::panel::{Panel, PanelSlot};
use super::{CAPTION_GAP_PT, PANEL_TITLE_GAP_PT, PT_PER_MM};
use crate::color::{Rgb, Theme};
use crate::typst::items::PageItem;

/// Paper size of composed pages.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum PageSize {
    #[default]
    A4,
    UsLetter,
    /// As large as the panels need. [`FigureRecipe::fit_pages`] works out the
    /// size; pages are A4 until then.
    ///
    /// [`FigureRecipe::fit_pages`]: crate::typst::recipe::FigureRecipe::fit_pages
    Fit,
    Custom {
        width_mm: f64,
        height_mm: f64,
    },
}

impl PageSize {
    /// Portrait width and height in points.
    pub fn size_pt(self) -> (f64, f64) {
        match self {
            Self::A4 | Self::Fit => (595.28, 841.89),
            Self::UsLetter => (612.0, 792.0),
            Self::Custom {
                width_mm,
                height_mm,
            } => (width_mm * PT_PER_MM, height_mm * PT_PER_MM),
        }
    }
}

/// How panels are labeled, counting across pages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum PanelLabels {
    None,
    /// `(a)`, `(b)`, ...
    #[default]
    LowerParen,
    /// `a`, `b`, ...
    Lower,
    /// `A`, `B`, ...
    Upper,
    /// `i`, `ii`, ...
    LowerRoman,
    /// `I`, `II`, ...
    UpperRoman,
}

impl PanelLabels {
    /// Label of the panel at `index`, or none.
    pub fn label(self, index: usize) -> Option<String> {
        match self {
            Self::None => None,
            Self::LowerParen => Some(format!("({})", letters(index))),
            Self::Lower => Some(letters(index)),
            Self::Upper => Some(letters(index).to_uppercase()),
            Self::LowerRoman => Some(roman(index + 1).to_lowercase()),
            Self::UpperRoman => Some(roman(index + 1)),
        }
    }
}

// I, II, ... in standard form; past 3999 the thousands repeat.
pub(super) fn roman(mut n: usize) -> String {
    const NUMERALS: [(usize, &str); 13] = [
        (1000, "M"),
        (900, "CM"),
        (500, "D"),
        (400, "CD"),
        (100, "C"),
        (90, "XC"),
        (50, "L"),
        (40, "XL"),
        (10, "X"),
        (9, "IX"),
        (5, "V"),
        (4, "IV"),
        (1, "I"),
    ];
    let mut out = String::new();
    for (value, numeral) in NUMERALS {
        while n >= value {
            out.push_str(numeral);
            n -= value;
        }
    }
    out
}

// a..z, then aa, ab, ...
pub(super) fn letters(index: usize) -> String {
    let mut n = index + 1;
    let mut out = Vec::new();
    while n > 0 {
        n -= 1;
        out.push((b'a' + (n % 26) as u8) as char);
        n /= 26;
    }
    out.iter().rev().collect()
}

/// Where a panel's title goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum PanelTitlePlacement {
    /// Centered above the panel, with the label at its left.
    #[default]
    Center,
    /// At the left above the panel; the label stays on the panel.
    Left,
    /// After the label, as in `(a) Species tree`.
    Label,
}

/// Space around the panels of a page, in millimeters. Written as one number
/// when every side is the same.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(from = "MarginsForm", into = "MarginsForm")]
pub struct PageMargins {
    pub top: f64,
    pub right: f64,
    pub bottom: f64,
    pub left: f64,
}

impl PageMargins {
    /// The same margin on every side.
    pub const fn all(mm: f64) -> Self {
        Self {
            top: mm,
            right: mm,
            bottom: mm,
            left: mm,
        }
    }

    /// Whether every side is the same.
    pub fn is_uniform(&self) -> bool {
        *self == Self::all(self.top)
    }

    // The margins in points, none below 0.
    pub(super) fn to_pt(self) -> Self {
        let pt = |mm: f64| mm.max(0.0) * PT_PER_MM;
        Self {
            top: pt(self.top),
            right: pt(self.right),
            bottom: pt(self.bottom),
            left: pt(self.left),
        }
    }
}

impl Default for PageMargins {
    fn default() -> Self {
        Self::all(12.0)
    }
}

impl From<f64> for PageMargins {
    fn from(mm: f64) -> Self {
        Self::all(mm)
    }
}

// How margins are stored in recipes.
#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum MarginsForm {
    All(f64),
    Sides {
        top: f64,
        right: f64,
        bottom: f64,
        left: f64,
    },
}

impl From<MarginsForm> for PageMargins {
    fn from(form: MarginsForm) -> Self {
        match form {
            MarginsForm::All(mm) => Self::all(mm),
            MarginsForm::Sides {
                top,
                right,
                bottom,
                left,
            } => Self {
                top,
                right,
                bottom,
                left,
            },
        }
    }
}

impl From<PageMargins> for MarginsForm {
    fn from(margins: PageMargins) -> Self {
        if margins.is_uniform() {
            return Self::All(margins.top);
        }
        Self::Sides {
            top: margins.top,
            right: margins.right,
            bottom: margins.bottom,
            left: margins.left,
        }
    }
}

/// Page settings shared by every page of a composition.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CompositionLayout {
    pub page: PageSize,
    pub landscape: bool,
    pub margin_mm: PageMargins,
    pub column_gutter_mm: f64,
    pub row_gutter_mm: f64,
    /// Title above the panels of the first page.
    pub title: Option<String>,
    pub panel_labels: PanelLabels,
    /// Text after every automatic label, such as `.` for `a.`.
    pub label_suffix: Option<String>,
    pub panel_title: PanelTitlePlacement,
    pub label_size_pt: f64,
    pub caption_size_pt: f64,
    pub theme: Theme,
    /// Page background; none uses the theme's. Text and lines follow it to
    /// stay readable.
    pub background: Option<Rgb>,
    /// Font family; none uses the fonts the compiler is given.
    pub font_family: Option<String>,
}

impl Default for CompositionLayout {
    fn default() -> Self {
        Self {
            page: PageSize::A4,
            landscape: false,
            margin_mm: PageMargins::default(),
            column_gutter_mm: 4.0,
            row_gutter_mm: 6.0,
            title: None,
            panel_labels: PanelLabels::LowerParen,
            label_suffix: None,
            panel_title: PanelTitlePlacement::Center,
            label_size_pt: 10.0,
            caption_size_pt: 8.0,
            theme: Theme::Light,
            background: None,
            font_family: None,
        }
    }
}

impl CompositionLayout {
    /// Page width and height in points, after orientation.
    pub fn page_size_pt(&self) -> (f64, f64) {
        let (w, h) = self.page.size_pt();
        if self.landscape { (h, w) } else { (w, h) }
    }

    /// This layout with the settings `style` replaces.
    pub fn for_page(&self, style: &PageStyle) -> Self {
        Self {
            page: style.page.unwrap_or(self.page),
            landscape: style.landscape.unwrap_or(self.landscape),
            margin_mm: style.margin_mm.unwrap_or(self.margin_mm),
            column_gutter_mm: style.column_gutter_mm.unwrap_or(self.column_gutter_mm),
            row_gutter_mm: style.row_gutter_mm.unwrap_or(self.row_gutter_mm),
            title: self.title.clone(),
            panel_labels: style.panel_labels.unwrap_or(self.panel_labels),
            label_suffix: style
                .label_suffix
                .clone()
                .or_else(|| self.label_suffix.clone()),
            panel_title: style.panel_title.unwrap_or(self.panel_title),
            label_size_pt: style.label_size_pt.unwrap_or(self.label_size_pt),
            caption_size_pt: style.caption_size_pt.unwrap_or(self.caption_size_pt),
            theme: style.theme.unwrap_or(self.theme),
            background: style.background(self),
            font_family: self.font_family.clone(),
        }
    }

    pub(crate) fn title(&self) -> Option<&str> {
        self.title
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
    }

    /// Label of a panel in `slot` whose automatic label is number
    /// `number`, or none. A panel's own label is kept as typed.
    pub fn panel_label(&self, slot: &PanelSlot, number: usize) -> Option<String> {
        if slot.hide_label {
            return None;
        }
        if let Some(label) = slot.label() {
            return Some(label.to_string());
        }
        let label = self.panel_labels.label(number)?;
        Some(match self.label_suffix.as_deref() {
            Some(suffix) => format!("{label}{suffix}"),
            None => label,
        })
    }

    pub(super) fn caption_height_pt(&self) -> f64 {
        self.caption_size_pt.max(1.0) * 1.4 + CAPTION_GAP_PT
    }

    // Panel titles use the caption size in bold, or the label size after
    // the label.
    pub(super) fn panel_title_height_pt(&self) -> f64 {
        self.panel_title_size_pt() * 1.4 + PANEL_TITLE_GAP_PT
    }

    pub(super) fn panel_title_size_pt(&self) -> f64 {
        match self.panel_title {
            PanelTitlePlacement::Label => self.label_size_pt.max(1.0),
            _ => self.caption_size_pt.max(1.0),
        }
    }
}

/// Grid of one page. Rows grow when the panels need more.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageGrid {
    pub columns: usize,
    pub rows: usize,
}

/// Settings of one page that replace the layout's; none uses the layout's.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PageStyle {
    /// Paper of this page.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page: Option<PageSize>,
    /// Turns the paper sideways.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub landscape: Option<bool>,
    /// Margins of this page.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub margin_mm: Option<PageMargins>,
    /// Gap between columns.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub column_gutter_mm: Option<f64>,
    /// Gap between rows.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub row_gutter_mm: Option<f64>,
    /// Labels of the panels.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub panel_labels: Option<PanelLabels>,
    /// Text after automatic labels; empty adds none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label_suffix: Option<String>,
    /// Where panel titles go.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub panel_title: Option<PanelTitlePlacement>,
    /// Size of the labels.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label_size_pt: Option<f64>,
    /// Size of the captions.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub caption_size_pt: Option<f64>,
    /// Theme of this page. It also replaces the layout's background.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub theme: Option<Theme>,
    /// Background of this page.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub background: Option<Rgb>,
}

impl PageStyle {
    /// Margins of the page in points.
    pub fn margin_pt(&self, layout: &CompositionLayout) -> PageMargins {
        self.margin_mm.unwrap_or(layout.margin_mm).to_pt()
    }

    /// Background of the page, or none for the theme's.
    pub fn background(&self, layout: &CompositionLayout) -> Option<Rgb> {
        match self.theme {
            Some(_) => self.background,
            None => self.background.or(layout.background),
        }
    }
}

/// One page of a composition.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ComposedPage {
    #[serde(flatten)]
    pub grid: PageGrid,
    #[serde(flatten)]
    pub style: PageStyle,
    pub panels: Vec<Panel>,
    /// Items over the panels, in drawing order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub items: Vec<PageItem>,
}

impl ComposedPage {
    pub fn new(columns: usize, rows: usize, panels: Vec<Panel>) -> Self {
        Self {
            grid: PageGrid { columns, rows },
            style: PageStyle::default(),
            panels,
            items: Vec::new(),
        }
    }

    pub fn with_style(mut self, style: PageStyle) -> Self {
        self.style = style;
        self
    }

    pub fn with_items(mut self, items: Vec<PageItem>) -> Self {
        self.items = items;
        self
    }
}
