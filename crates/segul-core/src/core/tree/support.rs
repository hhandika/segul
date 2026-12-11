//! Sort branch support into strong and weak classes, for viewers that mark
//! internal nodes with filled or open symbols.
//!
//! Cutoffs come from common presets (standard bootstrap, UFboot2, posterior
//! probabilities, SH-aLRT with UFboot) or custom ranges. Values below the
//! weak cutoff get no class. IQ-TREE labels with several values, such as
//! `82.1/0.97/99` (SH-aLRT/aBayes/UFboot) or `99/45.2/38.1` (support, gCF,
//! and sCF), are split into named [`SupportParts`], and each preset reads
//! its own value.
//!
//! # Example
//!
//! ```
//! use segul_core::core::tree::support::{SupportClass, SupportClassifier, SupportScheme};
//! use segul_core::parser::tree::parse_tree_str;
//!
//! let tree = parse_tree_str("((A,B)98,(C,D)60,(E,F)20);").unwrap();
//! let classifier = SupportClassifier::new(SupportScheme::Bootstrap, &tree);
//! let classes: Vec<_> = tree
//!     .preorder()
//!     .filter(|&id| !tree.is_leaf(id) && !tree.is_root(id))
//!     .map(|id| classifier.classify(&tree, id))
//!     .collect();
//! assert_eq!(classes, [Some(SupportClass::Strong), Some(SupportClass::Weak), None]);
//! ```

use std::fmt;
use std::str::FromStr;

use anyhow::{Result, anyhow, bail};

pub use crate::parser::tree::SupportSource;
use crate::parser::tree::model::parse_support_parts;
use crate::parser::tree::{NodeId, Tree, annotation_number, split_entries};

// SH-aLRT and UFboot cutoffs for reliable clades, from the IQ-TREE manual.
const ALRT_CUTOFF: f64 = 80.0;
const UFBOOT_CUTOFF: f64 = 95.0;

/// Support class of an internal node.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SupportClass {
    /// At or above the strong cutoff.
    Strong,
    /// At or above the weak cutoff, below the strong one.
    Weak,
}

/// Cutoffs that sort support values into classes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SupportScheme {
    /// Standard bootstrap: strong at 70 or more, weak at 50 or more.
    Bootstrap,
    /// Ultrafast bootstrap (UFboot2): strong at 95 or more, weak at 70 or
    /// more.
    UfBoot,
    /// Posterior probabilities: strong at 0.95 or more, weak at 0.5 or more.
    Posterior,
    /// IQ-TREE `SH-aLRT/UFboot` labels: strong when SH-aLRT is 80 or more
    /// and UFboot 95 or more, weak when only one passes.
    AlrtUfBoot,
    /// Custom cutoffs, compared with values as they are in the tree.
    Custom { weak: f64, strong: f64 },
}

impl SupportScheme {
    /// Presets in menu order.
    pub const PRESETS: [SupportScheme; 4] = [
        SupportScheme::Bootstrap,
        SupportScheme::UfBoot,
        SupportScheme::Posterior,
        SupportScheme::AlrtUfBoot,
    ];

    /// Custom cutoffs, checked so weak is not above strong.
    pub fn custom(weak: f64, strong: f64) -> Result<Self> {
        if !weak.is_finite() || !strong.is_finite() {
            bail!("Cutoffs must be numbers");
        }
        if weak > strong {
            bail!("Weak cutoff must not be above the strong cutoff");
        }
        Ok(Self::Custom { weak, strong })
    }

