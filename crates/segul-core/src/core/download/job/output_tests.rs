//! Checks of what a job writes for the answers that archives give.

use std::collections::HashSet;
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use tempfile::TempDir;

use super::*;
use crate::core::download::test_server::TestServer;
use crate::core::download::types::{DatabaseSource, RemoteFile, SequenceNaming};

const PARTIAL_CDS: &str = ">lcl|U49845.1_cds_AAA98665.1_1 [protein=TCP1-beta] [frame=3] \
     [location=<1..206] [gbkey=CDS]\nTCCTCCATATAC\n\
     >lcl|U49845.1_cds_AAA98666.1_2 [gene=AXL2] [protein=Axl2p] [location=687..3158] \
     [gbkey=CDS]\nATGACACAGCTT\n";

fn record(accession: &str, content: DownloadContent) -> DownloadRecord {
    let is_genbank = matches!(
        content,
        DownloadContent::Nucleotide | DownloadContent::Coding | DownloadContent::Protein
    );
    DownloadRecord {
        source: if is_genbank {
            DatabaseSource::GenBank
        } else {
            DatabaseSource::Ena
        },
        content,
        accession: accession.to_string(),
        organism: "Mus musculus".to_string(),
        title: String::new(),
        length: None,
        codon_start: 1,
        gene: String::new(),
        files: Vec::new(),
    }
}

struct Setup {
    options: DownloadOptions,
    trims_to_frame: bool,
    taken_names: HashSet<String>,
}

impl Default for Setup {
    fn default() -> Self {
        Self {
            options: DownloadOptions::default(),
            trims_to_frame: false,
            taken_names: HashSet::new(),
        }
    }
}

async fn job(
    dir: &Path,
    records: Vec<DownloadRecord>,
    setup: Setup,
    reply: impl Fn(&str) -> (u16, String) + Send + Sync + 'static,
) -> (DownloadJob, TestServer) {
    let server = TestServer::start(reply).await;
    let job = DownloadJob::with_client(
        server.client(),
        records,
        setup.options,
        DownloadConfig::default(),
        setup.trims_to_frame,
        dir.to_path_buf(),
        setup.taken_names,
        server.endpoints(),
    );
    (job, server)
}

/// Lines of the single file that a sequence job writes, with its name.
async fn sequences(record: DownloadRecord, setup: Setup, fasta: &'static str) -> Vec<String> {
    let dir = TempDir::new().unwrap();
    let reply = move |_: &str| (200, fasta.to_string());
    let (mut job, _server) = job(dir.path(), vec![record], setup, reply).await;
    assert!(job.run(None).await.unwrap().is_complete());
    let file = &job.commit().unwrap().files[0];
    let name = file.file_name().unwrap().to_string_lossy().into_owned();
    let text = fs::read_to_string(file).unwrap();
    std::iter::once(name)
        .chain(text.lines().map(str::to_string))
        .collect()
}

