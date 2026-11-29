mod utils;

use std::env;
use std::path::PathBuf;

use segul_core::parser::tree::{TreeFmt, parse_trees_file};
use segul_core::report::RunReport;
use segul_core::report::spec::TaskKind;

fn fixture(name: &str) -> PathBuf {
    env::current_dir()
        .unwrap()
        .join("tests/files/trees")
        .join(name)
}

#[test]
fn test_tree_collapse_ufboot() {
    let tmp = utils::create_tmp_dir().unwrap();
    let output = tmp.path().join("out");
    let mut cmd = utils::segul(tmp.path());
    cmd.args(["tree", "collapse", "-i"])
        .arg(fixture("iqtree_abayes.nwk"))
        .args(["--cutoff", "95", "-o"])
        .arg(&output);
    cmd.assert().success();

    let report = RunReport::from_path(&output.join("report.json")).unwrap();
    assert_eq!(report.kind, TaskKind::TreeCollapse);
    let trees = parse_trees_file(&output.join("iqtree_abayes.nwk"), TreeFmt::Newick).unwrap();
    // UFboot 80 and 50 are below 95.
    assert_eq!(trees[0].child_count(trees[0].root()), 5);
    assert_eq!(trees[0].tip_count(), 7);
}

#[test]
fn test_tree_collapse_named_value() {
    let tmp = utils::create_tmp_dir().unwrap();
    let output = tmp.path().join("out");
    let mut cmd = utils::segul(tmp.path());
    cmd.args(["tree", "collapse", "-i"])
        .arg(fixture("iqtree_abayes.nwk"))
        .args(["--cutoff", "0.95", "--support-value", "aBayes", "-o"])
        .arg(&output);
    cmd.assert().success();

    let trees = parse_trees_file(&output.join("iqtree_abayes.nwk"), TreeFmt::Newick).unwrap();
    // aBayes 0.61 and 0.3 are below 0.95, inside a clade that stays.
    let root = trees[0].root();
    assert_eq!(trees[0].child_count(root), 3);
    let clade = trees[0].children(root).nth(1).unwrap();
    assert_eq!(trees[0].child_count(clade), 4);
}

#[test]
fn test_tree_collapse_missing_value() {
    let tmp = utils::create_tmp_dir().unwrap();
    let mut cmd = utils::segul(tmp.path());
    cmd.args(["tree", "collapse", "-i"])
        .arg(fixture("support.nwk"))
        .args(["--cutoff", "70", "--support-value", "gCF", "-o"])
        .arg(tmp.path().join("out"));
    cmd.assert().failure();
}