    /// Short name for viewers.
    pub fn label(&self) -> &'static str {
        match self {
            Self::Bootstrap => "Bootstrap",
            Self::UfBoot => "UFboot",
            Self::Posterior => "Posterior",
            Self::AlrtUfBoot => "SH-aLRT/UFboot",
            Self::Custom { .. } => "Custom",
        }
    }

    /// Weak and strong cutoffs, or `None` for SH-aLRT with UFboot, which
    /// compares two values.
    pub fn cutoffs(&self) -> Option<(f64, f64)> {
        match self {
            Self::Bootstrap => Some((50.0, 70.0)),
            Self::UfBoot => Some((70.0, UFBOOT_CUTOFF)),
            Self::Posterior => Some((0.5, 0.95)),
            Self::AlrtUfBoot => None,
            Self::Custom { weak, strong } => Some((*weak, *strong)),
        }
    }

    /// Ranges of each class for legends, such as `≥70` and `50–70`.
    pub fn cutoff_text(&self) -> Vec<(SupportClass, String)> {
        match self.cutoffs() {
            Some((weak, strong)) => vec![
                (SupportClass::Strong, format!("≥{}", number(strong))),
                (
                    SupportClass::Weak,
                    format!("{}–{}", number(weak), number(strong)),
                ),
            ],
            None => vec![
                (
                    SupportClass::Strong,
                    format!("≥{}/≥{}", number(ALRT_CUTOFF), number(UFBOOT_CUTOFF)),
                ),
                (SupportClass::Weak, String::from("one of both")),
            ],
        }
    }

    /// Class of `values` from one node. Percentage presets scale fractions
    /// up, and posterior probabilities scale percentages down, so presets
    /// work on either scale. Single-value presets use the last value, the
    /// UFboot value in `SH-aLRT/UFboot` labels.
    pub fn classify_values(&self, values: &[f64], is_fraction: bool) -> Option<SupportClass> {
        let last = *values.last()?;
        let scale = |v: f64| match (self, is_fraction) {
            (Self::Custom { .. }, _) => v,
            (Self::Posterior, false) => v / 100.0,
            (Self::Posterior, true) => v,
            (_, true) => v * 100.0,
            (_, false) => v,
        };
        match self.cutoffs() {
            Some((weak, strong)) => classify(scale(last), weak, strong),
            None if values.len() < 2 => Self::UfBoot.classify_values(values, is_fraction),
            None => {
                let alrt = scale(values[0]) >= ALRT_CUTOFF;
                let ufboot = scale(last) >= UFBOOT_CUTOFF;
                match (alrt, ufboot) {
                    (true, true) => Some(SupportClass::Strong),
                    (false, false) => None,
                    _ => Some(SupportClass::Weak),
                }
            }
        }
    }
}

impl fmt::Display for SupportScheme {
    /// The text [`FromStr`] reads back.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Bootstrap => f.write_str("bootstrap"),
            Self::UfBoot => f.write_str("ufboot"),
            Self::Posterior => f.write_str("posterior"),
            Self::AlrtUfBoot => f.write_str("alrt-ufboot"),
            Self::Custom { weak, strong } => write!(f, "{},{}", number(*weak), number(*strong)),
        }
    }
}

impl FromStr for SupportScheme {
    type Err = anyhow::Error;

    /// A preset name, or custom cutoffs as `WEAK,STRONG`, such as `50,70`.
    fn from_str(s: &str) -> Result<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "bootstrap" => Ok(Self::Bootstrap),
            "ufboot" | "ufboot2" => Ok(Self::UfBoot),
            "posterior" => Ok(Self::Posterior),
            "alrt-ufboot" | "sh-alrt-ufboot" => Ok(Self::AlrtUfBoot),
            text => {
                let (weak, strong) = text
                    .split_once(',')
                    .ok_or_else(|| anyhow!("Invalid support scheme: {s}"))?;
                let parse = |v: &str| {
                    v.trim()
                        .parse::<f64>()
                        .map_err(|_| anyhow!("Invalid support cutoff: {v}"))
                };
                Self::custom(parse(weak)?, parse(strong)?)
            }
        }
    }
}

/// The values in a tree's support labels, such as IQ-TREE `82.1/99`, with
/// names guessed from how many there are and their ranges.
///
/// | Values | Names |
/// |---|---|
/// | 1 | `Support` |
/// | 2 | `SH-aLRT`, `UFboot` |
/// | 3, middle from 0 to 1 | `SH-aLRT`, `aBayes`, `UFboot` |
/// | 3, otherwise | `Support`, `gCF`, `sCF` |
/// | 4 | `SH-aLRT`, `UFboot`, `gCF`, `sCF` |
/// | more | `Value 1`, `Value 2`, ... |
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SupportParts {
    names: Vec<String>,
    // Per part, whether every value is between 0 and 1.
    fractions: Vec<bool>,
}

