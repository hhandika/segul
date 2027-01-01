//! Writes download reports, and repeats downloads from them.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use anyhow::{Context, Result, bail};

use super::client::ArchiveClient;
use super::job::{DownloadJob, Endpoints};
use super::task::{ConsoleProgress, block_on, ensure_empty, output_parent};
use super::types::{
    Citation, DatabaseSource, DownloadConfig, DownloadContent, DownloadFailure, DownloadOptions,
    DownloadRecord, RemoteFile, SequenceGrouping, SequenceNaming,
};
use crate::report::rerun::SOURCES_FILE;
use crate::report::spec::{DownloadFileSpec, DownloadParams, DownloadRecordSpec, TaskKind};
use crate::report::stats::{DownloadFailureStats, DownloadStats};
use crate::report::{ReportContext, RunReport, RunReportBuilder};

/// What a finished download holds.
pub(super) struct DownloadSummary<'a> {
    /// Records that were saved.
    pub(super) saved: Vec<&'a DownloadRecord>,
    pub(super) failures: &'a [DownloadFailure],
    pub(super) options: &'a DownloadOptions,
    pub(super) trims_to_frame: bool,
    pub(super) files: &'a [String],
    pub(super) files_without_md5: &'a [String],
}

impl DownloadSummary<'_> {
    /// The report of files that are still in `staging`.
    pub(super) fn report(&self, staging: &Path, ctx: &ReportContext) -> Result<RunReport> {
        let role = self
            .saved
            .first()
            .map_or("data", |record| record.content.role());
        let mut outputs: Vec<(&str, PathBuf)> = self
            .files
            .iter()
            .map(|name| (role, staging.join(name)))
            .collect();
        outputs.push(("sources", staging.join(SOURCES_FILE)));
        let size_bytes = self
            .files
            .iter()
            .filter_map(|name| staging.join(name).metadata().ok())
            .map(|metadata| metadata.len())
            .sum();
        let stats = DownloadStats {
            records: self.saved.len() + self.failures.len(),
            records_saved: self.saved.len(),
            files: self.files.len(),
            size_bytes,
            failures: self
                .failures
                .iter()
                .map(|failure| DownloadFailureStats {
                    accession: failure.accession.clone(),
                    reason: failure.reason.clone(),
                })
                .collect(),
            files_without_md5: self.files_without_md5.to_vec(),
            changed_files: Vec::new(),
        };
        RunReportBuilder::new(TaskKind::Download, ctx)
            .parameters(&self.parameters())?
            .outputs(staging, outputs)
            .statistics(&stats)?
            .build()
    }

    // The API key and email are left out, since reports are shared.
    fn parameters(&self) -> DownloadParams {
        DownloadParams {
            records: self
                .saved
                .iter()
                .map(|record| record_spec(record))
                .collect(),
            grouping: self.options.grouping.map(|grouping| {
                match grouping {
                    SequenceGrouping::SingleFile => "single_file",
                    SequenceGrouping::PerRecord => "per_record",
                }
                .to_string()
            }),
            naming: self.options.naming.map(|naming| {
                match naming {
                    SequenceNaming::SpeciesAccession => "species",
                    SequenceNaming::Accession => "accession",
                }
                .to_string()
            }),
            gene: self.options.gene.trim().to_string(),
            file_name: self.options.file_name.trim().to_string(),
            trim_to_frame: self.trims_to_frame,
        }
    }
}

/// Downloads the records of a report again to `output`.
///
/// Fails when a record is gone, or when a file no longer matches its MD5.
pub(crate) fn repeat(
    params: &DownloadParams,
    output: &Path,
    ctx: &ReportContext,
) -> Result<RunReport> {
    let config = DownloadConfig {
        ncbi_api_key: std::env::var("NCBI_API_KEY").ok(),
        tool_name: ctx.frontend.name.clone(),
        ..DownloadConfig::default()
    };
    let has_key = config.ncbi_key().is_some();
    let client = Arc::new(ArchiveClient::with_profile(has_key, config.concurrency)?);
    // Callers can run in a runtime, which cannot start another one.
    std::thread::scope(|scope| {
        scope
            .spawn(|| {
                block_on(repeat_with_client(
                    params,
                    output,
                    ctx,
                    client,
                    config,
                    Endpoints::default(),
                ))
            })
            .join()
            .map_err(|_| anyhow::anyhow!("Failed repeating the download"))?
    })
}

