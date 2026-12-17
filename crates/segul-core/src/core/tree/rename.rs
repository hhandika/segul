//! Rename tip labels in tree files.
//!
//! Tips are renamed the same way sequence IDs are: with a name map from a
//! file, or by removing or replacing plain text or regex matches. Only tip
//! labels change; internal labels, such as support values, are kept. The
//! tree viewers use the same text and regex rules for display.
//!
//! # Example
//!
//! ```
//! use segul_core::core::tree::rename::{TipRename, TipRenamer};
//!
//! let rule = TipRename::ReplaceRegex(r"^(\w+)_(\w+)_.*".into(), "$1 $2".into(), false);
//! let renamer = TipRenamer::new(rule).unwrap();
//! assert_eq!(renamer.apply("Rattus_rattus_MZB1234"), "Rattus rattus");
//! ```

use std::borrow::Cow;
use std::path::{Path, PathBuf};

use ahash::{AHashMap, AHashSet};
use anyhow::{Context, Result};
use colored::Colorize;
use indexmap::IndexSet;
use rayon::prelude::*;
use regex::Regex;

use crate::core::tree::convert::output_tree_path;
use crate::helper::progress::{self, ProgressReporter};
use crate::helper::utils;
use crate::parser::tree::{ParseOptions, Tree, TreeFmt, TreeOutputFmt, TreeReader};
use crate::report::spec::{TaskKind, TreeRenameParams, canonical};
use crate::report::stats::TaskCounts;
use crate::report::{DirSnapshot, ReportContext, RunReportBuilder, WrittenReport, report_path};
use crate::writer::tree::{TreeWriteOptions, TreeWriter};

/// A text or regex rule to rename tips, like sequence ID renaming.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum TipRename {
    #[default]
    None,
    /// Remove every occurrence of the text.
    Remove(String),
    /// Remove regex matches: the first one, or all with `true`.
    RemoveRegex(String, bool),
    /// Replace every occurrence of the text.
    Replace(String, String),
    /// Replace regex matches, with `$1` style captures: the first one, or
    /// all with `true`.
    ReplaceRegex(String, String, bool),
}

/// A [`TipRename`] rule with its regex compiled once.
#[derive(Debug, Clone, Default)]
pub struct TipRenamer {
    rule: TipRename,
    re: Option<Regex>,
}

impl TipRenamer {
    /// Compiles the rule's regex. Fails on an invalid pattern.
    pub fn new(rule: TipRename) -> Result<Self> {
        let re = match &rule {
            TipRename::RemoveRegex(pattern, _) | TipRename::ReplaceRegex(pattern, _, _) => Some(
                Regex::new(pattern)
                    .with_context(|| format!("Failed parsing rename pattern {pattern}"))?,
            ),
            _ => None,
        };
        Ok(Self { rule, re })
    }

    pub fn rule(&self) -> &TipRename {
        &self.rule
    }

    /// The renamed label. Borrows the label when nothing changes.
    pub fn apply<'a>(&self, label: &'a str) -> Cow<'a, str> {
        match (&self.rule, &self.re) {
            (TipRename::Remove(text), _) if !text.is_empty() && label.contains(text.as_str()) => {
                Cow::Owned(label.replace(text.as_str(), ""))
            }
            (TipRename::Replace(from, to), _)
                if !from.is_empty() && label.contains(from.as_str()) =>
            {
                Cow::Owned(label.replace(from.as_str(), to))
            }
            (TipRename::RemoveRegex(_, all), Some(re)) => replace_re(re, label, "", *all),
            (TipRename::ReplaceRegex(_, to, all), Some(re)) => replace_re(re, label, to, *all),
            _ => Cow::Borrowed(label),
        }
    }

    // The new name, or `None` when the label is unchanged.
    fn rename(&self, label: &str) -> Option<String> {
        match self.apply(label) {
            Cow::Owned(name) if name != label => Some(name),
            _ => None,
        }
    }
}

fn replace_re<'a>(re: &Regex, label: &'a str, to: &str, all: bool) -> Cow<'a, str> {
    if all {
        re.replace_all(label, to)
    } else {
        re.replace(label, to)
    }
}

