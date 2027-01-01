//! Downloads records by accession into one folder.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context, Result, bail};
use indicatif::ProgressBar;

use super::client::{ArchiveClient, CancelSignal};
use super::job::{DownloadJob, Endpoints, spawn_cancel_watcher};
use super::lookup::RecordFinder;
use super::types::{
    DatabaseSource, DownloadCancelled, DownloadConfig, DownloadContent, DownloadFailure,
    DownloadOptions, DownloadProgress, DownloadProgressReporter, DownloadRecord, DownloadStage,
};
use crate::helper::utils;
use crate::report::ReportContext;

/// Result of [`AccessionDownload::run`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DownloadOutcome {
    /// Downloaded files, without `sources.tsv`.
    pub files: Vec<PathBuf>,
    /// Records downloaded.
    pub completed: usize,
    /// Accessions that were not found or not downloaded.
    pub failures: Vec<DownloadFailure>,
    /// The `report.json` of the download, when anything was saved.
    pub report: Option<PathBuf>,
}

/// Looks up accessions and downloads them to an output folder.
///
/// The folder appears only once the download ends, with a `sources.tsv` that
/// lists where each file came from.
pub struct AccessionDownload<'a> {
    accessions: &'a [String],
    source: DatabaseSource,
    content: DownloadContent,
    output: &'a Path,
    options: DownloadOptions,
    config: DownloadConfig,
    trims_to_frame: bool,
    interrupted: Option<Arc<AtomicBool>>,
    endpoints: Endpoints,
    ctx: ReportContext,
}

impl<'a> AccessionDownload<'a> {
    pub fn new(
        accessions: &'a [String],
        source: DatabaseSource,
        content: DownloadContent,
        output: &'a Path,
        config: DownloadConfig,
    ) -> Self {
        Self {
            accessions,
            source,
            content,
            output,
            options: DownloadOptions::default(),
            config,
            trims_to_frame: false,
            interrupted: None,
            endpoints: Endpoints::default(),
            ctx: ReportContext::default(),
        }
    }

    /// Set how sequences are grouped, named, and filtered.
    pub fn with_options(mut self, options: DownloadOptions) -> Self {
        self.options = options;
        self
    }

    /// Start coding sequences at their first complete codon.
    pub fn with_trimming(mut self, trims_to_frame: bool) -> Self {
        self.trims_to_frame = trims_to_frame;
        self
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

    /// Download the accessions, blocking until done.
    ///
    /// Fails when the output folder has files or the archive is unavailable.
    /// Accessions that fail on their own are listed in the outcome instead.
    pub fn run(&self, reporter: Arc<dyn DownloadProgressReporter>) -> Result<DownloadOutcome> {
        let has_key = self.config.ncbi_key().is_some();
        let client = ArchiveClient::with_profile(has_key, self.config.concurrency)?;
        block_on(async {
            if let Some(interrupted) = self.interrupted.clone() {
                watch_interrupt(interrupted);
            }
            self.run_with_client(Arc::new(client), reporter).await
        })
    }

    async fn run_with_client(
        &self,
        client: Arc<ArchiveClient>,
        reporter: Arc<dyn DownloadProgressReporter>,
    ) -> Result<DownloadOutcome> {
        if self.accessions.is_empty() {
            bail!("No accessions to download");
        }
        ensure_empty(self.output)?;

        let cancel = CancelSignal::new();
        let watcher = spawn_cancel_watcher(Some(Arc::clone(&reporter)), &cancel);
        let finder = RecordFinder::with_client(
            Arc::clone(&client),
            self.config.clone(),
            self.endpoints.clone(),
        );
        let found = finder
            .with_cancel(cancel)
            .look_up(self.source, self.content, self.accessions)
            .await;
        if let Some(watcher) = watcher {
            watcher.abort();
        }
        let found = found?;
        let missing: Vec<DownloadFailure> = found
            .missing
            .into_iter()
            .map(|accession| DownloadFailure {
                record_key: String::new(),
                reason: format!("Not found in {}.", self.source.label()),
                accession,
            })
            .collect();
        if found.records.is_empty() {
            return Ok(DownloadOutcome {
                failures: missing,
                ..Default::default()
            });
        }
        let mut outcome = download_records(
            client,
            found.records,
            self.options.clone(),
            self.config.clone(),
            self.trims_to_frame,
            self.output,
            self.endpoints.clone(),
            missing.clone(),
            self.ctx.clone(),
            reporter,
        )
        .await?;
        outcome.failures.splice(0..0, missing);
        Ok(outcome)
    }
}

/// Runs a download from code without a runtime.
pub(super) fn block_on<T>(task: impl Future<Output = Result<T>>) -> Result<T> {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("Failed starting the downloader")?
        .block_on(task)
}

/// Sets `interrupted` on Ctrl+C.
pub(super) fn watch_interrupt(interrupted: Arc<AtomicBool>) {
    tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            interrupted.store(true, Ordering::Relaxed);
        }
    });
}

