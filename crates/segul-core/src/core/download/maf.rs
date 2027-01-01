//! Finds and downloads the multi-genome alignments (MAF) of UCSC.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, LazyLock};

use anyhow::{Result, bail};
use regex::Regex;
use reqwest::Url;
use serde_json::Value;

use super::client::{ArchiveClient, CancelSignal};
use super::job::Endpoints;
use super::task::{DownloadOutcome, block_on, download_records, ensure_empty};
use super::types::{
    DatabaseSource, DownloadConfig, DownloadContent, DownloadError, DownloadOptions,
    DownloadProgressReporter, DownloadRecord, RemoteFile,
};
use crate::report::ReportContext;

static GENOME_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z][A-Za-z0-9_]{1,40}$").expect("Valid genome regex"));
// Folder, alignment, number of genomes, and file name without its extension.
static MAF_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(goldenPath/[^/]+/([a-z]+(\d+)way)/(?:maf/)?)([^/]+)\.maf(?:\.gz)?$")
        .expect("Valid MAF path regex")
});
static MD5_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^([0-9a-fA-F]{32})\s+\*?(\S+)$").expect("Valid MD5 regex"));

const MD5_FILE: &str = "md5sum.txt";
/// Alignments of regions next to genes, not of the genome.
const UPSTREAM_PREFIX: &str = "upstream";

/// A MAF file on the UCSC server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MafFile {
    /// Chromosome, or the file name when the file covers the whole genome.
    pub name: String,
    pub url: String,
    pub bytes: u64,
}

/// An alignment of several genomes to a reference genome.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MafAlignment {
    /// UCSC name of the reference genome, such as `mm39`.
    pub genome: String,
    /// UCSC name of the alignment, such as `multiz35way`.
    pub name: String,
    /// Number of genomes, with the reference.
    pub genome_count: usize,
    pub files: Vec<MafFile>,
    pub(super) checksum_urls: Vec<String>,
}

impl MafAlignment {
    /// Total size of the files.
    pub fn bytes(&self) -> u64 {
        self.files.iter().map(|file| file.bytes).sum()
    }

    /// Whether one file covers all chromosomes.
    pub fn is_whole_genome(&self) -> bool {
        matches!(self.files.as_slice(), [file] if file.name.contains("way"))
    }

    /// Keep the files of `chroms`. Fails when one is missing.
    pub fn select_chroms(mut self, chroms: &[String]) -> Result<Self> {
        if self.is_whole_genome() {
            bail!(
                "{} of {} is one file with all chromosomes. Download it without --chrom",
                self.name,
                self.genome
            );
        }
        let missing: Vec<&str> = chroms
            .iter()
            .filter(|chrom| self.files.iter().all(|file| file.name != **chrom))
            .map(String::as_str)
            .collect();
        if !missing.is_empty() {
            bail!(
                "{} of {} has no {}",
                self.name,
                self.genome,
                missing.join(", ")
            );
        }
        self.files.retain(|file| chroms.contains(&file.name));
        Ok(self)
    }
}

/// Finds the alignments of a UCSC genome, with the most genomes first.
pub fn find_maf_alignments(genome: &str, config: &DownloadConfig) -> Result<Vec<MafAlignment>> {
    let client = ArchiveClient::with_profile(false, config.concurrency)?;
    block_on(find_alignments(
        genome,
        &client,
        &Endpoints::default(),
        &CancelSignal::new(),
    ))
}

pub(super) async fn find_alignments(
    genome: &str,
    client: &ArchiveClient,
    endpoints: &Endpoints,
    cancel: &CancelSignal,
) -> Result<Vec<MafAlignment>> {
    let files = list_files(genome, client, endpoints, cancel).await?;
    Ok(group_files(genome, &files, &endpoints.ucsc_files))
}