/// How `segul tree rename` renames tips.
#[derive(Debug, Clone, PartialEq)]
pub enum TreeRenameParameters {
    /// Old and new names, such as from a TSV or CSV file.
    Map(Vec<(String, String)>),
    /// A text or regex rule.
    Rule(TipRename),
}

impl TreeRenameParameters {
    // Report mode, from, to, and all matches.
    fn describe(&self) -> (&'static str, Option<String>, Option<String>, bool) {
        match self {
            Self::Map(_) => ("id_map", None, None, false),
            Self::Rule(TipRename::Remove(text)) => ("remove_str", Some(text.clone()), None, false),
            Self::Rule(TipRename::RemoveRegex(re, all)) => {
                ("remove_regex", Some(re.clone()), None, *all)
            }
            Self::Rule(TipRename::Replace(from, to)) => {
                ("replace_str", Some(from.clone()), Some(to.clone()), false)
            }
            Self::Rule(TipRename::ReplaceRegex(from, to, all)) => {
                ("replace_regex", Some(from.clone()), Some(to.clone()), *all)
            }
            Self::Rule(TipRename::None) => ("none", None, None, false),
        }
    }
}

// Compiled renaming, shared across files.
enum Renamer {
    Map(AHashMap<String, String>),
    Rule(TipRenamer),
}

impl Renamer {
    fn new(opts: &TreeRenameParameters) -> Result<Self> {
        Ok(match opts {
            TreeRenameParameters::Map(names) => Self::Map(names.iter().cloned().collect()),
            TreeRenameParameters::Rule(rule) => Self::Rule(TipRenamer::new(rule.clone())?),
        })
    }

    fn rename(&self, label: &str) -> Option<String> {
        match self {
            Self::Map(names) => names.get(label).filter(|name| *name != label).cloned(),
            Self::Rule(renamer) => renamer.rename(label),
        }
    }
}

/// Rename tip labels in tree files and write them in any tree format.
pub struct TreeRenaming<'a> {
    input_fmt: &'a TreeFmt,
    output_fmt: &'a TreeOutputFmt,
    output_dir: &'a Path,
    opts: &'a TreeRenameParameters,
    parse_opts: ParseOptions,
    write_opts: TreeWriteOptions,
    report_context: ReportContext,
    progress: Option<&'a dyn ProgressReporter>,
}

impl<'a> TreeRenaming<'a> {
    pub fn new(
        input_fmt: &'a TreeFmt,
        output_fmt: &'a TreeOutputFmt,
        output_dir: &'a Path,
        opts: &'a TreeRenameParameters,
    ) -> Self {
        Self {
            input_fmt,
            output_fmt,
            output_dir,
            opts,
            parse_opts: ParseOptions::default(),
            write_opts: TreeWriteOptions::default(),
            report_context: ReportContext::default(),
            progress: None,
        }
    }

    /// Customize parser options (e.g., skipping annotations).
    pub fn with_parse_options(mut self, opts: ParseOptions) -> Self {
        self.parse_opts = opts;
        self
    }

    /// Customize writer options (e.g., `use_translate`, `gzip`).
    pub fn with_write_options(mut self, opts: TreeWriteOptions) -> Self {
        self.write_opts = opts;
        self
    }

    /// Attach frontend provenance and SHA-256 checksum settings for `report.json`.
    pub fn with_report_context(mut self, context: ReportContext) -> Self {
        self.report_context = context;
        self
    }

    /// Report per-file progress to `reporter`, which can also cancel the run.
    pub fn with_progress(mut self, reporter: &'a dyn ProgressReporter) -> Self {
        self.progress = Some(reporter);
        self
    }

    /// Report parameters for this task.
    pub fn params(&self, dry_run: bool) -> TreeRenameParams {
        let (mode, from, to, all_matches) = self.opts.describe();
        TreeRenameParams {
            input_format: canonical::tree_fmt(self.input_fmt).to_string(),
            output_format: canonical::tree_output_fmt(self.output_fmt).to_string(),
            dry_run,
            mode: mode.to_string(),
            from,
            to,
            all_matches,
            translate: self.write_opts.use_translate,
            strip_annotations: !self.write_opts.write_annotations,
            gzip: self.write_opts.gzip,
        }
    }

