//! Collapse weakly supported branches into polytomies.
//!
//! Internal branches with support below a cutoff are removed, and their
//! children join the parent node. The removed branch length is added to
//! each child, so root-to-tip distances and node ages stay the same. Tips,
//! the root, hybrid nodes, and nodes without support are kept.
//!
//! Labels with several values, such as IQ-TREE `82.1/99`, are compared on
//! one value: UFboot or the first by default, or the one named. Cutoffs
//! follow the scale of the value, so `70` and `0.7` collapse the same
//! branches of a tree with values from 0 to 1.
//!
//! # Example
//!
//! ```
//! use segul_core::core::tree::collapse::{CollapseRule, collapse_tree};
//! use segul_core::parser::tree::parse_tree_str;
//! use segul_core::writer::tree::{TreeWriteOptions, to_newick_string};
//!
//! let tree = parse_tree_str("((A:1,B:1)40:1,(C:1,D:1)95:1);").unwrap();
//! let (collapsed, count) = collapse_tree(&tree, &CollapseRule::new(70.0)).unwrap();
//! assert_eq!(count, 1);
//! let newick = to_newick_string(&collapsed, &TreeWriteOptions::default());
//! assert_eq!(newick, "(A:2,B:2,(C:1,D:1)95:1);");
//! ```

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use anyhow::{Result, bail};
use colored::Colorize;
use rayon::prelude::*;

use crate::core::tree::convert::output_tree_path;
use crate::core::tree::support::{SupportParts, node_support_parts};
use crate::helper::progress::{self, ProgressReporter};
use crate::helper::utils;
use crate::parser::tree::{
    AnnotationTarget, NodeId, ParseOptions, Tree, TreeFmt, TreeOutputFmt, TreeReader,
};
use crate::report::spec::{TaskKind, TreeCollapseParams, canonical};
use crate::report::stats::TaskCounts;
use crate::report::{DirSnapshot, ReportContext, RunReportBuilder, WrittenReport, report_path};
use crate::writer::tree::{TreeWriteOptions, TreeWriter};

/// Which value of support labels a [`CollapseRule`] compares.
#[derive(Debug, Clone, PartialEq, Default)]
enum SupportValue {
    /// UFboot, or else the first value.
    #[default]
    Default,
    Index(usize),
    Name(String),
}

/// Collapse branches with support below `cutoff`.
#[derive(Debug, Clone, PartialEq)]
pub struct CollapseRule {
    cutoff: f64,
    value: SupportValue,
}

impl CollapseRule {
    /// Compares UFboot, or the first value, with `cutoff`.
    pub fn new(cutoff: f64) -> Self {
        Self {
            cutoff,
            value: SupportValue::Default,
        }
    }

    /// Compares the value named `name`, such as `SH-aLRT`, ignoring case.
    pub fn with_part_name(mut self, name: &str) -> Self {
        self.value = SupportValue::Name(name.trim().to_string());
        self
    }

    /// Compares value `index` of labels with several values, counting from
    /// zero. Out of range indices use the default value.
    pub fn with_part_index(mut self, index: usize) -> Self {
        self.value = SupportValue::Index(index);
        self
    }

    pub fn cutoff(&self) -> f64 {
        self.cutoff
    }

    /// Name of the compared value, when one was given by name.
    pub fn part_name(&self) -> Option<&str> {
        match &self.value {
            SupportValue::Name(name) => Some(name),
            _ => None,
        }
    }

    /// Index of the compared value, when one was given by index.
    pub fn part_index(&self) -> Option<usize> {
        match &self.value {
            SupportValue::Index(index) => Some(*index),
            _ => None,
        }
    }

