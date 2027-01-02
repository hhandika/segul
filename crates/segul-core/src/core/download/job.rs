//! Concurrent, resumable download job orchestration for all databases.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Result;
use chrono::Utc;
use regex::Regex;
use reqwest::Url;
use std::sync::LazyLock;

use super::client::{ArchiveClient, CancelSignal};
use super::report::DownloadSummary;
use super::types::{
    CompletedDownload, DownloadConfig, DownloadContent, DownloadError, DownloadFailure,
    DownloadOptions, DownloadProgressReporter, DownloadRecord, DownloadReport, SequenceGrouping,
    safe_name,
};
use crate::report::paths::to_posix_string;
use crate::report::rerun::SOURCES_FILE;
use crate::report::{DEFAULT_REPORT_NAME, ReportContext, record_history};

mod fetch;
mod progress;
mod runs;

use progress::{ProgressTracker, spawn_heartbeat};

const GENBANK_BATCH_COUNT: usize = 500;
const ENA_BATCH_COUNT: usize = 100;
const MAX_BATCH_BYTES: u64 = 5 * 1024 * 1024;

static FASTQ_EXT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\.(fastq|fq)\.gz$").expect("Valid fastq suffix regex"));
static MAF_EXT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\.maf(\.gz)?$").expect("Valid MAF suffix regex"));
static WHITESPACE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\s").expect("Valid whitespace regex"));

const SOURCE_COLUMNS: [&str; 11] = [
    "database",
    "accession",
    "file",
    "id",
    "original_header",
    "trimmed_bases",
    "url",
    "downloaded",
    "reference",
    "doi",
    "license",
];

#[derive(Debug, Clone)]
pub(super) struct Endpoints {
    pub(super) genbank_efetch: String,
    pub(super) genbank_esearch: String,
    pub(super) genbank_esummary: String,
    pub(super) ena_portal: String,
    pub(super) ena_taxonomy: String,
    pub(super) ena_fasta_base: String,
    pub(super) ena_report_base: String,
    pub(super) ucsc_api: String,
    pub(super) ucsc_files: String,
    pub(super) zenodo_api: String,
    pub(super) figshare_api: String,
    pub(super) open_tree_api: String,
}

impl Default for Endpoints {
    fn default() -> Self {
        Self {
            genbank_efetch: "https://eutils.ncbi.nlm.nih.gov/entrez/eutils/efetch.fcgi".to_string(),
            genbank_esearch: "https://eutils.ncbi.nlm.nih.gov/entrez/eutils/esearch.fcgi"
                .to_string(),
            genbank_esummary: "https://eutils.ncbi.nlm.nih.gov/entrez/eutils/esummary.fcgi"
                .to_string(),
            ena_portal: "https://www.ebi.ac.uk/ena/portal/api".to_string(),
            ena_taxonomy: "https://www.ebi.ac.uk/ena/taxonomy/rest".to_string(),
            ena_fasta_base: "https://www.ebi.ac.uk/ena/browser/api/fasta".to_string(),
            ena_report_base: "https://ftp.ebi.ac.uk/pub/databases/ena/assembly".to_string(),
            ucsc_api: "https://api.genome.ucsc.edu".to_string(),
            ucsc_files: "https://hgdownload.soe.ucsc.edu".to_string(),
            zenodo_api: "https://zenodo.org/api".to_string(),
            figshare_api: "https://api.figshare.com/v2".to_string(),
            open_tree_api: "https://api.opentreeoflife.org/v3".to_string(),
        }
    }
}

/// Manages a staged download of selected records.
///
/// [`DownloadJob::run`] can be repeated to retry only failed records. Output files
/// remain hidden in a temporary staging folder until [`DownloadJob::commit`].
pub struct DownloadJob {
    client: Arc<ArchiveClient>,
    records: Vec<DownloadRecord>,
    options: DownloadOptions,
    config: DownloadConfig,
    trims_to_frame: bool,
    root: PathBuf,
    taken_names: HashSet<String>,
    endpoints: Endpoints,
    staging: Option<PathBuf>,
    done: HashSet<String>,
    used_ids: HashSet<String>,
    used_names: HashSet<String>,
    file_names: Vec<String>,
    name_of: HashMap<String, String>,
    sources: Vec<[String; 11]>,
    single_name: Option<String>,
    has_unknown_residues: bool,
    temporary_seq: u64,
    ctx: ReportContext,
    /// Records that were looked up and not found.
    missing: Vec<DownloadFailure>,
    failures: Vec<DownloadFailure>,
    files_without_md5: Vec<String>,
    /// Time spent downloading, without waiting for the user.
    elapsed: Duration,
}

