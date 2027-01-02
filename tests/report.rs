mod utils;

use std::env;
use std::fs;
use std::path::PathBuf;

use segul_core::core::align::view::{AlignmentView, PartitionTrack};
use segul_core::core::figure::export::{FigureExport, read_figure};
use segul_core::helper::types::{DataType, InputFmt};
use segul_core::plot::fonts::PlotFonts;
use segul_core::plot::typst::recipe::RecipeFormat;
use segul_core::report::checksum::{ENV_CHECKSUM_ALGORITHM, ENV_CHECKSUM_MODE};
use segul_core::report::verify::VerifyReport;
use segul_core::report::{ChecksumAlgorithm, ChecksumMode, ReportContext, RunReport};

fn fixture_dir(name: &str) -> PathBuf {
    env::current_dir().unwrap().join("tests/files").join(name)
}

#[test]
fn test_cli_checksum_verify_and_run_rerun() {
    let tmp = utils::create_tmp_dir().unwrap();
    let out1 = tmp.path().join("summary_1");
    let out2 = tmp.path().join("summary_2");

    // 1. Run align summary with --checksum all.
    utils::segul(tmp.path())
        .args(["--checksum", "all", "align", "summary", "-d"])
        .arg(fixture_dir("alignments"))
        .args(["-f", "nexus", "-o"])
        .arg(&out1)
        .assert()
        .success();

    let report_path = out1.join("report.json");
    assert!(report_path.is_file());
    let r1 = RunReport::from_path(&report_path).unwrap();
    assert_eq!(r1.schema_version, segul_core::report::SCHEMA_VERSION);
    assert!(r1.inputs.primary.iter().all(|f| f.checksum().is_some()));
    assert!(r1.outputs.files.iter().all(|f| f.checksum().is_some()));

    // 2. Verify passes cleanly (both text and --json).
    let json_out = utils::segul(tmp.path())
        .args(["report", "verify"])
        .arg(&report_path)
        .arg("--json")
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let parsed_verify = VerifyReport::from_json(std::str::from_utf8(&json_out).unwrap()).unwrap();
    assert!(parsed_verify.passed);
    assert_eq!(parsed_verify.mismatched, 0);

    // 3. Rerun from report.json via `segul run`.
    utils::segul(tmp.path())
        .args(["run"])
        .arg(&report_path)
        .args(["-o"])
        .arg(&out2)
        .args(["--verify-inputs", "--checksum", "all"])
        .assert()
        .success();

    let r2 = RunReport::from_path(&out2.join("report.json")).unwrap();
    assert_eq!(r1.parameters, r2.parameters);
    assert_eq!(r1.statistics, r2.statistics);

    // 4. Tamper an output file -> `segul report verify` exits non-zero.
    let locus_csv = out1.join("locus_summary.csv");
    fs::write(&locus_csv, b"tampered\n").unwrap();
    utils::segul(tmp.path())
        .args(["report", "verify"])
        .arg(&report_path)
        .assert()
        .failure();
}

#[test]
fn test_cli_chained_workflow_and_methods() {
    let tmp = utils::create_tmp_dir().unwrap();
    let step1_out = tmp.path().join("filtered_50p");
    let step2_dir = tmp.path().join("concat");
    let wf_out = tmp.path().join("wf_out");
    let wf_file = tmp.path().join("segul-workflow.json");
    let methods_file = tmp.path().join("methods.md");

    // Step 1: filter
    utils::segul(tmp.path())
        .args(["--checksum", "outputs", "align", "filter", "-d"])
        .arg(fixture_dir("gappy"))
        .args(["-f", "nexus", "--percent", "0.5", "-o", "filtered"])
        .assert()
        .success();
    assert!(step1_out.join("report.json").is_file());

    // Step 2: concat from step 1 outputs
    utils::segul(tmp.path())
        .args(["--checksum", "outputs", "align", "concat", "-d"])
        .arg(&step1_out)
        .args([
            "-f", "nexus", "-F", "nexus", "-p", "nexus", "--prefix", "combined", "-o",
        ])
        .arg(&step2_dir)
        .assert()
        .success();

    let step2_report = step2_dir.join("combined_report.json");
    let r2 = RunReport::from_path(&step2_report).unwrap();
    assert_eq!(r2.run.parent_reports.len(), 1);

    // Export workflow and rerun via `segul run`.
    utils::segul(tmp.path())
        .args(["report", "workflow"])
        .arg(&step2_report)
        .args(["--name", "cli-pipeline", "-o"])
        .arg(&wf_file)
        .assert()
        .success();

    utils::segul(tmp.path())
        .args(["run"])
        .arg(&wf_file)
        .args(["-o"])
        .arg(&wf_out)
        .assert()
        .success();
    assert!(wf_out.join("01_align_filter").join("report.json").is_file());
    assert!(
        wf_out
            .join("02_align_concat")
            .join("combined_report.json")
            .is_file()
    );

    // Export methods in Markdown and plain text.
    utils::segul(tmp.path())
        .args(["report", "methods"])
        .arg(&step2_report)
        .args(["--format", "markdown", "-o"])
        .arg(&methods_file)
        .assert()
        .success();
    let md = fs::read_to_string(&methods_file).unwrap();
    assert!(md.contains("SEGUL"));
    assert!(md.contains("1. **"));
    assert!(md.contains("2. **"));
}

