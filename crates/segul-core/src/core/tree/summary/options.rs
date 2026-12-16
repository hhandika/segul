//! Options of a tree summary.

use std::fmt;
use std::path::PathBuf;
use std::str::FromStr;

use anyhow::{Result, bail};

use crate::core::tree::estimate::RootingMethod;
use crate::parser::tree::TreeOutputFmt;
use crate::writer::tree::TreeWriteOptions;

/// Summary tree construction method.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum SummaryMethod {
    /// Maximum Clade Credibility tree (default).
    #[default]
    Mcc,
    /// Majority-rule consensus tree.
    Mrc,
    /// Extended (greedy) majority-rule consensus tree.
    Mre,
    /// Strict consensus tree (100% clade agreement).
    Strict,
    /// Maximum A Posteriori topology tree.
    Map,
    /// Map support and node summaries onto a user-supplied target tree.
    Target,
}

impl SummaryMethod {
    /// Canonical lowercase identifier recorded in `report.json`.
    pub fn canonical_str(self) -> &'static str {
        match self {
            Self::Mcc => "mcc",
            Self::Mrc => "mrc",
            Self::Mre => "mre",
            Self::Strict => "strict",
            Self::Map => "map",
            Self::Target => "target",
        }
    }
}

impl fmt::Display for SummaryMethod {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.canonical_str())
    }
}

impl FromStr for SummaryMethod {
    type Err = String;

    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "mcc" => Ok(Self::Mcc),
            "mrc" => Ok(Self::Mrc),
            "mre" => Ok(Self::Mre),
            "strict" => Ok(Self::Strict),
            "map" => Ok(Self::Map),
            "target" => Ok(Self::Target),
            _ => Err(format!("'{}' is not a valid tree summary method", s)),
        }
    }
}

/// Strategy for summarizing branch lengths and node heights onto the summary tree.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum BranchLengthStrategy {
    /// Mean branch length for unrooted trees. Rooted trees take lengths from
    /// mean node heights, as TreeAnnotator does, so time trees stay
    /// ultrametric.
    #[default]
    Mean,
    /// Median branch length for unrooted trees, or lengths from median node
    /// heights for rooted trees.
    Median,
    /// Common Ancestor (CA) node heights for rooted trees, guaranteeing non-negative branches.
    CommonAncestor,
    /// Keep original branch lengths from the selected MCC, MAP, or target tree.
    Keep,
    /// Strip branch lengths from the summary tree.
    None,
}

impl BranchLengthStrategy {
    pub fn canonical_str(self) -> &'static str {
        match self {
            Self::Mean => "mean",
            Self::Median => "median",
            Self::CommonAncestor => "ca",
            Self::Keep => "keep",
            Self::None => "none",
        }
    }
}

impl fmt::Display for BranchLengthStrategy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.canonical_str())
    }
}

impl FromStr for BranchLengthStrategy {
    type Err = String;

    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "mean" => Ok(Self::Mean),
            "median" => Ok(Self::Median),
            "ca" | "common-ancestor" | "common_ancestor" => Ok(Self::CommonAncestor),
            "keep" => Ok(Self::Keep),
            "none" => Ok(Self::None),
            _ => Err(format!("'{}' is not a valid branch length strategy", s)),
        }
    }
}

/// Format for node support values.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum SupportFormat {
    /// Proportions in `[0.0, 1.0]` (default).
    #[default]
    Proportion,
    /// Percentages in `[0.0, 100.0]`.
    Percent,
}

impl SupportFormat {
    pub fn canonical_str(self) -> &'static str {
        match self {
            Self::Proportion => "proportion",
            Self::Percent => "percent",
        }
    }
}

impl fmt::Display for SupportFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.canonical_str())
    }
}

impl FromStr for SupportFormat {
    type Err = String;

    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "proportion" | "prob" => Ok(Self::Proportion),
            "percent" | "pct" => Ok(Self::Percent),
            _ => Err(format!("'{}' is not a valid support format", s)),
        }
    }
}

/// Where support values are written on the summary tree.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum SupportPlacement {
    /// Annotation-only for NEXUS/PhyloXML, both for Newick/eNewick/NeXML (default).
    #[default]
    Auto,
    /// Write support inside `[&posterior=...]` / `[&support=...]` annotations only.
    Annotation,
    /// Write support as internal node labels only.
    Label,
    /// Write support both as internal node labels and inside annotations.
    Both,
}