impl SupportParts {
    /// Reads the values of every internal node. Nodes with fewer values
    /// line up from the left, and missing values such as `NA` keep their
    /// place.
    pub fn detect(tree: &Tree) -> Self {
        let nodes: Vec<Vec<Option<f64>>> = tree
            .preorder()
            .map(|id| node_support_parts(tree, id))
            .filter(|v| !v.is_empty())
            .collect();
        let count = nodes.iter().map(Vec::len).max().unwrap_or(0);
        let fractions: Vec<bool> = (0..count)
            .map(|i| {
                let mut values = nodes
                    .iter()
                    .filter_map(|v| v.get(i).copied().flatten())
                    .peekable();
                values.peek().is_some() && values.all(|v| (0.0..=1.0).contains(&v))
            })
            .collect();
        let names = guess_names(&fractions);
        Self { names, fractions }
    }

    /// The same values with `names` in place of the guessed ones. Missing
    /// or empty names keep the guess, and extra ones are ignored.
    pub fn with_names(mut self, names: &[String]) -> Self {
        for (name, given) in self.names.iter_mut().zip(names) {
            let given = given.trim();
            if !given.is_empty() {
                *name = given.to_string();
            }
        }
        self
    }

    pub fn names(&self) -> &[String] {
        &self.names
    }

    /// Values per label.
    pub fn len(&self) -> usize {
        self.names.len()
    }

    pub fn is_empty(&self) -> bool {
        self.names.is_empty()
    }

    /// Index of the value named `name`, ignoring case.
    pub fn index_of(&self, name: &str) -> Option<usize> {
        self.names.iter().position(|n| n.eq_ignore_ascii_case(name))
    }

    /// Index of the value read when none is chosen: UFboot, or else the
    /// first.
    pub fn default_part(&self) -> usize {
        self.index_of("UFboot").unwrap_or(0)
    }

    /// Whether every value of part `index` is between 0 and 1.
    pub fn is_fraction(&self, index: usize) -> bool {
        self.fractions.get(index).copied().unwrap_or(false)
    }
}

fn guess_names(fractions: &[bool]) -> Vec<String> {
    let names: &[&str] = match fractions {
        [_] => &["Support"],
        [_, _] => &["SH-aLRT", "UFboot"],
        [_, true, _] => &["SH-aLRT", "aBayes", "UFboot"],
        [_, _, _] => &["Support", "gCF", "sCF"],
        [_, _, _, _] => &["SH-aLRT", "UFboot", "gCF", "sCF"],
        _ => {
            return (1..=fractions.len())
                .map(|i| format!("Value {i}"))
                .collect();
        }
    };
    names.iter().map(|n| n.to_string()).collect()
}

/// A scheme with the support values of one tree, read once. Presets pick
/// their value by name, so they read UFboot in `SH-aLRT/UFboot` labels and
/// the first value in concordance labels.
#[derive(Debug, Clone, PartialEq)]
pub struct SupportClassifier {
    pub scheme: SupportScheme,
    parts: SupportParts,
    // Value custom cutoffs compare.
    part: usize,
}

impl SupportClassifier {
    pub fn new(scheme: SupportScheme, tree: &Tree) -> Self {
        Self::with_parts(scheme, SupportParts::detect(tree))
    }

    /// A classifier for values already read, such as with renamed parts.
    pub fn with_parts(scheme: SupportScheme, parts: SupportParts) -> Self {
        Self {
            scheme,
            parts,
            part: 0,
        }
    }

    /// Custom cutoffs compare value `index`; out of range values use the
    /// first.
    pub fn with_part(mut self, index: usize) -> Self {
        self.part = if index < self.parts.len() { index } else { 0 };
        self
    }

    pub fn parts(&self) -> &SupportParts {
        &self.parts
    }

    /// Index of the value the scheme reads; for SH-aLRT with UFboot, the
    /// UFboot value.
    pub fn part(&self) -> usize {
        let parts = &self.parts;
        let last = parts.len().saturating_sub(1);
        match self.scheme {
            SupportScheme::Bootstrap => parts.index_of("Support").unwrap_or(0),
            SupportScheme::UfBoot | SupportScheme::AlrtUfBoot => {
                parts.index_of("UFboot").unwrap_or(last)
            }
            SupportScheme::Posterior => parts.index_of("aBayes").unwrap_or(0),
            SupportScheme::Custom { .. } => self.part,
        }
    }