#[test]
fn test_cli_workflow_new_inputs_and_batch() {
    let tmp = utils::create_tmp_dir().unwrap();
    let step1_out = tmp.path().join("filtered_50p");
    let step2_dir = tmp.path().join("concat");
    let wf_file = tmp.path().join("segul-workflow.json");

    utils::segul(tmp.path())
        .args(["align", "filter", "-d"])
        .arg(fixture_dir("gappy"))
        .args(["-f", "nexus", "--percent", "0.5", "-o", "filtered"])
        .assert()
        .success();
    utils::segul(tmp.path())
        .args(["align", "concat", "-d"])
        .arg(&step1_out)
        .args(["-f", "nexus", "-F", "nexus", "-p", "nexus", "-o"])
        .arg(&step2_dir)
        .assert()
        .success();
    utils::segul(tmp.path())
        .args(["report", "workflow"])
        .arg(step2_dir.join("report.json"))
        .args(["-o"])
        .arg(&wf_file)
        .assert()
        .success();
    let recipe = segul_core::report::workflow::WorkflowRecipe::from_path(&wf_file).unwrap();
    let first_step = recipe.steps[0].id.clone();

    // Two samples, each a copy of part of the gappy loci.
    let samples = tmp.path().join("samples");
    for (sample, genes) in [("s1", ["gene_1", "gene_2"]), ("s2", ["gene_3", "gene_4"])] {
        let dir = samples.join(sample);
        fs::create_dir_all(&dir).unwrap();
        for gene in genes {
            let name = format!("{gene}.nex");
            fs::copy(fixture_dir("gappy").join(&name), dir.join(&name)).unwrap();
        }
    }

    // One run on new inputs.
    let single_out = tmp.path().join("single");
    utils::segul(tmp.path())
        .args(["run"])
        .arg(&wf_file)
        .arg("--input")
        .arg(format!("{}={}", first_step, samples.join("s1").display()))
        .arg("-o")
        .arg(&single_out)
        .assert()
        .success();
    let r1 = RunReport::from_path(
        &single_out
            .join(&recipe.steps[0].output_subdir)
            .join("report.json"),
    )
    .unwrap();
    assert_eq!(r1.inputs.primary.len(), 2);

    // Unknown step names fail.
    utils::segul(tmp.path())
        .args(["run"])
        .arg(&wf_file)
        .args(["--input", "missing=nowhere", "-o"])
        .arg(tmp.path().join("bad"))
        .assert()
        .failure();

    // Batch over both samples.
    let batch_out = tmp.path().join("batch");
    utils::segul(tmp.path())
        .args(["run"])
        .arg(&wf_file)
        .arg("--batch")
        .arg(&samples)
        .arg("-o")
        .arg(&batch_out)
        .assert()
        .success();
    assert!(
        batch_out
            .join("s1")
            .join(&recipe.steps[1].output_subdir)
            .is_dir()
    );
    assert!(
        batch_out
            .join("s2")
            .join(&recipe.steps[1].output_subdir)
            .is_dir()
    );
    let summary = fs::read_to_string(batch_out.join("batch-summary.csv")).unwrap();
    assert_eq!(summary.lines().count(), 3);

    // A malformed sample fails without stopping the ones after it.
    let malformed = samples.join("s1_malformed");
    fs::create_dir_all(&malformed).unwrap();
    fs::write(
        malformed.join("gene_1.nex"),
        "#NEXUS\nbegin data;\ndimensions ntax=x nchar=4;\nmatrix\nA ACGT\n;\nend;\n",
    )
    .unwrap();
    let batch_out = tmp.path().join("batch_malformed");
    utils::segul(tmp.path())
        .args(["run"])
        .arg(&wf_file)
        .arg("--batch")
        .arg(&samples)
        .arg("-o")
        .arg(&batch_out)
        .assert()
        .failure();
    let summary = fs::read_to_string(batch_out.join("batch-summary.csv")).unwrap();
    assert!(summary.contains("\ns1,done,"));
    assert!(summary.contains("\ns1_malformed,failed,"));
    assert!(summary.contains("\ns2,done,"));
}

