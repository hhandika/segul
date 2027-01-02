//! Fetches and checks the files of one request.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Result;
use reqwest::Url;

use super::super::assembly::{decompress_fasta, parse_sequence_report, write_ena_assembly};
use super::super::client::{ArchiveClient, CancelSignal, SaveOptions};
use super::super::fasta::{PreparedBatch, prepare_batch};
use super::super::genes::convert;
use super::super::types::{
    DatabaseSource, DownloadConfig, DownloadContent, DownloadError, DownloadOptions,
    DownloadRecord, DownloadStage, RemoteFile, SequenceGrouping, base_accession,
};
use super::Endpoints;
use super::progress::ProgressTracker;

#[allow(clippy::too_many_arguments)]
pub(super) async fn fetch_and_prepare_batch(
    _idx: usize,
    source: DatabaseSource,
    batch: Vec<DownloadRecord>,
    raw: PathBuf,
    parts_dir: PathBuf,
    client: Arc<ArchiveClient>,
    options: DownloadOptions,
    config: DownloadConfig,
    trims_to_frame: bool,
    endpoints: Endpoints,
    stream_id: u64,
    tracker: Arc<ProgressTracker>,
    cancel: CancelSignal,
) -> Result<(String, u64, PreparedBatch)> {
    let is_single = options.effective_grouping() == SequenceGrouping::SingleFile;
    let seq_req = build_sequence_request(source, &batch, &config, &endpoints)?;

    let tracker_bytes = Arc::clone(&tracker);
    let tracker_retry = Arc::clone(&tracker);
    let save_res = client
        .save_file(
            &seq_req.url,
            &raw,
            &SaveOptions {
                form: seq_req.form,
                allow_resume: false,
                allow_parallel_ranges: false,
                known_size: None,
                compute_md5: false,
                concurrent_files: 1,
            },
            &cancel,
            &move |received, total| {
                tracker_bytes.update_stream(stream_id, received, total);
            },
            &move |attempt, max| {
                tracker_retry.set_stage(DownloadStage::Retrying, Some(attempt), Some(max));
            },
        )
        .await?;

    tracker.set_stage(DownloadStage::Preparing, None, None);
    let part_paths: HashMap<String, PathBuf> = batch
        .iter()
        .enumerate()
        .map(|(i, r)| {
            let name = if is_single {
                "all".to_string()
            } else {
                format!("{i}")
            };
            (r.key(), parts_dir.join(name))
        })
        .collect();

    let raw_clone = raw.clone();
    let cancel_clone = cancel.clone();
    let prepared = tokio::task::spawn_blocking(move || {
        prepare_batch(
            &raw_clone,
            source,
            &batch,
            &options,
            trims_to_frame,
            &part_paths,
            &cancel_clone,
        )
    })
    .await??;

    Ok((seq_req.recorded_url, save_res.bytes_written, prepared))
}

pub(super) async fn download_and_verify_read(
    client: &ArchiveClient,
    remote: &RemoteFile,
    part: &Path,
    concurrent_files: usize,
    tracker: &Arc<ProgressTracker>,
    cancel: &CancelSignal,
) -> Result<u64> {
    let url = Url::parse(&remote.url)?;
    let stream_id = tracker.alloc_stream();
    tracker.set_stage(DownloadStage::Downloading, None, None);

    let tracker_bytes = Arc::clone(tracker);
    let tracker_retry = Arc::clone(tracker);
    let res = client
        .save_file(
            &url,
            part,
            &SaveOptions {
                form: None,
                allow_resume: true,
                allow_parallel_ranges: true,
                known_size: remote.bytes,
                compute_md5: remote.md5.is_some(),
                concurrent_files,
            },
            cancel,
            &move |received, total| {
                tracker_bytes.update_stream(stream_id, received, total);
            },
            &move |attempt, max| {
                tracker_retry.set_stage(DownloadStage::Retrying, Some(attempt), Some(max));
            },
        )
        .await;
    tracker.finish_stream(stream_id);
    let save_res = res?;

    tracker.set_stage(DownloadStage::Verifying, None, None);
    let size = fs::metadata(part)?.len();
    verify_remote(remote, save_res.md5.as_deref(), size)?;
    Ok(size)
}

