//! Integration tests for unified `report.json`, checksums, verification,
//! rerun, workflow lineage, backward compatibility, and methods export.

use std::fs;
use std::path::{Path, PathBuf};

use tempfile::TempDir;

use segul_core::report::checksum::{ChecksumAlgorithm, ChecksumMode, sha256_file};
use segul_core::report::paths::{
    common_base_dir, relative_posix, resolve_portable_path, to_posix_string,
};
use segul_core::report::spec::AlignConcatParams;
use segul_core::report::verify::{FileVerifyStatus, VerifyScope, verify_report};
use segul_core::report::{
    FrontendInfo, ReportContext, SCHEMA_VERSION, TaskKind, write_task_report,
};

#[test]
fn test_portable_posix_paths() {
    let dir = TempDir::new().unwrap();
    let a = dir.path().join("sub").join("a.fas");
    let b = dir.path().join("sub").join("nested").join("b.fas");
    let inputs = vec![a.clone(), b.clone()];
    let base = common_base_dir(&inputs);
    assert_eq!(base, dir.path().join("sub"));
    assert_eq!(relative_posix(&a, &base), "a.fas");
    assert_eq!(relative_posix(&b, &base), "nested/b.fas");
    assert!(!to_posix_string(&b).contains('\\'));
    assert_eq!(resolve_portable_path(&base, "nested/b.fas"), b);
}

#[test]
fn test_sha256_and_synthetic_verify_statuses() {
    let tmp = TempDir::new().unwrap();
    let in_dir = tmp.path().join("inputs");
    let out_dir = tmp.path().join("outputs");
    fs::create_dir_all(&in_dir).unwrap();
    fs::create_dir_all(&out_dir).unwrap();

    let in_file = in_dir.join("locus1.fas");
    let out_ok = out_dir.join("summary.csv");
    let out_missing = out_dir.join("removed.csv");
    fs::write(&in_file, b">t1\nACTG\n").unwrap();
    fs::write(&out_ok, b"col\n1\n").unwrap();
    fs::write(&out_missing, b"gone").unwrap();

    let params = AlignConcatParams {
        input_format: "fasta".to_string(),
        datatype: "dna".to_string(),
        output_format: "nexus".to_string(),
        partition_format: "nexus".to_string(),
        sort: false,
        prefix: Some("run".to_string()),
    };

    // 1. ChecksumMode::All verifies Ok, then Mismatch, then Missing.
    let ctx_all = ReportContext::new(FrontendInfo::cli("0.25.0"), ChecksumMode::All)
        .with_checksum_algorithm(ChecksumAlgorithm::Sha256);
    let (rpath, report) = write_task_report::<_, serde_json::Value>(
        &ctx_all,
        TaskKind::AlignConcat,
        std::slice::from_ref(&in_file),
        Vec::new(),
        &params,
        &out_dir,
        vec![("table", out_ok.clone()), ("extra", out_missing.clone())],
        None,
        None,
    )
    .unwrap();
    assert_eq!(report.schema_version, SCHEMA_VERSION);
    assert!(report.inputs.primary[0].sha256.is_some());
    assert!(
        report
            .outputs
            .files
            .iter()
            .all(|f| !f.path.ends_with("report.json"))
    );

    let vr_ok = verify_report(&rpath, None, None, VerifyScope::All).unwrap();
    assert!(vr_ok.passed);
    assert_eq!(vr_ok.mismatched + vr_ok.missing, 0);

    // Tamper output & remove missing file.
    fs::write(&out_ok, b"col\n9\n").unwrap();
    fs::remove_file(&out_missing).unwrap();
    let vr_fail = verify_report(&rpath, None, None, VerifyScope::Outputs).unwrap();
    assert!(!vr_fail.passed);
    assert_eq!(vr_fail.mismatched, 1);
    assert_eq!(vr_fail.missing, 1);
    let out_missing_res = vr_fail
        .outputs
        .iter()
        .find(|f| f.path == "removed.csv")
        .unwrap();
    let out_ok_res = vr_fail
        .outputs
        .iter()
        .find(|f| f.path == "summary.csv")
        .unwrap();
    assert_eq!(out_missing_res.status, FileVerifyStatus::Missing);
    assert!(matches!(
        out_ok_res.status,
        FileVerifyStatus::Mismatch { .. }
    ));

    // Scoped input verification should still pass since input wasn't touched.
    let vr_in = verify_report(&rpath, None, None, VerifyScope::Inputs).unwrap();
    assert!(vr_in.passed);
    assert_eq!(
        sha256_file(&in_file).unwrap(),
        report.inputs.primary[0].sha256.as_deref().unwrap()
    );

    // 2. ChecksumMode::None produces Unchecked when size matches, SizeMismatch when size changes.
    let out_unchecked = out_dir.join("plain.txt");
    fs::write(&out_unchecked, b"abcd").unwrap();
    let ctx_none = ReportContext::new(FrontendInfo::python("0.1.0"), ChecksumMode::None);
    let (rpath_none, _) = write_task_report::<_, serde_json::Value>(
        &ctx_none,
        TaskKind::AlignConcat,
        &[in_file],
        Vec::new(),
        &params,
        &out_dir,
        vec![("text", out_unchecked.clone())],
        None,
        Some("unchecked"),
    )
    .unwrap();
    let vr_unchecked = verify_report(&rpath_none, None, None, VerifyScope::All).unwrap();
    assert!(vr_unchecked.passed);
    assert_eq!(vr_unchecked.unchecked, 2);
    assert_eq!(vr_unchecked.outputs[0].status, FileVerifyStatus::Unchecked);

    fs::write(&out_unchecked, b"abcdefgh").unwrap();
    let vr_size = verify_report(&rpath_none, None, None, VerifyScope::Outputs).unwrap();
    assert!(!vr_size.passed);
    assert!(matches!(
        vr_size.outputs[0].status,
        FileVerifyStatus::SizeMismatch {
            expected: 4,
            actual: 8
        }
    ));
}