#[test]
fn test_cli_records_checksums_by_default() {
    // Mode from the environment, mode from the command line, and the result.
    for (env_mode, option, expected) in [
        (None, None, ChecksumMode::All),
        (None, Some("none"), ChecksumMode::None),
        (Some("none"), None, ChecksumMode::None),
        (Some("none"), Some("inputs"), ChecksumMode::Inputs),
    ] {
        let tmp = utils::create_tmp_dir().unwrap();
        let out = tmp.path().join("ids");
        let mut cmd = utils::segul(tmp.path());
        cmd.env_remove(ENV_CHECKSUM_MODE);
        if let Some(mode) = env_mode {
            cmd.env(ENV_CHECKSUM_MODE, mode);
        }
        if let Some(mode) = option {
            cmd.args(["--checksum", mode]);
        }
        cmd.args(["sequence", "id", "-i"])
            .arg(fixture_dir("simple.fas"))
            .arg("-o")
            .arg(&out)
            .assert()
            .success();

        let report = RunReport::from_path(&out.join("report.json")).unwrap();
        let input = &report.inputs.primary[0];
        let output = &report.outputs.files[0];
        assert_eq!(report.run.checksum_mode, expected);
        assert_eq!(input.checksum().is_some(), expected.includes_inputs());
        assert_eq!(output.checksum().is_some(), expected.includes_outputs());
    }
}

#[test]
fn test_cli_checksum_algorithm() {
    // Algorithm from the environment, from the command line, and the result.
    for (env_algorithm, option, expected) in [
        (None, None, ChecksumAlgorithm::Sha256),
        (None, Some("sha256"), ChecksumAlgorithm::Sha256),
        (None, Some("blake3"), ChecksumAlgorithm::Blake3),
        (Some("blake3"), None, ChecksumAlgorithm::Blake3),
        (Some("blake3"), Some("sha256"), ChecksumAlgorithm::Sha256),
    ] {
        let tmp = utils::create_tmp_dir().unwrap();
        let out = tmp.path().join("ids");
        let mut cmd = utils::segul(tmp.path());
        cmd.env_remove(ENV_CHECKSUM_ALGORITHM);
        if let Some(algorithm) = env_algorithm {
            cmd.env(ENV_CHECKSUM_ALGORITHM, algorithm);
        }
        if let Some(algorithm) = option {
            cmd.args(["--checksum-algorithm", algorithm]);
        }
        cmd.args(["--checksum", "all", "sequence", "id", "-i"])
            .arg(fixture_dir("simple.fas"))
            .arg("-o")
            .arg(&out)
            .assert()
            .success();

        let report_path = out.join("report.json");
        let report = RunReport::from_path(&report_path).unwrap();
        assert_eq!(report.run.checksum_algorithm(), Some(expected));
        let input = &report.inputs.primary[0];
        let output = &report.outputs.files[0];
        let is_blake3 = expected == ChecksumAlgorithm::Blake3;
        for (sha256, blake3) in [
            (&input.sha256, &input.blake3),
            (&output.sha256, &output.blake3),
        ] {
            assert_eq!(sha256.is_some(), !is_blake3);
            assert_eq!(blake3.is_some(), is_blake3);
        }

        let verify = || {
            let mut cmd = utils::segul(tmp.path());
            cmd.args(["report", "verify"]).arg(&report_path);
            cmd.assert()
        };
        verify().success();
        let file = out.join(&output.path);
        let mut content = fs::read(&file).unwrap();
        content[0] ^= 1;
        fs::write(&file, content).unwrap();
        verify().failure();
    }
}