    /// Rename tips in `files` and write them to the output directory.
    /// Returns the number of trees written.
    pub fn rename(&self, files: &[PathBuf]) -> Result<usize> {
        let renamer = Renamer::new(self.opts)?;
        progress::report_start(self.progress, files.len());
        let spin = utils::set_spinner();
        spin.set_message("Renaming tree tips...");
        let counts = files
            .par_iter()
            .map(|file| self.rename_file(file, &renamer))
            .collect::<Result<Vec<_>>>()?;
        let total_trees = counts.into_iter().sum();
        spin.finish_with_message("Finished renaming tree tips!\n");
        self.print_output_info(total_trees);
        Ok(total_trees)
    }

    /// Rename tips (or dry-run) and write a unified `report.json`.
    pub fn rename_with_report(
        &self,
        files: &[PathBuf],
        dry_run: bool,
        auxiliary: &[(String, PathBuf)],
    ) -> Result<WrittenReport> {
        let mut sorted = files.to_vec();
        alphanumeric_sort::sort_path_slice(&mut sorted);
        let snapshot = DirSnapshot::capture(self.output_dir);
        let builder = RunReportBuilder::new(TaskKind::TreeRename, &self.report_context)
            .primary_inputs(&sorted)
            .auxiliary_inputs(auxiliary.iter().map(|(r, p)| (r.as_str(), p.clone())))
            .parameters(&self.params(dry_run))?;
        let (total_trees, renamed) = if dry_run {
            (0, self.dry_run(&sorted)?.len())
        } else {
            let total_trees = self.rename(&sorted)?;
            (total_trees, total_trees)
        };
        let written = snapshot.written_files(self.output_dir);
        let counts = TaskCounts {
            files_read: sorted.len(),
            files_written: written.len(),
            items_processed: Some(if dry_run { renamed } else { total_trees }),
            items_skipped: None,
        };
        let report_file = report_path(self.output_dir, None);
        builder
            .outputs(self.output_dir, written.into_iter().map(|p| ("tree", p)))
            .statistics(&counts)?
            .write_report(&report_file)
    }

    /// List tip renames across `files` without writing trees. Returns the
    /// old and new names.
    pub fn dry_run(&self, files: &[PathBuf]) -> Result<Vec<(String, String)>> {
        let renamer = Renamer::new(self.opts)?;
        let spin = utils::set_spinner();
        spin.set_message("Processing tree tips (DRY-RUN)...");
        let opts = ParseOptions {
            parse_annotations: false,
            ..self.parse_opts.clone()
        };
        let mut names: IndexSet<String> = IndexSet::new();
        for file in files {
            for tree in TreeReader::open(file, *self.input_fmt, opts.clone())? {
                let tree = tree?;
                names.extend(
                    tree.leaves()
                        .filter_map(|id| tree.label(id).map(String::from)),
                );
            }
        }
        let mut renamed = Vec::new();
        names.retain(|name| match renamer.rename(name) {
            Some(new_name) => {
                renamed.push((name.clone(), new_name));
                false
            }
            None => true,
        });
        spin.finish_with_message("Finished processing (DRY-RUN)!\n");

        log::info!("{}", "Results".yellow());
        log::info!("{:18}: {}", "Renamed tips", renamed.len());
        renamed.iter().for_each(|(old, new)| {
            log::info!("{:18}: {} {} {}", "[Rename]", old, "->".green(), new);
        });
        log::info!("");
        log::info!("{:18}: {}", "Unchanged tips", names.len());
        names.iter().for_each(|name| {
            log::info!("{:18}: {}", "[Unchanged]", name);
        });
        log::info!("");
        Ok(renamed)
    }

