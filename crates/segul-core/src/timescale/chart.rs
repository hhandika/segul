//! Chart loading, validation, versions, and the cache.
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

use super::{Chart, Interval, Rank, SCHEMA_VERSION};
use crate::color::Rgb;

/// File name of the cached chart inside a cache folder.
pub const CACHE_FILE: &str = "ics-chart.json";

const BUNDLED: &str = include_str!("../../assets/timescale/ics-chart.json");

// Boundary ages are given to at most 4 decimals in Ma.
const TOLERANCE: f64 = 1e-6;

impl Chart {
    /// The chart bundled with this version of segul-core.
    pub fn bundled() -> Self {
        serde_json::from_str(BUNDLED).expect("Failed parsing the bundled timescale chart")
    }

    /// The bundled chart as JSON text.
    pub fn bundled_json() -> &'static str {
        BUNDLED
    }

    /// Parse and validate a chart from segul timescale JSON.
    pub fn from_json(json: &str) -> Result<Self> {
        let chart: Self = serde_json::from_str(json).context("Failed parsing timescale JSON")?;
        chart.validate()?;
        Ok(chart)
    }

    /// Read and validate a chart file.
    pub fn from_path(path: &Path) -> Result<Self> {
        let json = fs::read_to_string(path)
            .with_context(|| format!("Failed reading timescale file {}", path.display()))?;
        Self::from_json(&json)
    }

    /// Pretty-printed JSON.
    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).expect("Failed serializing timescale chart")
    }

    /// Data release version, such as `v2026-06.9`.
    pub fn version(&self) -> Result<ChartVersion> {
        ChartVersion::parse(&self.source.release)
    }

    /// Full citation for the chart, ready to copy.
    pub fn cite(&self) -> String {
        format!(
            "{} https://doi.org/{}. International Chronostratigraphic Chart v{} (data release {}), International Commission on Stratigraphy, {}. {}",
            self.citation.text.trim_end_matches('.').to_owned() + ".",
            self.citation.doi,
            self.source.chart_version,
            self.source.release,
            self.source.license,
            self.source.url
        )
    }

    /// Intervals of one rank, from youngest to oldest.
    pub fn intervals_of(&self, rank: Rank) -> Vec<&Interval> {
        let mut intervals: Vec<&Interval> =
            self.intervals.iter().filter(|i| i.rank == rank).collect();
        intervals.sort_by(|a, b| a.end_ma.total_cmp(&b.end_ma));
        intervals
    }

    /// The interval of `rank` that contains `age_ma`, if any.
    pub fn interval_at(&self, rank: Rank, age_ma: f64) -> Option<&Interval> {
        self.intervals
            .iter()
            .find(|i| i.rank == rank && i.contains(age_ma))
    }

    /// Look up an interval by id.
    pub fn interval(&self, id: &str) -> Option<&Interval> {
        self.intervals.iter().find(|i| i.id == id)
    }

    /// Age of the oldest boundary in Ma.
    pub fn oldest_ma(&self) -> f64 {
        self.intervals
            .iter()
            .map(|i| i.start_ma)
            .fold(0.0, f64::max)
    }

    /// Check that the chart is complete and consistent.
    ///
    /// Reports every problem found, one per line.
    pub fn validate(&self) -> Result<()> {
        let mut issues = Vec::new();
        if self.schema_version != SCHEMA_VERSION {
            issues.push(format!(
                "Unsupported schema version {} (expected {})",
                self.schema_version, SCHEMA_VERSION
            ));
        }
        if let Err(e) = ChartVersion::parse(&self.source.release) {
            issues.push(e.to_string());
        }
        for (field, value) in [
            ("chart version", &self.source.chart_version),
            ("license", &self.source.license),
            ("citation", &self.citation.text),
            ("citation DOI", &self.citation.doi),
        ] {
            if value.trim().is_empty() {
                issues.push(format!("Missing {}", field));
            }
        }
        self.validate_intervals(&mut issues);
        if issues.is_empty() {
            Ok(())
        } else {
            bail!("Invalid timescale chart:\n{}", issues.join("\n"))
        }
    }

    fn validate_intervals(&self, issues: &mut Vec<String>) {
        if self.intervals.is_empty() {
            issues.push("No intervals".to_string());
            return;
        }
        let mut ids = HashSet::new();
        for interval in &self.intervals {
            if !ids.insert(interval.id.as_str()) {
                issues.push(format!("Duplicate interval {}", interval.id));
            }
            if interval.name.trim().is_empty() {
                issues.push(format!("{} has no name", interval.id));
            }
            let ages_valid = interval.start_ma.is_finite()
                && interval.end_ma.is_finite()
                && interval.end_ma >= 0.0
                && interval.start_ma > interval.end_ma;
            if !ages_valid {
                issues.push(format!(
                    "{} has invalid ages ({} to {} Ma)",
                    interval.id, interval.start_ma, interval.end_ma
                ));
            }
            if Rgb::from_hex(&interval.color).is_err() || !interval.color.starts_with('#') {
                issues.push(format!(
                    "{} has an invalid color {}",
                    interval.id, interval.color
                ));
            }
        }
        let by_id: HashMap<&str, &Interval> =
            self.intervals.iter().map(|i| (i.id.as_str(), i)).collect();
        for interval in &self.intervals {
            let Some(parent_id) = &interval.parent else {
                continue;
            };
            match by_id.get(parent_id.as_str()) {
                None => issues.push(format!(
                    "{} has an unknown parent {}",
                    interval.id, parent_id
                )),
                Some(parent) => {
                    if parent.rank >= interval.rank {
                        issues.push(format!(
                            "{} ({}) is not finer than its parent {} ({})",
                            interval.id, interval.rank, parent.id, parent.rank
                        ));
                    }
                    if interval.start_ma > parent.start_ma + TOLERANCE
                        || interval.end_ma < parent.end_ma - TOLERANCE
                    {
                        issues.push(format!(
                            "{} lies outside its parent {}",
                            interval.id, parent.id
                        ));
                    }
                }
            }
        }
        for rank in Rank::main() {
            let intervals = self.intervals_of(*rank);
            if intervals.is_empty() {
                issues.push(format!("No {} intervals", rank));
                continue;
            }
            for pair in intervals.windows(2) {
                if pair[1].end_ma < pair[0].start_ma - TOLERANCE {
                    issues.push(format!("{} overlaps {}", pair[0].id, pair[1].id));
                }
            }
        }
        // Eons must cover the whole chart without gaps.
        let eons = self.intervals_of(Rank::Eon);
        if let Some(first) = eons.first()
            && first.end_ma.abs() > TOLERANCE
        {
            issues.push(format!("Eons start at {} Ma, not 0 Ma", first.end_ma));
        }
        for pair in eons.windows(2) {
            if (pair[1].end_ma - pair[0].start_ma).abs() > TOLERANCE {
                issues.push(format!("Gap between {} and {}", pair[0].id, pair[1].id));
            }
        }
    }
}