impl SupportPlacement {
    pub fn canonical_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Annotation => "annotation",
            Self::Label => "label",
            Self::Both => "both",
        }
    }
}

impl fmt::Display for SupportPlacement {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.canonical_str())
    }
}

impl FromStr for SupportPlacement {
    type Err = String;

    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "auto" => Ok(Self::Auto),
            "annotation" => Ok(Self::Annotation),
            "label" => Ok(Self::Label),
            "both" => Ok(Self::Both),
            _ => Err(format!("'{}' is not a valid support placement", s)),
        }
    }
}

/// Controls whether input trees are interpreted as rooted clades or unrooted bipartitions.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum RootedMode {
    /// Detect from the first retained tree (`[&R]`/`[&U]` or root degree).
    #[default]
    Auto,
    /// Treat all input trees as rooted.
    Rooted,
    /// Treat all input trees as unrooted bipartitions.
    Unrooted,
}

impl RootedMode {
    pub fn canonical_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Rooted => "rooted",
            Self::Unrooted => "unrooted",
        }
    }
}

impl fmt::Display for RootedMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.canonical_str())
    }
}

impl FromStr for RootedMode {
    type Err = String;

    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "auto" => Ok(Self::Auto),
            "rooted" => Ok(Self::Rooted),
            "unrooted" => Ok(Self::Unrooted),
            _ => Err(format!("'{}' is not a valid rooted mode", s)),
        }
    }
}

/// Scoring objective used to rank candidate trees in MCC selection.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum MccScoring {
    /// Maximize sum of log clade probabilities (default, matches TreeAnnotator).
    #[default]
    LogProduct,
    /// Maximize sum of clade probabilities.
    Sum,
}

impl MccScoring {
    pub fn canonical_str(self) -> &'static str {
        match self {
            Self::LogProduct => "log-product",
            Self::Sum => "sum",
        }
    }
}

impl fmt::Display for MccScoring {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.canonical_str())
    }
}

impl FromStr for MccScoring {
    type Err = String;

    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "log-product" | "log_product" | "log" | "product" => Ok(Self::LogProduct),
            "sum" => Ok(Self::Sum),
            _ => Err(format!("'{}' is not a valid MCC scoring mode", s)),
        }
    }
}

/// Per-file burn-in specification (fixed tree count or percentage/fraction).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum BurninSpec {
    Count(usize),
    Fraction(f64),
}

impl Default for BurninSpec {
    fn default() -> Self {
        Self::Count(0)
    }
}

impl fmt::Display for BurninSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Count(n) => write!(f, "{n}"),
            Self::Fraction(frac) => write!(f, "{}%", frac * 100.0),
        }
    }
}

impl FromStr for BurninSpec {
    type Err = String;

    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        let trimmed = s.trim();
        if let Some(pct_str) = trimmed.strip_suffix('%') {
            let pct: f64 = pct_str
                .trim()
                .parse()
                .map_err(|_| format!("Invalid burn-in percentage '{}'", s))?;
            if !(0.0..100.0).contains(&pct) {
                return Err(format!(
                    "Burn-in percentage must be in [0%, 100%), got {}",
                    s
                ));
            }
            return Ok(Self::Fraction(pct / 100.0));
        }
        if let Ok(n) = trimmed.parse::<usize>() {
            return Ok(Self::Count(n));
        }
        if let Ok(frac) = trimmed.parse::<f64>()
            && (0.0..1.0).contains(&frac)
        {
            return Ok(Self::Fraction(frac));
        }
        Err(format!(
            "Invalid burn-in '{}': use a non-negative integer count, a percentage like '10%', or a fraction in [0, 1)",
            s
        ))
    }
}

/// Per-file tree subsampling applied after burn-in.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum TreeSubsample {
    /// Keep every retained tree.
    #[default]
    None,
    /// Keep every `n`-th retained tree, starting with the first.
    Every(usize),
    /// Keep up to `n` evenly spaced retained trees.
    Count(usize),
}

impl TreeSubsample {
    /// Canonical identifier recorded in `report.json` (`none`, `thin:<n>`, `sample:<n>`).
    pub fn canonical_string(self) -> String {
        match self {
            Self::None => "none".to_string(),
            Self::Every(n) => format!("thin:{n}"),
            Self::Count(n) => format!("sample:{n}"),
        }
    }