    fn rename_file(&self, input: &Path, renamer: &Renamer) -> Result<usize> {
        let output_path = output_tree_path(
            self.output_dir,
            input,
            *self.output_fmt,
            self.write_opts.gzip,
        );
        progress::track(self.progress, input, || {
            let reader = TreeReader::open(input, *self.input_fmt, self.parse_opts.clone())?;
            let writer = TreeWriter::new(&output_path, *self.output_fmt, self.write_opts.clone());
            // Each name is renamed once per file.
            let mut cache: AHashMap<String, Option<String>> = AHashMap::new();
            let mut duplicates: IndexSet<String> = IndexSet::new();
            let trees = reader.map(|tree| {
                progress::check_cancelled(self.progress)?;
                let mut tree = tree?;
                tree.rename_tips(|label| {
                    cache
                        .entry(label.to_string())
                        .or_insert_with(|| renamer.rename(label))
                        .clone()
                });
                duplicates.extend(duplicate_tips(&tree));
                Ok(tree)
            });
            let count = writer.write_stream(trees)?;
            if !duplicates.is_empty() {
                log::warn!(
                    "{}! {} has duplicate tip names: {}",
                    "Warning".yellow(),
                    input.display(),
                    duplicates.into_iter().collect::<Vec<_>>().join(", ")
                );
            }
            Ok(count)
        })
    }

    fn print_output_info(&self, total_trees: usize) {
        log::info!("{}", "Output".yellow());
        log::info!("{:18}: {}", "Output dir", self.output_dir.display());
        log::info!("{:18}: {}", "Output format", self.output_fmt);
        log::info!("{:18}: {}", "Trees written", utils::fmt_num(&total_trees));
    }
}

// Tip names that appear more than once in a tree.
fn duplicate_tips(tree: &Tree) -> Vec<String> {
    let mut seen = AHashSet::new();
    let mut duplicates = Vec::new();
    for label in tree.leaves().filter_map(|id| tree.label(id)) {
        if !seen.insert(label) && !duplicates.iter().any(|d| d == label) {
            duplicates.push(label.to_string());
        }
    }
    duplicates
}

#[cfg(test)]
mod test {
    use tempfile::TempDir;

    use super::*;
    use crate::parser::delimited;
    use crate::parser::tree::parse_trees_file;

    const SIMPLE_NWK: &str = "../../tests/files/trees/simple.nwk";
    const SIMPLE_NEX: &str = "../../tests/files/trees/simple_trees.nex";
    const RENAME_CSV: &str = "../../tests/files/trees/rename.csv";

    fn renamer(rule: TipRename) -> TipRenamer {
        TipRenamer::new(rule).unwrap()
    }

    fn tips(tree: &Tree) -> Vec<String> {
        tree.leaves()
            .filter_map(|id| tree.label(id).map(String::from))
            .collect()
    }

    fn rename_to(
        file: &str,
        output_fmt: TreeOutputFmt,
        opts: &TreeRenameParameters,
    ) -> (TempDir, Vec<Tree>) {
        let output = TempDir::with_prefix("tree-rename").unwrap();
        let files = vec![PathBuf::from(file)];
        TreeRenaming::new(&TreeFmt::Auto, &output_fmt, output.path(), opts)
            .rename(&files)
            .unwrap();
        let out_file = output_tree_path(output.path(), Path::new(file), output_fmt, false);
        let trees = parse_trees_file(&out_file, TreeFmt::Auto).unwrap();
        (output, trees)
    }

    #[test]
    fn test_tip_renamer_rules() {
        let label = "Taxon_A_01";
        let remove = renamer(TipRename::Remove("_01".into()));
        assert_eq!(remove.apply(label), "Taxon_A");
        let remove_re = renamer(TipRename::RemoveRegex("_".into(), false));
        assert_eq!(remove_re.apply(label), "TaxonA_01");
        let remove_re_all = renamer(TipRename::RemoveRegex("_".into(), true));
        assert_eq!(remove_re_all.apply(label), "TaxonA01");
        let replace = renamer(TipRename::Replace("Taxon".into(), "Rattus".into()));
        assert_eq!(replace.apply(label), "Rattus_A_01");
        let replace_re = renamer(TipRename::ReplaceRegex(
            r"(\w+)_(\w)_\d+".into(),
            "$2 $1".into(),
            false,
        ));
        assert_eq!(replace_re.apply(label), "A Taxon");
        assert!(matches!(
            renamer(TipRename::Remove(String::new())).apply(label),
            Cow::Borrowed(_)
        ));
        assert_eq!(remove.rename("Taxon_B"), None);
    }