#[tokio::test]
async fn test_an_error_sent_as_success_fails() {
    let dir = TempDir::new().unwrap();
    let records = vec![record("ZZ999999", DownloadContent::Nucleotide)];
    let error = "Error: F a i l e d  t o  u n d e r s t a n d  i d :  Z Z 9 9 9 9 9 9\n";
    let reply = move |_: &str| (200, error.to_string());
    let (mut job, _server) = job(dir.path(), records, Setup::default(), reply).await;
    let report = job.run(None).await.unwrap();
    assert_eq!(report.completed, 0);
    assert!(report.failures[0].reason.contains("error instead"));
    job.discard();
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[tokio::test]
async fn test_missing_records_and_other_versions_are_reported() {
    let dir = TempDir::new().unwrap();
    let records = ["U49845.1", "AB000002.1", "AB000003.1"]
        .map(|accession| record(accession, DownloadContent::Nucleotide))
        .to_vec();
    let reply = |_: &str| (200, ">U49845.1 a\nACGT\n>AB000003.2 b\nACGT\n".to_string());
    let (mut job, _server) = job(dir.path(), records, Setup::default(), reply).await;
    let report = job.run(None).await.unwrap();
    assert_eq!(report.completed, 1);
    let failed: Vec<&str> = report
        .failures
        .iter()
        .map(|f| f.accession.as_str())
        .collect();
    assert_eq!(failed, ["AB000002.1", "AB000003.1"]);
}

#[tokio::test]
async fn test_repeated_ids_are_numbered() {
    let record = record("U49845.1", DownloadContent::Nucleotide);
    let fasta = ">U49845.1 first copy\nACGT\n>U49845.1 second copy\nGGCC\n";
    assert_eq!(
        sequences(record, Setup::default(), fasta).await[1..],
        ["U49845.1", "ACGT", "U49845.1_2", "GGCC"].map(|line| if line.starts_with('U') {
            format!(">Mus_musculus_{line}")
        } else {
            line.to_string()
        })
    );
}

#[tokio::test]
async fn test_coding_sequences_are_trimmed_only_when_asked() {
    for (trims_to_frame, first) in [(true, "CTCCATATAC"), (false, "TCCTCCATATAC")] {
        let setup = Setup {
            trims_to_frame,
            ..Default::default()
        };
        let record = record("U49845.1", DownloadContent::Coding);
        let lines = sequences(record, setup, PARTIAL_CDS).await;
        assert_eq!(lines[1], ">Mus_musculus_U49845.1_TCP1_beta");
        assert_eq!(
            (lines[2].as_str(), lines[4].as_str()),
            (first, "ATGACACAGCTT")
        );
    }
    // ENA gives the codon start with the record, not in the header.
    let ena = DownloadRecord {
        source: DatabaseSource::Ena,
        codon_start: 3,
        ..record("AAA98665.1", DownloadContent::Coding)
    };
    let setup = Setup {
        trims_to_frame: true,
        ..Default::default()
    };
    let lines = sequences(ena, setup, ">ENA|AAA98665|AAA98665.1 Yeast\nT\nCCTCC\n").await;
    assert_eq!(lines[2], "CTCC");
}

#[tokio::test]
async fn test_only_the_chosen_gene_is_kept() {
    let setup = Setup {
        options: DownloadOptions {
            gene: "axl-2".to_string(),
            ..Default::default()
        },
        ..Default::default()
    };
    let record = record("U49845.1", DownloadContent::Coding);
    assert_eq!(
        sequences(record, setup, PARTIAL_CDS).await,
        ["axl_2.fasta", ">Mus_musculus_U49845.1", "ATGACACAGCTT"]
    );
}

#[tokio::test]
async fn test_a_file_per_record_has_no_dots_in_its_name() {
    let dir = TempDir::new().unwrap();
    let records = ["AB000001.1", "AB000002.1"]
        .map(|accession| record(accession, DownloadContent::Nucleotide))
        .to_vec();
    let setup = Setup {
        options: DownloadOptions {
            grouping: Some(SequenceGrouping::PerRecord),
            naming: Some(SequenceNaming::Accession),
            ..Default::default()
        },
        ..Default::default()
    };
    let reply = |_: &str| {
        (
            200,
            ">AB000001.1 a\nACGT\n>AB000002.1 b\nGGCC\n".to_string(),
        )
    };
    let (mut job, _server) = job(dir.path(), records, setup, reply).await;
    job.run(None).await.unwrap();
    let mut files = job.commit().unwrap().files;
    files.sort();
    let names: Vec<_> = files.iter().map(|f| f.file_name().unwrap()).collect();
    assert_eq!(names, ["AB000001_1.fasta", "AB000002_1.fasta"]);
    assert_eq!(
        fs::read_to_string(&files[1]).unwrap(),
        ">AB000002.1\nGGCC\n"
    );
}

#[tokio::test]
async fn test_taken_names_are_not_repeated() {
    let setup = Setup {
        options: DownloadOptions {
            file_name: "Cytb".to_string(),
            ..Default::default()
        },
        taken_names: HashSet::from(["cytb".to_string()]),
        ..Default::default()
    };
    let record = record("U49845.1", DownloadContent::Nucleotide);
    let lines = sequences(record, setup, ">U49845.1 a\nACGT\n").await;
    assert_eq!(lines[0], "Cytb_2.fasta");
}

#[tokio::test]
async fn test_data_type_follows_the_content_and_residues() {
    for (content, residues, expected) in [
        (DownloadContent::Nucleotide, "ACGTN", "DNA"),
        (DownloadContent::Protein, "MTNMRK", "AA"),
        // SEGUL rejects pyrrolysine as an amino acid.
        (DownloadContent::Protein, "MTOK", "Ignore"),
    ] {
        let dir = TempDir::new().unwrap();
        let records = vec![record("AB000001.1", content)];
        let reply = move |_: &str| (200, format!(">AB000001.1 a\n{residues}\n"));
        let (mut job, _server) = job(dir.path(), records, Setup::default(), reply).await;
        job.run(None).await.unwrap();
        let completed = job.commit().unwrap();
        assert_eq!(completed.data_type.as_deref(), Some(expected));
    }
}

#[tokio::test]
async fn test_retry_requests_only_what_failed() {
    let dir = TempDir::new().unwrap();
    let records = ["AB000001.1", "AB000002.1"]
        .map(|accession| record(accession, DownloadContent::Nucleotide))
        .to_vec();
    let is_retry = AtomicBool::new(false);
    let reply = move |_: &str| {
        let fasta = if is_retry.swap(true, Ordering::Relaxed) {
            ">AB000002.1 b\nGGCC\n"
        } else {
            ">AB000001.1 a\nACGT\n"
        };
        (200, fasta.to_string())
    };
    let (mut job, server) = job(dir.path(), records, Setup::default(), reply).await;
    assert_eq!(job.run(None).await.unwrap().completed, 1);
    assert!(job.run(None).await.unwrap().is_complete());
    let last = server.requests.lock().unwrap().last().unwrap().clone();
    assert!(last.contains("AB000002.1") && !last.contains("AB000001.1"));
    let completed = job.commit().unwrap();
    assert_eq!(completed.files.len(), 1);
    let fasta = fs::read_to_string(&completed.files[0]).unwrap();
    assert_eq!(fasta.lines().count(), 4);
}

#[tokio::test]
async fn test_damaged_or_missing_reads_fail() {
    // MD5 of "reads".
    let sum = crate::report::checksum::hex_lower(&<md5::Md5 as md5::Digest>::digest(b"reads"));
    for (bytes, md5, reason) in [
        (Some(5), Some("bad".to_string()), "checksum"),
        (Some(6), Some(sum), "size"),
        (None, None, "no FASTQ"),
    ] {
        let dir = TempDir::new().unwrap();
        let server = TestServer::start(|_| (200, "reads".to_string())).await;
        let mut run = record("SRR1", DownloadContent::Reads);
        if bytes.is_some() {
            run.files = vec![RemoteFile {
                url: format!("{}/SRR1.fastq.gz", server.base()),
                bytes,
                md5,
            }];
        }
        let mut job = DownloadJob::with_client(
            server.client(),
            vec![run],
            DownloadOptions::default(),
            DownloadConfig::default(),
            false,
            dir.path().to_path_buf(),
            HashSet::new(),
            server.endpoints(),
        );
        let report = job.run(None).await.unwrap();
        assert_eq!(report.completed, 0);
        assert!(report.failures[0].reason.contains(reason), "{report:?}");
        assert!(job.commit().is_err());
    }
}

#[tokio::test]
async fn test_ena_assemblies_must_match_their_size_and_report() {
    // A chromosome, the contig it is built from, and an unplaced contig.
    let fasta = ">ENA|CM000001|CM000001.1 chromosome\nACGTACGT\n\
                 >ENA|JACO02000001|JACO02000001.1 contig\nACGTACGT\n\
                 >ENA|JACO02000002|JACO02000002.1 unplaced\nGGCC\n";
    let members = "accession\tsequence-name\nCM000001.1\tI\nJACO02000002.1\tunplaced\n";
    let extra = "accession\tsequence-name\nCM000001.1\tI\nJACO02000002.1\tu\nKN000009.1\tgone\n";
    for (length, status, list, is_complete) in [
        (12, 200, members, true),
        (20, 404, "", true),
        (12, 404, "", false),
        (12, 200, extra, false),
        (12, 200, "<html>", false),
    ] {
        let dir = TempDir::new().unwrap();
        let assembly = DownloadRecord {
            length: Some(length),
            ..record("GCA_000733235.3", DownloadContent::Assembly)
        };
        let reply = move |request: &str| {
            if request.contains("_sequence_report.txt") {
                (status, list.to_string())
            } else {
                (200, fasta.to_string())
            }
        };
        let (mut job, _server) = job(dir.path(), vec![assembly], Setup::default(), reply).await;
        let report = job.run(None).await.unwrap();
        assert_eq!(report.is_complete(), is_complete, "{length} {status}");
    }
}
