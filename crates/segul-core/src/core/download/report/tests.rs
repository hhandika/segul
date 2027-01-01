use std::fs;
use std::sync::Mutex;

use tempfile::TempDir;

use super::super::test_server::TestServer;
use super::*;
use crate::report::methods::{MethodsFormat, render_methods};
use crate::report::rerun::list_changes;
use crate::report::verify::{VerifyScope, verify_report};
use crate::report::workflow::{WorkflowInputSource, WorkflowRecipe};
use crate::report::{ChecksumMode, FrontendInfo};

const KEY: &str = "secret-key";
const EMAIL: &str = "someone@example.org";
/// MD5 of `data`, the content of every test file.
const DATA_MD5: &str = "8d777f385d3dfec8815d20f7496026dc";

fn context() -> ReportContext {
    ReportContext::new(FrontendInfo::core(), ChecksumMode::All)
}

fn sequence(accession: &str) -> DownloadRecord {
    DownloadRecord {
        source: DatabaseSource::GenBank,
        content: DownloadContent::Nucleotide,
        accession: accession.to_string(),
        organism: "Mus musculus".to_string(),
        title: "Gene".to_string(),
        length: Some(4),
        codon_start: 1,
        gene: String::new(),
        citation: Citation::default(),
        files: Vec::new(),
    }
}

fn tree(server: &TestServer, name: &str, md5: Option<&str>) -> DownloadRecord {
    DownloadRecord {
        source: DatabaseSource::Zenodo,
        content: DownloadContent::Dataset,
        accession: format!("11/{name}"),
        organism: String::new(),
        citation: Citation {
            reference: "Doe (2020). Shrews. Zenodo.".to_string(),
            doi: "10.5281/zenodo.11".to_string(),
            license: "cc-zero".to_string(),
        },
        files: vec![RemoteFile {
            name: Some(name.to_string()),
            url: format!("{}/files/{name}/content", server.base()),
            bytes: None,
            md5: md5.map(str::to_string),
        }],
        ..sequence("")
    }
}

/// Saves `records` to `output` and returns their report.
async fn save(server: &TestServer, records: Vec<DownloadRecord>, output: &Path) -> RunReport {
    let config = DownloadConfig {
        ncbi_api_key: Some(KEY.to_string()),
        contact_email: EMAIL.to_string(),
        ..DownloadConfig::default()
    };
    let mut job = DownloadJob::with_client(
        server.client(),
        records,
        DownloadOptions::default(),
        config,
        false,
        output_parent(output).to_path_buf(),
        HashSet::new(),
        server.endpoints(),
    )
    .with_report_context(context());
    job.run(None).await.unwrap();
    RunReport::from_path(&job.commit_to(output).unwrap().report).unwrap()
}

fn params(report: &RunReport) -> DownloadParams {
    serde_json::from_value(report.parameters.clone()).unwrap()
}

fn stats(report: &RunReport) -> DownloadStats {
    serde_json::from_value(report.statistics.clone().unwrap()).unwrap()
}

async fn repeat_from(server: &TestServer, report: &RunReport, output: &Path) -> Result<RunReport> {
    repeat_with_client(
        &params(report),
        output,
        &context(),
        server.client(),
        DownloadConfig::default(),
        server.endpoints(),
    )
    .await
}

#[tokio::test]
async fn test_report_has_sources_but_no_private_details() {
    let dir = TempDir::new().unwrap();
    let output = dir.path().join("output");
    let server = TestServer::start(|_| (200, ">U49845.1 a\nACGT\n".to_string())).await;
    let records = vec![sequence("U49845.1"), sequence("AB000002.1")];
    let report = save(&server, records, &output).await;

    assert!(server.requests.lock().unwrap()[0].contains(KEY));
    for name in ["report.json", "sources.tsv"] {
        let text = fs::read_to_string(output.join(name)).unwrap();
        assert!(
            !text.contains(KEY) && !text.contains("example.org"),
            "{name}"
        );
    }
    let stats = stats(&report);
    assert_eq!((stats.records, stats.records_saved, stats.files), (2, 1, 1));
    assert_eq!(stats.failures[0].accession, "AB000002.1");
    assert_eq!(stats.files_without_md5, ["sequences.fasta"]);
    assert_eq!(params(&report).records.len(), 1);

    let path = output.join("report.json");
    let check = verify_report(&path, None, None, VerifyScope::All).unwrap();
    assert!(check.passed);
    assert_eq!(check.ok, 2);
    fs::write(output.join("sequences.fasta"), ">a\nAAAA\n").unwrap();
    let check = verify_report(&path, None, None, VerifyScope::All).unwrap();
    assert!(!check.passed);
}