impl DownloadJob {
    /// Creates a new download job using the production NCBI and ENA endpoints.
    pub fn new(
        records: Vec<DownloadRecord>,
        options: DownloadOptions,
        config: DownloadConfig,
        trims_to_frame: bool,
        root: PathBuf,
        taken_names: HashSet<String>,
    ) -> Result<Self> {
        let has_key = config.ncbi_key().is_some();
        let client = Arc::new(ArchiveClient::with_profile(has_key, config.concurrency)?);
        Ok(Self::with_client(
            client,
            records,
            options,
            config,
            trims_to_frame,
            root,
            taken_names,
            Endpoints::default(),
        ))
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn with_client(
        client: Arc<ArchiveClient>,
        records: Vec<DownloadRecord>,
        options: DownloadOptions,
        config: DownloadConfig,
        trims_to_frame: bool,
        root: PathBuf,
        taken_names: HashSet<String>,
        endpoints: Endpoints,
    ) -> Self {
        Self {
            client,
            records,
            options,
            config,
            trims_to_frame,
            root,
            taken_names,
            endpoints,
            staging: None,
            done: HashSet::new(),
            used_ids: HashSet::new(),
            used_names: HashSet::new(),
            file_names: Vec::new(),
            name_of: HashMap::new(),
            sources: Vec::new(),
            single_name: None,
            has_unknown_residues: false,
            temporary_seq: 0,
            ctx: ReportContext::default(),
            missing: Vec::new(),
            failures: Vec::new(),
            files_without_md5: Vec::new(),
            elapsed: Duration::ZERO,
        }
    }

    /// Set the frontend, checksums, and history of the report.
    pub fn with_report_context(mut self, ctx: ReportContext) -> Self {
        self.ctx = ctx;
        self
    }

    /// Accessions that were not found, to list in the report.
    pub fn with_missing(mut self, missing: Vec<DownloadFailure>) -> Self {
        self.missing = missing;
        self
    }

    /// Executes the download for all pending records, reporting live progress.
    pub async fn run(
        &mut self,
        reporter: Option<Arc<dyn DownloadProgressReporter>>,
    ) -> Result<DownloadReport> {
        let cancel = CancelSignal::new();
        let watcher = spawn_cancel_watcher(reporter.clone(), &cancel);
        let started = Instant::now();
        let outcome = self.run_inner(reporter, &cancel).await;
        self.elapsed += started.elapsed();
        if let Ok(report) = &outcome {
            self.failures = self
                .missing
                .iter()
                .chain(&report.failures)
                .cloned()
                .collect();
        }
        if let Some(handle) = watcher {
            handle.abort();
        }
        outcome
    }

    /// Finalizes `sources.tsv` and moves the files to a dated folder in `root`.
    pub fn commit(&mut self) -> Result<CompletedDownload> {
        let stamp = Utc::now().format("%Y%m%d-%H%M%S").to_string();
        let fallback = self
            .records
            .first()
            .map(|r| r.content.folder_label())
            .unwrap_or("download");
        let raw_label = self.single_name.as_deref().unwrap_or(fallback);
        let stem = Path::new(raw_label)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or(raw_label);
        let label = safe_name(stem);

        let mut target = self.root.join(format!("{label}-{stamp}"));
        let mut idx = 2u32;
        while target.exists() {
            target = self.root.join(format!("{label}-{stamp}-{idx}"));
            idx += 1;
        }
        self.commit_to(&target)
    }

    /// Finalizes `sources.tsv`, writes `report.json`, and moves the files to
    /// `target`.
    ///
    /// `target` must be missing or empty, and on the same disk as `root`.
    pub fn commit_to(&mut self, target: &Path) -> Result<CompletedDownload> {
        let Some(staging) = self.staging.as_ref() else {
            return Err(DownloadError("Nothing was downloaded.".to_string()).into());
        };
        if self.file_names.is_empty() {
            return Err(DownloadError("Nothing was downloaded.".to_string()).into());
        }
        let sources_path = staging.join(SOURCES_FILE);
        {
            let mut writer = BufWriter::new(File::create(&sources_path)?);
            writeln!(writer, "{}", SOURCE_COLUMNS.join("\t"))?;
            for row in &self.sources {
                let clean: Vec<String> = row
                    .iter()
                    .map(|cell| WHITESPACE_RE.replace_all(cell, " ").into_owned())
                    .collect();
                writeln!(writer, "{}", clean.join("\t"))?;
            }
            writer.flush()?;
        }
        let mut report = self.summary().report(staging, &self.ctx)?;
        report.outputs.output_dir = to_posix_string(target);
        report.run.elapsed_ms = self.elapsed.as_millis() as u64;
        report.write(&staging.join(DEFAULT_REPORT_NAME))?;
        if target.is_dir() {
            // Windows cannot rename over a folder. This fails if it has files.
            fs::remove_dir(target)?;
        }
        fs::rename(staging, target)?;
        self.staging = None;
        let report_path = target.join(DEFAULT_REPORT_NAME);
        record_history(
            self.ctx.history.clone(),
            &report,
            &report_path,
            self.elapsed,
        );

        let files = self.file_names.iter().map(|n| target.join(n)).collect();
        let data_type = match self.records.first().map(|r| r.content) {
            Some(c) if !c.is_sequence() => None,
            _ if self.has_unknown_residues => Some("Ignore".to_string()),
            Some(DownloadContent::Protein) => Some("AA".to_string()),
            _ => Some("DNA".to_string()),
        };
        Ok(CompletedDownload {
            files,
            data_type,
            report: report_path,
        })
    }

    fn summary(&self) -> DownloadSummary<'_> {
        DownloadSummary {
            saved: self
                .records
                .iter()
                .filter(|record| self.done.contains(&record.key()))
                .collect(),
            failures: &self.failures,
            options: &self.options,
            trims_to_frame: self.trims_to_frame,
            files: &self.file_names,
            files_without_md5: &self.files_without_md5,
        }
    }