    /// Fail when the interval or count is zero.
    pub fn validate(self) -> Result<()> {
        match self {
            Self::Every(0) => bail!("Thinning interval must be at least 1"),
            Self::Count(0) => bail!("Sample size must be at least 1"),
            _ => Ok(()),
        }
    }

    /// Number of trees kept out of `retained` trees.
    pub fn kept_count(self, retained: usize) -> usize {
        match self {
            Self::None => retained,
            Self::Every(n) => retained.div_ceil(n.max(1)),
            Self::Count(n) => n.min(retained),
        }
    }

    /// Whether the tree at zero-based `index` among `retained` trees is kept.
    pub fn keeps(self, index: usize, retained: usize) -> bool {
        match self {
            Self::None => true,
            Self::Every(n) => index.is_multiple_of(n.max(1)),
            Self::Count(n) if n >= retained => true,
            Self::Count(n) => {
                // Kept indices are floor(i * retained / n) for i in 0..n.
                let (idx, total, n) = (index as u128, retained as u128, n as u128);
                let i = (idx * n).div_ceil(total);
                i < n && i * total / n == idx
            }
        }
    }
}

impl FromStr for TreeSubsample {
    type Err = String;

    /// Parse the canonical form written by [`TreeSubsample::canonical_string`].
    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        let trimmed = s.trim();
        if trimmed.is_empty() || trimmed == "none" {
            return Ok(Self::None);
        }
        let parsed = match trimmed.split_once(':') {
            Some(("thin", n)) => n.trim().parse().ok().map(Self::Every),
            Some(("sample", n)) => n.trim().parse().ok().map(Self::Count),
            _ => None,
        };
        parsed.ok_or_else(|| {
            format!(
                "Invalid subsample '{}': use 'none', 'thin:<n>', or 'sample:<n>'",
                s
            )
        })
    }
}

impl fmt::Display for TreeSubsample {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::None => write!(f, "none"),
            Self::Every(n) => write!(f, "every {n} trees"),
            Self::Count(n) => write!(f, "{n} evenly spaced trees"),
        }
    }
}

/// Configuration options for [`summarize_trees`] and [`TreeSummarization`].
#[derive(Debug, Clone)]
pub struct TreeSummaryOptions {
    pub method: SummaryMethod,
    pub target_tree: Option<PathBuf>,
    pub burnin: BurninSpec,
    /// Minimum clade frequency threshold; `None` defaults to `0.5` for MRC, `1.0` for Strict, and `0.0` for MRE.
    pub min_clade_prob: Option<f64>,
    pub rooted_mode: RootedMode,
    pub mcc_scoring: MccScoring,
    pub branch_lengths: BranchLengthStrategy,
    pub support_format: SupportFormat,
    pub support_placement: SupportPlacement,
    pub hpd_level: f64,
    pub summarize_annotations: bool,
    pub allow_partial_taxa: bool,
    pub rooting: RootingMethod,
    pub output_fmt: TreeOutputFmt,
    pub write_opts: TreeWriteOptions,
}

impl TreeSummaryOptions {
    /// Return the resolved minimum clade probability for the configured `method`.
    pub fn effective_min_clade_prob(&self) -> f64 {
        self.min_clade_prob.unwrap_or(match self.method {
            SummaryMethod::Strict => 1.0,
            SummaryMethod::Mrc => 0.5,
            SummaryMethod::Mre
            | SummaryMethod::Mcc
            | SummaryMethod::Map
            | SummaryMethod::Target => 0.0,
        })
    }
}

impl Default for TreeSummaryOptions {
    fn default() -> Self {
        Self {
            method: SummaryMethod::Mcc,
            target_tree: None,
            burnin: BurninSpec::Count(0),
            min_clade_prob: None,
            rooted_mode: RootedMode::Auto,
            mcc_scoring: MccScoring::LogProduct,
            branch_lengths: BranchLengthStrategy::Mean,
            support_format: SupportFormat::Proportion,
            support_placement: SupportPlacement::Auto,
            hpd_level: 0.95,
            summarize_annotations: true,
            allow_partial_taxa: false,
            rooting: RootingMethod::None,
            output_fmt: TreeOutputFmt::Newick,
            write_opts: TreeWriteOptions::default(),
        }
    }
}
