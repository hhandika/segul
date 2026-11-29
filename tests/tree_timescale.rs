mod utils;

use std::env;
use std::path::PathBuf;

use predicates::prelude::*;
use segul_core::timescale::Chart;

fn fixture(name: &str) -> PathBuf {
    env::current_dir()
        .unwrap()
        .join("tests/files/timescale")
        .join(name)
}

#[test]
fn test_timescale_cite() {
    let tmp = utils::create_tmp_dir().unwrap();
    let mut cmd = utils::segul(tmp.path());
    cmd.args(["tree", "timescale", "cite", "--timescale", "bundled"]);
    cmd.assert()
        .success()
        .stdout(predicate::str::contains("10.18814/epiiugs/2025/025001"))
        .stdout(predicate::str::contains(
            "International Chronostratigraphic Chart",
        ));
}

#[test]
fn test_timescale_export_and_validate() {
    let tmp = utils::create_tmp_dir().unwrap();
    let output = tmp.path().join("chart.json");
    let mut cmd = utils::segul(tmp.path());
    cmd.args([
        "tree",
        "timescale",
        "export",
        "--timescale",
        "bundled",
        "-o",
    ])
    .arg(&output);
    cmd.assert().success();
    let chart = Chart::from_path(&output).unwrap();
    assert_eq!(chart, Chart::bundled());

    let mut cmd = utils::segul(tmp.path());
    cmd.args(["tree", "timescale", "validate", "-i"])
        .arg(&output);
    cmd.assert().success();
}

#[test]
fn test_timescale_validate_rejects_gaps() {
    let tmp = utils::create_tmp_dir().unwrap();
    let mut cmd = utils::segul(tmp.path());
    cmd.args(["tree", "timescale", "validate", "-i"])
        .arg(fixture("gap.json"));
    cmd.assert().failure();
}

#[test]
fn test_timescale_convert_ttl() {
    let tmp = utils::create_tmp_dir().unwrap();
    let output = tmp.path().join("chart.json");
    let mut cmd = utils::segul(tmp.path());
    cmd.args([
        "tree",
        "timescale",
        "convert",
        "--release",
        "v2026-06.9",
        "-i",
    ])
    .arg(fixture("chart_sample.ttl"))
    .arg("-o")
    .arg(&output);
    cmd.assert().success();
    let chart = Chart::from_path(&output).unwrap();
    assert_eq!(chart.source.release, "v2026-06.9");
    assert!(chart.interval("Holocene").is_some());
}