/// Converts the file at `part` to `ready`, and removes `part`.
pub(super) async fn convert_file(
    record: &DownloadRecord,
    part: &Path,
    ready: &Path,
    tracker: &Arc<ProgressTracker>,
    cancel: &CancelSignal,
) -> Result<()> {
    tracker.set_stage(DownloadStage::Preparing, None, None);
    let (record, cancel) = (record.clone(), cancel.clone());
    let (input, output) = (part.to_path_buf(), ready.to_path_buf());
    tokio::task::spawn_blocking(move || {
        let result = convert(&record, &input, &output, &cancel);
        let _ = fs::remove_file(&input);
        result
    })
    .await?
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn fetch_and_prepare_assembly(
    record: &DownloadRecord,
    raw: &Path,
    ready: &Path,
    gb_concurrent_files: usize,
    client: &ArchiveClient,
    endpoints: &Endpoints,
    tracker: &Arc<ProgressTracker>,
    cancel: &CancelSignal,
) -> Result<(String, u64, bool)> {
    let stream_id = tracker.alloc_stream();
    tracker.set_stage(DownloadStage::Downloading, None, None);

    if record.source == DatabaseSource::GenBank {
        let Some(first) = record.files.first() else {
            tracker.finish_stream(stream_id);
            return Err(DownloadError("NCBI has no FASTA for this assembly.".to_string()).into());
        };
        let url = Url::parse(&first.url)?;
        let checksum_fut = fetch_ncbi_checksum(client, &url, cancel);
        let tracker_bytes = Arc::clone(tracker);
        let tracker_retry = Arc::clone(tracker);
        let save_opts = SaveOptions {
            form: None,
            allow_resume: true,
            allow_parallel_ranges: true,
            known_size: first.bytes,
            compute_md5: true,
            concurrent_files: gb_concurrent_files,
        };
        let on_bytes = move |received, total| {
            tracker_bytes.update_stream(stream_id, received, total);
        };
        let on_retry = move |attempt, max| {
            tracker_retry.set_stage(DownloadStage::Retrying, Some(attempt), Some(max));
        };
        let save_fut = client.save_file(&url, raw, &save_opts, cancel, &on_bytes, &on_retry);
        let (expected_res, save_res) = tokio::join!(checksum_fut, save_fut);
        tracker.finish_stream(stream_id);

        let expected = expected_res?;
        let save = save_res?;
        tracker.set_stage(DownloadStage::Verifying, None, None);
        let raw_size = fs::metadata(raw)?.len();
        let remote = RemoteFile {
            name: None,
            url: first.url.clone(),
            bytes: first.bytes,
            md5: expected,
        };
        verify_remote(&remote, save.md5.as_deref(), raw_size)?;

        tracker.set_stage(DownloadStage::Decompressing, None, None);
        let raw_path = raw.to_path_buf();
        let ready_path = ready.to_path_buf();
        let cancel_clone = cancel.clone();
        tokio::task::spawn_blocking(move || {
            decompress_fasta(&raw_path, &ready_path, &cancel_clone)
        })
        .await??;
        return Ok((first.url.clone(), raw_size, remote.md5.is_some()));
    }

    let Some(expected_bases) = record.length else {
        tracker.finish_stream(stream_id);
        return Err(DownloadError(
            "ENA gives no size to check this assembly. Try GenBank.".to_string(),
        )
        .into());
    };
    let report_url = ena_assembly_report_url(&endpoints.ena_report_base, &record.accession)?;
    let fasta_url = ena_assembly_fasta_url(&endpoints.ena_fasta_base, &record.accession)?;

    let report_fut = fetch_ena_report(client, &report_url, cancel);
    let tracker_bytes = Arc::clone(tracker);
    let tracker_retry = Arc::clone(tracker);
    let save_opts = SaveOptions {
        form: None,
        allow_resume: false,
        allow_parallel_ranges: false,
        known_size: None,
        compute_md5: false,
        concurrent_files: 1,
    };
    let on_bytes = move |received, total| {
        tracker_bytes.update_stream(stream_id, received, total);
    };
    let on_retry = move |attempt, max| {
        tracker_retry.set_stage(DownloadStage::Retrying, Some(attempt), Some(max));
    };
    let save_fut = client.save_file(&fasta_url, raw, &save_opts, cancel, &on_bytes, &on_retry);
    let (report_res, save_res) = tokio::join!(report_fut, save_fut);
    tracker.finish_stream(stream_id);

    let members = report_res?;
    let _save = save_res?;
    let raw_size = fs::metadata(raw)?.len();
    tracker.set_stage(DownloadStage::Preparing, None, None);
    let raw_path = raw.to_path_buf();
    let ready_path = ready.to_path_buf();
    let cancel_clone = cancel.clone();
    tokio::task::spawn_blocking(move || {
        write_ena_assembly(
            &raw_path,
            &ready_path,
            members.as_ref(),
            expected_bases,
            &cancel_clone,
        )
    })
    .await??;

    Ok((fasta_url.to_string(), raw_size, false))
}

pub(super) async fn fetch_ncbi_checksum(
    client: &ArchiveClient,
    file_url: &Url,
    cancel: &CancelSignal,
) -> Result<Option<String>> {
    let mut list_url = file_url.clone();
    let dir = Path::new(file_url.path())
        .parent()
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .unwrap_or_else(|| "/".to_string());
    let joined = if dir.ends_with('/') {
        format!("{dir}md5checksums.txt")
    } else {
        format!("{dir}/md5checksums.txt")
    };
    list_url.set_path(&joined);

    let (status, body) = client
        .read_text(&list_url, None, cancel, &|_, _| {})
        .await?;
    if status == 404 {
        return Ok(None);
    }
    if status != 200 {
        return Err(DownloadError("Could not read the checksum. Try again.".to_string()).into());
    }
    let file_name = file_url
        .path_segments()
        .and_then(|mut s| s.next_back())
        .unwrap_or("");
    let target = format!("./{file_name}");
    for line in body.lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() == 2 && parts[1] == target {
            return Ok(Some(parts[0].to_string()));
        }
    }
    Ok(None)
}

