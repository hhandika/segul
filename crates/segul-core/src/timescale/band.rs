//! Map tree ages to timescale intervals for drawing bands.
//!
//! Viewers draw one band row per rank beside the age axis. Ages in the tree
//! are converted to Ma with an [`AgeScale`], then each row lists the
//! intervals visible between the youngest and oldest age on screen.
use serde::{Deserialize, Serialize};

use super::theme::ChartColors;
use super::{Chart, Rank};
use crate::color::Rgb;

/// Units of node ages in a dated tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AgeUnit {
    Years,
    /// Thousands of years.
    Ka,
    /// Millions of years.
    #[default]
    Ma,
}

impl AgeUnit {
    pub fn all() -> &'static [Self] {
        &[Self::Ma, Self::Ka, Self::Years]
    }

    /// Ma per unit.
    pub fn to_ma(&self) -> f64 {
        match self {
            Self::Years => 1e-6,
            Self::Ka => 1e-3,
            Self::Ma => 1.0,
        }
    }

    /// Name for menus.
    pub fn label(&self) -> &'static str {
        match self {
            Self::Years => "Years",
            Self::Ka => "Thousand years (ka)",
            Self::Ma => "Million years (Ma)",
        }
    }
}

impl std::fmt::Display for AgeUnit {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Self::Years => write!(f, "years"),
            Self::Ka => write!(f, "ka"),
            Self::Ma => write!(f, "ma"),
        }
    }
}

impl std::str::FromStr for AgeUnit {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_lowercase().as_str() {
            "years" | "year" | "yr" => Ok(Self::Years),
            "ka" | "kyr" => Ok(Self::Ka),
            "ma" | "myr" => Ok(Self::Ma),
            _ => Err(format!("{} is not a valid age unit", s)),
        }
    }
}

/// Converts tree ages to Ma.
///
/// `tip_age_ma` is the age of the youngest tip, for trees whose tips are
/// all extinct.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct AgeScale {
    pub unit: AgeUnit,
    pub tip_age_ma: f64,
}

impl AgeScale {
    pub fn new(unit: AgeUnit, tip_age_ma: f64) -> Self {
        Self { unit, tip_age_ma }
    }

    /// Tree age to Ma.
    pub fn to_ma(&self, age: f64) -> f64 {
        age * self.unit.to_ma() + self.tip_age_ma
    }

    /// Ma to tree age.
    pub fn from_ma(&self, age_ma: f64) -> f64 {
        (age_ma - self.tip_age_ma) / self.unit.to_ma()
    }
}

/// Which ranks to show as band rows.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum RankSelection {
    /// The two finest ranks that fit the visible age range.
    #[default]
    Auto,
    /// The chosen ranks, shown coarse to fine.
    Ranks(Vec<Rank>),
}

impl RankSelection {
    /// The ranks to draw for an age range and width.
    ///
    /// `width` is in the same units as `min_width` (screen columns in the
    /// terminal, pixels in the GUI). Auto picks the finest rank whose
    /// visible intervals average at least `min_width`, plus the rank above.
    pub fn resolve(
        &self,
        chart: &Chart,
        young_ma: f64,
        old_ma: f64,
        width: f64,
        min_width: f64,
    ) -> Vec<Rank> {
        match self {
            Self::Ranks(ranks) => {
                let mut ranks = ranks.clone();
                ranks.sort();
                ranks.dedup();
                ranks
            }
            Self::Auto => auto_ranks(chart, young_ma, old_ma, width, min_width),
        }
    }

    /// Whether `rank` is shown. Always false for Auto.
    pub fn contains(&self, rank: Rank) -> bool {
        matches!(self, Self::Ranks(ranks) if ranks.contains(&rank))
    }

    /// Add or remove `rank`. Removing the last rank switches to Auto.
    pub fn toggle(&mut self, rank: Rank) {
        let mut ranks = match self {
            Self::Auto => Vec::new(),
            Self::Ranks(ranks) => ranks.clone(),
        };
        if let Some(index) = ranks.iter().position(|r| *r == rank) {
            ranks.remove(index);
        } else {
            ranks.push(rank);
            ranks.sort();
        }
        *self = if ranks.is_empty() {
            Self::Auto
        } else {
            Self::Ranks(ranks)
        };
    }
}

impl std::fmt::Display for RankSelection {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Self::Auto => write!(f, "auto"),
            Self::Ranks(ranks) => {
                let names: Vec<String> = ranks.iter().map(|r| r.to_string()).collect();
                write!(f, "{}", names.join(","))
            }
        }
    }
}

impl std::str::FromStr for RankSelection {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if s.trim() == "auto" {
            return Ok(Self::Auto);
        }
        let mut ranks = s
            .split(',')
            .filter(|r| !r.trim().is_empty())
            .map(str::parse)
            .collect::<Result<Vec<Rank>, _>>()?;
        if ranks.is_empty() {
            return Err("No ranks given".to_string());
        }
        ranks.sort();
        ranks.dedup();
        Ok(Self::Ranks(ranks))
    }
}

/// One interval cell in a band row, clipped to the visible ages.
#[derive(Debug, Clone, PartialEq)]
pub struct Band {
    pub rank: Rank,
    pub id: String,
    pub name: String,
    /// Younger visible edge in Ma.
    pub young_ma: f64,
    /// Older visible edge in Ma.
    pub old_ma: f64,
    pub fill: Rgb,
    pub text: Rgb,
}