/// Files of a UCSC genome, with their path and size.
pub(super) async fn list_files(
    genome: &str,
    client: &ArchiveClient,
    endpoints: &Endpoints,
    cancel: &CancelSignal,
) -> Result<Vec<Value>> {
    if !GENOME_RE.is_match(genome) {
        bail!("{genome} is not a UCSC genome name, such as mm39");
    }
    let mut url = Url::parse(&format!("{}/list/files", endpoints.ucsc_api))?;
    url.query_pairs_mut().append_pair("genome", genome);
    let (status, body) = client.read_text(&url, None, cancel, &|_, _| {}).await?;
    if status == 400 {
        bail!("UCSC has no genome named {genome}");
    }
    let unreadable = || DownloadError("UCSC did not list its files. Try again.".to_string());
    if status != 200 {
        return Err(unreadable().into());
    }
    let mut json: Value = serde_json::from_str(&body).map_err(|_| unreadable())?;
    match json["urlList"].take() {
        Value::Array(files) => Ok(files),
        _ => Err(unreadable().into()),
    }
}

fn group_files(genome: &str, files: &[Value], base: &str) -> Vec<MafAlignment> {
    let folder = format!("goldenPath/{genome}/");
    let paths: HashSet<&str> = files
        .iter()
        .filter_map(|file| file["url"].as_str())
        .collect();
    let mut groups: BTreeMap<String, MafAlignment> = BTreeMap::new();
    for file in files {
        let Some(path) = file["url"]
            .as_str()
            .filter(|path| path.starts_with(&folder))
        else {
            continue;
        };
        let (Some(found), Some(bytes)) = (MAF_RE.captures(path), file["sizeBytes"].as_u64()) else {
            continue;
        };
        if found[4].starts_with(UPSTREAM_PREFIX) {
            continue;
        }
        let alignment = groups
            .entry(found[2].to_string())
            .or_insert_with(|| MafAlignment {
                genome: genome.to_string(),
                name: found[2].to_string(),
                genome_count: found[3].parse().unwrap_or(0),
                files: Vec::new(),
                // Older alignments list the checksums one folder up.
                checksum_urls: [
                    format!("{}{MD5_FILE}", &found[1]),
                    format!("{folder}{}/{MD5_FILE}", &found[2]),
                ]
                .into_iter()
                .collect::<BTreeSet<_>>()
                .into_iter()
                .filter(|path| paths.contains(path.as_str()))
                .map(|path| format!("{base}/{path}"))
                .collect(),
            });
        alignment.files.push(MafFile {
            name: found[4].to_string(),
            url: format!("{base}/{path}"),
            bytes,
        });
    }
    let mut alignments: Vec<MafAlignment> = groups.into_values().collect();
    for alignment in &mut alignments {
        alignment
            .files
            .sort_by(|a, b| alphanumeric_sort::compare_str(&a.name, &b.name));
    }
    alignments.sort_by_key(|alignment| Reverse(alignment.genome_count));
    alignments
}

/// Downloads the files of an alignment to an output folder.
///
/// The folder appears only once the download ends, with a `sources.tsv` that
/// lists where each file came from.
pub struct MafDownload<'a> {
    alignment: &'a MafAlignment,
    output: &'a Path,
    config: DownloadConfig,
    interrupted: Option<Arc<AtomicBool>>,
    ctx: ReportContext,
}

impl<'a> MafDownload<'a> {
    pub fn new(alignment: &'a MafAlignment, output: &'a Path, config: DownloadConfig) -> Self {
        Self {
            alignment,
            output,
            config,
            interrupted: None,
            ctx: ReportContext::default(),
        }
    }

    /// Set the frontend, checksums, and history of the report.
    pub fn with_report_context(mut self, ctx: ReportContext) -> Self {
        self.ctx = ctx;
        self
    }

    /// Set `interrupted` on Ctrl+C instead of ending the program, so the
    /// reporter can stop the download and partial files are removed.
    pub fn with_interrupt_flag(mut self, interrupted: Arc<AtomicBool>) -> Self {
        self.interrupted = Some(interrupted);
        self
    }

    /// Download the files, blocking until done.
    pub fn run(&self, reporter: Arc<dyn DownloadProgressReporter>) -> Result<DownloadOutcome> {
        let client = Arc::new(ArchiveClient::with_profile(false, self.config.concurrency)?);
        block_on(async {
            if let Some(interrupted) = self.interrupted.clone() {
                super::task::watch_interrupt(interrupted);
            }
            self.run_with_client(client, reporter).await
        })
    }

