//! Interval colors for timescale bands.
//!
//! - [`TimescaleTheme::IcsAccessible`] (default): ICS colors, with lightness
//!   adjusted so neighboring intervals stay distinct with protanopia,
//!   deuteranopia, and tritanopia.
//! - [`TimescaleTheme::Ics`]: the official ICS colors, unchanged.
//! - [`TimescaleTheme::Greyscale`]: ICS lightness in grey, with the same
//!   neighbor contrast, for print.
//! - [`TimescaleTheme::Segul`]: the Okabe-Ito palette used across segul.
use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use super::{Chart, Rank};
use crate::color::{CvdKind, Lab, Palette, Rgb, best_text_on, delta_e, simulate_cvd};

/// Smallest color difference (CIE 1976) allowed between neighboring intervals.
pub const MIN_NEIGHBOR_DELTA: f64 = 10.0;

// Lightness limits, so labels stay readable on every fill.
const MIN_LIGHTNESS: f64 = 30.0;
const MAX_LIGHTNESS: f64 = 96.0;
const LIGHTNESS_STEP: f64 = 2.0;

// Color vision used to check neighbors: normal vision plus the three
// dichromacies.
const VISION: [Option<CvdKind>; 4] = [
    None,
    Some(CvdKind::Protanopia),
    Some(CvdKind::Deuteranopia),
    Some(CvdKind::Tritanopia),
];

/// Color themes for timescale bands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TimescaleTheme {
    /// ICS colors adjusted for color vision deficiencies.
    #[default]
    IcsAccessible,
    /// Official ICS colors.
    Ics,
    Greyscale,
    /// Okabe-Ito colors.
    Segul,
}

impl TimescaleTheme {
    pub fn all() -> &'static [Self] {
        &[Self::IcsAccessible, Self::Ics, Self::Greyscale, Self::Segul]
    }

    /// Name for menus.
    pub fn label(&self) -> &'static str {
        match self {
            Self::IcsAccessible => "ICS, colorblind friendly",
            Self::Ics => "ICS standard",
            Self::Greyscale => "Greyscale",
            Self::Segul => "SEGUL colorblind friendly",
        }
    }

    /// The next theme, wrapping around.
    pub fn next(&self) -> Self {
        let all = Self::all();
        let index = all.iter().position(|t| t == self).unwrap_or(0);
        all[(index + 1) % all.len()]
    }
}

impl std::fmt::Display for TimescaleTheme {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Self::IcsAccessible => write!(f, "ics-accessible"),
            Self::Ics => write!(f, "ics"),
            Self::Greyscale => write!(f, "greyscale"),
            Self::Segul => write!(f, "segul"),
        }
    }
}

impl std::str::FromStr for TimescaleTheme {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "ics-accessible" => Ok(Self::IcsAccessible),
            "ics" => Ok(Self::Ics),
            "greyscale" | "grayscale" => Ok(Self::Greyscale),
            "segul" => Ok(Self::Segul),
            _ => Err(format!("{} is not a valid timescale theme", s)),
        }
    }
}

/// Fill and label colors of one interval.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IntervalColor {
    pub fill: Rgb,
    pub text: Rgb,
}

/// Colors for every interval of a chart in one theme.
#[derive(Debug, Clone)]
pub struct ChartColors {
    colors: HashMap<String, IntervalColor>,
}

impl ChartColors {
    /// Compute colors for every interval in `chart`.
    pub fn new(chart: &Chart, theme: TimescaleTheme) -> Self {
        let mut colors = HashMap::new();
        for rank in Rank::all() {
            let intervals = chart.intervals_of(*rank);
            let ics: Vec<Rgb> = intervals
                .iter()
                .map(|i| Rgb::from_hex(&i.color).unwrap_or(Rgb::WHITE))
                .collect();
            let fills = match theme {
                TimescaleTheme::Ics => ics,
                TimescaleTheme::IcsAccessible => separate_neighbors(&ics),
                TimescaleTheme::Greyscale => {
                    let greys: Vec<Rgb> = ics
                        .iter()
                        .map(|c| {
                            let lab = Lab::from_rgb(*c);
                            Lab {
                                a: 0.0,
                                b: 0.0,
                                ..lab
                            }
                            .to_rgb()
                        })
                        .collect();
                    separate_neighbors(&greys)
                }
                TimescaleTheme::Segul => {
                    // Light tints keep labels readable; the cycle keeps
                    // neighbors on different hues.
                    Palette::OkabeIto
                        .colors(intervals.len())
                        .into_iter()
                        .map(|c| crate::color::blend(c, Rgb::WHITE, 0.75))
                        .collect()
                }
            };
            for (interval, fill) in intervals.iter().zip(fills) {
                colors.insert(
                    interval.id.clone(),
                    IntervalColor {
                        fill,
                        text: best_text_on(fill),
                    },
                );
            }
        }
        Self { colors }
    }

