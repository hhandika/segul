//! Group neighboring tips that share the start of their names.
//!
//! Tree figures often name a run of tips once, such as a species beside
//! its vouchers, and show each tip with only the rest of its name. A
//! [`TipGroupRule`] finds the shared text of a name: its first words, or
//! the first capture group of a regex. [`tip_runs`] then finds the runs of
//! neighboring rows whose shared text matches.
//!
//! # Example
//!
//! ```
//! use segul_core::core::tree::tip_group::{TipGroupRule, label_text};
//!
//! let rule = TipGroupRule::new(2, None).unwrap();
//! let name = "Crocidura_nigripes_FMNH_218704";
//! assert_eq!(rule.key(name), Some("Crocidura_nigripes"));
//! assert_eq!(&name[rule.rest_start(name).unwrap()..], "FMNH_218704");
//! assert_eq!(label_text("Crocidura_nigripes", true), "C. nigripes");
//! ```

use std::ops::Range;

use anyhow::{Context, Result};
use regex::Regex;

use crate::core::tree::tip_label::TipFormat;
use crate::core::tree::view::TreeView;
use crate::parser::tree::NodeId;

/// Which part of a tip name is shared by its group.
#[derive(Debug, Clone)]
pub struct TipGroupRule {
    words: usize,
    pattern: Option<Regex>,
}

/// Neighboring tips whose names share `key`, from the top row down.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TipRun {
    /// The shared text, as shown.
    pub key: String,
    /// Tip names as in the tree.
    pub tips: Vec<String>,
}

impl TipGroupRule {
    /// Shares the first `words` words of a name, split on underscores and
    /// spaces, or the first capture group of `pattern` when given. Fails on
    /// an invalid regex.
    pub fn new(words: usize, pattern: Option<&str>) -> Result<Self> {
        let pattern = match pattern.map(str::trim).filter(|p| !p.is_empty()) {
            Some(p) => {
                Some(Regex::new(p).with_context(|| format!("Failed parsing group pattern {p}"))?)
            }
            None => None,
        };
        Ok(Self {
            words: words.max(1),
            pattern,
        })
    }

    /// The shared text of `name`, or none when the name has fewer words
    /// or does not match the pattern.
    pub fn key<'a>(&self, name: &'a str) -> Option<&'a str> {
        self.key_range(name).map(|range| &name[range])
    }

    /// Where the rest of `name` starts after its shared text and the
    /// separators that follow. None when the name has no shared text, or
    /// nothing after it.
    pub fn rest_start(&self, name: &str) -> Option<usize> {
        let range = self.key_range(name)?;
        let rest = &name[range.end..];
        let trimmed = rest.trim_start_matches(is_separator);
        if trimmed.is_empty() {
            return None;
        }
        Some(range.end + rest.len() - trimmed.len())
    }

    fn key_range(&self, name: &str) -> Option<Range<usize>> {
        if let Some(re) = &self.pattern {
            let caps = re.captures(name)?;
            let found = caps.get(1).or_else(|| caps.get(0))?;
            return (!found.is_empty()).then(|| found.range());
        }
        let mut count = 0;
        let mut in_word = false;
        let mut start = None;
        for (i, c) in name.char_indices() {
            if is_separator(c) {
                if in_word {
                    count += 1;
                    in_word = false;
                    if count == self.words {
                        return Some(start?..i);
                    }
                }
            } else if !in_word {
                in_word = true;
                start.get_or_insert(i);
            }
        }
        if in_word && count + 1 == self.words {
            return Some(start?..name.len());
        }
        None
    }
}

/// Runs of neighboring tips, top row down, whose names as `format` shows
/// them share text by `rule`. Only tips below `nodes` count when given;
/// a tip outside them, or without shared text, ends a run. A run may hold
/// a single tip.
pub fn tip_runs(
    view: &TreeView,
    rule: &TipGroupRule,
    format: &TipFormat,
    nodes: Option<&[NodeId]>,
) -> Vec<TipRun> {
    let tree = view.tree();
    let scope: Option<ahash::AHashSet<NodeId>> =
        nodes.map(|ids| ids.iter().flat_map(|&id| tips_below(view, id)).collect());
    let mut runs: Vec<TipRun> = Vec::new();
    let mut is_open = false;
    for tip in tips_below(view, tree.root()) {
        let in_scope = scope.as_ref().is_none_or(|s| s.contains(&tip));
        let name = tree.label(tip).unwrap_or_default();
        let shown = format.display(name);
        let key = in_scope
            .then(|| rule.key(&shown))
            .flatten()
            .map(|k| label_text(k, false));
        match key {
            Some(key) => {
                match runs.last_mut() {
                    Some(run) if is_open && run.key == key => run.tips.push(name.to_string()),
                    _ => runs.push(TipRun {
                        key,
                        tips: vec![name.to_string()],
                    }),
                }
                is_open = true;
            }
            None => is_open = false,
        }
    }
    runs
}