    async fn run_with_client(
        &self,
        client: Arc<ArchiveClient>,
        reporter: Arc<dyn DownloadProgressReporter>,
    ) -> Result<DownloadOutcome> {
        ensure_empty(self.output)?;
        let cancel = CancelSignal::new();
        let checksums = read_checksums(&client, &self.alignment.checksum_urls, &cancel).await?;
        let records: Vec<DownloadRecord> = self
            .alignment
            .files
            .iter()
            .map(|file| self.record(file, &checksums))
            .collect();
        let unverified = records.iter().filter(|r| r.files[0].md5.is_none()).count();
        if unverified > 0 {
            log::warn!("UCSC has no MD5 for {unverified} files. Only their size is checked");
        }
        download_records(
            client,
            records,
            DownloadOptions::default(),
            self.config.clone(),
            false,
            self.output,
            Endpoints::default(),
            Vec::new(),
            self.ctx.clone(),
            reporter,
        )
        .await
    }

    fn record(&self, file: &MafFile, checksums: &HashMap<String, String>) -> DownloadRecord {
        let file_name = file.url.rsplit('/').next().unwrap_or(&file.name);
        DownloadRecord {
            source: DatabaseSource::Ucsc,
            content: DownloadContent::Maf,
            accession: file.name.clone(),
            organism: String::new(),
            title: format!("{} {}", self.alignment.genome, self.alignment.name),
            length: None,
            codon_start: 1,
            citation: Default::default(),
            gene: String::new(),
            files: vec![RemoteFile {
                name: None,
                url: file.url.clone(),
                bytes: Some(file.bytes),
                md5: checksums.get(file_name).cloned(),
            }],
        }
    }
}

/// MD5 of each file name. Files can lack one, but a list must be readable.
pub(super) async fn read_checksums(
    client: &ArchiveClient,
    urls: &[String],
    cancel: &CancelSignal,
) -> Result<HashMap<String, String>> {
    let mut checksums = HashMap::new();
    for url in urls {
        let (status, body) = client
            .read_text(&Url::parse(url)?, None, cancel, &|_, _| {})
            .await?;
        if status != 200 {
            bail!("UCSC did not return its checksums. Try again");
        }
        checksums.extend(parse_checksums(&body));
    }
    Ok(checksums)
}

