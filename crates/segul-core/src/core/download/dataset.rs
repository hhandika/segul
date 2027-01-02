//! Finds published files to download: records of Zenodo and Figshare, trees of
//! Open Tree of Life, and alignments, gene positions, and trees of UCSC.

use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, LazyLock};

use anyhow::{Result, bail};
use regex::Regex;
use serde_json::Value;

use super::client::{ArchiveClient, CancelSignal};
use super::job::Endpoints;
use super::maf::read_checksums;
use super::task::{DownloadOutcome, block_on, download_records, ensure_empty, watch_interrupt};
use super::types::{
    Citation, DatabaseSource, DownloadConfig, DownloadContent, DownloadError, DownloadOptions,
    DownloadProgressReporter, DownloadRecord, RemoteFile,
};
use crate::report::ReportContext;

mod figshare;
mod kind;
mod open_tree;
mod ucsc;
mod zenodo;

pub use kind::FileKind;

const MAX_AUTHORS: usize = 3;

static DOI_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"10\.\d{4,9}/[^\s"\\<>]+"#).expect("Valid DOI regex"));

/// Published files that belong together: a record, a study, or an alignment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dataset {
    pub source: DatabaseSource,
    /// Record number, study ID, or genome and alignment.
    pub id: String,
    pub title: String,
    pub year: Option<u32>,
    pub citation: Citation,
    pub files: Vec<DatasetFile>,
    /// Files of types that were not asked for, or that SEGUL does not read.
    pub other_files: usize,
    /// Lists with the MD5 of the files, when these do not state it.
    pub checksum_urls: Vec<String>,
}

impl Dataset {
    /// Known size of the files.
    pub fn bytes(&self) -> u64 {
        self.files.iter().filter_map(|file| file.bytes).sum()
    }

    /// Keep the files that `keep` accepts, and count the others.
    pub fn retain_files(&mut self, keep: impl FnMut(&DatasetFile) -> bool) {
        let before = self.files.len();
        self.files.retain(keep);
        self.other_files += before - self.files.len();
    }

    fn record(&self, file: &DatasetFile) -> DownloadRecord {
        let content = match self.source {
            DatabaseSource::Ucsc => match file.kinds.first() {
                Some(FileKind::Maf) => DownloadContent::Maf,
                Some(FileKind::Bed) => DownloadContent::Bed,
                Some(FileKind::Archive) => DownloadContent::GeneAlignment,
                _ => DownloadContent::Tree,
            },
            DatabaseSource::OpenTree => DownloadContent::Tree,
            _ => DownloadContent::Dataset,
        };
        DownloadRecord {
            source: self.source,
            content,
            accession: format!("{}/{}", self.id, file.id),
            organism: String::new(),
            title: self.title.clone(),
            length: None,
            codon_start: 1,
            gene: String::new(),
            citation: self.citation.clone(),
            files: vec![RemoteFile {
                name: Some(file.name.clone()),
                url: file.url.clone(),
                bytes: file.bytes,
                md5: file.md5.clone(),
            }],
        }
    }
}

/// A file of a [`Dataset`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DatasetFile {
    /// Name within the dataset.
    pub id: String,
    /// Name to save the file with.
    pub name: String,
    /// What the file holds, when its name does not say.
    pub label: String,
    pub kinds: Vec<FileKind>,
    pub url: String,
    pub bytes: Option<u64>,
    pub md5: Option<String>,
}

/// What to look for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DatasetQuery {
    pub source: DatabaseSource,
    /// Zenodo and Figshare take a record number, DOI, link, or words. Open
    /// Tree of Life takes a taxon, study ID, or DOI, and UCSC a genome.
    pub text: String,
    /// Types to keep. Empty keeps every type SEGUL reads.
    ///
    /// UCSC has gene alignments for [`FileKind::Sequence`], gene positions for
    /// [`FileKind::Bed`], trees, and otherwise multi-genome alignments.
    pub kinds: Vec<FileKind>,
    /// Page of Zenodo or Figshare results, counting from 1.
    pub page: u32,
}

impl DatasetQuery {
    pub fn new(source: DatabaseSource, text: impl Into<String>) -> Self {
        Self {
            source,
            text: text.into(),
            kinds: Vec::new(),
            page: 1,
        }
    }

    pub fn with_kinds(mut self, kinds: Vec<FileKind>) -> Self {
        self.kinds = kinds;
        self
    }
}

/// Datasets found by a [`DatasetQuery`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DatasetPage {
    pub datasets: Vec<Dataset>,
    /// Number of matches, which can exceed the number of datasets.
    pub total: u64,
    pub next: Option<u32>,
}

impl DatasetPage {
    fn all(datasets: Vec<Dataset>) -> Self {
        Self {
            total: datasets.len() as u64,
            datasets,
            next: None,
        }
    }
}

/// Finds published files to download with
/// [`DownloadJob`](super::job::DownloadJob) or [`DatasetDownload`].
#[derive(Clone)]
pub struct DatasetFinder {
    client: Arc<ArchiveClient>,
    endpoints: Endpoints,
    cancel: CancelSignal,
}

impl DatasetFinder {
    pub fn new(config: &DownloadConfig) -> Result<Self> {
        let client = ArchiveClient::with_profile(false, config.concurrency)?;
        Ok(Self::with_client(Arc::new(client), Endpoints::default()))
    }