    /// Name of the value the scheme reads, such as `UFboot`, or both names
    /// for SH-aLRT with UFboot.
    pub fn part_name(&self) -> String {
        if let Some((alrt, ufboot)) = self.alrt_ufboot() {
            return format!("{}/{}", self.parts.names[alrt], self.parts.names[ufboot]);
        }
        self.parts
            .names()
            .get(self.part())
            .cloned()
            .unwrap_or_default()
    }

    // SH-aLRT and UFboot value indices, when the scheme compares both and
    // the tree has both.
    fn alrt_ufboot(&self) -> Option<(usize, usize)> {
        if self.scheme != SupportScheme::AlrtUfBoot {
            return None;
        }
        Some((
            self.parts.index_of("SH-aLRT")?,
            self.parts.index_of("UFboot")?,
        ))
    }

    /// Class of internal node `id`. Tips, the root, nodes without support,
    /// and values below the weak cutoff have none.
    pub fn classify(&self, tree: &Tree, id: NodeId) -> Option<SupportClass> {
        let values = node_support_parts(tree, id);
        let value_at = |i: usize| values.get(i).copied().flatten();
        if let Some((alrt, ufboot)) = self.alrt_ufboot()
            && let (Some(a), Some(u)) = (value_at(alrt), value_at(ufboot))
        {
            let scale = |v: f64, i: usize| {
                if self.parts.is_fraction(i) {
                    v * 100.0
                } else {
                    v
                }
            };
            return match (
                scale(a, alrt) >= ALRT_CUTOFF,
                scale(u, ufboot) >= UFBOOT_CUTOFF,
            ) {
                (true, true) => Some(SupportClass::Strong),
                (false, false) => None,
                _ => Some(SupportClass::Weak),
            };
        }
        let part = self.part();
        let value = value_at(part)?;
        let scheme = match self.scheme {
            SupportScheme::AlrtUfBoot => SupportScheme::UfBoot,
            scheme => scheme,
        };
        scheme.classify_values(&[value], self.parts.is_fraction(part))
    }

    /// Whether the value the scheme reads is between 0 and 1.
    pub fn is_fraction(&self) -> bool {
        self.parts.is_fraction(self.part())
    }

    /// Weak and strong cutoffs on the scale of the value the scheme reads,
    /// to start custom cutoffs from a preset. SH-aLRT with UFboot uses the
    /// UFboot cutoffs.
    pub fn tree_cutoffs(&self) -> (f64, f64) {
        let (weak, strong) = self
            .scheme
            .cutoffs()
            .unwrap_or_else(|| SupportScheme::UfBoot.cutoffs().unwrap_or_default());
        let is_fraction = self.is_fraction();
        let scale = |v: f64| match (self.scheme, is_fraction) {
            (SupportScheme::Custom { .. }, _) => v,
            (SupportScheme::Posterior, false) => v * 100.0,
            (SupportScheme::Posterior, true) => v,
            (_, true) => v / 100.0,
            (_, false) => v,
        };
        (scale(weak), scale(strong))
    }
}

/// Where support can be read in `tree`: [`SupportSource::Label`] when
/// internal labels hold numbers, then each annotation key with numbers on
/// every internal node that has it, such as IQ-TREE `label`, `gCF`, or `sCF`,
/// in the order first seen. [`SupportSource::Auto`] is always possible and
/// not listed.
pub fn support_sources(tree: &Tree) -> Vec<SupportSource> {
    let internal: Vec<NodeId> = tree
        .preorder()
        .filter(|&id| !tree.is_leaf(id) && !tree.is_root(id))
        .collect();
    let mut sources = Vec::new();
    if internal
        .iter()
        .any(|&id| tree.label(id).is_some_and(is_support_label))
    {
        sources.push(SupportSource::Label);
    }
    let mut keys: Vec<String> = Vec::new();
    let mut numeric: Vec<bool> = Vec::new();
    for &id in &internal {
        let annotations = tree.node_annotations(id).iter();
        for annotation in annotations.chain(tree.branch_annotations(id)) {
            for (key, value) in split_entries(&annotation.entries) {
                let is_number = annotation_number(&value).is_some();
                match keys.iter().position(|k| *k == key) {
                    Some(i) => numeric[i] &= is_number,
                    None => {
                        keys.push(key);
                        numeric.push(is_number);
                    }
                }
            }
        }
    }
    sources.extend(
        keys.into_iter()
            .zip(numeric)
            .filter(|(_, is_number)| *is_number)
            .map(|(key, _)| SupportSource::Annotation(key)),
    );
    sources
}