    /// Index of the compared value in `parts`, and the cutoff on that
    /// value's scale. Fails when a named value is missing.
    pub fn resolve(&self, parts: &SupportParts) -> Result<(usize, f64)> {
        let index = match &self.value {
            SupportValue::Default => parts.default_part(),
            SupportValue::Index(i) if *i < parts.len() => *i,
            SupportValue::Index(_) => parts.default_part(),
            SupportValue::Name(name) => match parts.index_of(name) {
                Some(i) => i,
                None if parts.is_empty() => 0,
                None => bail!(
                    "No {name} value in support labels. Values: {}",
                    parts.names().join(", ")
                ),
            },
        };
        let cutoff = match (parts.is_fraction(index), self.cutoff) {
            (true, c) if c > 1.0 => c / 100.0,
            (false, c) if c <= 1.0 && !parts.is_empty() => c * 100.0,
            (_, c) => c,
        };
        Ok((index, cutoff))
    }

    /// Per node, whether its branch is collapsed.
    pub fn weak_nodes(&self, tree: &Tree) -> Result<Vec<bool>> {
        let parts = SupportParts::detect(tree);
        let mut weak = vec![false; tree.len()];
        if parts.is_empty() {
            return Ok(weak);
        }
        let (index, cutoff) = self.resolve(&parts)?;
        for id in tree.preorder() {
            if tree.hybrid_info(id).is_some() {
                continue;
            }
            if let Some(value) = node_support_parts(tree, id).get(index).copied().flatten() {
                weak[id.index()] = value < cutoff;
            }
        }
        Ok(weak)
    }
}

impl fmt::Display for CollapseRule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.cutoff)?;
        match &self.value {
            SupportValue::Name(name) => write!(f, " ({name})"),
            _ => Ok(()),
        }
    }
}

/// A collapsed tree with where each node went.
pub(crate) struct CollapseMap {
    /// Old node index to its new id; collapsed nodes go to the node their
    /// children joined.
    pub(crate) to_new: Vec<NodeId>,
    /// New node index to its old id.
    pub(crate) to_old: Vec<NodeId>,
    /// Branches collapsed.
    pub(crate) count: usize,
}

/// Collapses branches below the cutoff of `rule`. Returns the new tree and
/// how many branches were collapsed.
pub fn collapse_tree(tree: &Tree, rule: &CollapseRule) -> Result<(Tree, usize)> {
    let (tree, map) = collapse_mapped(tree, rule)?;
    Ok((tree, map.count))
}

/// Collapses branches below the cutoff of `rule`, with where each node went.
pub(crate) fn collapse_mapped(tree: &Tree, rule: &CollapseRule) -> Result<(Tree, CollapseMap)> {
    let weak = rule.weak_nodes(tree)?;
    Ok(collapse_nodes(tree, &weak))
}

// Rebuilds `tree` without the nodes marked in `weak`. Their children join
// the nearest kept ancestor, with the removed lengths added to theirs.
fn collapse_nodes(tree: &Tree, weak: &[bool]) -> (Tree, CollapseMap) {
    let count = weak.iter().filter(|&&w| w).count();
    let mut out = Tree::with_capacity(tree.len() - count, 0);
    out.metadata = tree.metadata.clone();
    out.set_support_source(tree.support_source().clone());
    if let Some(taxa) = tree.taxa() {
        out.set_taxa(taxa.clone());
    }
    let src_root = tree.root();
    let root = out.add_node();
    out.set_root(root);
    let mut to_new = vec![root; tree.len()];
    let mut to_old = Vec::with_capacity(tree.len() - count);
    copy_node(tree, &mut out, src_root, root);
    if let Some(length) = tree.branch_length(src_root) {
        out.set_branch_length(root, length);
    }
    to_new[src_root.index()] = root;
    to_old.push(src_root);

    let mut last_child: Vec<Option<NodeId>> = vec![None];
    // Source node, new parent, and the length removed above it, if any.
    let mut stack: Vec<(NodeId, NodeId, Option<f64>)> = Vec::new();
    push_children(tree, src_root, root, None, &mut stack);
    while let Some((src, parent, removed)) = stack.pop() {
        let length = match (tree.branch_length(src), removed) {
            (Some(own), Some(extra)) => Some(add_lengths(own, extra)),
            (own, extra) => own.or(extra),
        };
        if weak[src.index()] {
            to_new[src.index()] = parent;
            push_children(tree, src, parent, length, &mut stack);
            continue;
        }
        let id = out.add_node();
        copy_node(tree, &mut out, src, id);
        if let Some(length) = length {
            out.set_branch_length(id, length);
        }
        out.attach_child(parent, id, last_child[parent.index()]);
        last_child[parent.index()] = Some(id);
        last_child.push(None);
        to_new[src.index()] = id;
        to_old.push(src);
        push_children(tree, src, id, None, &mut stack);
    }
    let map = CollapseMap {
        to_new,
        to_old,
        count,
    };
    (out, map)
}

