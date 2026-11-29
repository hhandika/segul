mod utils;

use std::env;
use std::path::PathBuf;

use segul_core::parser::tree::{Tree, TreeFmt, parse_trees_file};

fn fixture(name: &str) -> PathBuf {
    env::current_dir()
        .unwrap()
        .join("tests/files/trees")
        .join(name)
}

fn tips(tree: &Tree) -> Vec<String> {
    tree.leaves()
        .filter_map(|id| tree.label(id).map(String::from))
        .collect()
}

#[test]
fn test_tree_rename_regex() {
    let tmp = utils::create_tmp_dir().unwrap();
    let output = tmp.path().join("out");
    let mut cmd = utils::segul(tmp.path());
    cmd.args(["tree", "rename", "-i"])
        .arg(fixture("simple.nwk"))
        .args(["--replace-from-re=Taxon_", "--replace-to=T", "-o"])
        .arg(&output);
    cmd.assert().success();

    assert!(output.join("report.json").is_file());
    let trees = parse_trees_file(&output.join("simple.nwk"), TreeFmt::Newick).unwrap();
    assert_eq!(tips(&trees[0]), ["TA", "TB", "TC", "TD", "TE"]);
}

#[test]
fn test_tree_rename_id_map_to_nexus() {
    let tmp = utils::create_tmp_dir().unwrap();
    let output = tmp.path().join("out");
    let mut cmd = utils::segul(tmp.path());
    cmd.args(["tree", "rename", "-i"])
        .arg(fixture("simple.nwk"))
        .arg("--replace-id")
        .arg(fixture("rename.csv"))
        .args(["-F", "nexus", "-o"])
        .arg(&output);
    cmd.assert().success();

    let nex_file = output.join("simple.nex");
    let text = std::fs::read_to_string(&nex_file).unwrap();
    assert!(text.contains("TRANSLATE"));
    let trees = parse_trees_file(&nex_file, TreeFmt::Nexus).unwrap();
    assert_eq!(tips(&trees[0])[0], "Rattus_rattus");
}

#[test]
fn test_tree_rename_dry_run() {
    let tmp = utils::create_tmp_dir().unwrap();
    let output = tmp.path().join("out");
    let mut cmd = utils::segul(tmp.path());
    cmd.args(["tree", "rename", "-i"])
        .arg(fixture("simple.nwk"))
        .args(["--remove=Taxon_", "--dry-run", "-o"])
        .arg(&output);
    cmd.assert().success();
    assert!(!output.exists());
}

#[test]
fn test_tree_rename_requires_option() {
    let tmp = utils::create_tmp_dir().unwrap();
    let mut cmd = utils::segul(tmp.path());
    cmd.args(["tree", "rename", "-i"])
        .arg(fixture("simple.nwk"));
    cmd.assert().failure();

    let mut cmd = utils::segul(tmp.path());
    cmd.args(["tree", "rename", "-i"])
        .arg(fixture("simple.nwk"))
        .arg("--replace-from=Taxon");
    cmd.assert().failure();
}
