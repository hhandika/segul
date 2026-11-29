mod utils;

use std::env;

use predicates::prelude::*;

#[test]
fn test_gpu_info_subcommand() {
    let tmp = utils::create_tmp_dir().unwrap();
    let mut cmd = utils::segul(tmp.path());
    cmd.args(["gpu", "info"]);
    cmd.assert()
        .success()
        .stdout(predicate::str::contains("GPU support"));
    tmp.close().unwrap();
}

#[test]
fn test_device_cpu_flag_align_distance_and_tree_infer() {
    let tmp = utils::create_tmp_dir().unwrap();
    let input_dir = env::current_dir().unwrap().join("tests/files/alignments");
    let tree_input = env::current_dir()
        .unwrap()
        .join("tests/files/tree_estimate/dna_6taxa.fas");

    let dist_out = tmp.path().join("dist_out");
    let mut dist_cmd = utils::segul(tmp.path());
    dist_cmd
        .args(["--device", "cpu", "align", "distance", "-d"])
        .arg(&input_dir)
        .args(["-f", "nexus", "-o"])
        .arg(&dist_out);
    dist_cmd.assert().success();
    assert!(dist_out.join("distance_summary.csv").is_file());

    let tree_out = tmp.path().join("tree_out");
    let mut tree_cmd = utils::segul(tmp.path());
    tree_cmd
        .args(["--device", "cpu", "tree", "infer", "-i"])
        .arg(&tree_input)
        .args(["-m", "nj", "-o"])
        .arg(&tree_out);
    tree_cmd.assert().success();
    assert!(tree_out.join("tree_infer_summary.csv").is_file());

    let auto_out = tmp.path().join("auto_out");
    let mut auto_cmd = utils::segul(tmp.path());
    auto_cmd
        .args(["--device", "auto", "tree", "infer", "-i"])
        .arg(&tree_input)
        .args(["-m", "mp", "-o"])
        .arg(&auto_out);
    auto_cmd.assert().success();
    assert!(auto_out.join("tree_infer_summary.csv").is_file());

    tmp.close().unwrap();
}
