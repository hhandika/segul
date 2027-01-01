//! Saving a tree as a view shows it, with a report that repeats the edits.
//!
//! ```rust
//! use segul_core::core::tree::edit::{TreeEdits, TreeSaveOptions};
//! use segul_core::core::tree::view::{TreeView, read_tree_at};
//! use segul_core::parser::tree::{TreeFmt, TreeOutputFmt};
//!
//! let dir = tempfile::tempdir().unwrap();
//! let path = dir.path().join("tree.nwk");
//! std::fs::write(&path, "((A:1,B:2):1,(C:1,D:1):2);").unwrap();
//!
//! let mut view = TreeView::new(read_tree_at(&path, TreeFmt::Auto, 0).unwrap());
//! view.root_at_midpoint().unwrap();
//! let options = TreeSaveOptions::new(TreeOutputFmt::Newick);
//! let saved = TreeEdits::new(&path, 0, &view)
//!     .save(&dir.path().join("rooted.nwk"), &options)
//!     .unwrap();
//! assert_eq!(saved.trees, 1);
//! assert!(saved.edits.report.is_ok());
//! ```

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use anyhow::{Context, Error, Result, bail};

use crate::core::tree::recipe::{TreeRooting, TreeViewState};
use crate::core::tree::view::{TreeView, read_tree_at};
use crate::parser::tree::{ParseOptions, Tree, TreeFmt, TreeOutputFmt, TreeReader};
use crate::report::edit::{SavedEdits, is_same_file, report_path_beside};
use crate::report::spec::{EditedSource, TaskKind, TreeEditParams};
use crate::report::stats::TreeEditStats;
use crate::report::{PendingReport, ReportContext, RunReportBuilder, WrittenReport};
use crate::writer::tree::{
    TreeWriteOptions, TreeWriter, to_newick_string, write_nexml_trees, write_nexus_trees,
    write_phyloxml_trees,
};

/// How [`TreeEdits::save`] writes the file.
#[derive(Debug, Clone, Copy)]
pub struct TreeSaveOptions {
    pub format: TreeOutputFmt,
    pub gzip: bool,
    /// Writes the other trees of the file too, in place.
    pub all_trees: bool,
}

impl TreeSaveOptions {
    /// Writes the edited tree alone, without compression.
    pub fn new(format: TreeOutputFmt) -> Self {
        Self {
            format,
            gzip: false,
            all_trees: false,
        }
    }
}

/// What [`TreeEdits::save`] wrote.
#[derive(Debug)]
pub struct SavedTrees {
    pub trees: usize,
    pub edits: SavedEdits,
}

/// A tree of a file as a view shows it: its root, clade order, collapsed
/// branches, and new tip names.
pub struct TreeEdits<'a> {
    path: &'a Path,
    index: usize,
    view: &'a TreeView,
    tip_names: BTreeMap<String, String>,
    context: ReportContext,
}

impl<'a> TreeEdits<'a> {
    /// `view` shows tree `index` (zero-based) of the file at `path`.
    pub fn new(path: &'a Path, index: usize, view: &'a TreeView) -> Self {
        Self {
            path,
            index,
            view,
            tip_names: BTreeMap::new(),
            context: ReportContext::default(),
        }
    }

    /// New tip names by the name in the file.
    pub fn with_tip_names(mut self, names: BTreeMap<String, String>) -> Self {
        self.tip_names = names;
        self
    }

    pub fn with_report_context(mut self, context: ReportContext) -> Self {
        self.context = context;
        self
    }

