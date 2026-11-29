//! Geologic timescale for dated trees.
//!
//! Holds the International Chronostratigraphic Chart from the International
//! Commission on Stratigraphy (ICS) as a compact JSON document, with:
//!
//! - [`Chart`]: chart intervals, version, license, and citation. A copy is
//!   bundled with segul-core ([`Chart::bundled`]), so the timescale works
//!   offline. Front ends can keep a newer copy in a cache folder
//!   ([`resolve_chart`]).
//! - [`theme`]: interval colors, including colorblind-friendly themes.
//! - [`band`]: maps tree ages to chart intervals for drawing bands.
//! - `ttl` and `update` (feature `timescale-update`): download the latest
//!   chart release from ICS and convert it to the segul JSON format.
//!
//! Chart data: International Commission on Stratigraphy,
//! <https://stratigraphy.org/chart>, CC BY 4.0. Machine-readable releases
//! come from <https://github.com/i-c-stratigraphy/chart>.
//!
//! ## Example
//! ```rust
//! use segul_core::timescale::{Chart, Rank};
//!
//! let chart = Chart::bundled();
//! let holocene = chart.interval_at(Rank::Epoch, 0.005).unwrap();
//! assert_eq!(holocene.name, "Holocene");
//! println!("{}", chart.cite());
//! ```
use serde::{Deserialize, Serialize};

pub mod band;
mod chart;
pub mod theme;
#[cfg(feature = "timescale-update")]
pub mod ttl;
#[cfg(feature = "timescale-update")]
pub mod update;

pub use chart::{
    CACHE_FILE, ChartMode, ChartOrigin, ChartVersion, LoadedChart, cached_chart, resolve_chart,
    save_cached_chart,
};

/// JSON schema version written by this version of segul.
pub const SCHEMA_VERSION: u32 = 1;

/// The International Chronostratigraphic Chart.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Chart {
    pub schema_version: u32,
    pub source: ChartSource,
    pub citation: Citation,
    /// Intervals ordered by rank, coarse to fine, then from oldest to youngest.
    pub intervals: Vec<Interval>,
}

/// Where the chart comes from and which version it is.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChartSource {
    pub name: String,
    pub publisher: String,
    /// Chart edition, such as `2026-06`.
    pub chart_version: String,
    /// Data release tag, such as `v2026-06.9`.
    pub release: String,
    /// Date the chart edition was last modified.
    pub modified: String,
    /// Chart home page.
    pub url: String,
    /// The file the chart was converted from.
    pub data_url: String,
    pub license: String,
    pub license_url: String,
    /// Date segul downloaded and converted the chart.
    pub retrieved: String,
    /// SHA-256 of the downloaded chart file.
    pub sha256: String,
}

/// The publication ICS asks users to cite for the chart.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Citation {
    pub text: String,
    pub doi: String,
}

/// One chronostratigraphic unit, such as the Holocene Epoch.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Interval {
    pub id: String,
    pub name: String,
    pub rank: Rank,
    /// Age of the lower boundary in Ma (millions of years ago).
    pub start_ma: f64,
    /// Age of the upper boundary in Ma.
    pub end_ma: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_error: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_error: Option<f64>,
    /// Official ICS color as `#RRGGBB`.
    pub color: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    /// Short code used on geologic maps, such as `Q2`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub code: String,
}

impl Interval {
    /// Duration in millions of years.
    pub fn duration(&self) -> f64 {
        self.start_ma - self.end_ma
    }

    /// Whether `age_ma` falls within the interval. The upper boundary
    /// belongs to the younger interval.
    pub fn contains(&self, age_ma: f64) -> bool {
        age_ma > self.end_ma && age_ma <= self.start_ma || (self.end_ma == 0.0 && age_ma == 0.0)
    }
}

/// Chronostratigraphic ranks, ordered coarse to fine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Rank {
    /// Informal (Precambrian only).
    SuperEon,
    Eon,
    Era,
    Period,
    /// Informal (Mississippian and Pennsylvanian only).
    SubPeriod,
    Epoch,
    /// Stage.
    Age,
}

impl Rank {
    /// All ranks, coarse to fine.
    pub fn all() -> &'static [Self] {
        &[
            Self::SuperEon,
            Self::Eon,
            Self::Era,
            Self::Period,
            Self::SubPeriod,
            Self::Epoch,
            Self::Age,
        ]
    }

    /// Formal ranks that divide the whole chart without overlaps.
    pub fn main() -> &'static [Self] {
        &[Self::Eon, Self::Era, Self::Period, Self::Epoch, Self::Age]
    }

    /// Name for menus and legends.
    pub fn label(&self) -> &'static str {
        match self {
            Self::SuperEon => "Super-eon",
            Self::Eon => "Eon",
            Self::Era => "Era",
            Self::Period => "Period",
            Self::SubPeriod => "Sub-period",
            Self::Epoch => "Epoch",
            Self::Age => "Age (stage)",
        }
    }
}

impl std::fmt::Display for Rank {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Self::SuperEon => write!(f, "supereon"),
            Self::Eon => write!(f, "eon"),
            Self::Era => write!(f, "era"),
            Self::Period => write!(f, "period"),
            Self::SubPeriod => write!(f, "subperiod"),
            Self::Epoch => write!(f, "epoch"),
            Self::Age => write!(f, "age"),
        }
    }
}

impl std::str::FromStr for Rank {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s
            .trim()
            .to_lowercase()
            .replace(['-', '_', ' '], "")
            .as_str()
        {
            "supereon" => Ok(Self::SuperEon),
            "eon" => Ok(Self::Eon),
            "era" => Ok(Self::Era),
            "period" => Ok(Self::Period),
            "subperiod" => Ok(Self::SubPeriod),
            "epoch" => Ok(Self::Epoch),
            "age" | "stage" => Ok(Self::Age),
            _ => Err(format!("{} is not a valid rank", s)),
        }
    }
}