/// Whether `label` holds only support values, such as `95`, IQ-TREE
/// `82.1/0.97/99`, or `82/NA/99` with a missing value, rather than a clade
/// name.
pub fn is_support_label(label: &str) -> bool {
    !parse_support_parts(label).is_empty()
}

/// Support values of internal node `id`: every part of labels such as
/// `82.1/99`, or one value from the label or annotations. Empty for tips
/// and the root. Missing parts such as `NA` are skipped, so use
/// [`node_support_parts`] to read a value by its position.
pub fn node_support(tree: &Tree, id: NodeId) -> Vec<f64> {
    node_support_parts(tree, id).into_iter().flatten().collect()
}

/// Support values of internal node `id` by position, as
/// [`node_support`], with missing parts such as `NA` in `82/NA/99` as
/// `None`.
pub fn node_support_parts(tree: &Tree, id: NodeId) -> Vec<Option<f64>> {
    if tree.is_leaf(id) || tree.is_root(id) {
        return Vec::new();
    }
    let parts = tree.support_parts(id);
    if parts.len() > 1 {
        return parts;
    }
    tree.support_value(id).map(Some).into_iter().collect()
}

/// Whether every support value in `tree` is between 0 and 1, as in
/// posterior probabilities or bootstrap proportions.
pub fn support_is_fraction(tree: &Tree) -> bool {
    let mut values = tree
        .preorder()
        .flat_map(|id| node_support(tree, id))
        .peekable();
    values.peek().is_some() && values.all(|v| (0.0..=1.0).contains(&v))
}

fn classify(value: f64, weak: f64, strong: f64) -> Option<SupportClass> {
    if value >= strong {
        Some(SupportClass::Strong)
    } else if value >= weak {
        Some(SupportClass::Weak)
    } else {
        None
    }
}

// Whole numbers without decimals, others with up to four.
fn number(v: f64) -> String {
    if v.fract() == 0.0 {
        return format!("{v:.0}");
    }
    let text = format!("{v:.4}");
    text.trim_end_matches('0').trim_end_matches('.').to_string()
}

#[cfg(test)]
mod test {
    use super::*;

    use crate::parser::tree::parse_tree_str;

    // Classes of internal nodes other than the root, in preorder.
    fn classes(newick: &str, scheme: SupportScheme) -> Vec<Option<SupportClass>> {
        let tree = parse_tree_str(newick).expect("Failed parsing tree");
        let classifier = SupportClassifier::new(scheme, &tree);
        tree.preorder()
            .filter(|&id| !tree.is_leaf(id) && !tree.is_root(id))
            .map(|id| classifier.classify(&tree, id))
            .collect()
    }

    const STRONG: Option<SupportClass> = Some(SupportClass::Strong);
    const WEAK: Option<SupportClass> = Some(SupportClass::Weak);

    #[test]
    fn test_parse() {
        assert_eq!(
            "bootstrap".parse::<SupportScheme>().unwrap(),
            SupportScheme::Bootstrap
        );
        assert_eq!(
            "UFboot".parse::<SupportScheme>().unwrap(),
            SupportScheme::UfBoot
        );
        assert_eq!(
            "alrt-ufboot".parse::<SupportScheme>().unwrap(),
            SupportScheme::AlrtUfBoot
        );
        assert_eq!(
            "50, 70".parse::<SupportScheme>().unwrap(),
            SupportScheme::Custom {
                weak: 50.0,
                strong: 70.0
            }
        );
        assert!("70,50".parse::<SupportScheme>().is_err());
        assert!("high".parse::<SupportScheme>().is_err());
        assert!("a,70".parse::<SupportScheme>().is_err());
        for scheme in SupportScheme::PRESETS {
            assert_eq!(scheme.to_string().parse::<SupportScheme>().unwrap(), scheme);
        }
        let custom = SupportScheme::custom(0.7, 0.9).unwrap();
        assert_eq!(custom.to_string(), "0.7,0.9");
    }