pub(super) async fn fetch_ena_report(
    client: &ArchiveClient,
    report_url: &Url,
    cancel: &CancelSignal,
) -> Result<Option<HashSet<String>>> {
    let (status, body) = client
        .read_text(report_url, None, cancel, &|_, _| {})
        .await?;
    if status == 404 {
        return Ok(None);
    }
    if status != 200 {
        return Err(
            DownloadError("Could not read the assembly report. Try again.".to_string()).into(),
        );
    }
    Ok(Some(parse_sequence_report(&body)?))
}

pub(super) struct SequenceRequest {
    pub(super) url: Url,
    pub(super) form: Option<Vec<(String, String)>>,
    pub(super) recorded_url: String,
}

pub(super) fn build_sequence_request(
    source: DatabaseSource,
    batch: &[DownloadRecord],
    config: &DownloadConfig,
    endpoints: &Endpoints,
) -> Result<SequenceRequest> {
    match source {
        DatabaseSource::GenBank => {
            let content = batch[0].content;
            let db = match content {
                DownloadContent::Nucleotide | DownloadContent::Coding => "nuccore",
                DownloadContent::Protein => "protein",
                _ => {
                    return Err(
                        DownloadError("GenBank has no FASTQ files. Use ENA.".to_string()).into(),
                    );
                }
            };
            let rettype = if content == DownloadContent::Coding {
                "fasta_cds_na"
            } else {
                "fasta"
            };
            let ids: String = batch
                .iter()
                .map(|r| r.accession.as_str())
                .collect::<Vec<_>>()
                .join(",");
            let base = Url::parse(&endpoints.genbank_efetch)?;
            let mut recorded = base.clone();
            recorded
                .query_pairs_mut()
                .append_pair("db", db)
                .append_pair("rettype", rettype)
                .append_pair("retmode", "text")
                .append_pair("id", &ids);

            let mut form = vec![
                ("db".to_string(), db.to_string()),
                ("rettype".to_string(), rettype.to_string()),
                ("retmode".to_string(), "text".to_string()),
                ("id".to_string(), ids),
            ];
            form.extend(config.ncbi_identity());
            Ok(SequenceRequest {
                url: base,
                form: Some(form),
                recorded_url: recorded.to_string(),
            })
        }
        DatabaseSource::Ena => {
            let ids: String = batch
                .iter()
                .map(|r| base_accession(&r.accession))
                .collect::<Vec<_>>()
                .join(",");
            let mut url = Url::parse(&format!(
                "{}/{}",
                endpoints.ena_fasta_base.trim_end_matches('/'),
                ids
            ))?;
            let recorded = url.to_string();
            url.query_pairs_mut()
                .append_pair("download", "true")
                .append_pair("gzip", "true");
            Ok(SequenceRequest {
                url,
                form: None,
                recorded_url: recorded,
            })
        }
        other => Err(DownloadError(format!("{} has no sequence records.", other.label())).into()),
    }
}

pub(super) fn ena_assembly_fasta_url(base: &str, accession: &str) -> Result<Url> {
    let mut url = Url::parse(&format!("{}/{}", base.trim_end_matches('/'), accession))?;
    url.query_pairs_mut()
        .append_pair("download", "true")
        .append_pair("gzip", "true");
    Ok(url)
}

pub(super) fn ena_assembly_report_url(base: &str, accession: &str) -> Result<Url> {
    let root = base_accession(accession);
    let p1 = &root[..root.len().min(7)];
    let p2 = &root[..root.len().min(10)];
    Ok(Url::parse(&format!(
        "{}/{p1}/{p2}/{accession}_sequence_report.txt",
        base.trim_end_matches('/')
    ))?)
}

pub(super) fn verify_remote(remote: &RemoteFile, md5: Option<&str>, size: u64) -> Result<()> {
    if let Some(expected_bytes) = remote.bytes
        && expected_bytes != size
    {
        return Err(
            DownloadError("The file size does not match. Retry the download.".to_string()).into(),
        );
    }
    if let Some(expected_md5) = remote.md5.as_deref() {
        let actual = md5.unwrap_or_default();
        if !expected_md5.eq_ignore_ascii_case(actual) {
            return Err(DownloadError(
                "The checksum does not match. Retry the download.".to_string(),
            )
            .into());
        }
    }
    Ok(())
}