/// Intervals of `rank` visible between `young_ma` and `old_ma`, youngest first.
pub fn bands(
    chart: &Chart,
    colors: &ChartColors,
    rank: Rank,
    young_ma: f64,
    old_ma: f64,
) -> Vec<Band> {
    let (young_ma, old_ma) = ordered(young_ma, old_ma);
    chart
        .intervals_of(rank)
        .into_iter()
        .filter(|i| i.start_ma > young_ma && i.end_ma < old_ma)
        .map(|i| {
            let color = colors.get(&i.id);
            Band {
                rank,
                id: i.id.clone(),
                name: i.name.clone(),
                young_ma: i.end_ma.max(young_ma),
                old_ma: i.start_ma.min(old_ma),
                fill: color.map_or(Rgb::WHITE, |c| c.fill),
                text: color.map_or(Rgb::BLACK, |c| c.text),
            }
        })
        .collect()
}

/// `name` shortened to fit `max_chars`: the full name, then a prefix ending
/// in a period, then the first letter, then nothing.
pub fn fit_label(name: &str, max_chars: usize) -> String {
    let count = name.chars().count();
    if count <= max_chars {
        return name.to_string();
    }
    match max_chars {
        0 => String::new(),
        1 => name.chars().take(1).collect(),
        n => {
            let mut short: String = name.chars().take(n - 1).collect();
            short = short.trim_end().to_string();
            short.push('.');
            short
        }
    }
}

fn auto_ranks(chart: &Chart, young_ma: f64, old_ma: f64, width: f64, min_width: f64) -> Vec<Rank> {
    let (young_ma, old_ma) = ordered(young_ma, old_ma);
    if old_ma <= young_ma || width <= 0.0 {
        return vec![Rank::Epoch];
    }
    let count = |rank: Rank| {
        chart
            .intervals_of(rank)
            .into_iter()
            .filter(|i| i.start_ma > young_ma && i.end_ma < old_ma)
            .count()
    };
    fitting_ranks(count, width, min_width)
}

/// The finest main rank whose `count` intervals average at least `min_width`
/// of `width`, after the rank above it.
pub(crate) fn fitting_ranks(
    count: impl Fn(Rank) -> usize,
    width: f64,
    min_width: f64,
) -> Vec<Rank> {
    let fits = |rank: Rank| {
        let count = count(rank);
        count > 0 && width / count as f64 >= min_width
    };
    let main = Rank::main();
    let finest = main.iter().rposition(|r| fits(*r)).unwrap_or(0);
    let mut ranks = vec![main[finest]];
    if finest > 0 {
        ranks.insert(0, main[finest - 1]);
    }
    ranks
}

fn ordered(a: f64, b: f64) -> (f64, f64) {
    if a <= b { (a, b) } else { (b, a) }
}

#[cfg(test)]
mod test {
    use super::*;
    use crate::timescale::theme::TimescaleTheme;

    #[test]
    fn test_age_scale() {
        let scale = AgeScale::new(AgeUnit::Ka, 2.0);
        assert_eq!(scale.to_ma(500.0), 2.5);
        assert_eq!(scale.from_ma(2.5), 500.0);
        assert_eq!(AgeScale::default().to_ma(5.0), 5.0);
    }

    #[test]
    fn test_bands_are_clipped() {
        let chart = Chart::bundled();
        let colors = ChartColors::new(&chart, TimescaleTheme::default());
        let rows = bands(&chart, &colors, Rank::Epoch, 0.0, 10.0);
        let names: Vec<&str> = rows.iter().map(|b| b.name.as_str()).collect();
        assert_eq!(names, ["Holocene", "Pleistocene", "Pliocene", "Miocene"]);
        let miocene = rows.last().unwrap();
        assert_eq!(miocene.old_ma, 10.0);
        assert!(miocene.young_ma > 5.0);
    }

    #[test]
    fn test_rank_selection() {
        let chart = Chart::bundled();
        let selection: RankSelection = "age,epoch".parse().unwrap();
        assert_eq!(
            selection.resolve(&chart, 0.0, 10.0, 80.0, 4.0),
            [Rank::Epoch, Rank::Age]
        );
        // A rank outside the visible range simply has no bands.
        let colors = ChartColors::new(&chart, TimescaleTheme::default());
        assert!(bands(&chart, &colors, Rank::SubPeriod, 0.0, 10.0).is_empty());

        let mut selection = RankSelection::Auto;
        selection.toggle(Rank::Period);
        assert!(selection.contains(Rank::Period));
        selection.toggle(Rank::Period);
        assert_eq!(selection, RankSelection::Auto);
        assert!("".parse::<RankSelection>().is_err());
    }

    #[test]
    fn test_auto_ranks() {
        let chart = Chart::bundled();
        // A narrow view of 10 Myr fits epochs but not ages.
        let ranks = RankSelection::Auto.resolve(&chart, 0.0, 10.0, 40.0, 6.0);
        assert_eq!(ranks, [Rank::Period, Rank::Epoch]);
        // The whole chart in a few columns only fits eons.
        let ranks = RankSelection::Auto.resolve(&chart, 0.0, 4567.0, 20.0, 6.0);
        assert_eq!(ranks, [Rank::Eon]);
    }

    #[test]
    fn test_fit_label() {
        assert_eq!(fit_label("Holocene", 10), "Holocene");
        assert_eq!(fit_label("Holocene", 4), "Hol.");
        assert_eq!(fit_label("Holocene", 1), "H");
        assert_eq!(fit_label("Holocene", 0), "");
    }
}