/// A chart data release, parsed from tags such as `v2026-06.9`.
///
/// Compares by year, month, then release number, so `v2026-06.10` is newer
/// than `v2026-06.9`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ChartVersion {
    pub year: u16,
    pub month: u8,
    pub patch: u32,
}

impl ChartVersion {
    /// Parse `vYYYY-MM.N`, `YYYY-MM.N`, `YYYY-MM`, or `YYYY/MM`.
    pub fn parse(tag: &str) -> Result<Self> {
        let invalid = || anyhow::anyhow!("Invalid chart version {}", tag);
        let text = tag.trim().trim_start_matches(['v', 'V']);
        let (edition, patch) = match text.split_once('.') {
            Some((edition, patch)) => (edition, patch.parse().map_err(|_| invalid())?),
            None => (text, 0),
        };
        let (year, month) = edition.split_once(['-', '/']).ok_or_else(invalid)?;
        let year: u16 = year.parse().map_err(|_| invalid())?;
        let month: u8 = month.parse().map_err(|_| invalid())?;
        if !(1..=12).contains(&month) {
            return Err(invalid());
        }
        Ok(Self { year, month, patch })
    }
}

impl std::fmt::Display for ChartVersion {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "v{}-{:02}.{}", self.year, self.month, self.patch)
    }
}

/// Which chart to use.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ChartMode {
    /// The newer of the cached and bundled charts.
    #[default]
    Auto,
    /// Always the bundled chart.
    Bundled,
    /// A chart file chosen by the user.
    File(PathBuf),
}

impl std::str::FromStr for ChartMode {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "auto" => Ok(Self::Auto),
            "bundled" => Ok(Self::Bundled),
            path => Ok(Self::File(PathBuf::from(path))),
        }
    }
}

/// Where a loaded chart came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChartOrigin {
    Bundled,
    Cached(PathBuf),
    File(PathBuf),
}

impl std::fmt::Display for ChartOrigin {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Self::Bundled => write!(f, "bundled"),
            Self::Cached(path) => write!(f, "downloaded ({})", path.display()),
            Self::File(path) => write!(f, "file ({})", path.display()),
        }
    }
}

/// A chart and where it came from.
#[derive(Debug, Clone)]
pub struct LoadedChart {
    pub chart: Chart,
    pub origin: ChartOrigin,
}

/// Load the chart for `mode`.
///
/// In auto mode, a valid cached chart in `cache_dir` is used when it is newer
/// than the bundled one. Invalid cache files are ignored.
pub fn resolve_chart(mode: &ChartMode, cache_dir: Option<&Path>) -> Result<LoadedChart> {
    match mode {
        ChartMode::File(path) => Ok(LoadedChart {
            chart: Chart::from_path(path)?,
            origin: ChartOrigin::File(path.to_path_buf()),
        }),
        ChartMode::Bundled => Ok(bundled()),
        ChartMode::Auto => {
            let bundled = bundled();
            let cached = cache_dir.and_then(|dir| {
                let path = dir.join(CACHE_FILE);
                match cached_chart(dir) {
                    Ok(Some(chart)) => Some((chart, path)),
                    Ok(None) => None,
                    Err(e) => {
                        log::warn!("Ignoring cached timescale chart: {}", e);
                        None
                    }
                }
            });
            match cached {
                Some((chart, path)) if is_newer(&chart, &bundled.chart) => Ok(LoadedChart {
                    chart,
                    origin: ChartOrigin::Cached(path),
                }),
                _ => Ok(bundled),
            }
        }
    }
}