    /// Colors of the interval with `id`.
    pub fn get(&self, id: &str) -> Option<IntervalColor> {
        self.colors.get(id).copied()
    }
}

/// The smallest color difference between two colors across normal vision
/// and the three dichromacies.
pub fn min_vision_delta(a: Rgb, b: Rgb) -> f64 {
    VISION
        .iter()
        .map(|kind| match kind {
            None => delta_e(a, b),
            Some(kind) => delta_e(simulate_cvd(a, kind, 1.0), simulate_cvd(b, kind, 1.0)),
        })
        .fold(f64::INFINITY, f64::min)
}

// Walk intervals from youngest to oldest and move each one's lightness away
// from its younger neighbor until they differ enough. Hue and chroma stay,
// so the colors still read as the ICS colors.
fn separate_neighbors(colors: &[Rgb]) -> Vec<Rgb> {
    let mut adjusted: Vec<Rgb> = Vec::with_capacity(colors.len());
    for (i, color) in colors.iter().enumerate() {
        let lab = Lab::from_rgb(*color);
        let lab = lab.with_lightness(lab.l.clamp(MIN_LIGHTNESS, MAX_LIGHTNESS));
        let Some(previous) = i.checked_sub(1).map(|p| adjusted[p]) else {
            adjusted.push(lab.to_rgb());
            continue;
        };
        adjusted.push(push_apart(lab, previous));
    }
    adjusted
}

fn push_apart(lab: Lab, neighbor: Rgb) -> Rgb {
    let start = lab.to_rgb();
    if min_vision_delta(start, neighbor) >= MIN_NEIGHBOR_DELTA {
        return start;
    }
    let neighbor_l = Lab::from_rgb(neighbor).l;
    // Try moving away from the neighbor first, then the other way, and keep
    // the closest lightness that passes.
    let preferred = if lab.l >= neighbor_l { 1.0 } else { -1.0 };
    let mut best = (start, min_vision_delta(start, neighbor));
    for direction in [preferred, -preferred] {
        let mut l = lab.l;
        loop {
            l += direction * LIGHTNESS_STEP;
            if !(MIN_LIGHTNESS..=MAX_LIGHTNESS).contains(&l) {
                break;
            }
            let candidate = lab.with_lightness(l).to_rgb();
            let delta = min_vision_delta(candidate, neighbor);
            if delta >= MIN_NEIGHBOR_DELTA {
                return candidate;
            }
            if delta > best.1 {
                best = (candidate, delta);
            }
        }
    }
    best.0
}

#[cfg(test)]
mod test {
    use super::*;

    #[test]
    fn test_theme_names() {
        for theme in TimescaleTheme::all() {
            assert_eq!(theme.to_string().parse::<TimescaleTheme>().unwrap(), *theme);
        }
        assert_eq!(TimescaleTheme::Segul.next(), TimescaleTheme::IcsAccessible);
    }

    #[test]
    fn test_ics_theme_keeps_official_colors() {
        let chart = Chart::bundled();
        let colors = ChartColors::new(&chart, TimescaleTheme::Ics);
        let holocene = chart.interval("Holocene").unwrap();
        assert_eq!(
            colors.get("Holocene").unwrap().fill.to_hex(),
            holocene.color
        );
    }

    #[test]
    fn test_neighbors_stay_distinct() {
        let chart = Chart::bundled();
        for theme in [
            TimescaleTheme::IcsAccessible,
            TimescaleTheme::Greyscale,
            TimescaleTheme::Segul,
        ] {
            let colors = ChartColors::new(&chart, theme);
            for rank in Rank::all() {
                let intervals = chart.intervals_of(*rank);
                for pair in intervals.windows(2) {
                    let a = colors.get(&pair[0].id).unwrap().fill;
                    let b = colors.get(&pair[1].id).unwrap().fill;
                    let delta = if theme == TimescaleTheme::Greyscale {
                        delta_e(a, b)
                    } else {
                        min_vision_delta(a, b)
                    };
                    assert!(
                        delta >= MIN_NEIGHBOR_DELTA,
                        "{}: {} and {} differ by {:.1}",
                        theme,
                        pair[0].name,
                        pair[1].name,
                        delta
                    );
                }
            }
        }
    }
}
