mod utils;

use std::env;

use clap::crate_version;
use segul_core::report::RunReport;

#[test]
fn test_version() {
    let version = crate_version!();
    utils::segul(utils::create_tmp_dir().unwrap().path())
        .arg("-V")
        .assert()
        .success()
        .stdout(predicates::str::contains(version));
}

/// Run a task with the arguments and return the threads in its report.
fn threads_used(args: &[&str], env_threads: Option<&str>) -> usize {
    let tmp = utils::create_tmp_dir().unwrap();
    let mut cmd = utils::segul(tmp.path());
    cmd.env_remove("RAYON_NUM_THREADS");
    if let Some(threads) = env_threads {
        cmd.env("RAYON_NUM_THREADS", threads);
    }
    cmd.args(["align", "summary", "-f", "nexus", "-o", "out", "-d"])
        .arg(env::current_dir().unwrap().join("tests/files/alignments"))
        .args(args)
        .assert()
        .success();
    let report = RunReport::from_path(&tmp.path().join("out").join("report.json")).unwrap();
    report.run.platform.threads
}

#[test]
fn test_threads() {
    assert_eq!(threads_used(&["--threads", "2"], None), 2);
    assert_eq!(threads_used(&["--threads", "2"], Some("3")), 2);
    assert_eq!(threads_used(&[], Some("3")), 3);
}

#[test]
fn test_threads_rejects_zero() {
    utils::segul(utils::create_tmp_dir().unwrap().path())
        .args(["--threads", "0", "history", "list"])
        .assert()
        .failure()
        .stderr(predicates::str::contains("--threads"));
}
