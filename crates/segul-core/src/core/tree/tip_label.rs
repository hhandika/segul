//! Format tip names for tree viewers.
//!
//! Names can be renamed with the text and regex rules of
//! [`TipRename`], the same way sequence IDs are renamed, have underscores shown as spaces, and be split into italic
//! and regular parts, such as an italic species name followed by a regular
//! voucher number. Formatting only changes what viewers show; the tree keeps
//! its names.
//!
//! # Example
//!
//! ```
//! use segul_core::core::tree::tip_label::{ItalicRule, TipFormat, TipRename};
//!
//! let format = TipFormat::new(TipRename::None, true, ItalicRule::GenusSpecies).unwrap();
//! let spans = format.spans("Rattus_rattus_MZB1234");
//! assert_eq!(spans[0].text, "Rattus rattus");
//! assert!(spans[0].is_italic);
//! assert_eq!(spans[1].text, " MZB1234");
//! assert!(!spans[1].is_italic);
//! ```

use std::borrow::Cow;
use std::ops::Range;

use anyhow::{Context, Result};
use regex::Regex;

pub use crate::core::tree::rename::TipRename;
use crate::core::tree::rename::TipRenamer;

/// Which part of a tip name is italic.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum ItalicRule {
    Off,
    /// A leading genus and species epithet, such as *Rattus rattus*.
    #[default]
    GenusSpecies,
    /// Genus, species, and a subspecies epithet.
    WithSubspecies,
    /// The first words of the name.
    FirstWords(usize),
    /// Text matching a regex.
    Pattern(String),
}

/// A run of tip name text in one style.
#[derive(Debug, Clone, PartialEq)]
pub struct TipSpan {
    pub text: String,
    pub is_italic: bool,
}

/// Rename and style settings for tip names, with regexes compiled once.
/// The default shows names as they are.
#[derive(Debug, Clone)]
pub struct TipFormat {
    renamer: TipRenamer,
    spaces: bool,
    italic: ItalicRule,
    italic_re: Option<Regex>,
}

impl Default for TipFormat {
    fn default() -> Self {
        Self {
            renamer: TipRenamer::default(),
            spaces: false,
            italic: ItalicRule::Off,
            italic_re: None,
        }
    }
}

// Qualifiers between genus and species, or before an infraspecific epithet.
// They are never italic.
const OPEN_QUALIFIERS: [&str; 3] = ["cf", "aff", "nr"];
const RANK_QUALIFIERS: [&str; 3] = ["ssp", "subsp", "var"];
const STOP_QUALIFIERS: [&str; 2] = ["sp", "spp"];

impl TipFormat {
    /// Formats names with `rename`, then underscores as spaces when `spaces`
    /// is set, then the `italic` rule. Fails on an invalid regex.
    pub fn new(rename: TipRename, spaces: bool, italic: ItalicRule) -> Result<Self> {
        let renamer = TipRenamer::new(rename)?;
        let italic_re = match &italic {
            ItalicRule::Pattern(pattern) => Some(
                Regex::new(pattern)
                    .with_context(|| format!("Failed parsing italic pattern {pattern}"))?,
            ),
            _ => None,
        };
        Ok(Self {
            renamer,
            spaces,
            italic,
            italic_re,
        })
    }

    pub fn rename(&self) -> &TipRename {
        self.renamer.rule()
    }

    /// Whether underscores show as spaces.
    pub fn spaces(&self) -> bool {
        self.spaces
    }

    pub fn italic(&self) -> &ItalicRule {
        &self.italic
    }

    /// Whether names show as they are, in regular text.
    pub fn is_plain(&self) -> bool {
        *self.rename() == TipRename::None && !self.spaces && self.italic == ItalicRule::Off
    }