// Sum rounded to 12 significant digits, so 0.4 + 0.2 writes as 0.6.
fn add_lengths(a: f64, b: f64) -> f64 {
    let sum = a + b;
    format!("{sum:.11e}").parse().unwrap_or(sum)
}

// Children are pushed in reverse so they come off the stack in order.
fn push_children(
    tree: &Tree,
    src: NodeId,
    parent: NodeId,
    removed: Option<f64>,
    stack: &mut Vec<(NodeId, NodeId, Option<f64>)>,
) {
    let children: Vec<NodeId> = tree.children(src).collect();
    stack.extend(children.into_iter().rev().map(|c| (c, parent, removed)));
}

fn copy_node(tree: &Tree, out: &mut Tree, src: NodeId, id: NodeId) {
    match tree.taxon_id(src) {
        Some(taxon) => out.set_interned_label(id, taxon, tree.is_quoted_label(src)),
        None => {
            if let Some(label) = tree.label(src) {
                out.set_label(id, label, tree.is_quoted_label(src));
            }
        }
    }
    for annotation in tree.node_annotations(src) {
        out.add_annotation(id, AnnotationTarget::Node, annotation.clone());
    }
    for annotation in tree.branch_annotations(src) {
        out.add_annotation(id, AnnotationTarget::Branch, annotation.clone());
    }
    if let Some(info) = tree.hybrid_info(src) {
        out.set_hybrid_info(id, info.clone());
    }
}

/// Trees written and branches collapsed by [`TreeCollapse`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CollapseCounts {
    pub trees: usize,
    pub branches: usize,
}

/// Collapse weakly supported branches in tree files.
pub struct TreeCollapse<'a> {
    input_fmt: &'a TreeFmt,
    output_fmt: &'a TreeOutputFmt,
    output_dir: &'a Path,
    rule: &'a CollapseRule,
    parse_opts: ParseOptions,
    write_opts: TreeWriteOptions,
    report_context: ReportContext,
    progress: Option<&'a dyn ProgressReporter>,
}

impl<'a> TreeCollapse<'a> {
    pub fn new(
        input_fmt: &'a TreeFmt,
        output_fmt: &'a TreeOutputFmt,
        output_dir: &'a Path,
        rule: &'a CollapseRule,
    ) -> Self {
        Self {
            input_fmt,
            output_fmt,
            output_dir,
            rule,
            parse_opts: ParseOptions::default(),
            write_opts: TreeWriteOptions::default(),
            report_context: ReportContext::default(),
            progress: None,
        }
    }