    /// Removes the staging directory and clears job state.
    pub fn discard(&mut self) {
        let staging = self.staging.take();
        self.done.clear();
        self.used_ids.clear();
        self.used_names.clear();
        self.file_names.clear();
        self.name_of.clear();
        self.sources.clear();
        self.single_name = None;
        self.failures.clear();
        self.files_without_md5.clear();
        if let Some(dir) = staging {
            let _ = fs::remove_dir_all(dir);
        }
    }

    async fn run_inner(
        &mut self,
        reporter: Option<Arc<dyn DownloadProgressReporter>>,
        cancel: &CancelSignal,
    ) -> Result<DownloadReport> {
        let result = self.execute_pending(reporter, cancel).await;
        if result.is_err() {
            self.discard();
        }
        result
    }

    async fn execute_pending(
        &mut self,
        reporter: Option<Arc<dyn DownloadProgressReporter>>,
        cancel: &CancelSignal,
    ) -> Result<DownloadReport> {
        self.prepare_staging()?;
        let pending: Vec<DownloadRecord> = self
            .records
            .iter()
            .filter(|r| !self.done.contains(&r.key()))
            .cloned()
            .collect();

        let known_total = known_bytes(&pending);
        let tracker = Arc::new(ProgressTracker::new(
            &self.records,
            &self.done,
            known_total,
            reporter,
        ));
        tracker.emit();

        let heartbeat = spawn_heartbeat(Arc::clone(&tracker));
        let mut reasons: HashMap<String, String> = HashMap::new();

        let seq_res = self
            .run_sequences(&pending, &mut reasons, &tracker, cancel)
            .await;
        let whole_res = if seq_res.is_ok() {
            self.run_whole_files(&pending, &mut reasons, &tracker, cancel)
                .await
        } else {
            Ok(())
        };

        heartbeat.abort();
        seq_res?;
        whole_res?;
        cancel.throw_if_cancelled()?;
        tracker.emit();

        let failures = self
            .records
            .iter()
            .filter(|r| !self.done.contains(&r.key()))
            .map(|r| DownloadFailure {
                record_key: r.key(),
                accession: r.accession.clone(),
                reason: reasons
                    .get(&r.key())
                    .cloned()
                    .unwrap_or_else(|| "Not downloaded.".to_string()),
            })
            .collect();

        Ok(DownloadReport {
            completed: self.done.len() as u32,
            failures,
        })
    }