/// Shared text as a label: underscores as spaces, with the first word cut
/// to its initial when `abbreviate` is set and more words follow, such as
/// `C. nigripes`.
pub fn label_text(key: &str, abbreviate: bool) -> String {
    let words: Vec<&str> = key.split(is_separator).filter(|w| !w.is_empty()).collect();
    match words.split_first() {
        Some((first, rest)) if abbreviate && !rest.is_empty() => {
            let initial: String = first.chars().take(1).collect();
            format!("{initial}. {}", rest.join(" "))
        }
        _ => words.join(" "),
    }
}

fn is_separator(c: char) -> bool {
    c == '_' || c.is_whitespace()
}

// Tips below `id`, from the top row down.
fn tips_below(view: &TreeView, id: NodeId) -> Vec<NodeId> {
    let tree = view.tree();
    let mut tips = Vec::new();
    let mut stack = vec![id];
    while let Some(node) = stack.pop() {
        if tree.is_leaf(node) {
            tips.push(node);
        } else {
            let children: Vec<NodeId> = tree.children(node).collect();
            stack.extend(children.into_iter().rev());
        }
    }
    tips
}

#[cfg(test)]
mod test {
    use super::*;
    use crate::parser::tree::parse_tree_str;

    const FIXTURE: &str = "../../tests/files/trees/shared_names.nwk";

    fn view() -> TreeView {
        let newick = std::fs::read_to_string(FIXTURE).expect("Failed reading fixture");
        TreeView::new(parse_tree_str(&newick).unwrap())
    }

    fn keys(runs: &[TipRun]) -> Vec<(&str, usize)> {
        runs.iter()
            .map(|r| (r.key.as_str(), r.tips.len()))
            .collect()
    }

    #[test]
    fn test_key_words() {
        let rule = TipGroupRule::new(2, None).unwrap();
        assert_eq!(rule.key("Crocidura_lea_USNM_1"), Some("Crocidura_lea"));
        assert_eq!(rule.key("Crocidura lea"), Some("Crocidura lea"));
        assert_eq!(rule.key("Crocidura"), None);
        assert_eq!(rule.rest_start("Crocidura_lea"), None);
        let name = "Crocidura__lea__USNM_1";
        assert_eq!(&name[rule.rest_start(name).unwrap()..], "USNM_1");
    }

    #[test]
    fn test_key_pattern() {
        let rule = TipGroupRule::new(2, Some(r"^(\w+?_\w+?)_")).unwrap();
        assert_eq!(rule.key("Mus_musculus_X1"), Some("Mus_musculus"));
        assert!(TipGroupRule::new(2, Some("(")).is_err());
    }

    #[test]
    fn test_label_text() {
        assert_eq!(
            label_text("Crocidura_nigripes", false),
            "Crocidura nigripes"
        );
        assert_eq!(label_text("Crocidura_nigripes", true), "C. nigripes");
        assert_eq!(label_text("Crocidura", true), "Crocidura");
    }

    #[test]
    fn test_runs_split_by_other_names() {
        let view = view();
        let rule = TipGroupRule::new(2, None).unwrap();
        let runs = tip_runs(&view, &rule, &TipFormat::default(), None);
        assert_eq!(
            keys(&runs),
            [
                ("Crocidura nigripes", 3),
                ("Crocidura solita", 2),
                ("Crocidura ordinaria", 1),
                ("Crocidura solita", 1),
            ]
        );
        assert_eq!(runs[2].tips, ["Crocidura_ordinaria_MZB_34871"]);
    }

    #[test]
    fn test_runs_in_scope() {
        let view = view();
        let tree = view.tree();
        let tip = tree
            .leaves()
            .find(|&id| tree.label(id) == Some("Crocidura_ordinaria_MZB_34871"))
            .unwrap();
        let parent = tree.parent(tip).unwrap();
        let rule = TipGroupRule::new(2, None).unwrap();
        let runs = tip_runs(&view, &rule, &TipFormat::default(), Some(&[parent]));
        assert_eq!(
            keys(&runs),
            [("Crocidura ordinaria", 1), ("Crocidura solita", 1)]
        );
    }
}