    /// Customize parser options. Annotations are always read, since they
    /// may hold support values.
    pub fn with_parse_options(mut self, opts: ParseOptions) -> Self {
        self.parse_opts = ParseOptions {
            parse_annotations: true,
            ..opts
        };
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
    pub fn params(&self) -> TreeCollapseParams {
        TreeCollapseParams {
            input_format: canonical::tree_fmt(self.input_fmt).to_string(),
            output_format: canonical::tree_output_fmt(self.output_fmt).to_string(),
            cutoff: self.rule.cutoff(),
            support_value: self.rule.part_name().map(String::from),
            translate: self.write_opts.use_translate,
            strip_annotations: !self.write_opts.write_annotations,
            gzip: self.write_opts.gzip,
        }
    }

    /// Collapse branches in `files` and write the trees to the output
    /// directory.
    pub fn collapse(&self, files: &[PathBuf]) -> Result<CollapseCounts> {
        progress::report_start(self.progress, files.len());
        let spin = utils::set_spinner();
        spin.set_message("Collapsing weak branches...");
        let branches = AtomicUsize::new(0);
        let trees = files
            .par_iter()
            .map(|file| self.collapse_file(file, &branches))
            .collect::<Result<Vec<_>>>()?
            .into_iter()
            .sum();
        spin.finish_with_message("Finished collapsing weak branches!\n");
        let counts = CollapseCounts {
            trees,
            branches: branches.into_inner(),
        };
        self.print_output_info(counts);
        Ok(counts)
    }

    /// Collapse branches and write a unified `report.json`.
    pub fn collapse_with_report(&self, files: &[PathBuf]) -> Result<WrittenReport> {
        let mut sorted = files.to_vec();
        alphanumeric_sort::sort_path_slice(&mut sorted);
        let snapshot = DirSnapshot::capture(self.output_dir);
        let builder = RunReportBuilder::new(TaskKind::TreeCollapse, &self.report_context)
            .primary_inputs(&sorted)
            .parameters(&self.params())?;
        let counts = self.collapse(&sorted)?;
        let written = snapshot.written_files(self.output_dir);
        let task_counts = TaskCounts {
            files_read: sorted.len(),
            files_written: written.len(),
            items_processed: Some(counts.trees),
            items_skipped: None,
        };
        let report_file = report_path(self.output_dir, None);
        builder
            .outputs(self.output_dir, written.into_iter().map(|p| ("tree", p)))
            .statistics(&task_counts)?
            .write_report(&report_file)
    }

    fn collapse_file(&self, input: &Path, branches: &AtomicUsize) -> Result<usize> {
        let output_path = output_tree_path(
            self.output_dir,
            input,
            *self.output_fmt,
            self.write_opts.gzip,
        );
        progress::track(self.progress, input, || {
            let reader = TreeReader::open(input, *self.input_fmt, self.parse_opts.clone())?;
            let writer = TreeWriter::new(&output_path, *self.output_fmt, self.write_opts.clone());
            let trees = reader.map(|tree| {
                progress::check_cancelled(self.progress)?;
                let (tree, count) = collapse_tree(&tree?, self.rule)?;
                branches.fetch_add(count, Ordering::Relaxed);
                Ok(tree)
            });
            writer.write_stream(trees)
        })
    }

    fn print_output_info(&self, counts: CollapseCounts) {
        log::info!("{}", "Output".yellow());
        log::info!("{:18}: {}", "Output dir", self.output_dir.display());
        log::info!("{:18}: {}", "Output format", self.output_fmt);
        log::info!("{:18}: {}", "Cutoff", self.rule);
        log::info!("{:18}: {}", "Trees written", utils::fmt_num(&counts.trees));
        log::info!(
            "{:18}: {}",
            "Branches collapsed",
            utils::fmt_num(&counts.branches)
        );
    }
}

#[cfg(test)]
mod test {
    use super::*;

    use tempfile::TempDir;

    use crate::parser::tree::{parse_tree_str, parse_trees_file};
    use crate::writer::tree::to_newick_string;

    const SUPPORT_NWK: &str = "../../tests/files/trees/support.nwk";

    fn collapse(newick: &str, rule: &CollapseRule) -> (String, usize) {
        let tree = parse_tree_str(newick).unwrap();
        let (tree, count) = collapse_tree(&tree, rule).unwrap();
        (to_newick_string(&tree, &TreeWriteOptions::default()), count)
    }

