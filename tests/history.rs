mod utils;

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::thread;

use assert_cmd::Command;
use segul_core::report::RunReport;
use segul_core::report::history::{HISTORY_FILE_NAME, HistoryRecord};

fn segul(dir: &Path) -> Command {
    let mut cmd = utils::segul(dir);
    cmd.env_remove("SEGUL_HISTORY")
        .env("SEGUL_HISTORY_DIR", dir.join("history"));
    cmd
}

/// Convert test alignments into `output` with a relative path.
fn convert(dir: &Path, output: &str) -> Command {
    let mut cmd = segul(dir);
    cmd.args(["align", "convert", "-d"])
        .arg(env::current_dir().unwrap().join("tests/files/alignments"))
        .args(["-f", "nexus", "-F", "fasta", "-o", output, "--log"])
        .arg(format!("{output}.log"));
    cmd
}

fn list(dir: &Path) -> Vec<HistoryRecord> {
    let output = segul(dir)
        .args(["history", "list", "--json"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    serde_json::from_slice(&output).unwrap()
}

fn history_file(dir: &Path) -> PathBuf {
    dir.join("history").join(HISTORY_FILE_NAME)
}

#[test]
fn test_history_lists_and_clears_runs() {
    let tmp = utils::create_tmp_dir().unwrap();
    let dir = tmp.path();
    assert!(list(dir).is_empty());
    convert(dir, "first").assert().success();
    convert(dir, "second").assert().success();

    let runs = list(dir);
    assert_eq!(runs.len(), 2);
    let report_path = &runs[0].report_path;
    assert!(report_path.is_absolute());
    assert!(report_path.ends_with("second/report.json"));
    let report = RunReport::from_path(report_path).unwrap();
    assert_eq!(runs[0].kind, report.kind);
    assert_eq!(runs[0].input_files, report.inputs.primary.len());
    assert_eq!(runs[0].settings_hash, runs[1].settings_hash);

    fs::remove_dir_all(dir.join("first")).unwrap();
    segul(dir)
        .args(["history", "list"])
        .assert()
        .success()
        .stdout(predicates::str::contains("align.convert"))
        .stdout(predicates::str::contains("(missing)"));
    let log = dir.join("segul.log");
    assert!(!log.exists());

    segul(dir)
        .args(["history", "clear", "--older-than", "1", "--yes"])
        .assert()
        .success();
    assert_eq!(list(dir).len(), 2);
    // Without a terminal to ask in, nothing is cleared.
    segul(dir).args(["history", "clear"]).assert().failure();
    assert_eq!(list(dir).len(), 2);
    segul(dir)
        .args(["history", "clear", "--yes"])
        .assert()
        .success();
    assert!(list(dir).is_empty());
    assert!(report_path.is_file());
}

#[test]
fn test_history_opt_out() {
    let tmp = utils::create_tmp_dir().unwrap();
    let dir = tmp.path();
    convert(dir, "flag").arg("--no-history").assert().success();
    convert(dir, "env")
        .env("SEGUL_HISTORY", "off")
        .assert()
        .success();
    assert!(!history_file(dir).exists());
}

#[test]
fn test_history_parallel_runs() {
    let tmp = utils::create_tmp_dir().unwrap();
    let dir = tmp.path();
    thread::scope(|scope| {
        for i in 0..8 {
            scope.spawn(move || convert(dir, &format!("out_{i}")).assert().success());
        }
    });
    let text = fs::read_to_string(history_file(dir)).unwrap();
    assert_eq!(text.lines().count(), 8);
    assert_eq!(list(dir).len(), 8);
}

#[test]
fn test_history_failure_keeps_run() {
    let tmp = utils::create_tmp_dir().unwrap();
    let dir = tmp.path();
    // A file where the history folder should be.
    fs::write(dir.join("history"), "").unwrap();
    convert(dir, "output").assert().success();
    assert!(dir.join("output/report.json").is_file());
}

#[test]
fn test_history_records_reruns_and_partitions() {
    let tmp = utils::create_tmp_dir().unwrap();
    let dir = tmp.path();
    let input = env::current_dir()
        .unwrap()
        .join("tests/files/partition/partition.nex");
    segul(dir)
        .args(["partition", "convert", "-i"])
        .arg(input)
        .args([
            "--input-partition",
            "charset",
            "--output-partition",
            "raxml",
        ])
        .args(["-o", "partition"])
        .assert()
        .success();
    segul(dir)
        .args(["run", "partition/report.json", "-o", "rerun"])
        .assert()
        .success();
    let runs = list(dir);
    assert_eq!(runs.len(), 2);
    assert!(runs[0].report_path.ends_with("rerun/report.json"));
    assert_eq!(runs[0].settings_hash, runs[1].settings_hash);
}