/// Downloads `records` to `output`, which must be missing or empty.
#[allow(clippy::too_many_arguments)]
pub(super) async fn download_records(
    client: Arc<ArchiveClient>,
    records: Vec<DownloadRecord>,
    options: DownloadOptions,
    config: DownloadConfig,
    trims_to_frame: bool,
    output: &Path,
    endpoints: Endpoints,
    missing: Vec<DownloadFailure>,
    ctx: ReportContext,
    reporter: Arc<dyn DownloadProgressReporter>,
) -> Result<DownloadOutcome> {
    let mut job = DownloadJob::with_client(
        client,
        records,
        options,
        config,
        trims_to_frame,
        output_parent(output).to_path_buf(),
        Default::default(),
        endpoints,
    )
    .with_missing(missing)
    .with_report_context(ctx);
    let report = job.run(Some(reporter)).await?;
    let mut outcome = DownloadOutcome {
        completed: report.completed as usize,
        failures: report.failures,
        ..Default::default()
    };
    if outcome.completed == 0 {
        job.discard();
        return Ok(outcome);
    }
    match job.commit_to(output) {
        Ok(completed) => {
            outcome.files = completed.files;
            outcome.report = Some(completed.report);
        }
        Err(err) => {
            job.discard();
            return Err(err);
        }
    }
    Ok(outcome)
}

/// Folder next to `output` for partial files, so finishing is a rename.
pub(super) fn output_parent(output: &Path) -> &Path {
    match output.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    }
}

/// Splits text such as an accession list into accessions.
///
/// Accessions are separated by spaces, commas, or lines. Text after `#` is
/// ignored.
pub fn parse_accessions(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(|line| line.split('#').next())
        .flat_map(|line| line.split(|c: char| c == ',' || c == ';' || c.is_whitespace()))
        .filter(|accession| !accession.is_empty())
        .map(str::to_string)
        .collect()
}

/// Shows download progress in the terminal, and stops when asked.
pub struct ConsoleProgress {
    spinner: ProgressBar,
    cancelled: Arc<AtomicBool>,
}

impl ConsoleProgress {
    /// The download stops soon after `cancelled` is set.
    pub fn new(cancelled: Arc<AtomicBool>) -> Self {
        let spinner = utils::set_spinner();
        spinner.set_message("Looking up accessions...");
        Self { spinner, cancelled }
    }

    /// Remove the progress line.
    pub fn finish(&self) {
        self.spinner.finish_and_clear();
    }
}

impl DownloadProgressReporter for ConsoleProgress {
    fn on_progress(&self, progress: DownloadProgress) {
        self.spinner.set_message(progress_message(&progress));
    }

    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }
}

/// Whether `err` comes from stopping a download.
pub fn is_cancelled(err: &anyhow::Error) -> bool {
    err.downcast_ref::<DownloadCancelled>().is_some()
}