    /// Writes the tree to `output`, which may be the file it came from, with
    /// a report beside it. An existing file is replaced once the new one is
    /// written.
    pub fn save(&self, output: &Path, options: &TreeSaveOptions) -> Result<SavedTrees> {
        let edited = self.edited_tree();
        // Once saved, the file may no longer hold what the view came from.
        let repeats = self.check_repeats(&edited, options.format);
        let stats = self.stats(&edited);
        let trees = if options.all_trees {
            self.file_trees(edited)?
        } else {
            vec![edited]
        };
        let is_replaced = is_same_file(output, self.path);
        let pending = repeats.and_then(|()| {
            RunReportBuilder::new(TaskKind::TreeEdit, &self.context)
                .primary_inputs(&[self.path.to_path_buf()])
                .link_same_folder()
                .read_inputs(parent_dir(output))
        });
        write_replacing(output, &trees, options)?;
        let files = vec![output.to_path_buf()];
        let report = pending.and_then(|pending| {
            let stats = TreeEditStats {
                trees_written: trees.len(),
                ..stats
            };
            self.write_report(pending, stats, output, options, is_replaced)
        });
        Ok(SavedTrees {
            trees: trees.len(),
            edits: SavedEdits { files, report },
        })
    }

    /// Makes the edits in `params` to `file` again, in `output_dir`. Fails
    /// with [`OriginalFileNeeded`](crate::report::edit::OriginalFileNeeded)
    /// when `file` is not the original.
    pub fn repeat(
        params: &TreeEditParams,
        file: &Path,
        output_dir: &Path,
        context: &ReportContext,
    ) -> Result<WrittenReport> {
        params.source.check(file)?;
        // The name may come from a report someone else wrote.
        let name = Path::new(&params.file_name)
            .file_name()
            .context("Failed reading the tree file name")?;
        let output = output_dir.join(name);
        if output.exists() {
            bail!("{} already exists. Use another folder", output.display());
        }
        let options = TreeSaveOptions {
            format: params.output_format.parse().map_err(Error::msg)?,
            gzip: params.gzip,
            all_trees: params.all_trees,
        };
        let state: TreeViewState = serde_json::from_value(params.view.clone())
            .context("Failed reading the edits in the report")?;
        let mut view = TreeView::new(read_tree_at(file, TreeFmt::Auto, params.tree_index)?);
        state.apply(&mut view)?;
        fs::create_dir_all(output_dir)
            .with_context(|| format!("Failed creating {}", output_dir.display()))?;
        TreeEdits::new(file, params.tree_index, &view)
            .with_tip_names(params.tip_names.clone())
            .with_report_context(context.clone())
            .save(&output, &options)?
            .edits
            .report
    }

    fn write_report(
        &self,
        pending: PendingReport,
        stats: TreeEditStats,
        output: &Path,
        options: &TreeSaveOptions,
        is_replaced: bool,
    ) -> Result<WrittenReport> {
        let source: EditedSource = pending.source(is_replaced);
        let params = TreeEditParams {
            source,
            output_format: options.format.to_string(),
            file_name: output
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
            gzip: options.gzip,
            tree_index: self.index,
            all_trees: options.all_trees,
            view: serde_json::to_value(self.state())?,
            tip_names: self.tip_names.clone(),
        };
        let path = report_path_beside(output, is_replaced)?;
        pending.finish(&params, &stats, &[("tree", output.to_path_buf())], &path)
    }

    // Folding hides clades without changing the tree.
    fn state(&self) -> TreeViewState {
        TreeViewState {
            folded: Vec::new(),
            ..TreeViewState::capture(self.view)
        }
    }

    fn edited_tree(&self) -> Tree {
        renamed(self.view.tree().clone(), &self.tip_names)
    }

    // Every tree of the file, with `edited` in its place.
    fn file_trees(&self, edited: Tree) -> Result<Vec<Tree>> {
        let reader = TreeReader::open(self.path, TreeFmt::Auto, ParseOptions::default())?;
        let mut trees = reader.collect::<Result<Vec<Tree>>>()?;
        let tree = trees
            .get_mut(self.index)
            .with_context(|| format!("Failed finding tree {} in the file", self.index + 1))?;
        *tree = edited;
        Ok(trees)
    }

    // Fails when the recorded edits would write another tree, such as for
    // tips that share a name.
    fn check_repeats(&self, edited: &Tree, format: TreeOutputFmt) -> Result<()> {
        let mut view = TreeView::new(read_tree_at(self.path, TreeFmt::Auto, self.index)?);
        self.state().apply(&mut view)?;
        let again = renamed(view.tree().clone(), &self.tip_names);
        if text_of(&again, format)? != text_of(edited, format)? {
            bail!("These edits cannot be repeated from the file");
        }
        Ok(())
    }