pub(super) async fn repeat_with_client(
    params: &DownloadParams,
    output: &Path,
    ctx: &ReportContext,
    client: Arc<ArchiveClient>,
    config: DownloadConfig,
    endpoints: Endpoints,
) -> Result<RunReport> {
    ensure_empty(output)?;
    let records = params
        .records
        .iter()
        .map(read_record)
        .collect::<Result<Vec<_>>>()?;
    if records.is_empty() {
        bail!("The report has no records to download");
    }
    let mut job = DownloadJob::with_client(
        client,
        records,
        read_options(params)?,
        config,
        params.trim_to_frame,
        output_parent(output).to_path_buf(),
        HashSet::new(),
        endpoints,
    )
    .with_report_context(ctx.clone());
    let progress = Arc::new(ConsoleProgress::new(Arc::new(AtomicBool::new(false))));
    let result = job.run(Some(progress.clone())).await;
    progress.finish();
    let result = result?;
    if !result.failures.is_empty() {
        job.discard();
        let reasons: Vec<String> = result
            .failures
            .iter()
            .map(|failure| format!("{}: {}", failure.accession, failure.reason))
            .collect();
        bail!("Failed downloading the same data. {}", reasons.join(" "));
    }
    let completed = job.commit_to(output);
    if completed.is_err() {
        job.discard();
    }
    RunReport::from_path(&completed?.report)
}

fn record_spec(record: &DownloadRecord) -> DownloadRecordSpec {
    DownloadRecordSpec {
        database: record.source.key().to_string(),
        content: record.content.key_prefix().to_string(),
        accession: record.accession.clone(),
        organism: record.organism.clone(),
        title: record.title.clone(),
        length: record.length,
        codon_start: record.codon_start,
        gene: record.gene.clone(),
        reference: record.citation.reference.clone(),
        doi: record.citation.doi.clone(),
        license: record.citation.license.clone(),
        files: record
            .files
            .iter()
            .map(|file| DownloadFileSpec {
                name: file.name.clone(),
                url: file.url.clone(),
                size_bytes: file.bytes,
                md5: file.md5.clone(),
            })
            .collect(),
    }
}

fn read_record(spec: &DownloadRecordSpec) -> Result<DownloadRecord> {
    Ok(DownloadRecord {
        source: DatabaseSource::from_key(&spec.database)
            .with_context(|| format!("Unknown database {}", spec.database))?,
        content: DownloadContent::from_key_prefix(&spec.content)
            .with_context(|| format!("Unknown data type {}", spec.content))?,
        accession: spec.accession.clone(),
        organism: spec.organism.clone(),
        title: spec.title.clone(),
        length: spec.length,
        codon_start: spec.codon_start,
        gene: spec.gene.clone(),
        citation: Citation {
            reference: spec.reference.clone(),
            doi: spec.doi.clone(),
            license: spec.license.clone(),
        },
        files: spec
            .files
            .iter()
            .map(|file| RemoteFile {
                name: file.name.clone(),
                url: file.url.clone(),
                bytes: file.size_bytes,
                md5: file.md5.clone(),
            })
            .collect(),
    })
}

fn read_options(params: &DownloadParams) -> Result<DownloadOptions> {
    Ok(DownloadOptions {
        grouping: match params.grouping.as_deref() {
            None => None,
            Some("single_file") => Some(SequenceGrouping::SingleFile),
            Some("per_record") => Some(SequenceGrouping::PerRecord),
            Some(other) => bail!("Unknown grouping {other}"),
        },
        naming: match params.naming.as_deref() {
            None => None,
            Some("species") => Some(SequenceNaming::SpeciesAccession),
            Some("accession") => Some(SequenceNaming::Accession),
            Some(other) => bail!("Unknown sequence naming {other}"),
        },
        gene: params.gene.clone(),
        file_name: params.file_name.clone(),
    })
}

#[cfg(test)]
mod tests;