    #[test]
    fn test_presets() {
        let tree = "((A,B)98,((C,D)60,(E,F)20)75,G);";
        assert_eq!(
            classes(tree, SupportScheme::Bootstrap),
            [STRONG, STRONG, WEAK, None]
        );
        assert_eq!(
            classes(tree, SupportScheme::UfBoot),
            [STRONG, WEAK, None, None]
        );
        // Percentages scale down for posterior probabilities.
        assert_eq!(
            classes(tree, SupportScheme::Posterior),
            [STRONG, WEAK, WEAK, None]
        );
        let custom = SupportScheme::custom(20.0, 60.0).unwrap();
        assert_eq!(classes(tree, custom), [STRONG, STRONG, STRONG, WEAK]);
    }

    #[test]
    fn test_fractions() {
        let tree = "((A,B)0.99,((C,D)0.6,(E,F)0.2)0.75,G);";
        assert_eq!(
            classes(tree, SupportScheme::Posterior),
            [STRONG, WEAK, WEAK, None]
        );
        // Bootstrap proportions scale up to percentages.
        assert_eq!(
            classes(tree, SupportScheme::Bootstrap),
            [STRONG, STRONG, WEAK, None]
        );
        let tree = parse_tree_str(tree).unwrap();
        let classifier = SupportClassifier::new(SupportScheme::Bootstrap, &tree);
        assert!(classifier.is_fraction());
        assert_eq!(classifier.tree_cutoffs(), (0.5, 0.7));
        let classifier = SupportClassifier::new(SupportScheme::AlrtUfBoot, &tree);
        assert_eq!(classifier.tree_cutoffs(), (0.7, 0.95));
    }

    #[test]
    fn test_alrt_ufboot() {
        let tree = "((A,B)90/99,((C,D)70/96,(E,F)85/80)60/50,G);";
        assert_eq!(
            classes(tree, SupportScheme::AlrtUfBoot),
            [STRONG, None, WEAK, WEAK]
        );
        // UFboot alone reads the second value.
        assert_eq!(
            classes(tree, SupportScheme::UfBoot),
            [STRONG, None, STRONG, WEAK]
        );
        // Single values fall back to UFboot cutoffs.
        assert_eq!(
            classes("((A,B)96,C,D);", SupportScheme::AlrtUfBoot),
            [STRONG]
        );
    }

    #[test]
    fn test_no_class() {
        let tree = parse_tree_str("((A,B),C)99;").unwrap();
        let classifier = SupportClassifier::new(SupportScheme::Bootstrap, &tree);
        for id in tree.preorder() {
            assert_eq!(classifier.classify(&tree, id), None);
        }
        assert!(!support_is_fraction(&tree));
    }

    #[test]
    fn test_cutoff_text() {
        assert_eq!(
            SupportScheme::Bootstrap.cutoff_text(),
            [
                (SupportClass::Strong, String::from("≥70")),
                (SupportClass::Weak, String::from("50–70")),
            ]
        );
        assert_eq!(
            SupportScheme::Posterior.cutoff_text()[0].1,
            String::from("≥0.95")
        );
    }

    fn parts(newick: &str) -> SupportParts {
        SupportParts::detect(&parse_tree_str(newick).expect("Failed parsing tree"))
    }

    #[test]
    fn test_part_names() {
        assert_eq!(parts("((A,B)98,C);").names(), ["Support"]);
        assert_eq!(parts("((A,B)82.1/99,C);").names(), ["SH-aLRT", "UFboot"]);
        let abayes = parts("((A,B)82.1/0.97/99,(C,D)70/0.5/80,E);");
        assert_eq!(abayes.names(), ["SH-aLRT", "aBayes", "UFboot"]);
        assert!(abayes.is_fraction(1));
        assert!(!abayes.is_fraction(2));
        assert_eq!(
            parts("((A,B)99/45.2/38.1,C);").names(),
            ["Support", "gCF", "sCF"]
        );
        assert_eq!(
            parts("((A,B)82/99/45.2/38.1,C);").names(),
            ["SH-aLRT", "UFboot", "gCF", "sCF"]
        );
        assert_eq!(
            parts("((A,B)1/2/3/4/5,C);").names(),
            ["Value 1", "Value 2", "Value 3", "Value 4", "Value 5"]
        );
        // Nodes with fewer values line up from the left.
        assert_eq!(parts("((A,B)82/99,(C,D)90,E);").len(), 2);
        assert!(parts("((A,B),C);").is_empty());

        let renamed =
            parts("((A,B)45.2/38.1,C);").with_names(&[String::from("gCF"), String::from(" ")]);
        assert_eq!(renamed.names(), ["gCF", "UFboot"]);
        assert_eq!(renamed.index_of("gcf"), Some(0));
    }