#[tokio::test]
async fn test_repeat_downloads_the_same_files() {
    let dir = TempDir::new().unwrap();
    let server = TestServer::start(|_| (200, "data".to_string())).await;
    let records = vec![
        tree(&server, "a.tre", Some(DATA_MD5)),
        tree(&server, "b.tre", None),
    ];
    let first = save(&server, records, &dir.path().join("first")).await;
    assert_eq!(stats(&first).files_without_md5, ["b.tre"]);

    let output = dir.path().join("second");
    let second = repeat_from(&server, &first, &output).await.unwrap();
    assert_eq!(second.parameters, first.parameters);
    let second = list_changes(second, &first, &output).unwrap();
    assert!(stats(&second).changed_files.is_empty());
    assert!(repeat_from(&server, &first, &output).await.is_err());

    let methods = render_methods(&[first], MethodsFormat::PlainText);
    assert!(methods.contains("Zenodo on 2"), "{methods}");
    assert!(
        methods.contains("Doe (2020). Shrews. Zenodo. https://doi.org/10.5281/zenodo.11"),
        "{methods}"
    );
}

#[tokio::test]
async fn test_repeat_finds_changed_files() {
    let dir = TempDir::new().unwrap();
    let body = Arc::new(Mutex::new("data"));
    let served = Arc::clone(&body);
    let server = TestServer::start(move |_| (200, served.lock().unwrap().to_string())).await;
    let unchecked = vec![tree(&server, "b.tre", None)];
    let unchecked = save(&server, unchecked, &dir.path().join("unchecked")).await;
    let checked = vec![tree(&server, "a.tre", Some(DATA_MD5))];
    let checked = save(&server, checked, &dir.path().join("checked")).await;
    *body.lock().unwrap() = "new!";

    let output = dir.path().join("again");
    let err = repeat_from(&server, &checked, &output).await.unwrap_err();
    assert!(err.to_string().contains("11/a.tre: The checksum"), "{err}");
    assert!(!output.exists());

    let again = repeat_from(&server, &unchecked, &output).await.unwrap();
    list_changes(again, &unchecked, &output).unwrap();
    let saved = RunReport::from_path(&output.join("report.json")).unwrap();
    assert_eq!(stats(&saved).changed_files, ["b.tre"]);
}

#[tokio::test]
async fn test_later_tasks_link_to_the_download() {
    let dir = TempDir::new().unwrap();
    let output = dir.path().join("output");
    let server = TestServer::start(|_| (200, "data".to_string())).await;
    save(&server, vec![tree(&server, "a.tre", None)], &output).await;

    let next = dir.path().join("next");
    fs::create_dir(&next).unwrap();
    let path = next.join("report.json");
    let report = RunReportBuilder::new(TaskKind::TreeConvert, &context())
        .primary_inputs(&[output.join("a.tre")])
        .outputs(&next, Vec::<(&str, PathBuf)>::new())
        .write_to(&path)
        .unwrap();
    assert_eq!(report.run.parent_reports[0].kind, TaskKind::Download);

    let recipe = WorkflowRecipe::from_report_chain(&path, None).unwrap();
    assert_eq!(recipe.steps[0].kind, TaskKind::Download);
    assert!(recipe.input_steps().next().is_none());
    assert!(matches!(
        &recipe.steps[1].inputs,
        WorkflowInputSource::FromStep { roles, .. } if roles == &["dataset"]
    ));
}
