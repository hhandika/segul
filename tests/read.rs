mod utils;

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use segul_core::report::RunReport;
use segul_core::report::rerun::{RerunOptions, rerun_report};
use segul_core::stats::fastq::adapters::MatchStrand;
use segul_core::stats::fastq::qc::QcProfile;
use segul_core::stats::fastq::report::ReadReport;

const QC_DIR: &str = "tests/files/raw_qc";
const OUTPUT: &str = "Read-Summary";

fn fixture(dir: &str) -> PathBuf {
    env::current_dir().unwrap().join(dir)
}

macro_rules! initiate_raw_cmd {
    ($cmd: ident, $tmp_dir: ident, $dir: expr_2021) => {
        let $tmp_dir = utils::create_tmp_dir().unwrap();
        let mut $cmd = utils::segul($tmp_dir.path());
        $cmd.arg("read")
            .arg("summary")
            .arg("-d")
            .arg(fixture($dir))
            .args(["-o", OUTPUT]);
    };
}

fn header(path: &Path) -> String {
    fs::read_to_string(path)
        .unwrap()
        .lines()
        .next()
        .unwrap()
        .to_string()
}

fn zip_entries(path: &Path) -> Vec<String> {
    let file = fs::File::open(path).unwrap();
    let archive = zip::ZipArchive::new(file).unwrap();
    archive
        .file_names()
        .map(|n| n.unwrap().to_string())
        .collect()
}

#[test]
fn test_read_cmd() {
    let tmp_dir = utils::create_tmp_dir().unwrap();
    let mut cmd = utils::segul(tmp_dir.path());
    cmd.args(["read", "summary", "--help"]).assert().success();
}

#[test]
fn test_read_summary_minimal() {
    initiate_raw_cmd!(cmd, tmp_dir, QC_DIR);
    cmd.args(["--mode", "minimal"]).assert().success();
    let summary = tmp_dir.path().join(OUTPUT).join("minimal-read-summary.csv");
    let text = fs::read_to_string(summary).unwrap();
    // Four files with six reads each, sorted by path.
    assert_eq!(text.lines().count(), 5);
    assert!(text.lines().skip(1).all(|l| l.ends_with(",6")));
}

#[test]
fn test_read_summary_basic() {
    for mode in ["basic", "default"] {
        initiate_raw_cmd!(cmd, tmp_dir, QC_DIR);
        cmd.args(["--mode", mode]).assert().success();
        let output = tmp_dir.path().join(OUTPUT);
        let header = header(&output.join("read-summary.csv"));
        assert!(header.starts_with("file_path,file_name,read_count,base_count"));
        assert!(header.contains("effective_mean_QScore,mean_error_rate"));
        assert!(header.contains("mean_complexity,low_complexity_reads_pct"));
        assert!(
            header.ends_with("platform,chastity_failed_reads,chastity_failed_pct,run_group_count")
        );
        assert!(!output.join("read-dist-summary.zip").exists());
        assert!(output.join("report.json").is_file());
    }
}

#[test]
fn test_read_summary_default_is_complete() {
    initiate_raw_cmd!(cmd, tmp_dir, QC_DIR);
    cmd.args(["--prefix", "qc"]).assert().success();
    let output = tmp_dir.path().join(OUTPUT);
    let header = header(&output.join("qc_read-summary.csv"));
    assert!(
        header.ends_with("QScore_tail_drop,effective_Q20_span,effective_Q30_span,head_bias_bp")
    );
    let positions = zip_entries(&output.join("qc_read-pos-summary.zip"));
    assert!(positions.contains(&"qc_adapter.csv".to_string()));
    assert!(positions.contains(&"qc_bgzf.csv".to_string()));
    let distributions = zip_entries(&output.join("qc_read-dist-summary.zip"));
    assert!(distributions.contains(&"qc_adapter/adapters.csv".to_string()));
    assert!(distributions.contains(&"qc_adapter/relative-pos.csv".to_string()));
    assert!(distributions.contains(&"qc_adapter/length-quality.csv".to_string()));
    assert!(distributions.contains(&"qc_adapter/expected-errors.csv".to_string()));
    assert!(distributions.contains(&"qc_adapter/complexity.csv".to_string()));
    assert!(distributions.contains(&"qc_phred64/duplication.csv".to_string()));
    let report = fs::read_to_string(output.join("qc_report.json")).unwrap();
    let parsed = ReadReport::from_json(&report).unwrap();
    assert!(parsed.samples.iter().any(|s| s.metrics.phred_offset == 64));
    assert!(report.contains("Illumina Universal"));
    assert!(
        parsed
            .samples
            .iter()
            .any(|s| s.metrics.effective_mean_qscore > 0.0)
    );
}

#[test]
fn test_read_summary_phred_override() {
    initiate_raw_cmd!(cmd, tmp_dir, QC_DIR);
    // The Phred+33 files have scores below '@', which Phred+64 cannot encode.
    cmd.args(["--phred", "64"]).assert().failure();
}

#[test]
fn test_read_summary_malformed() {
    initiate_raw_cmd!(cmd, tmp_dir, "tests/files/raw_invalid");
    cmd.assert().failure();
}