    #[test]
    fn test_tip_renamer_bad_regex() {
        assert!(TipRenamer::new(TipRename::RemoveRegex("(".into(), false)).is_err());
        let opts = TreeRenameParameters::Rule(TipRename::ReplaceRegex("[".into(), "".into(), true));
        let output = TempDir::with_prefix("tree-rename").unwrap();
        let files = vec![PathBuf::from(SIMPLE_NWK)];
        let task = TreeRenaming::new(&TreeFmt::Auto, &TreeOutputFmt::Newick, output.path(), &opts);
        assert!(task.rename(&files).is_err());
    }

    #[test]
    fn test_rename_rule_keeps_internal_labels() {
        let opts = TreeRenameParameters::Rule(TipRename::Replace("Taxon_".into(), "T".into()));
        let (_output, trees) = rename_to(SIMPLE_NWK, TreeOutputFmt::Newick, &opts);
        assert_eq!(tips(&trees[0]), ["TA", "TB", "TC", "TD", "TE"]);
        let supports: Vec<f64> = trees[0]
            .preorder()
            .filter_map(|id| trees[0].support_value(id))
            .collect();
        assert_eq!(supports, [98.0, 85.0]);
    }

    #[test]
    fn test_rename_map_file() {
        let names = delimited::parse_delimited_text(Path::new(RENAME_CSV));
        let opts = TreeRenameParameters::Map(names);
        let (_output, trees) = rename_to(SIMPLE_NWK, TreeOutputFmt::Newick, &opts);
        assert_eq!(
            tips(&trees[0]),
            ["Rattus_rattus", "Taxon_B", "Taxon_C", "Taxon_D", "Taxon_E"]
        );
    }

    #[test]
    fn test_rename_nexus_translate() {
        let opts = TreeRenameParameters::Rule(TipRename::Replace("_".into(), " ".into()));
        let (output, trees) = rename_to(SIMPLE_NEX, TreeOutputFmt::Nexus, &opts);
        assert_eq!(trees.len(), 2);
        for tree in &trees {
            assert_eq!(
                tips(tree),
                [
                    "Homo sapiens",
                    "Pan troglodytes",
                    "Gorilla gorilla",
                    "Pongo abelii"
                ]
            );
        }
        let out_file = output.path().join("simple_trees.nex");
        let text = std::fs::read_to_string(out_file).unwrap();
        assert!(text.contains("TRANSLATE"));
        assert!(text.contains("'Pan troglodytes'"));
    }

    #[test]
    fn test_duplicate_tips() {
        let opts = TreeRenameParameters::Rule(TipRename::RemoveRegex("_[A-E]$".into(), false));
        let (_output, trees) = rename_to(SIMPLE_NWK, TreeOutputFmt::Newick, &opts);
        assert_eq!(duplicate_tips(&trees[0]), ["Taxon"]);
    }

    #[test]
    fn test_dry_run() {
        let opts = TreeRenameParameters::Rule(TipRename::RemoveRegex("^Taxon_[AB]$".into(), false));
        let output = TempDir::with_prefix("tree-rename").unwrap();
        let out_dir = output.path().join("out");
        let files = vec![PathBuf::from(SIMPLE_NWK)];
        let renamed = TreeRenaming::new(&TreeFmt::Auto, &TreeOutputFmt::Newick, &out_dir, &opts)
            .dry_run(&files)
            .unwrap();
        assert_eq!(
            renamed,
            [
                ("Taxon_A".to_string(), String::new()),
                ("Taxon_B".to_string(), String::new())
            ]
        );
        assert!(!out_dir.exists());
    }
}