    /// The name as shown, renamed and with underscores replaced.
    pub fn display<'a>(&self, label: &'a str) -> Cow<'a, str> {
        let renamed = self.renamer.apply(label);
        if self.spaces && renamed.contains('_') {
            Cow::Owned(renamed.replace('_', " "))
        } else {
            renamed
        }
    }

    /// The name as shown, split into italic and regular runs. An empty name
    /// has no runs.
    pub fn spans(&self, label: &str) -> Vec<TipSpan> {
        let text = self.display(label);
        let mut spans = Vec::new();
        let mut from = 0;
        let mut push = |range: Range<usize>, is_italic: bool| {
            if !range.is_empty() {
                spans.push(TipSpan {
                    text: text[range].to_string(),
                    is_italic,
                });
            }
        };
        for range in self.italic_ranges(&text) {
            push(from..range.start, false);
            from = range.end;
            push(range, true);
        }
        push(from..text.len(), false);
        spans
    }

    // Byte ranges of italic text, in order and not overlapping.
    fn italic_ranges(&self, text: &str) -> Vec<Range<usize>> {
        match &self.italic {
            ItalicRule::Off => Vec::new(),
            ItalicRule::GenusSpecies => species_ranges(text, false),
            ItalicRule::WithSubspecies => species_ranges(text, true),
            ItalicRule::FirstWords(n) => {
                let words = words(text);
                let count = (*n).min(words.len());
                if count == 0 {
                    return Vec::new();
                }
                std::iter::once(words[0].start..words[count - 1].end).collect()
            }
            ItalicRule::Pattern(_) => self
                .italic_re
                .as_ref()
                .map(|re| {
                    re.find_iter(text)
                        .map(|m| m.range())
                        .filter(|r| !r.is_empty())
                        .collect()
                })
                .unwrap_or_default(),
        }
    }
}

// Words separated by underscores or whitespace, as byte ranges.
fn words(text: &str) -> Vec<Range<usize>> {
    let mut words = Vec::new();
    let mut start = None;
    for (i, c) in text.char_indices() {
        if c == '_' || c.is_whitespace() {
            if let Some(s) = start.take() {
                words.push(s..i);
            }
        } else if start.is_none() {
            start = Some(i);
        }
    }
    if let Some(s) = start {
        words.push(s..text.len());
    }
    words
}

// Italic genus and epithets at the start of a name. Qualifiers such as
// "cf." stay regular and split the italic runs.
fn species_ranges(text: &str, with_subspecies: bool) -> Vec<Range<usize>> {
    let words = words(text);
    let Some(genus) = words.first().filter(|w| is_genus(&text[(*w).clone()])) else {
        return Vec::new();
    };
    let mut ranges = vec![genus.clone()];
    let mut epithets = if with_subspecies { 2 } else { 1 };
    // Whether the next epithet continues the current run.
    let mut joins = true;
    for word in &words[1..] {
        if epithets == 0 {
            break;
        }
        let qualifier = text[word.clone()].trim_end_matches('.').to_lowercase();
        let has_species = epithets < if with_subspecies { 2 } else { 1 };
        let opens = OPEN_QUALIFIERS.contains(&qualifier.as_str()) && !has_species;
        let ranks = RANK_QUALIFIERS.contains(&qualifier.as_str()) && has_species;
        if opens || ranks {
            joins = false;
        } else if STOP_QUALIFIERS.contains(&qualifier.as_str()) {
            break;
        } else if is_epithet(&text[word.clone()]) {
            match ranges.last_mut() {
                Some(last) if joins => last.end = word.end,
                _ => ranges.push(word.clone()),
            }
            joins = true;
            epithets -= 1;
        } else {
            break;
        }
    }
    ranges
}

fn is_genus(word: &str) -> bool {
    let mut chars = word.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_uppercase())
        && word.len() > 1
        && chars.all(|c| c.is_ascii_lowercase() || c == '-')
}

fn is_epithet(word: &str) -> bool {
    let mut chars = word.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_lowercase())
        && word.len() > 1
        && chars.all(|c| c.is_ascii_lowercase() || c == '-')
}

#[cfg(test)]
mod test {
    use super::*;

    fn format(rename: TipRename, spaces: bool, italic: ItalicRule) -> TipFormat {
        TipFormat::new(rename, spaces, italic).unwrap()
    }

    fn italic_parts(format: &TipFormat, label: &str) -> Vec<String> {
        format
            .spans(label)
            .into_iter()
            .filter(|s| s.is_italic)
            .map(|s| s.text)
            .collect()
    }