    fn stats(&self, edited: &Tree) -> TreeEditStats {
        let inner = |tree: &Tree| tree.preorder().filter(|&id| !tree.is_leaf(id)).count();
        let tree = self.view.tree();
        let tips_renamed = tree
            .leaves()
            .filter_map(|id| tree.label(id))
            .filter(|&name| self.tip_names.get(name).is_some_and(|new| new != name))
            .count();
        TreeEditStats {
            tips: edited.leaves().count(),
            trees_written: 1,
            tips_renamed,
            is_rerooted: self.state().rooting != TreeRooting::File,
            branches_collapsed: inner(self.view.source_tree()).saturating_sub(inner(tree)),
        }
    }
}

fn renamed(mut tree: Tree, names: &BTreeMap<String, String>) -> Tree {
    if !names.is_empty() {
        tree.rename_tips(|label| names.get(label).cloned());
    }
    tree
}

fn text_of(tree: &Tree, format: TreeOutputFmt) -> Result<Vec<u8>> {
    let options = TreeWriteOptions::default();
    let trees = std::slice::from_ref(tree);
    let mut out = Vec::new();
    match format {
        TreeOutputFmt::Newick | TreeOutputFmt::ExtendedNewick => {
            out = to_newick_string(tree, &options).into_bytes();
        }
        TreeOutputFmt::Nexus => write_nexus_trees(&mut out, trees, &options)?,
        TreeOutputFmt::PhyloXml => write_phyloxml_trees(&mut out, trees, &options)?,
        TreeOutputFmt::NeXml => write_nexml_trees(&mut out, trees, &options)?,
    }
    Ok(out)
}

// Writes beside `output` and renames over it, since the writer never
// replaces a file.
fn write_replacing(output: &Path, trees: &[Tree], options: &TreeSaveOptions) -> Result<()> {
    let name = output
        .file_name()
        .context("Failed reading the output file name")?;
    let written = output.with_file_name(format!(".{}.segul-save", name.to_string_lossy()));
    let _ = fs::remove_file(&written);
    let write_options = TreeWriteOptions {
        gzip: options.gzip,
        ..TreeWriteOptions::default()
    };
    TreeWriter::new(&written, options.format, write_options)
        .write_trees(trees)
        .and_then(|()| {
            fs::rename(&written, output)
                .with_context(|| format!("Failed to save {}", output.display()))
        })
        .inspect_err(|_| {
            let _ = fs::remove_file(&written);
        })
}

fn parent_dir(path: &Path) -> &Path {
    path.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}

#[cfg(test)]
mod test {
    use std::path::PathBuf;

    use tempfile::TempDir;

    use super::*;
    use crate::core::tree::collapse::CollapseRule;
    use crate::core::tree::view::Ladder;
    use crate::report::edit::OriginalFileNeeded;
    use crate::report::rerun::{RerunOptions, rerun_report};
    use crate::report::verify::{VerifyScope, verify_report};

    const TREES: &str =
        "((A:1,B:2)90:1,(C:1,(D:1,E:3)20:1)80:2);\n(A:1,(B:1,(C:1,D:1):1):1,E:1);\n";

    fn trees(dir: &TempDir) -> PathBuf {
        let path = dir.path().join("trees.nwk");
        fs::write(&path, TREES).unwrap();
        path
    }

    // Tree 0 rerooted, collapsed, ladderized, rotated, and renamed.
    fn edited(path: &Path) -> (TreeView, BTreeMap<String, String>) {
        let mut view = TreeView::new(read_tree_at(path, TreeFmt::Auto, 0).unwrap());
        let tip = view.find_tips("E")[0];
        view.root_on(tip).unwrap();
        assert!(view.set_collapse(Some(CollapseRule::new(50.0))).unwrap() > 0);
        view.ladderize(Ladder::Increasing);
        let root = view.tree().root();
        view.rotate(root);
        let names = BTreeMap::from([("A".to_string(), "Mus musculus".to_string())]);
        (view, names)
    }