fn progress_message(progress: &DownloadProgress) -> String {
    let stage = match progress.stage {
        DownloadStage::Connecting => "Connecting",
        DownloadStage::Downloading => "Downloading",
        DownloadStage::Retrying => "Retrying",
        DownloadStage::Verifying => "Verifying",
        DownloadStage::Decompressing => "Decompressing",
        DownloadStage::Preparing => "Preparing",
    };
    let mut message = format!(
        "{stage} {}/{} records, {}",
        progress.done,
        progress.total,
        megabytes(progress.bytes)
    );
    if progress.bytes_total > 0 {
        message.push_str(&format!(" of {}", megabytes(progress.bytes_total)));
    }
    if let Some(speed) = progress.bytes_per_second {
        message.push_str(&format!(", {}/s", megabytes(speed)));
    }
    message
}

fn megabytes(bytes: u64) -> String {
    format!("{:.1} MB", bytes as f64 / 1e6)
}

pub(super) fn ensure_empty(output: &Path) -> Result<()> {
    if !output.exists() {
        return Ok(());
    }
    let mut entries = fs::read_dir(output)
        .with_context(|| format!("Failed reading output folder {}", output.display()))?;
    if entries.next().is_some() {
        bail!("Output folder {} is not empty", output.display());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::super::test_server::TestServer;
    use super::*;

    struct Silent {
        is_cancelled: bool,
    }

    impl DownloadProgressReporter for Silent {
        fn on_progress(&self, _: DownloadProgress) {}

        fn is_cancelled(&self) -> bool {
            self.is_cancelled
        }
    }

    /// Downloads U49845 and an unknown accession from a local archive.
    async fn download(output: &Path, is_cancelled: bool) -> Result<DownloadOutcome> {
        let server = TestServer::start(|request| {
            if is_cancel_test(request) {
                std::thread::sleep(std::time::Duration::from_millis(400));
            }
            let body = if request.starts_with("POST /esummary") {
                r#"{"result": {"uids": ["1"], "1": {"accessionversion": "U49845.1",
                    "organism": "Saccharomyces cerevisiae", "slen": 4}}}"#
            } else {
                ">U49845.1 Yeast\nACGT\n"
            };
            (200, body.to_string())
        })
        .await;
        let accessions = ["U49845".to_string(), "ZZ999999".to_string()];
        let mut task = AccessionDownload::new(
            &accessions,
            DatabaseSource::GenBank,
            DownloadContent::Nucleotide,
            output,
            DownloadConfig {
                tool_name: if is_cancelled { "slow" } else { "test" }.to_string(),
                ..Default::default()
            },
        );
        task.endpoints = server.endpoints();
        task.run_with_client(server.client(), Arc::new(Silent { is_cancelled }))
            .await
    }

    fn is_cancel_test(request: &str) -> bool {
        request.contains("tool=slow")
    }

    #[tokio::test]
    async fn test_download_keeps_what_was_found() {
        let dir = TempDir::new().unwrap();
        let output = dir.path().join("output");
        let outcome = download(&output, false).await.unwrap();
        assert_eq!(outcome.completed, 1);
        assert_eq!(outcome.files, [output.join("sequences.fasta")]);
        assert_eq!(outcome.failures[0].accession, "ZZ999999");
        let fasta = fs::read_to_string(&outcome.files[0]).unwrap();
        assert_eq!(fasta, ">Saccharomyces_cerevisiae_U49845.1\nACGT\n");
        assert!(output.join("sources.tsv").is_file());
        // Only the output is left.
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[tokio::test]
    async fn test_download_keeps_existing_files() {
        let dir = TempDir::new().unwrap();
        let existing = dir.path().join("data.txt");
        fs::write(&existing, "data").unwrap();
        assert!(download(dir.path(), false).await.is_err());
        assert_eq!(fs::read_to_string(existing).unwrap(), "data");
    }

    #[tokio::test]
    async fn test_cancel_leaves_no_files() {
        let dir = TempDir::new().unwrap();
        let err = download(&dir.path().join("output"), true)
            .await
            .unwrap_err();
        assert!(is_cancelled(&err));
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn test_parse_accessions() {
        let text = "U49845.1, NC_005089 # mouse\r\n# comment\nGCA_000146045.2;SRR1\n\n";
        assert_eq!(
            parse_accessions(text),
            ["U49845.1", "NC_005089", "GCA_000146045.2", "SRR1"]
        );
    }
}