/// The cached chart in `cache_dir`, or `None` if there is none.
pub fn cached_chart(cache_dir: &Path) -> Result<Option<Chart>> {
    let path = cache_dir.join(CACHE_FILE);
    if !path.is_file() {
        return Ok(None);
    }
    Chart::from_path(&path).map(Some)
}

/// Validate `chart` and write it to `cache_dir`, replacing any older copy.
///
/// Writes to a temporary file first, so a failed write never leaves a
/// broken cache behind.
pub fn save_cached_chart(chart: &Chart, cache_dir: &Path) -> Result<PathBuf> {
    chart.validate()?;
    fs::create_dir_all(cache_dir)
        .with_context(|| format!("Failed creating {}", cache_dir.display()))?;
    let path = cache_dir.join(CACHE_FILE);
    let temp = cache_dir.join(format!("{}.tmp", CACHE_FILE));
    fs::write(&temp, chart.to_json())
        .with_context(|| format!("Failed writing {}", temp.display()))?;
    fs::rename(&temp, &path).with_context(|| format!("Failed writing {}", path.display()))?;
    Ok(path)
}

fn bundled() -> LoadedChart {
    LoadedChart {
        chart: Chart::bundled(),
        origin: ChartOrigin::Bundled,
    }
}

fn is_newer(chart: &Chart, than: &Chart) -> bool {
    match (chart.version(), than.version()) {
        (Ok(a), Ok(b)) => a > b,
        _ => false,
    }
}

#[cfg(test)]
mod test {
    use tempfile::TempDir;

    use super::*;

    const DIR: &str = "../../tests/files/timescale";

    fn fixture(name: &str) -> String {
        fs::read_to_string(Path::new(DIR).join(name)).unwrap()
    }

    #[test]
    fn test_bundled_chart_is_valid() {
        let chart = Chart::bundled();
        chart.validate().unwrap();
        assert!(chart.oldest_ma() > 4500.0);
        assert_eq!(
            chart.interval_at(Rank::Epoch, 0.005).unwrap().name,
            "Holocene"
        );
        assert_eq!(
            chart.interval_at(Rank::Epoch, 0.0).unwrap().name,
            "Holocene"
        );
        assert_eq!(
            chart.interval_at(Rank::Period, 100.0).unwrap().name,
            "Cretaceous"
        );
        assert!(chart.cite().contains("10.18814/epiiugs/2025/025001"));
    }

    #[test]
    fn test_chart_version_order() {
        let a = ChartVersion::parse("v2026-06.9").unwrap();
        let b = ChartVersion::parse("v2026-06.10").unwrap();
        let c = ChartVersion::parse("2024/12").unwrap();
        assert!(b > a);
        assert!(a > c);
        assert_eq!(a.to_string(), "v2026-06.9");
        assert!(ChartVersion::parse("latest").is_err());
        assert!(ChartVersion::parse("v2026-13.1").is_err());
    }

    #[test]
    fn test_valid_fixture() {
        Chart::from_json(&fixture("valid.json")).unwrap();
    }

    #[test]
    fn test_invalid_fixtures() {
        let cases = [
            ("gap.json", "Gap between"),
            ("overlap.json", "overlaps"),
            ("bad_color.json", "invalid color"),
            ("no_citation.json", "Missing citation"),
        ];
        for (file, message) in cases {
            let err = Chart::from_json(&fixture(file)).unwrap_err().to_string();
            assert!(err.contains(message), "{}: {}", file, err);
        }
    }

    #[test]
    fn test_resolve_prefers_newer_cache() {
        let dir = TempDir::new().unwrap();
        let mut newer = Chart::bundled();
        let version = newer.version().unwrap();
        newer.source.release = format!(
            "v{}-{:02}.{}",
            version.year,
            version.month,
            version.patch + 1
        );
        save_cached_chart(&newer, dir.path()).unwrap();
        let loaded = resolve_chart(&ChartMode::Auto, Some(dir.path())).unwrap();
        assert!(matches!(loaded.origin, ChartOrigin::Cached(_)));
        let loaded = resolve_chart(&ChartMode::Bundled, Some(dir.path())).unwrap();
        assert_eq!(loaded.origin, ChartOrigin::Bundled);
    }

    #[test]
    fn test_resolve_ignores_broken_cache() {
        let dir = TempDir::new().unwrap();
        fs::write(dir.path().join(CACHE_FILE), "{").unwrap();
        let loaded = resolve_chart(&ChartMode::Auto, Some(dir.path())).unwrap();
        assert_eq!(loaded.origin, ChartOrigin::Bundled);
    }
}