#[test]
fn test_read_summary_qc_profile_and_pairs() {
    initiate_raw_cmd!(cmd, tmp_dir, "tests/files/raw");
    cmd.args(["--qc-profile", "amplicon"]).assert().success();
    let output = tmp_dir.path().join(OUTPUT);
    let report = fs::read_to_string(output.join("report.json")).unwrap();
    let parsed = ReadReport::from_json(&report).unwrap();
    assert_eq!(parsed.qc_profile, QcProfile::Amplicon);
    assert!(
        parsed
            .pairs
            .iter()
            .any(|p| p.pair_name == "read" && p.in_sync)
    );
    assert!(parsed.cohort.is_some());
    let distributions = zip_entries(&output.join("read-dist-summary.zip"));
    assert!(distributions.contains(&"pairs.csv".to_string()));
}

#[test]
fn test_read_summary_dup_size() {
    for size in ["0", "2"] {
        initiate_raw_cmd!(cmd, tmp_dir, QC_DIR);
        cmd.args(["--mode", "complete", "--dup-size", size])
            .assert()
            .success();
        let report = fs::read_to_string(tmp_dir.path().join(OUTPUT).join("report.json")).unwrap();
        let parsed = ReadReport::from_json(&report).unwrap();
        // Six reads with four distinct sequences: a sketch of two is an estimate.
        let exact = size == "0";
        assert!(
            parsed
                .samples
                .iter()
                .all(|s| s.duplication.as_ref().is_some_and(|d| d.exact == exact))
        );
    }
}

fn list(name: &str) -> PathBuf {
    fixture(QC_DIR).join(name)
}

fn zip_text(path: &Path, entry: &str) -> String {
    let mut archive = zip::ZipArchive::new(fs::File::open(path).unwrap()).unwrap();
    std::io::read_to_string(archive.by_name(entry).unwrap()).unwrap()
}

#[test]
fn test_read_summary_custom_lists() {
    initiate_raw_cmd!(cmd, tmp_dir, QC_DIR);
    cmd.arg("--adapters")
        .arg(list("adapters.fasta"))
        .arg("--contaminants")
        .arg(list("contaminants.fasta"))
        .args(["--checksum", "inputs", "--plot"])
        .assert()
        .success();
    let output = tmp_dir.path().join(OUTPUT);
    let report_path = output.join("report.json");
    let report = RunReport::from_path(&report_path).unwrap();
    let auxiliary = &report.inputs.auxiliary;
    let roles: Vec<&str> = auxiliary.iter().map(|a| a.role.as_str()).collect();
    assert_eq!(roles, ["adapters", "contaminants"]);
    assert!(auxiliary.iter().all(|a| a.checksum().is_some()));

    let reads = ReadReport::from_path(&report_path).unwrap();
    let sample = &reads.samples[0];
    let custom = sample.adapters.last().unwrap();
    assert_eq!(custom.name, "Custom kit, read 1");
    assert_eq!(custom.cumulative_pct.last(), Some(&50.0));
    assert!(sample.adapters[1].cumulative_pct.is_empty());
    let matched = sample.overrepresented[0].matched.as_ref().unwrap();
    assert_eq!(matched.name, "Test primer");
    assert_eq!(matched.strand, MatchStrand::Reverse);
    assert_eq!((matched.overlap, matched.mismatches), (24, 0));

    let zip = output.join("read-dist-summary.zip");
    let sequences = zip_text(&zip, "qc_adapter/overrepresented.csv");
    assert!(sequences.starts_with("sequence,count,percent,source,strand,overlap,mismatches"));
    assert!(sequences.contains("Test primer,reverse,24,0"));
    let adapters = zip_text(&zip, "qc_adapter/adapters.csv");
    assert!(adapters.starts_with(
        "index,end_index,Illumina Universal,Nextera,Illumina Small RNA,PolyA,PolyG,\
        \"Custom kit, read 1\""
    ));

    // The lists are found again from the report.
    let rerun = tmp_dir.path().join("rerun");
    let options = RerunOptions {
        output_dir: Some(rerun.clone()),
        ..Default::default()
    };
    rerun_report(&report_path, &options).unwrap();
    let repeated = ReadReport::from_path(&rerun.join("report.json")).unwrap();
    assert_eq!(repeated.samples[0].adapters, sample.adapters);
    assert_eq!(repeated.samples[0].overrepresented, sample.overrepresented);
}

#[test]
fn test_read_summary_invalid_lists() {
    initiate_raw_cmd!(cmd, tmp_dir, QC_DIR);
    let invalid = tmp_dir.path().join("short.fasta");
    fs::write(&invalid, ">Short\nACGT\n").unwrap();
    cmd.arg("--adapters").arg(&invalid).assert().code(1);
    assert!(!tmp_dir.path().join(OUTPUT).join("report.json").exists());

    for mode in ["basic", "minimal"] {
        initiate_raw_cmd!(cmd, tmp_dir, QC_DIR);
        cmd.args(["--mode", mode, "--contaminants"])
            .arg(list("contaminants.fasta"))
            .assert()
            .code(1);
    }
}