    #[test]
    fn test_default_is_plain() {
        let format = TipFormat::default();
        assert!(format.is_plain());
        assert_eq!(format.display("Rattus_rattus"), "Rattus_rattus");
        let spans = format.spans("Rattus_rattus");
        assert_eq!(spans.len(), 1);
        assert!(!spans[0].is_italic);
        assert!(format.spans("").is_empty());
    }

    #[test]
    fn test_genus_species() {
        let spaced = format(TipRename::None, true, ItalicRule::GenusSpecies);
        let spans = spaced.spans("Rattus_rattus_MZB1234");
        assert_eq!(spans.len(), 2);
        assert_eq!(spans[0].text, "Rattus rattus");
        assert!(spans[0].is_italic);
        assert_eq!(spans[1].text, " MZB1234");
        // Underscores kept stay inside the italic run.
        let kept = format(TipRename::None, false, ItalicRule::GenusSpecies);
        assert_eq!(
            italic_parts(&kept, "Rattus_rattus_MZB1234"),
            ["Rattus_rattus"]
        );
        assert!(italic_parts(&kept, "MZB1234_Rattus").is_empty());
    }

    #[test]
    fn test_qualifiers() {
        let rule = format(TipRename::None, false, ItalicRule::GenusSpecies);
        assert_eq!(
            italic_parts(&rule, "Rattus cf. exulans 01"),
            ["Rattus", "exulans"]
        );
        assert_eq!(italic_parts(&rule, "Rattus sp. A"), ["Rattus"]);
        assert_eq!(
            italic_parts(&rule, "Crocidura_foetida_doriae"),
            ["Crocidura_foetida"]
        );
        let sub = format(TipRename::None, false, ItalicRule::WithSubspecies);
        assert_eq!(
            italic_parts(&sub, "Crocidura_foetida_doriae_01"),
            ["Crocidura_foetida_doriae"]
        );
        assert_eq!(
            italic_parts(&sub, "Rattus rattus subsp. diardii"),
            ["Rattus rattus", "diardii"]
        );
    }

    #[test]
    fn test_first_words_and_pattern() {
        let first = format(TipRename::None, false, ItalicRule::FirstWords(1));
        assert_eq!(italic_parts(&first, "abc_def_ghi"), ["abc"]);
        let many = format(TipRename::None, false, ItalicRule::FirstWords(5));
        assert_eq!(italic_parts(&many, "abc_def"), ["abc_def"]);
        let pattern = format(
            TipRename::None,
            false,
            ItalicRule::Pattern(String::from("[a-z]+$")),
        );
        assert_eq!(italic_parts(&pattern, "ABC_def"), ["def"]);
    }

    #[test]
    fn test_rename() {
        let remove = format(
            TipRename::Remove(String::from("_x")),
            false,
            ItalicRule::Off,
        );
        assert_eq!(remove.display("a_x_b_x"), "a_b");
        let replace = format(
            TipRename::Replace(String::from("_"), String::from("-")),
            false,
            ItalicRule::Off,
        );
        assert_eq!(replace.display("a_b_c"), "a-b-c");
        let regex = format(
            TipRename::ReplaceRegex(
                String::from(r"^(\w+?)_(\w+?)_.*$"),
                String::from("$1 $2"),
                false,
            ),
            false,
            ItalicRule::Off,
        );
        assert_eq!(regex.display("Rattus_rattus_MZB1234"), "Rattus rattus");
        let first = format(
            TipRename::RemoveRegex(String::from("[0-9]"), false),
            false,
            ItalicRule::Off,
        );
        assert_eq!(first.display("a1b2"), "ab2");
        let all = format(
            TipRename::RemoveRegex(String::from("[0-9]"), true),
            false,
            ItalicRule::Off,
        );
        assert_eq!(all.display("a1b2"), "ab");
    }

    #[test]
    fn test_invalid_pattern() {
        assert!(
            TipFormat::new(
                TipRename::RemoveRegex(String::from("("), true),
                false,
                ItalicRule::Off
            )
            .is_err()
        );
        assert!(
            TipFormat::new(
                TipRename::None,
                false,
                ItalicRule::Pattern(String::from("["))
            )
            .is_err()
        );
    }
}