#[test]
fn test_align_summary_v2_and_v1_compat_and_rerun() {
    use segul_core::core::align::summarize::AlignmentSummary;
    use segul_core::helper::finder::SeqFileFinder;
    use segul_core::helper::types::{DataType, InputFmt};
    use segul_core::report::RunReport;
    use segul_core::report::methods::{MethodsFormat, render_methods};
    use segul_core::report::rerun::{RerunOptions, rerun_report};
    use segul_core::report::stats::ReportStatistics;
    use segul_core::stats::align_report::AlignReport;
    use segul_core::stats::distance_report::DistanceReport;

    let tmp = TempDir::new().unwrap();
    let out1 = tmp.path().join("run1");
    let out2 = tmp.path().join("run2");
    let files =
        SeqFileFinder::new(PathBuf::from("tests/files/gappy").as_path()).find(&InputFmt::Nexus);
    let ctx = ReportContext::new(FrontendInfo::cli("0.25.0"), ChecksumMode::All)
        .with_input_dir(Some(PathBuf::from("tests/files/gappy")));
    let mut summary =
        AlignmentSummary::new(&InputFmt::Nexus, &out1, 5, &DataType::Dna).with_report_context(ctx);
    let result = summary.summarize_all(&files, None);

    let rpath = result.report;
    assert!(rpath.ends_with("report.json"));
    let v2 = RunReport::from_path(&rpath).unwrap();
    assert_eq!(v2.schema_version, SCHEMA_VERSION);
    assert_eq!(v2.kind, TaskKind::AlignSummary);
    assert_eq!(v2.run.checksum_mode, ChecksumMode::All);
    assert!(v2.inputs.primary.iter().all(|f| f.checksum().is_some()));

    // AlignReport::from_json reads v2 envelope seamlessly.
    let raw = fs::read_to_string(&rpath).unwrap();
    let parsed_v2 = AlignReport::from_json(&raw).unwrap();
    assert_eq!(parsed_v2.loci.len(), v2.inputs.primary.len());

    // Legacy v1 flat JSON (without envelope fields).
    let legacy = serde_json::to_string(&parsed_v2).unwrap();
    let parsed_v1 = AlignReport::from_json(&legacy).unwrap();
    assert_eq!(parsed_v1.loci.len(), parsed_v2.loci.len());

    // Verify checksums pass.
    let verify = verify_report(&rpath, None, None, VerifyScope::All).unwrap();
    assert!(verify.passed);

    // Rerun into out2 and verify identical statistics.
    let rerun = rerun_report(
        &rpath,
        &RerunOptions {
            output_dir: Some(out2.clone()),
            input_base: Some(PathBuf::from("tests/files/gappy")),
            frontend: FrontendInfo::gui("0.6.0"),
            checksum_mode: Some(ChecksumMode::All),
            verify_inputs: true,
            ..Default::default()
        },
    )
    .unwrap();
    let ReportStatistics::Align(rep2_stats) = rerun.typed_statistics().unwrap().unwrap() else {
        panic!("Expected Align statistics");
    };
    assert_eq!(rep2_stats.summary, parsed_v2.summary);
    assert_eq!(rep2_stats.loci.len(), parsed_v2.loci.len());
    assert_eq!(v2.parameters, rerun.parameters);

    // Legacy DistanceReport compat check using real legacy fixture.
    let dist_legacy_raw = fs::read_to_string("tests/files/plot/distance-report.json").unwrap();
    let dist_legacy = DistanceReport::from_json(&dist_legacy_raw).unwrap();
    assert!(!dist_legacy.model.is_empty());

    // Methods rendering in both Markdown and PlainText.
    let md = render_methods(std::slice::from_ref(&rerun), MethodsFormat::Markdown);
    let txt = render_methods(&[rerun], MethodsFormat::PlainText);
    assert!(md.contains("## Methods"));
    assert!(txt.contains("Methods"));
}