    fn prepare_staging(&mut self) -> Result<()> {
        if self.staging.is_some() {
            return Ok(());
        }
        fs::create_dir_all(&self.root)?;
        let pid = std::process::id();
        let mut attempt = 0u64;
        loop {
            attempt += 1;
            let name = format!(".partial-{pid}-{attempt}");
            let candidate = self.root.join(name);
            if !candidate.exists() {
                fs::create_dir(&candidate)?;
                self.staging = Some(candidate);
                return Ok(());
            }
        }
    }

    fn next_temp_file(&mut self, staging: &Path) -> PathBuf {
        self.temporary_seq += 1;
        staging.join(format!("download-{}.part", self.temporary_seq))
    }

    fn next_temp_dir(&mut self, staging: &Path, prefix: &str) -> PathBuf {
        self.temporary_seq += 1;
        let dir = staging.join(format!("{prefix}-{}", self.temporary_seq));
        let _ = fs::create_dir_all(&dir);
        dir
    }

    fn sequence_file_name(&mut self, record: &DownloadRecord) -> String {
        if self.options.effective_grouping() == SequenceGrouping::PerRecord {
            let key = record.key();
            if let Some(existing) = self.name_of.get(&key) {
                return existing.clone();
            }
            let name = self.unique_name(&stem_of(record), ".fasta", "_");
            self.file_names.push(name.clone());
            self.files_without_md5.push(name.clone());
            self.name_of.insert(key, name.clone());
            return name;
        }
        if let Some(name) = self.single_name.as_ref() {
            return name.clone();
        }
        let mut stem = self.options.file_name.trim();
        if stem.is_empty() {
            stem = self.options.gene.trim();
        }
        if stem.is_empty() {
            stem = "sequences";
        }
        let clean = safe_name(stem).replace('.', "_");
        let name = self.unique_name(&clean, ".fasta", "_");
        self.file_names.push(name.clone());
        self.files_without_md5.push(name.clone());
        self.single_name = Some(name.clone());
        name
    }

    fn unique_name(&mut self, stem: &str, extension: &str, separator: &str) -> String {
        let mut candidate = stem.to_string();
        let mut idx = 2u32;
        while self.taken_names.contains(&candidate.to_lowercase())
            || self.used_names.contains(&candidate.to_lowercase())
        {
            candidate = format!("{stem}{separator}{idx}");
            idx += 1;
        }
        self.used_names.insert(candidate.to_lowercase());
        format!("{candidate}{extension}")
    }

    // Keeps `name`, apart from what file systems reject.
    fn unique_file_name(&mut self, name: &str) -> String {
        let name = safe_file_name(name);
        let (stem, extension) = split_extension(&name);
        let mut candidate = name.clone();
        let mut idx = 2u32;
        while self.taken_names.contains(&candidate.to_lowercase())
            || !self.used_names.insert(candidate.to_lowercase())
        {
            candidate = format!("{stem}-{idx}{extension}");
            idx += 1;
        }
        candidate
    }

    fn add_source(
        &mut self,
        record: &DownloadRecord,
        file: &str,
        url: &str,
        id: &str,
        header: &str,
        trimmed: u32,
    ) {
        let stamp = Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Micros, true);
        self.sources.push([
            record.source.label().to_string(),
            record.accession.clone(),
            file.to_string(),
            id.to_string(),
            header.to_string(),
            trimmed.to_string(),
            url.to_string(),
            stamp,
            record.citation.reference.clone(),
            record.citation.doi.clone(),
            record.citation.license.clone(),
        ]);
    }

    fn absent_reason(&self, record: &DownloadRecord) -> String {
        if record.content != DownloadContent::Coding {
            return format!("{} did not return this record.", record.source.label());
        }
        let gene = self.options.gene.trim();
        if gene.is_empty() {
            "No coding sequence in this record.".to_string()
        } else {
            format!("No {gene} coding sequence in this record.")
        }
    }
}

fn append_file(source: &Path, dest: &Path) -> io::Result<()> {
    let mut reader = io::BufReader::new(File::open(source)?);
    let mut writer = BufWriter::new(OpenOptions::new().create(true).append(true).open(dest)?);
    io::copy(&mut reader, &mut writer)?;
    writer.flush()
}

