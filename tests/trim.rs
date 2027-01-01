mod utils;

use std::fs;
use std::path::Path;

use assert_cmd::Command;
use predicates::str::contains;
use segul_core::report::FrontendInfo;
use segul_core::report::methods::{MethodsFormat, render_methods};
use segul_core::report::rerun::{RerunOptions, rerun_report};
use segul_core::report::stats::ReportStatistics;
use tempfile::TempDir;

const ALIGNMENT: &str = ">a\nATG---CCCAAA\n>b\nATGC--CCCAAG\n>c\nATGA--CCC---\n>d\nATGG--CCCAAT\n";

fn setup() -> TempDir {
    let dir = utils::create_tmp_dir().unwrap();
    fs::create_dir(dir.path().join("in")).unwrap();
    fs::write(dir.path().join("in").join("gene.fas"), ALIGNMENT).unwrap();
    dir
}

fn trim(dir: &Path, options: &[&str]) -> Command {
    let mut cmd = utils::segul(dir);
    cmd.args(["align", "trim", "-F", "fasta", "-o", "out"])
        .args(options);
    cmd
}

fn output(dir: &Path, folder: &str) -> Vec<String> {
    let path = dir.join("out").join(folder).join("gene.fas");
    fs::read_to_string(path)
        .unwrap()
        .lines()
        .filter(|line| !line.starts_with('>'))
        .map(String::from)
        .collect()
}

fn removed_sites(dir: &Path) -> Vec<String> {
    fs::read_to_string(dir.join("out").join("removed_sites.csv"))
        .unwrap()
        .lines()
        .skip(1)
        .map(String::from)
        .collect()
}

#[test]
fn test_zero_missing_data_keeps_complete_sites() {
    let dir = setup();
    trim(dir.path(), &["-d", "in", "--missing-data", "0"])
        .assert()
        .success();
    assert_eq!(
        output(dir.path(), "trimmed_alignments"),
        ["ATGCCC"; 4].map(String::from)
    );
    assert_eq!(
        removed_sites(dir.path()),
        ["gene.fas,4,6,missing_data", "gene.fas,10,12,missing_data"]
    );
}

#[test]
fn test_threshold_keeps_sites_at_the_limit() {
    let dir = setup();
    trim(dir.path(), &["-d", "in", "--missing-data", "0.25"])
        .assert()
        .success();
    assert_eq!(removed_sites(dir.path()), ["gene.fas,5,6,missing_data"]);
}

#[test]
fn test_combined_criteria_and_removed_alignments() {
    let dir = setup();
    let options = [
        "-d",
        "in",
        "--missing-data",
        "0.5",
        "--remove-singletons",
        "--codon",
        "--save-removed",
    ];
    trim(dir.path(), &options).assert().success();
    assert_eq!(output(dir.path(), "trimmed_alignments")[0], "ATGCCC");
    assert_eq!(output(dir.path(), "removed_alignments")[0], "---AAA");
    assert_eq!(
        removed_sites(dir.path()),
        [
            "gene.fas,4,4,singleton",
            "gene.fas,5,6,missing_data",
            "gene.fas,10,11,codon",
            "gene.fas,12,12,singleton",
        ]
    );
    utils::segul(dir.path())
        .args(["report", "verify", "out/report.json"])
        .assert()
        .success();
}

#[test]
fn test_emptied_alignment_is_not_written() {
    let dir = setup();
    fs::write(dir.path().join("in").join("gaps.fas"), ">a\nA-\n>b\n-C\n").unwrap();
    trim(dir.path(), &["-d", "in", "--missing-data", "0"])
        .assert()
        .success();
    let out = dir.path().join("out");
    assert!(out.join("trimmed_alignments").join("gene.fas").exists());
    assert!(!out.join("trimmed_alignments").join("gaps.fas").exists());
    let report = fs::read_to_string(out.join("report.json")).unwrap();
    assert!(report.contains("emptied"));
}

#[test]
fn test_partitions_follow() {
    let dir = setup();
    let partition = dir.path().join("parts.txt");
    fs::write(&partition, "DNA, gene1 = 1-6\nDNA, gene2 = 7-12\n").unwrap();
    let input = Path::new("in").join("gene.fas");
    let options = [
        "-i",
        input.to_str().unwrap(),
        "-I",
        "parts.txt",
        "--missing-data",
        "0",
    ];
    trim(dir.path(), &options).assert().success();
    let out = dir.path().join("out").join("trimmed_alignments");
    let written: String = fs::read_dir(&out)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| !p.ends_with("gene.fas"))
        .map(|p| fs::read_to_string(p).unwrap())
        .collect();
    assert_eq!(written, "DNA, gene1 = 1-3\nDNA, gene2 = 4-6\n");
}

#[test]
fn test_invalid_options() {
    let dir = setup();
    trim(dir.path(), &["-d", "in"])
        .assert()
        .failure()
        .stderr(contains("No trimming parameters"));
    trim(dir.path(), &["-d", "in", "--missing-data", "1.5"])
        .assert()
        .failure()
        .stderr(contains("between 0 and 1"));
    let both = ["-d", "in", "--auto-gap", "--ends-only", "--min-block", "3"];
    trim(dir.path(), &both).assert().failure();
    trim(
        dir.path(),
        &["-d", "in", "--entropy-window", "2", "--auto-gap"],
    )
    .assert()
    .failure();
    assert!(!dir.path().join("out").exists());
}

#[test]
fn test_old_report_reruns() {
    let dir = setup();
    fs::write(
        dir.path().join("in").join("x.fasta"),
        ">a\nAC--GTAA\n>b\nACG-GTA-\n",
    )
    .unwrap();
    let old = Path::new("tests")
        .join("files")
        .join("report")
        .join("trim-report-v0.25.json");
    let report = rerun_report(
        &old,
        &RerunOptions {
            output_dir: Some(dir.path().join("out")),
            input_base: Some(dir.path().join("in")),
            frontend: FrontendInfo::cli("0.25.0"),
            ..Default::default()
        },
    )
    .unwrap();
    let Some(ReportStatistics::Trim(stats)) = report.typed_statistics().unwrap() else {
        panic!("Expected trimming statistics");
    };
    // Sites at the threshold were removed before version 1.0.
    assert_eq!(stats.entries[0].final_sites, 5);
    let methods = render_methods(&[report], MethodsFormat::PlainText);
    assert!(methods.contains("25%"), "{methods}");
}