fn parse_checksums(text: &str) -> HashMap<String, String> {
    text.lines()
        .filter_map(|line| MD5_RE.captures(line.trim()))
        .filter_map(|found| {
            let name = found[2].rsplit('/').next()?.to_string();
            Some((name, found[1].to_lowercase()))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::fs;

    use tempfile::TempDir;

    use super::super::test_server::TestServer;
    use super::super::types::DownloadProgress;
    use super::*;

    const FILES: &str = r#"{"urlList": [
        {"url": "goldenPath/mm10/multiz4way/mm10.4way.maf.gz", "sizeBytes": 5},
        {"url": "goldenPath/mm10/multiz4way/md5sum.txt", "sizeBytes": 5},
        {"url": "goldenPath/mm10/multiz60way/maf/chr10.maf.gz", "sizeBytes": 4},
        {"url": "goldenPath/mm10/multiz60way/maf/chr2.maf.gz", "sizeBytes": 4},
        {"url": "goldenPath/mm10/multiz60way/maf/chr1.maf", "sizeBytes": 4},
        {"url": "goldenPath/mm10/multiz60way/maf/upstream1000.maf.gz", "sizeBytes": 9},
        {"url": "goldenPath/mm10/multiz60way/maf/md5sum.txt", "sizeBytes": 9},
        {"url": "goldenPath/mm10/multiz60way/alignments/knownGene.exonNuc.fa.gz", "sizeBytes": 9},
        {"url": "goldenPath/mm10/vsRn6/mafSynNet/chr1.maf.gz", "sizeBytes": 9},
        {"url": "goldenPath/mm10/bigZips/mm10.2bit", "sizeBytes": 9}]}"#;

    struct Silent;

    impl DownloadProgressReporter for Silent {
        fn on_progress(&self, _: DownloadProgress) {}
    }

    /// MD5 of `data`, the content of every test file.
    const DATA_MD5: &str = "8d777f385d3dfec8815d20f7496026dc";

    async fn start(md5: &'static str) -> TestServer {
        TestServer::start(move |request| {
            if request.starts_with("GET /list/files?genome=mm10 ") {
                (200, FILES.to_string())
            } else if request.contains("md5sum.txt") {
                (200, format!("{md5}  chr2.maf.gz\n{md5}  ./maf/chr1.maf\n"))
            } else if request.contains(".maf") {
                (200, "data".to_string())
            } else {
                (400, "{}".to_string())
            }
        })
        .await
    }

    async fn find(server: &TestServer, genome: &str) -> Result<Vec<MafAlignment>> {
        let cancel = CancelSignal::new();
        find_alignments(genome, &server.client(), &server.endpoints(), &cancel).await
    }

    fn strings(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    #[tokio::test]
    async fn test_find_alignments() {
        let server = start(DATA_MD5).await;
        let found = find(&server, "mm10").await.unwrap();
        let names: Vec<_> = found.iter().map(|a| (&*a.name, a.genome_count)).collect();
        assert_eq!(names, [("multiz60way", 60), ("multiz4way", 4)]);
        let chroms: Vec<_> = found[0].files.iter().map(|f| &*f.name).collect();
        assert_eq!(chroms, ["chr1", "chr2", "chr10"]);
        assert_eq!(found[0].bytes(), 12);
        assert!(!found[0].is_whole_genome());
        assert!(found[1].is_whole_genome());
        assert_eq!(found[1].checksum_urls.len(), 1);
    }

    #[tokio::test]
    async fn test_unknown_genomes_fail() {
        let server = start(DATA_MD5).await;
        let err = find(&server, "nope1").await.unwrap_err().to_string();
        assert_eq!(err, "UCSC has no genome named nope1");
        assert!(find(&server, "mm10&x=../a").await.is_err());
        assert_eq!(server.requests.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn test_select_chroms() {
        let server = start(DATA_MD5).await;
        let found = find(&server, "mm10").await.unwrap();
        let picked = found[0].clone().select_chroms(&strings(&["chr2"])).unwrap();
        assert_eq!(picked.files.len(), 1);
        let err = found[0].clone().select_chroms(&strings(&["chr2", "chr99"]));
        assert_eq!(
            err.unwrap_err().to_string(),
            "multiz60way of mm10 has no chr99"
        );
        assert!(found[1].clone().select_chroms(&strings(&["chr2"])).is_err());
    }

    async fn download(md5: &'static str, output: &Path) -> Result<DownloadOutcome> {
        let server = start(md5).await;
        let found = find(&server, "mm10").await.unwrap();
        let picked = found[0]
            .clone()
            .select_chroms(&strings(&["chr1", "chr2"]))
            .unwrap();
        MafDownload::new(&picked, output, DownloadConfig::default())
            .run_with_client(server.client(), Arc::new(Silent))
            .await
    }

    #[tokio::test]
    async fn test_download_keeps_file_names() {
        let dir = TempDir::new().unwrap();
        let output = dir.path().join("output");
        let outcome = download(DATA_MD5, &output).await.unwrap();
        assert_eq!((outcome.completed, outcome.failures.len()), (2, 0));
        for name in ["chr1.maf", "chr2.maf.gz"] {
            assert_eq!(fs::read_to_string(output.join(name)).unwrap(), "data");
        }
        let sources = fs::read_to_string(output.join("sources.tsv")).unwrap();
        assert!(sources.contains("UCSC\tchr2\tchr2.maf.gz"));
    }

    #[tokio::test]
    async fn test_download_rejects_wrong_checksums() {
        let dir = TempDir::new().unwrap();
        let output = dir.path().join("output");
        let outcome = download("00000000000000000000000000000000", &output).await;
        let outcome = outcome.unwrap();
        assert_eq!((outcome.completed, outcome.failures.len()), (0, 2));
        assert!(outcome.failures[0].reason.contains("checksum"));
        assert!(!output.exists());
    }
}