#[test]
fn test_lineage_workflow_export_and_rerun_concat() {
    use segul_core::core::align::concat::AlignmentConcatenation;
    use segul_core::core::align::filter::{AlignmentFiltering, FilteringParameters};
    use segul_core::helper::finder::SeqFileFinder;
    use segul_core::helper::types::{DataType, InputFmt, OutputFmt, PartitionFmt};
    use segul_core::report::methods::{MethodsFormat, render_methods};
    use segul_core::report::rerun::{RerunOptions, rerun_workflow};
    use segul_core::report::spec::{AlignFilterCriterion, AlignFilterParams, TaskParameters};
    use segul_core::report::workflow::WorkflowRecipe;

    let tmp = TempDir::new().unwrap();
    let step1_dir = tmp.path().join("step1_filter");
    let step2_dir = tmp.path().join("step2_concat");
    let wf_out_dir = tmp.path().join("workflow_rerun");

    let input_dir = PathBuf::from("tests/files/gappy");
    let files = SeqFileFinder::new(&input_dir).find(&InputFmt::Nexus);
    let ctx = ReportContext::new(FrontendInfo::cli("0.25.0"), ChecksumMode::Outputs);

    // Step 1: filter
    let param = FilteringParameters::MinTax(2);
    let step1 =
        AlignmentFiltering::new(&files, &InputFmt::Nexus, &DataType::Dna, &step1_dir, &param)
            .with_report_context(ctx.clone())
            .filter_with_report(
                AlignFilterParams {
                    input_format: "nexus".to_string(),
                    datatype: "dna".to_string(),
                    criterion: AlignFilterCriterion::MinTaxCount { min_taxa: 2 },
                    concat: false,
                    output_format: None,
                    partition_format: None,
                    prefix: None,
                },
                &[],
            )
            .unwrap();
    assert!(!step1.report.outputs.files.is_empty());

    // Step 2: concat from step1 outputs -> auto-discovers parent report.
    let mut filtered_files = SeqFileFinder::new(&step1_dir).find(&InputFmt::Nexus);
    let prefix_path = step2_dir.join("concat");
    let mut concat = AlignmentConcatenation::new(
        &InputFmt::Nexus,
        &step2_dir,
        &OutputFmt::Nexus,
        &PartitionFmt::Nexus,
        &prefix_path,
    )
    .with_report_context(ctx);
    let step2 = concat
        .concat_with_report(&mut filtered_files, &DataType::Dna, Some("concat"))
        .unwrap();
    assert_eq!(step2.report.run.parent_reports.len(), 1);
    assert_eq!(
        step2.report.run.parent_reports[0].kind,
        TaskKind::AlignFilter
    );

    // Export workflow from step2 report chain and rerun it.
    let step2_report_path = step2_dir.join("concat_report.json");
    assert_eq!(step2.path, step2_report_path);
    let recipe =
        WorkflowRecipe::from_report_chain(&step2_report_path, Some("filter-and-concat")).unwrap();
    assert_eq!(recipe.steps.len(), 2);

    let wf_path = tmp.path().join("segul-workflow.json");
    recipe.write(&wf_path).unwrap();

    let rerun_reports = rerun_workflow(
        &wf_path,
        &RerunOptions {
            output_dir: Some(wf_out_dir),
            input_base: Some(input_dir),
            frontend: FrontendInfo::python("0.1.0"),
            checksum_mode: Some(ChecksumMode::All),
            verify_inputs: false,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(rerun_reports.len(), 2);
    assert_eq!(rerun_reports[1].kind, TaskKind::AlignConcat);
    assert!(matches!(
        rerun_reports[1].typed_parameters().unwrap(),
        TaskParameters::AlignConcat(_)
    ));

    let methods = render_methods(&rerun_reports, MethodsFormat::Markdown);
    assert!(methods.contains("1. **"));
    assert!(methods.contains("2. **"));
}

#[test]
fn test_contig_report_compat_and_rerun() {
    use segul_core::core::contig::summarize::ContigSummaryHandler;
    use segul_core::helper::finder::ContigFileFinder;
    use segul_core::helper::types::ContigFmt;
    use segul_core::report::rerun::{RerunOptions, rerun_report};
    use segul_core::report::stats::ReportStatistics;
    use segul_core::stats::contig_report::ContigReport;

    let tmp = TempDir::new().unwrap();
    let out1 = tmp.path().join("c1");
    let out2 = tmp.path().join("c2");
    let files = ContigFileFinder::new(PathBuf::from("tests/files/contigs").as_path())
        .find(&ContigFmt::Fasta);
    let ctx = ReportContext::new(FrontendInfo::cli("0.25.0"), ChecksumMode::Outputs);
    let written = ContigSummaryHandler::new(&files, &ContigFmt::Fasta, &out1, None)
        .with_min_length(228)
        .with_report_context(ctx)
        .summarize();
    let v2_json = fs::read_to_string(&written.report).unwrap();
    let c1 = ContigReport::from_json(&v2_json).unwrap();
    let c1_legacy = ContigReport::from_json(&serde_json::to_string(&c1).unwrap()).unwrap();
    assert_eq!(c1.summary, c1_legacy.summary);

    let rerun = rerun_report(
        &written.report,
        &RerunOptions {
            output_dir: Some(out2),
            input_base: None,
            frontend: FrontendInfo::cli("0.25.0"),
            checksum_mode: Some(ChecksumMode::Outputs),
            verify_inputs: false,
            ..Default::default()
        },
    )
    .unwrap();
    let ReportStatistics::Contig(c2) = rerun.typed_statistics().unwrap().unwrap() else {
        panic!("Expected Contig statistics");
    };
    assert_eq!(c1.summary, c2.summary);
    assert_eq!(c2.summary.excluded, 1);
}

#[test]
fn test_read_report_compat_and_rerun() {
    use segul_core::core::read::summarize::GenomicReadSummary;
    use segul_core::helper::types::{SeqReadFmt, SummaryMode};
    use segul_core::report::rerun::{RerunOptions, rerun_report};
    use segul_core::report::stats::ReportStatistics;
    use segul_core::stats::fastq::report::ReadReport;

    let tmp = TempDir::new().unwrap();
    let out1 = tmp.path().join("r1");
    let out2 = tmp.path().join("r2");
    let mut files = vec![
        PathBuf::from("tests/files/raw/read_1.fastq"),
        PathBuf::from("tests/files/raw/read_2.fastq"),
    ];
    let ctx = ReportContext::new(FrontendInfo::cli("0.25.0"), ChecksumMode::Outputs);
    let written = GenomicReadSummary::new(
        &mut files,
        &SeqReadFmt::Auto,
        &SummaryMode::Complete,
        &out1,
        None,
    )
    .with_report_context(ctx)
    .try_summarize()
    .unwrap();
    let report_path = written.report.unwrap();
    let v2_json = fs::read_to_string(&report_path).unwrap();
    let r1 = ReadReport::from_json(&v2_json).unwrap();
    let r1_legacy = ReadReport::from_json(&serde_json::to_string(&r1).unwrap()).unwrap();
    assert_eq!(r1.samples.len(), r1_legacy.samples.len());

    let rerun = rerun_report(
        &report_path,
        &RerunOptions {
            output_dir: Some(out2),
            input_base: None,
            frontend: FrontendInfo::python("0.1.0"),
            checksum_mode: Some(ChecksumMode::All),
            verify_inputs: false,
            ..Default::default()
        },
    )
    .unwrap();
    let ReportStatistics::Read(r2) = rerun.typed_statistics().unwrap().unwrap() else {
        panic!("Expected Read statistics");
    };
    assert_eq!(r1.samples.len(), r2.samples.len());
}

#[test]
fn test_maf_summary_rerun() {
    use segul_core::core::maf::summary::MafSummary;
    use segul_core::helper::finder::MafFileFinder;
    use segul_core::report::rerun::{RerunOptions, rerun_report};

    let tmp = TempDir::new().unwrap();
    let out1 = tmp.path().join("m1");
    let out2 = tmp.path().join("m2");
    let files = MafFileFinder::new(PathBuf::from("tests/files/maf").as_path()).find();
    let ctx = ReportContext::new(FrontendInfo::cli("0.25.0"), ChecksumMode::Outputs);
    let written = MafSummary::new(&files, &out1, None)
        .with_report_context(ctx)
        .try_summarize_with_report()
        .unwrap();
    assert_eq!(written.run_report.kind, TaskKind::MafSummary);

    let rerun = rerun_report(
        &written.report,
        &RerunOptions {
            output_dir: Some(out2),
            input_base: None,
            frontend: FrontendInfo::gui("0.6.0"),
            checksum_mode: Some(ChecksumMode::Outputs),
            verify_inputs: false,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(rerun.statistics, written.run_report.statistics);
}

#[test]
fn test_sequence_id_rerun() {
    use segul_core::core::sequence::id::SequenceID;
    use segul_core::helper::finder::SeqFileFinder;
    use segul_core::helper::types::{DataType, InputFmt};
    use segul_core::report::rerun::{RerunOptions, rerun_report};

    let tmp = TempDir::new().unwrap();
    let out1 = tmp.path().join("s1");
    let out2 = tmp.path().join("s2");
    let files = SeqFileFinder::new(PathBuf::from("tests/files/alignments").as_path())
        .find(&InputFmt::Nexus);
    let ctx = ReportContext::new(FrontendInfo::cli("0.25.0"), ChecksumMode::All);
    let report1 = SequenceID::new(&files, &InputFmt::Nexus, &DataType::Dna, &out1, None)
        .with_report_context(ctx)
        .run_with_report(false)
        .unwrap();

    let rerun = rerun_report(
        &out1.join("report.json"),
        &RerunOptions {
            output_dir: Some(out2),
            input_base: None,
            frontend: FrontendInfo::cli("0.25.0"),
            checksum_mode: Some(ChecksumMode::All),
            verify_inputs: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(
        report1.report.outputs.files.len(),
        rerun.outputs.files.len()
    );
}

#[test]
fn test_sequence_rename_id_map_rerun() {
    use segul_core::core::sequence::rename::{SeqRenamingParameters, SequenceRenaming};
    use segul_core::helper::finder::SeqFileFinder;
    use segul_core::helper::types::{DataType, InputFmt, OutputFmt};
    use segul_core::parser::delimited;
    use segul_core::report::rerun::{RerunOptions, rerun_report};
    use segul_core::report::spec::SequenceRenameParams;

    let tmp = TempDir::new().unwrap();
    let out1 = tmp.path().join("r1");
    let out2 = tmp.path().join("r2");
    let files = SeqFileFinder::new(PathBuf::from("tests/files/alignments").as_path())
        .find(&InputFmt::Nexus);
    let map = PathBuf::from("tests/files/delimited.csv");
    let opts = SeqRenamingParameters::RnId(delimited::parse_delimited_text(&map));
    // Mode as written by the CLI and SEGUI.
    let params = SequenceRenameParams {
        input_format: "nexus".to_string(),
        datatype: "dna".to_string(),
        output_format: "nexus".to_string(),
        dry_run: false,
        mode: "replace_id".to_string(),
        from: None,
        to: None,
        all_matches: false,
    };
    let ctx = ReportContext::new(FrontendInfo::cli("0.25.0"), ChecksumMode::All);
    let auxiliary = vec![(String::from("rename_map"), map)];
    let report1 = SequenceRenaming::new(
        &InputFmt::Nexus,
        &DataType::Dna,
        &out1,
        &OutputFmt::Nexus,
        &opts,
    )
    .with_report_context(ctx)
    .rename_with_report(&files, params, &auxiliary)
    .unwrap();

    let rerun = rerun_report(
        &out1.join("report.json"),
        &RerunOptions {
            output_dir: Some(out2),
            input_base: None,
            frontend: FrontendInfo::cli("0.25.0"),
            checksum_mode: Some(ChecksumMode::All),
            verify_inputs: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(
        report1.report.outputs.files.len(),
        rerun.outputs.files.len()
    );
}

/// Record filter -> concat on `tests/files/gappy` and export it as a workflow.
fn write_filter_concat_workflow(dir: &Path) -> PathBuf {
    use segul_core::core::align::concat::AlignmentConcatenation;
    use segul_core::core::align::filter::{AlignmentFiltering, FilteringParameters};
    use segul_core::helper::finder::SeqFileFinder;
    use segul_core::helper::types::{DataType, InputFmt, OutputFmt, PartitionFmt};
    use segul_core::report::spec::{AlignFilterCriterion, AlignFilterParams};
    use segul_core::report::workflow::WorkflowRecipe;

    let step1_dir = dir.join("rec_filter");
    let step2_dir = dir.join("rec_concat");
    let files = SeqFileFinder::new(Path::new("tests/files/gappy")).find(&InputFmt::Nexus);
    let ctx = ReportContext::new(FrontendInfo::cli("0.25.0"), ChecksumMode::Outputs);
    AlignmentFiltering::new(
        &files,
        &InputFmt::Nexus,
        &DataType::Dna,
        &step1_dir,
        &FilteringParameters::MinTax(2),
    )
    .with_report_context(ctx.clone())
    .filter_with_report(
        AlignFilterParams {
            input_format: "nexus".to_string(),
            datatype: "dna".to_string(),
            criterion: AlignFilterCriterion::MinTaxCount { min_taxa: 2 },
            concat: false,
            output_format: None,
            partition_format: None,
            prefix: None,
        },
        &[],
    )
    .unwrap();
    let mut filtered = SeqFileFinder::new(&step1_dir).find(&InputFmt::Nexus);
    let prefix_path = step2_dir.join("concat");
    AlignmentConcatenation::new(
        &InputFmt::Nexus,
        &step2_dir,
        &OutputFmt::Nexus,
        &PartitionFmt::Nexus,
        &prefix_path,
    )
    .with_report_context(ctx)
    .concat_with_report(&mut filtered, &DataType::Dna, Some("concat"))
    .unwrap();
    let recipe =
        WorkflowRecipe::from_report_chain(&step2_dir.join("concat_report.json"), Some("wf"))
            .unwrap();
    let wf_path = dir.join("segul-workflow.json");
    recipe.write(&wf_path).unwrap();
    wf_path
}

fn copy_gappy(dest: &Path, genes: &[&str]) {
    fs::create_dir_all(dest).unwrap();
    for gene in genes {
        let name = format!("{gene}.nex");
        fs::copy(Path::new("tests/files/gappy").join(&name), dest.join(&name)).unwrap();
    }
}

#[test]
fn test_workflow_step_wise_rerun_with_input_override() {
    use segul_core::report::rerun::{RerunOptions, find_step_report, rerun_workflow_step};
    use segul_core::report::workflow::WorkflowRecipe;
    use std::collections::HashMap;

    let tmp = TempDir::new().unwrap();
    let wf_path = write_filter_concat_workflow(tmp.path());
    let recipe = WorkflowRecipe::from_path(&wf_path).unwrap();
    recipe.validate().unwrap();
    assert_eq!(recipe.input_steps().count(), 1);
    assert_eq!(
        recipe.dependents(&recipe.steps[0].id),
        vec![recipe.steps[1].id.as_str()]
    );

    let new_inputs = tmp.path().join("new_sample");
    copy_gappy(&new_inputs, &["gene_1", "gene_2"]);
    let files = vec![new_inputs.join("gene_1.nex"), new_inputs.join("gene_2.nex")];
    let opts = RerunOptions {
        input_overrides: HashMap::from([(recipe.steps[0].id.clone(), files.clone())]),
        ..Default::default()
    };
    let root_out = tmp.path().join("stepwise");

    // Step 2 cannot run before step 1 has written its report.
    assert!(rerun_workflow_step(&recipe, 1, &root_out, &opts).is_err());

    let first = rerun_workflow_step(&recipe, 0, &root_out, &opts).unwrap();
    assert_eq!(first.inputs.primary.len(), files.len());
    let second = rerun_workflow_step(&recipe, 1, &root_out, &opts).unwrap();
    assert_eq!(second.kind, TaskKind::AlignConcat);
    let step2_dir = root_out.join(&recipe.steps[1].output_subdir);
    assert_eq!(
        find_step_report(&step2_dir).unwrap().kind,
        TaskKind::AlignConcat
    );
    assert!(rerun_workflow_step(&recipe, 2, &root_out, &opts).is_err());
}

#[test]
fn test_workflow_batch_continues_past_failures() {
    use segul_core::report::batch::{
        BATCH_SUMMARY_NAME, SampleLayout, discover_samples, rerun_workflow_batch,
    };
    use segul_core::report::rerun::RerunOptions;
    use segul_core::report::workflow::WorkflowRecipe;

    let tmp = TempDir::new().unwrap();
    let wf_path = write_filter_concat_workflow(tmp.path());
    let recipe = WorkflowRecipe::from_path(&wf_path).unwrap();

    let batch_dir = tmp.path().join("samples");
    copy_gappy(&batch_dir.join("sample_a"), &["gene_1", "gene_2", "gene_3"]);
    copy_gappy(&batch_dir.join("sample_b"), &["gene_2", "gene_4"]);
    fs::create_dir_all(batch_dir.join("sample_c")).unwrap();
    fs::write(
        batch_dir.join("sample_c").join("broken.nex"),
        "not a nexus file",
    )
    .unwrap();
    fs::create_dir_all(batch_dir.join("empty")).unwrap();

    let samples = discover_samples(&recipe, &batch_dir, SampleLayout::Folder).unwrap();
    let names: Vec<&str> = samples.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, vec!["sample_a", "sample_b", "sample_c"]);

    let out = tmp.path().join("batch_out");
    let result = rerun_workflow_batch(
        &wf_path,
        &samples,
        &RerunOptions {
            output_dir: Some(out.clone()),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(result.samples.len(), 3);
    assert_eq!(result.failed(), 1);
    assert!(result.samples[0].succeeded());
    assert!(!result.samples[2].succeeded());
    assert!(
        out.join("sample_a")
            .join(&recipe.steps[1].output_subdir)
            .is_dir()
    );

    assert_eq!(result.summary, out.join(BATCH_SUMMARY_NAME));
    let summary = fs::read_to_string(&result.summary).unwrap();
    let mut lines = summary.lines();
    assert!(
        lines
            .next()
            .unwrap()
            .starts_with("sample,status,steps_done")
    );
    assert!(lines.next().unwrap().starts_with("sample_a,done,2/2"));
    assert!(lines.next().unwrap().starts_with("sample_b,done,2/2"));
    assert!(lines.next().unwrap().starts_with("sample_c,failed,0/2"));
}