    pub(super) fn with_client(client: Arc<ArchiveClient>, endpoints: Endpoints) -> Self {
        Self {
            client,
            endpoints,
            cancel: CancelSignal::new(),
        }
    }

    /// Stop requests when `cancel` is set. Copies share the request limits.
    pub fn with_cancel(&self, cancel: CancelSignal) -> Self {
        Self {
            cancel,
            ..self.clone()
        }
    }

    /// Finds datasets with at least one file of the types asked for.
    pub async fn find(&self, query: &DatasetQuery) -> Result<DatasetPage> {
        let text = query.text.trim();
        if text.is_empty() {
            return Ok(DatasetPage::default());
        }
        match query.source {
            DatabaseSource::Zenodo => self.find_zenodo(text, query).await,
            DatabaseSource::Figshare => self.find_figshare(text, query).await,
            DatabaseSource::OpenTree => self.find_open_tree(text).await.map(DatasetPage::all),
            DatabaseSource::Ucsc => self
                .find_ucsc(text, &query.kinds)
                .await
                .map(DatasetPage::all),
            other => bail!("{} has no datasets", other.label()),
        }
    }

    /// Finds datasets, blocking until done.
    pub fn find_blocking(&self, query: &DatasetQuery) -> Result<DatasetPage> {
        block_on(self.find(query))
    }

    /// The files of `dataset` as records to download.
    pub async fn records(&self, dataset: &Dataset) -> Result<Vec<DownloadRecord>> {
        let mut records: Vec<_> = dataset.files.iter().map(|f| dataset.record(f)).collect();
        if !dataset.checksum_urls.is_empty() {
            let checksums =
                read_checksums(&self.client, &dataset.checksum_urls, &self.cancel).await?;
            for file in records.iter_mut().flat_map(|r| &mut r.files) {
                let name = file.url.rsplit('/').next().unwrap_or_default();
                file.md5 = checksums.get(name).cloned();
            }
        }
        Ok(records)
    }

    // Reads JSON, or `None` when the server knows no such thing.
    async fn read_json(&self, source: DatabaseSource, url: &reqwest::Url) -> Result<Option<Value>> {
        let (status, body) = self
            .client
            .read_text(url, None, &self.cancel, &|_, _| {})
            .await?;
        parse_answer(source, status, &body)
    }
}

/// Downloads the files of datasets to an output folder.
///
/// The folder appears only once the download ends, with a `sources.tsv` that
/// lists where each file came from.
pub struct DatasetDownload<'a> {
    datasets: &'a [Dataset],
    output: &'a Path,
    config: DownloadConfig,
    interrupted: Option<Arc<AtomicBool>>,
    ctx: ReportContext,
}

impl<'a> DatasetDownload<'a> {
    pub fn new(datasets: &'a [Dataset], output: &'a Path, config: DownloadConfig) -> Self {
        Self {
            datasets,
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
                watch_interrupt(interrupted);
            }
            self.run_with_client(client, Endpoints::default(), reporter)
                .await
        })
    }

    async fn run_with_client(
        &self,
        client: Arc<ArchiveClient>,
        endpoints: Endpoints,
        reporter: Arc<dyn DownloadProgressReporter>,
    ) -> Result<DownloadOutcome> {
        ensure_empty(self.output)?;
        let finder = DatasetFinder::with_client(Arc::clone(&client), endpoints.clone());
        let mut records = Vec::new();
        for dataset in self.datasets {
            records.extend(finder.records(dataset).await?);
        }
        if records.is_empty() {
            bail!("No files to download");
        }
        download_records(
            client,
            records,
            DownloadOptions::default(),
            self.config.clone(),
            false,
            self.output,
            endpoints,
            Vec::new(),
            self.ctx.clone(),
            reporter,
        )
        .await
    }
}

/// The DOI in `text`, without the address around it.
fn find_doi(text: &str) -> Option<&str> {
    let doi = DOI_RE.find(text)?.as_str();
    Some(doi.trim_end_matches(['.', ',', ';', ')']))
}

fn parse_answer(source: DatabaseSource, status: u16, body: &str) -> Result<Option<Value>> {
    let failed = |reason: String| DownloadError(format!("{} {reason}", source.label()));
    match status {
        200 => serde_json::from_str(body)
            .map(Some)
            .map_err(|_| failed("sent an unreadable answer. Try again later.".to_string()).into()),
        404 | 410 => Ok(None),
        status => Err(failed(format!("is unavailable ({status}). Try again later.")).into()),
    }
}

fn reference(authors: Vec<String>, title: &str, year: Option<u32>, publisher: &str) -> String {
    let mut authors: Vec<String> = authors.into_iter().filter(|a| !a.is_empty()).collect();
    let is_long = authors.len() > MAX_AUTHORS;
    if is_long {
        authors.truncate(1);
        authors.push("et al.".to_string());
    }
    let year = year.map_or_else(|| "n.d.".to_string(), |year| year.to_string());
    let authors = authors.join(if is_long { " " } else { "; " });
    format!("{authors} ({year}). {title}. {publisher}.")
        .trim_start()
        .to_string()
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().trim().to_string()
}

#[cfg(test)]
mod tests;