    fn rerun(report: &Path, output: &Path, input: Option<&Path>) -> Result<()> {
        let options = RerunOptions {
            output_dir: Some(output.to_path_buf()),
            input_file: input.map(Path::to_path_buf),
            ..RerunOptions::default()
        };
        rerun_report(report, &options).map(|_| ())
    }

    #[test]
    fn test_rerun_writes_the_same_trees() {
        for (format, name, gzip) in [
            (TreeOutputFmt::Newick, "out.nwk", false),
            (TreeOutputFmt::Newick, "out.nwk.gz", true),
            (TreeOutputFmt::Nexus, "out.nex", false),
            (TreeOutputFmt::PhyloXml, "out.xml", false),
            (TreeOutputFmt::NeXml, "out.nexml", false),
        ] {
            for all_trees in [false, true] {
                let dir = TempDir::new().unwrap();
                let path = trees(&dir);
                let (view, names) = edited(&path);
                let output = dir.path().join(name);
                let options = TreeSaveOptions {
                    format,
                    gzip,
                    all_trees,
                };
                let saved = TreeEdits::new(&path, 0, &view)
                    .with_tip_names(names)
                    .save(&output, &options)
                    .unwrap();
                assert_eq!(saved.trees, if all_trees { 2 } else { 1 });
                let report = saved.edits.report.unwrap();
                let stats = report.report.statistics.as_ref().unwrap();
                assert_eq!(stats["tips_renamed"], 1);
                assert_eq!(stats["is_rerooted"], true);
                assert!(stats["branches_collapsed"].as_u64() > Some(0));
                let again = dir.path().join("again");
                rerun(&report.path, &again, None).unwrap();
                assert_eq!(
                    fs::read(again.join(name)).unwrap(),
                    fs::read(&output).unwrap(),
                    "{name} {all_trees}"
                );
            }
        }
    }

    #[test]
    fn test_replaced_file_needs_the_original() {
        let dir = TempDir::new().unwrap();
        let path = trees(&dir);
        let original = dir.path().join("original.nwk");
        fs::copy(&path, &original).unwrap();
        let (view, names) = edited(&path);
        let mut options = TreeSaveOptions::new(TreeOutputFmt::Newick);
        options.all_trees = true;
        let report = TreeEdits::new(&path, 0, &view)
            .with_tip_names(names)
            .save(&path, &options)
            .unwrap()
            .edits
            .report
            .unwrap();
        assert!(!dir.path().join(".trees.nwk.segul-save").exists());
        assert_eq!(report.report.parameters["source"]["is_replaced"], true);
        let check = verify_report(&report.path, None, None, VerifyScope::All).unwrap();
        assert!(check.passed);

        let again = dir.path().join("again");
        let err = rerun(&report.path, &again, None).unwrap_err();
        assert!(err.downcast_ref::<OriginalFileNeeded>().is_some(), "{err}");
        rerun(&report.path, &again, Some(&original)).unwrap();
        assert_eq!(
            fs::read(again.join("trees.nwk")).unwrap(),
            fs::read(&path).unwrap()
        );
        // A rerun never replaces a file.
        assert!(rerun(&report.path, &again, Some(&original)).is_err());
    }

    #[test]
    fn test_saves_without_a_report_when_edits_do_not_repeat() {
        let dir = TempDir::new().unwrap();
        let path = trees(&dir);
        let (view, _) = edited(&path);
        fs::write(&path, "(A,B,C);").unwrap();
        let output = dir.path().join("out.nwk");
        let saved = TreeEdits::new(&path, 0, &view)
            .save(&output, &TreeSaveOptions::new(TreeOutputFmt::Newick))
            .unwrap();
        assert!(output.is_file());
        assert!(saved.edits.report.is_err());
        assert!(!dir.path().join("out_report.json").exists());
    }
}