#[cfg(unix)]
#[test]
fn test_cli_skips_checksum_of_piped_input() {
    let tmp = utils::create_tmp_dir().unwrap();
    let pipe = tmp.path().join("pipe.fas");
    let out = tmp.path().join("ids");
    let status = std::process::Command::new("mkfifo").arg(&pipe).status();
    assert!(status.unwrap().success());
    let content = fs::read(fixture_dir("simple.fas")).unwrap();
    let writer = {
        let pipe = pipe.clone();
        std::thread::spawn(move || fs::write(pipe, content).unwrap())
    };

    utils::segul(tmp.path())
        .args(["--checksum", "all", "sequence", "id", "-i"])
        .arg(&pipe)
        .arg("-o")
        .arg(&out)
        .timeout(std::time::Duration::from_secs(30))
        .assert()
        .success();
    writer.join().unwrap();

    let report = RunReport::from_path(&out.join("report.json")).unwrap();
    assert!(report.inputs.primary[0].checksum().is_none());
    assert!(report.outputs.files[0].checksum().is_some());
}

#[test]
fn test_cli_draws_figure_from_report() {
    let tmp = utils::create_tmp_dir().unwrap();
    let recipe_path = fixture_dir("figure").join("figure.segul-figure.json");
    let mut recipe = read_figure(&recipe_path).unwrap();
    recipe.export.format = RecipeFormat::Typst;
    let first = FigureExport::new(&recipe, &PlotFonts::system())
        .write(&tmp.path().join("first").join("figure.typ"))
        .unwrap();
    assert!(first.report.path.ends_with("figure_report.json"));

    // Draws the same figure in a new folder.
    let out = tmp.path().join("second");
    utils::segul(tmp.path())
        .arg("run")
        .arg(&first.report.path)
        .arg("-o")
        .arg(&out)
        .assert()
        .success();
    assert_eq!(
        fs::read(&first.files[0]).unwrap(),
        fs::read(out.join("figure.typ")).unwrap()
    );
    let report = out.join("figure_report.json");
    for (command, expected) in [("verify", ""), ("methods", "SEGUL")] {
        utils::segul(tmp.path())
            .args(["report", command])
            .arg(&report)
            .assert()
            .success()
            .stdout(predicates::str::contains(expected));
    }
}

#[test]
fn test_cli_repeats_edits_with_the_original() {
    let tmp = utils::create_tmp_dir().unwrap();
    let path = tmp.path().join("edit.fas");
    let original = tmp.path().join("original.fas");
    let partition = tmp.path().join("edit_partition.txt");
    fs::copy(fixture_dir("edit.fas"), &path).unwrap();
    fs::copy(fixture_dir("edit.fas"), &original).unwrap();
    fs::copy(fixture_dir("edit_partition.txt"), &partition).unwrap();

    let mut view = AlignmentView::open(&path, &InputFmt::Auto, &DataType::Ignore).unwrap();
    let track = PartitionTrack::detect(&path, view.length()).unwrap();
    view.delete_rows(&[0]).unwrap();
    view.delete_sites(&[(1, 3)]).unwrap();
    let context = ReportContext::default();
    let (_, saved) = view.save_with_report(track.as_ref(), &context).unwrap();
    let report = saved.report.unwrap().path;

    let run = |out: &str| {
        let mut cmd = utils::segul(tmp.path());
        cmd.arg("run").arg(&report).arg("-o").arg(out);
        cmd
    };
    run("first").assert().failure();
    assert!(!tmp.path().join("first").join("edit.fas").exists());
    run("second")
        .arg("--input")
        .arg(&original)
        .assert()
        .success();
    let out = tmp.path().join("second");
    for name in ["edit.fas", "edit_partition.txt"] {
        assert_eq!(
            fs::read_to_string(out.join(name)).unwrap(),
            fs::read_to_string(tmp.path().join(name)).unwrap(),
            "{name}"
        );
    }
    utils::segul(tmp.path())
        .args(["report", "methods"])
        .arg(&report)
        .assert()
        .success();
}