    #[test]
    fn test_collapse_lengths() {
        // The removed length joins each child, and nested weak nodes add up.
        let (newick, count) = collapse(
            "(((A:1,B:2)30:0.5,C:1)40:1,(D:1,E:1)90:1);",
            &CollapseRule::new(50.0),
        );
        assert_eq!(count, 2);
        assert_eq!(newick, "(A:2.5,B:3.5,C:2,(D:1,E:1)90:1);");
        let (newick, _) = collapse("((A:0.2,B:0.1)30:0.4,C:1);", &CollapseRule::new(50.0));
        assert_eq!(newick, "(A:0.6,B:0.5,C:1);");
        // Missing lengths stay missing.
        let (newick, _) = collapse("((A,B)30,C);", &CollapseRule::new(50.0));
        assert_eq!(newick, "(A,B,C);");
        // Nodes without support, and the cutoff itself, are kept.
        let (newick, count) = collapse("((A,B)50,(C,D)Clade);", &CollapseRule::new(50.0));
        assert_eq!(count, 0);
        assert_eq!(newick, "((A,B)50,(C,D)Clade);");
    }

    #[test]
    fn test_collapse_scale() {
        let newick = "((A,B)0.6,(C,D)0.99);";
        assert_eq!(collapse(newick, &CollapseRule::new(70.0)).1, 1);
        assert_eq!(collapse(newick, &CollapseRule::new(0.7)).1, 1);
        assert_eq!(collapse("((A,B)60,(C,D)99);", &CollapseRule::new(0.7)).1, 1);
    }

    #[test]
    fn test_collapse_parts() {
        let tree = std::fs::read_to_string(SUPPORT_NWK).unwrap();
        // UFboot by default: 99, 96, 80, and 50.
        let (newick, count) = collapse(&tree, &CollapseRule::new(95.0));
        assert_eq!(count, 2);
        assert!(newick.contains("(C:0.1,D:0.2)70/96:0.4"));
        // SH-aLRT: 90, 70, 85, and 60.
        let rule = CollapseRule::new(80.0).with_part_name("sh-alrt");
        assert_eq!(collapse(&tree, &rule).1, 2);
        let rule = CollapseRule::new(80.0).with_part_index(0);
        assert_eq!(collapse(&tree, &rule).1, 2);
        let parsed = parse_tree_str(&tree).unwrap();
        let rule = CollapseRule::new(80.0).with_part_name("aBayes");
        assert!(collapse_tree(&parsed, &rule).is_err());
    }

    #[test]
    fn test_collapse_map() {
        let tree = parse_tree_str("((A,B)30,(C,D)90);").unwrap();
        let (out, map) = collapse_mapped(&tree, &CollapseRule::new(50.0)).unwrap();
        let weak = tree.parent(tree.leaves().next().unwrap()).unwrap();
        assert_eq!(map.to_new[weak.index()], out.root());
        assert_eq!(map.to_old.len(), out.len());
        for (new, old) in map.to_old.iter().enumerate() {
            assert_eq!(map.to_new[old.index()].index(), new);
        }
        assert_eq!(out.child_count(out.root()), 3);
        assert_eq!(out.tip_count(), 4);
    }

    #[test]
    fn test_tree_collapse_files() {
        let output = TempDir::with_prefix("tree-collapse").unwrap();
        let files = vec![PathBuf::from(SUPPORT_NWK)];
        let rule = CollapseRule::new(95.0);
        let counts =
            TreeCollapse::new(&TreeFmt::Auto, &TreeOutputFmt::Newick, output.path(), &rule)
                .collapse(&files)
                .unwrap();
        assert_eq!(
            counts,
            CollapseCounts {
                trees: 1,
                branches: 2
            }
        );
        let out = output_tree_path(
            output.path(),
            Path::new(SUPPORT_NWK),
            TreeOutputFmt::Newick,
            false,
        );
        let trees = parse_trees_file(&out, TreeFmt::Auto).unwrap();
        assert_eq!(trees[0].child_count(trees[0].root()), 5);
    }
}