fn append_file_renaming(
    source: &Path,
    dest: &Path,
    renamed: &HashMap<String, String>,
) -> io::Result<()> {
    use io::BufRead;
    let reader = io::BufReader::new(File::open(source)?);
    let mut writer = BufWriter::new(OpenOptions::new().create(true).append(true).open(dest)?);
    for line in reader.lines() {
        let line = line?;
        if let Some(id) = line.strip_prefix('>')
            && let Some(new_id) = renamed.get(id.trim())
        {
            writeln!(writer, ">{new_id}")?;
            continue;
        }
        writeln!(writer, "{line}")?;
    }
    writer.flush()
}

fn ensure_unique_id(base: &str, used: &mut HashSet<String>) -> String {
    if used.insert(base.to_string()) {
        return base.to_string();
    }
    for i in 2.. {
        let candidate = format!("{base}_{i}");
        if used.insert(candidate.clone()) {
            return candidate;
        }
    }
    unreachable!()
}

fn stem_of(record: &DownloadRecord) -> String {
    safe_name(&record.accession).replace('.', "_")
}

/// Removes folders and characters that some systems reject.
fn safe_file_name(name: &str) -> String {
    let clean: String = name
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    let clean = clean
        .trim_start_matches(['.', ' '])
        .trim_end_matches(['.', ' ']);
    // Windows reserves these names, with any extension.
    let stem = clean.split('.').next().unwrap_or_default().to_uppercase();
    let is_port = |prefix| {
        stem.strip_prefix(prefix)
            .is_some_and(|n: &str| n.len() == 1 && n.chars().all(|c| c.is_ascii_digit()))
    };
    let is_reserved = matches!(&*stem, "CON" | "PRN" | "AUX" | "NUL");
    if clean.is_empty() {
        "file".to_string()
    } else if is_reserved || is_port("COM") || is_port("LPT") {
        format!("_{clean}")
    } else {
        clean.to_string()
    }
}

/// Splits a name before its extension, and before the one under `.gz`.
fn split_extension(name: &str) -> (&str, &str) {
    let is_gzip = name.to_ascii_lowercase().ends_with(".gz");
    let inner = if is_gzip {
        &name[..name.len() - 3]
    } else {
        name
    };
    let end = inner.rfind('.').filter(|&i| i > 0).unwrap_or(inner.len());
    name.split_at(end)
}

fn endpoint_host(url: &str) -> Option<String> {
    Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_string))
}

fn known_bytes(pending: &[DownloadRecord]) -> u64 {
    // The size of other files is only known once they download.
    let has_sizes =
        |r: &DownloadRecord| !r.files.is_empty() && r.files.iter().all(|f| f.bytes.is_some());
    let is_saved_whole =
        |r: &DownloadRecord| !r.content.is_sequence() && r.content != DownloadContent::Assembly;
    if !pending.iter().all(|r| is_saved_whole(r) && has_sizes(r)) {
        return 0;
    }
    pending.iter().filter_map(|r| r.estimated_bytes()).sum()
}