    #[test]
    fn test_presets_read_their_value() {
        // SH-aLRT/aBayes/UFboot: aBayes is from 0 to 1.
        let tree = "((A,B)90/0.99/99,((C,D)70/0.6/96,(E,F)85/0.3/80)60/0.97/50,G);";
        assert_eq!(
            classes(tree, SupportScheme::UfBoot),
            [STRONG, None, STRONG, WEAK]
        );
        assert_eq!(
            classes(tree, SupportScheme::Posterior),
            [STRONG, STRONG, WEAK, None]
        );
        assert_eq!(
            classes(tree, SupportScheme::AlrtUfBoot),
            [STRONG, None, WEAK, WEAK]
        );
        // Concordance: presets read the support, not sCF.
        let tree = "((A,B)99/45.2/10,((C,D)60/30/90,(E,F)40/80/90)75/50/50,G);";
        assert_eq!(
            classes(tree, SupportScheme::Bootstrap),
            [STRONG, STRONG, WEAK, None]
        );
        let tree = parse_tree_str(tree).unwrap();
        let classifier =
            SupportClassifier::new(SupportScheme::custom(40.0, 60.0).unwrap(), &tree).with_part(1);
        assert_eq!(classifier.part_name(), "gCF");
        let gcf: Vec<_> = tree
            .preorder()
            .filter(|&id| !tree.is_leaf(id) && !tree.is_root(id))
            .map(|id| classifier.classify(&tree, id))
            .collect();
        assert_eq!(gcf, [WEAK, WEAK, None, STRONG]);
        assert_eq!(classifier.clone().with_part(9).part(), 0);

        let tree = parse_tree_str("((A,B)82/99,C);").unwrap();
        let classifier = SupportClassifier::new(SupportScheme::AlrtUfBoot, &tree);
        assert_eq!(classifier.part_name(), "SH-aLRT/UFboot");
        let classifier = SupportClassifier::new(SupportScheme::UfBoot, &tree);
        assert_eq!(classifier.part(), 1);
    }

    #[test]
    fn test_support_label() {
        assert!(is_support_label("95"));
        assert!(is_support_label(" 82.1/0.97/99 "));
        assert!(!is_support_label("Primates"));
        assert!(!is_support_label("Primates/82/99"));
        assert!(!is_support_label("82/"));
        assert!(!is_support_label(""));
        assert!(is_support_label("82/NA/99"));
        assert!(!is_support_label("NA"));
    }

    #[test]
    fn test_missing_part_keeps_position() {
        let tree = parse_tree_str("((A,B)82/NA/99,(C,D)70/0.4/96,E);").unwrap();
        let parts = SupportParts::detect(&tree);
        assert_eq!(parts.names(), ["SH-aLRT", "aBayes", "UFboot"]);
        let nodes: Vec<_> = tree
            .preorder()
            .map(|id| node_support_parts(&tree, id))
            .filter(|v| !v.is_empty())
            .collect();
        assert_eq!(nodes[0], [Some(82.0), None, Some(99.0)]);
        assert_eq!(
            node_support(&tree, tree.preorder().nth(1).unwrap()),
            [82.0, 99.0]
        );
        // UFboot is still read as the third value.
        let classifier = SupportClassifier::new(SupportScheme::UfBoot, &tree);
        let classes: Vec<_> = tree
            .preorder()
            .filter(|&id| !tree.is_leaf(id) && !tree.is_root(id))
            .map(|id| classifier.classify(&tree, id))
            .collect();
        assert_eq!(
            classes,
            [Some(SupportClass::Strong), Some(SupportClass::Strong)]
        );
        let classifier = SupportClassifier::new(SupportScheme::Posterior, &tree);
        let first = tree.preorder().nth(1).unwrap();
        assert_eq!(classifier.classify(&tree, first), None);
    }
}