pub(super) fn spawn_cancel_watcher(
    reporter: Option<Arc<dyn DownloadProgressReporter>>,
    cancel: &CancelSignal,
) -> Option<tokio::task::JoinHandle<()>> {
    let reporter = reporter?;
    let cancel = cancel.clone();
    Some(tokio::spawn(async move {
        loop {
            if reporter.is_cancelled() {
                cancel.cancel();
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }))
}

#[cfg(test)]
mod output_tests;

#[cfg(test)]
mod tests {
    use super::super::types::{DatabaseSource, DownloadProgress, RemoteFile};
    use super::*;
    use flate2::Compression;
    use flate2::write::GzEncoder;
    use md5::{Digest, Md5};
    use std::sync::Mutex;
    use std::sync::atomic::Ordering;
    use tempfile::TempDir;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    fn loopback_client(has_key: bool) -> Arc<ArchiveClient> {
        Arc::new(
            ArchiveClient::with_validator(
                has_key,
                Arc::new(|u| u.host_str() == Some("127.0.0.1")),
                Duration::from_millis(5),
            )
            .unwrap(),
        )
    }

    #[tokio::test]
    async fn test_genbank_api_key_sent_in_post_but_omitted_from_sources_tsv() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let seen_body = Arc::new(Mutex::new(String::new()));
        let seen_body_srv = Arc::clone(&seen_body);

        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let seen = Arc::clone(&seen_body_srv);
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]).into_owned();
                    *seen.lock().unwrap() = req;
                    let fasta = ">U49845.1 Yeast\nACGT\n";
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        fasta.len(),
                        fasta
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                });
            }
        });

        let dir = TempDir::new().unwrap();
        let endpoints = Endpoints {
            genbank_efetch: format!("http://127.0.0.1:{}/efetch.fcgi", addr.port()),
            ..Default::default()
        };
        let record = DownloadRecord {
            source: DatabaseSource::GenBank,
            content: DownloadContent::Nucleotide,
            accession: "U49845.1".to_string(),
            organism: "Mus musculus".to_string(),
            title: String::new(),
            length: Some(4),
            codon_start: 1,
            citation: Default::default(),
            gene: String::new(),
            files: Vec::new(),
        };
        let mut job = DownloadJob::with_client(
            loopback_client(true),
            vec![record],
            DownloadOptions::default(),
            DownloadConfig {
                ncbi_api_key: Some("secret_key_123".to_string()),
                ..Default::default()
            },
            false,
            dir.path().to_path_buf(),
            HashSet::new(),
            endpoints,
        );
        let report = job.run(None).await.unwrap();
        assert!(report.is_complete());
        let completed = job.commit().unwrap();
        let sources =
            fs::read_to_string(completed.files[0].parent().unwrap().join("sources.tsv")).unwrap();
        assert!(seen_body.lock().unwrap().contains("api_key=secret_key_123"));
        assert!(!sources.contains("secret_key_123"));
    }

    #[tokio::test]
    async fn test_concurrent_paired_reads_and_ena_gzip_assembly() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let fastq1 = b"@r1\nAC\n+\nII\n".to_vec();
        let fastq2 = b"@r2\nGT\n+\nII\n".to_vec();
        let md5_1 = crate::report::checksum::hex_lower(&Md5::digest(&fastq1));
        let md5_2 = crate::report::checksum::hex_lower(&Md5::digest(&fastq2));

        let mut gz_buf = Vec::new();
        {
            let mut enc = GzEncoder::new(&mut gz_buf, Compression::default());
            enc.write_all(
                b">ENA|CM000001|CM000001.1 chr\nACGTACGT\n>ENA|JACO02|JACO02.1 contig\nGGCC\n",
            )
            .unwrap();
            enc.finish().unwrap();
        }
        let report_txt = "accession\tname\nCM000001.1\tI\n";

        let f1 = fastq1.clone();
        let f2 = fastq2.clone();
        let gz = gz_buf.clone();

        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let f1 = f1.clone();
                let f2 = f2.clone();
                let gz = gz.clone();
                tokio::spawn(async move {
                    let mut buf = [0u8; 2048];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let path = req.lines().next().unwrap_or("");
                    let body: &[u8] = if path.contains("_1.fastq.gz") {
                        &f1
                    } else if path.contains("_2.fastq.gz") {
                        &f2
                    } else if path.contains("sequence_report.txt") {
                        report_txt.as_bytes()
                    } else {
                        &gz
                    };
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = sock.write_all(hdr.as_bytes()).await;
                    let _ = sock.write_all(body).await;
                });
            }
        });

        let dir = TempDir::new().unwrap();
        let base = format!("http://127.0.0.1:{}", addr.port());
        let read_rec = DownloadRecord {
            source: DatabaseSource::Ena,
            content: DownloadContent::Reads,
            accession: "SRR1".to_string(),
            organism: "Mus".to_string(),
            title: String::new(),
            length: None,
            codon_start: 1,
            citation: Default::default(),
            gene: String::new(),
            files: vec![
                RemoteFile {
                    name: None,
                    url: format!("{base}/SRR1_1.fastq.gz"),
                    bytes: Some(fastq1.len() as u64),
                    md5: Some(md5_1),
                },
                RemoteFile {
                    name: None,
                    url: format!("{base}/SRR1_2.fastq.gz"),
                    bytes: Some(fastq2.len() as u64),
                    md5: Some(md5_2),
                },
            ],
        };
        let mut job = DownloadJob::with_client(
            loopback_client(false),
            vec![read_rec],
            DownloadOptions::default(),
            DownloadConfig::default(),
            false,
            dir.path().to_path_buf(),
            HashSet::new(),
            Endpoints::default(),
        );
        assert!(job.run(None).await.unwrap().is_complete());
        let completed = job.commit().unwrap();
        assert_eq!(completed.files.len(), 2);

        let asm_rec = DownloadRecord {
            source: DatabaseSource::Ena,
            content: DownloadContent::Assembly,
            accession: "GCA_000733235.3".to_string(),
            organism: "Mus".to_string(),
            title: String::new(),
            length: Some(8),
            codon_start: 1,
            citation: Default::default(),
            gene: String::new(),
            files: Vec::new(),
        };
        let mut asm_job = DownloadJob::with_client(
            loopback_client(false),
            vec![asm_rec],
            DownloadOptions::default(),
            DownloadConfig::default(),
            false,
            dir.path().to_path_buf(),
            HashSet::new(),
            Endpoints {
                ena_fasta_base: format!("{base}/fasta"),
                ena_report_base: format!("{base}/assembly"),
                ..Default::default()
            },
        );
        assert!(asm_job.run(None).await.unwrap().is_complete());
        let asm_done = asm_job.commit().unwrap();
        let text = fs::read_to_string(&asm_done.files[0]).unwrap();
        assert!(text.contains("CM000001.1"));
        assert!(!text.contains("JACO02"));
    }

    struct CapturingReporter {
        updates: Mutex<Vec<u32>>,
    }

    impl DownloadProgressReporter for CapturingReporter {
        fn on_progress(&self, progress: DownloadProgress) {
            self.updates.lock().unwrap().push(progress.done);
        }
    }

    #[tokio::test]
    async fn test_mixed_genbank_and_ena_sequences_stream_progress_concurrently() {
        use std::sync::atomic::AtomicUsize;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let in_flight = Arc::new(AtomicUsize::new(0));
        let peak_in_flight = Arc::new(AtomicUsize::new(0));
        let in_flight_srv = Arc::clone(&in_flight);
        let peak_srv = Arc::clone(&peak_in_flight);

        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let active = Arc::clone(&in_flight_srv);
                let peak = Arc::clone(&peak_srv);
                tokio::spawn(async move {
                    let cur = active.fetch_add(1, Ordering::SeqCst) + 1;
                    peak.fetch_max(cur, Ordering::SeqCst);
                    let mut buf = [0u8; 4096];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let path = req.lines().next().unwrap_or("");
                    let body = if path.contains("efetch.fcgi") {
                        tokio::time::sleep(Duration::from_millis(80)).await;
                        ">U49845.1 Mus musculus\nACGT\n"
                    } else {
                        tokio::time::sleep(Duration::from_millis(10)).await;
                        ">ENA|AY123456|AY123456.1 Mus musculus\nTGCA\n"
                    };
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = sock.write_all(hdr.as_bytes()).await;
                    active.fetch_sub(1, Ordering::SeqCst);
                });
            }
        });

        let dir = TempDir::new().unwrap();
        let base = format!("http://127.0.0.1:{}", addr.port());
        let endpoints = Endpoints {
            genbank_efetch: format!("{base}/efetch.fcgi"),
            ena_fasta_base: format!("{base}/fasta"),
            ..Default::default()
        };
        let records = vec![
            DownloadRecord {
                source: DatabaseSource::GenBank,
                content: DownloadContent::Nucleotide,
                accession: "U49845.1".to_string(),
                organism: "Mus musculus".to_string(),
                title: String::new(),
                length: Some(4),
                codon_start: 1,
                citation: Default::default(),
                gene: String::new(),
                files: Vec::new(),
            },
            DownloadRecord {
                source: DatabaseSource::Ena,
                content: DownloadContent::Nucleotide,
                accession: "AY123456.1".to_string(),
                organism: "Mus musculus".to_string(),
                title: String::new(),
                length: Some(4),
                codon_start: 1,
                citation: Default::default(),
                gene: String::new(),
                files: Vec::new(),
            },
        ];
        let reporter = Arc::new(CapturingReporter {
            updates: Mutex::new(Vec::new()),
        });
        let mut job = DownloadJob::with_client(
            loopback_client(true),
            records,
            DownloadOptions::default(),
            DownloadConfig::default(),
            false,
            dir.path().to_path_buf(),
            HashSet::new(),
            endpoints,
        );
        let report = job.run(Some(reporter.clone())).await.unwrap();
        assert!(report.is_complete());
        let completed = job.commit().unwrap();
        let fasta = fs::read_to_string(&completed.files[0]).unwrap();
        assert!(fasta.contains("U49845.1"));
        assert!(fasta.contains("AY123456.1"));
        assert!(peak_in_flight.load(Ordering::SeqCst) >= 2);
        let seen = reporter.updates.lock().unwrap().clone();
        assert!(seen.contains(&1));
        assert!(seen.contains(&2));
    }

    #[tokio::test]
    async fn test_genbank_assembly_parallel_work_stealing() {
        use std::sync::atomic::AtomicUsize;

        let large_fasta: Vec<u8> = b">contig1\nACGTACGT\n".repeat(500_000);
        let mut gz_buf = Vec::new();
        {
            let mut enc = GzEncoder::new(&mut gz_buf, Compression::new(0));
            enc.write_all(&large_fasta).unwrap();
            enc.finish().unwrap();
        }
        assert!(gz_buf.len() >= 8 * 1024 * 1024);
        let expected_md5 = crate::report::checksum::hex_lower(&Md5::digest(&gz_buf));
        let md5_txt = format!("{expected_md5}  ./GCA_001.fna.gz\n");
        let gz_len = gz_buf.len();

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let range_gets = Arc::new(AtomicUsize::new(0));
        let range_srv = Arc::clone(&range_gets);
        let gz_srv = Arc::new(gz_buf);

        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let gets = Arc::clone(&range_srv);
                let data = Arc::clone(&gz_srv);
                let md5_body = md5_txt.clone();
                tokio::spawn(async move {
                    let mut buf = [0u8; 2048];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let first = req.lines().next().unwrap_or("");
                    if first.contains("md5checksums.txt") {
                        let hdr = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            md5_body.len(),
                            md5_body
                        );
                        let _ = sock.write_all(hdr.as_bytes()).await;
                    } else if first.starts_with("HEAD ") {
                        let hdr = format!(
                            "HTTP/1.1 200 OK\r\nAccept-Ranges: bytes\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            data.len()
                        );
                        let _ = sock.write_all(hdr.as_bytes()).await;
                    } else if let Some(line) = req
                        .lines()
                        .find(|l| l.to_ascii_lowercase().starts_with("range:"))
                    {
                        gets.fetch_add(1, Ordering::SeqCst);
                        let spec = line.split('=').nth(1).unwrap().trim();
                        let mut parts = spec.split('-');
                        let start: usize = parts.next().unwrap().parse().unwrap();
                        let end: usize = parts.next().unwrap().parse().unwrap();
                        let slice = &data[start..=end];
                        let hdr = format!(
                            "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {}-{}/{}\r\nConnection: close\r\n\r\n",
                            slice.len(),
                            start,
                            end,
                            data.len()
                        );
                        let _ = sock.write_all(hdr.as_bytes()).await;
                        let _ = sock.write_all(slice).await;
                    }
                });
            }
        });

        let dir = TempDir::new().unwrap();
        let url = format!("http://127.0.0.1:{}/GCA_001.fna.gz", addr.port());
        let rec = DownloadRecord {
            source: DatabaseSource::GenBank,
            content: DownloadContent::Assembly,
            accession: "GCA_001.1".to_string(),
            organism: "Mus".to_string(),
            title: String::new(),
            length: None,
            codon_start: 1,
            citation: Default::default(),
            gene: String::new(),
            files: vec![RemoteFile {
                name: None,
                url,
                bytes: Some(gz_len as u64),
                md5: None,
            }],
        };
        let mut job = DownloadJob::with_client(
            loopback_client(false),
            vec![rec],
            DownloadOptions::default(),
            DownloadConfig::default(),
            false,
            dir.path().to_path_buf(),
            HashSet::new(),
            Endpoints::default(),
        );
        let report = job.run(None).await.unwrap();
        assert!(report.is_complete());
        let completed = job.commit().unwrap();
        assert!(range_gets.load(Ordering::SeqCst) >= 3);
        assert_eq!(fs::read(&completed.files[0]).unwrap(), large_fasta);
    }
}
