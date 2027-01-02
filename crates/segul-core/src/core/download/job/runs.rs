//! Runs the sequence, read, alignment, and assembly downloads of a job.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Result;
use reqwest::Url;
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

use super::super::client::CancelSignal;
use super::super::fasta::PreparedBatch;
use super::super::genes::is_converted;
use super::super::types::{
    DatabaseSource, DownloadCancelled, DownloadContent, DownloadRecord, DownloadStage,
    RecordDownloadStatus, RemoteFile, SequenceGrouping, adaptive_batches, safe_name,
};
use super::fetch::{
    convert_file, download_and_verify_read, fetch_and_prepare_assembly, fetch_and_prepare_batch,
};
use super::progress::ProgressTracker;
use super::{
    DownloadJob, ENA_BATCH_COUNT, FASTQ_EXT_RE, GENBANK_BATCH_COUNT, MAF_EXT_RE, MAX_BATCH_BYTES,
    append_file, append_file_renaming, endpoint_host, ensure_unique_id, stem_of,
};

impl DownloadJob {
    pub(super) async fn run_sequences(
        &mut self,
        pending: &[DownloadRecord],
        reasons: &mut HashMap<String, String>,
        tracker: &Arc<ProgressTracker>,
        cancel: &CancelSignal,
    ) -> Result<()> {
        type BatchOutcome = (
            Vec<DownloadRecord>,
            PathBuf,
            PathBuf,
            Result<(String, u64, PreparedBatch)>,
        );

        let staging = self.staging.clone().expect("Staging prepared");
        let mut join_set: JoinSet<Result<(usize, usize, BatchOutcome)>> = JoinSet::new();

        for (source_idx, source) in [DatabaseSource::GenBank, DatabaseSource::Ena]
            .into_iter()
            .enumerate()
        {
            let records: Vec<DownloadRecord> = pending
                .iter()
                .filter(|r| r.source == source && r.content.is_sequence())
                .cloned()
                .collect();
            if records.is_empty() {
                continue;
            }
            let max_count = if source == DatabaseSource::GenBank {
                GENBANK_BATCH_COUNT
            } else {
                ENA_BATCH_COUNT
            };
            let host = match source {
                DatabaseSource::GenBank => endpoint_host(&self.endpoints.genbank_efetch),
                DatabaseSource::Ena => endpoint_host(&self.endpoints.ena_fasta_base),
                _ => continue,
            }
            .unwrap_or_else(|| "eutils.ncbi.nlm.nih.gov".to_string());
            let concurrency = self.client.limiter().max_limit(&host);
            let sem = Arc::new(Semaphore::new(concurrency));
            let batches = adaptive_batches(&records, max_count, MAX_BATCH_BYTES);

            for (batch_idx, batch) in batches.into_iter().enumerate() {
                let raw = self.next_temp_file(&staging);
                let parts_dir = self.next_temp_dir(&staging, "batch");
                let sem = Arc::clone(&sem);
                let client = Arc::clone(&self.client);
                let cancel = cancel.clone();
                let tracker = Arc::clone(tracker);
                let options = self.options.clone();
                let config = self.config.clone();
                let endpoints = self.endpoints.clone();
                let trims = self.trims_to_frame;

                join_set.spawn(async move {
                    let _permit = sem.acquire_owned().await?;
                    cancel.throw_if_cancelled()?;
                    for r in &batch {
                        tracker.set_status(&r.key(), RecordDownloadStatus::Active);
                    }
                    tracker.set_stage(DownloadStage::Downloading, None, None);

                    let stream_id = tracker.alloc_stream();
                    let res = fetch_and_prepare_batch(
                        batch_idx,
                        source,
                        batch.clone(),
                        raw.clone(),
                        parts_dir.clone(),
                        client,
                        options,
                        config,
                        trims,
                        endpoints,
                        stream_id,
                        Arc::clone(&tracker),
                        cancel.clone(),
                    )
                    .await;
                    tracker.finish_stream(stream_id);
                    Ok((source_idx, batch_idx, (batch, raw, parts_dir, res)))
                });
            }
        }

        let mut next_idx = [0usize; 2];
        let mut ready: [BTreeMap<usize, BatchOutcome>; 2] = Default::default();

        while let Some(joined) = join_set.join_next().await {
            let (source_idx, batch_idx, item) = joined??;
            ready[source_idx].insert(batch_idx, item);

            while let Some((batch, raw, parts_dir, outcome)) =
                ready[source_idx].remove(&next_idx[source_idx])
            {
                next_idx[source_idx] += 1;
                let cleanup = |raw_path: &Path, dir_path: &Path| {
                    let _ = fs::remove_file(raw_path);
                    let _ = fs::remove_dir_all(dir_path);
                };
                match outcome {
                    Ok((url, bytes_len, prepared)) => {
                        let apply_res = self.apply_prepared_batch(
                            &batch, &parts_dir, &url, bytes_len, prepared, reasons, tracker, cancel,
                        );
                        cleanup(&raw, &parts_dir);
                        if apply_res.is_err() {
                            join_set.abort_all();
                            for map in &ready {
                                for (_, rem_raw, rem_dir, _) in map.values() {
                                    cleanup(rem_raw, rem_dir);
                                }
                            }
                            apply_res?;
                        }
                    }
                    Err(err) => {
                        cleanup(&raw, &parts_dir);
                        if err.downcast_ref::<DownloadCancelled>().is_some() {
                            join_set.abort_all();
                            for map in &ready {
                                for (_, rem_raw, rem_dir, _) in map.values() {
                                    cleanup(rem_raw, rem_dir);
                                }
                            }
                            return Err(err);
                        }
                        let msg = err.to_string();
                        for r in &batch {
                            reasons.insert(r.key(), msg.clone());
                            tracker.set_status(&r.key(), RecordDownloadStatus::Failed);
                        }
                    }
                }
                tracker.emit();
            }
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn apply_prepared_batch(
        &mut self,
        batch: &[DownloadRecord],
        parts_dir: &Path,
        url: &str,
        bytes_len: u64,
        prepared: PreparedBatch,
        reasons: &mut HashMap<String, String>,
        tracker: &Arc<ProgressTracker>,
        cancel: &CancelSignal,
    ) -> Result<()> {
        let staging = self.staging.clone().expect("Staging prepared");
        let is_single = self.options.effective_grouping() == SequenceGrouping::SingleFile;

        let part_map: HashMap<String, PathBuf> = batch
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

        // Re-unique IDs across concurrent batches and flush into staging in batch order.
        let mut renamed_ids: HashMap<String, String> = HashMap::new();
        let mut final_entries = Vec::with_capacity(prepared.sequences.len());
        for seq in prepared.sequences {
            cancel.throw_if_cancelled()?;
            let final_id = ensure_unique_id(&seq.id, &mut self.used_ids);
            if final_id != seq.id {
                renamed_ids.insert(seq.id.clone(), final_id.clone());
            }
            final_entries.push((seq, final_id));
        }

        let mut appended = HashSet::new();
        for (seq, final_id) in final_entries {
            cancel.throw_if_cancelled()?;
            let name = self.sequence_file_name(&seq.record);
            let target = staging.join(&name);
            let part = part_map.get(&seq.record.key()).expect("Part exists");

            if appended.insert(part.clone()) {
                if renamed_ids.is_empty() && !target.exists() && !is_single {
                    if fs::rename(part, &target).is_err() {
                        append_file(part, &target)?;
                    }
                } else if renamed_ids.is_empty() {
                    append_file(part, &target)?;
                } else {
                    append_file_renaming(part, &target, &renamed_ids)?;
                }
            }
            self.add_source(&seq.record, &name, url, &final_id, &seq.header, seq.trimmed);
            self.done.insert(seq.record.key());
            tracker.mark_done(&seq.record.key());
        }

        self.has_unknown_residues |= prepared.has_unknown_residues;
        tracker.add_completed_bytes(bytes_len);
        for record in batch {
            if !self.done.contains(&record.key()) {
                reasons.insert(record.key(), self.absent_reason(record));
                tracker.set_status(&record.key(), RecordDownloadStatus::Failed);
            }
        }
        Ok(())
    }

    pub(super) async fn run_whole_files(
        &mut self,
        pending: &[DownloadRecord],
        reasons: &mut HashMap<String, String>,
        tracker: &Arc<ProgressTracker>,
        cancel: &CancelSignal,
    ) -> Result<()> {
        let whole: Vec<DownloadRecord> = pending
            .iter()
            .filter(|r| !r.content.is_sequence())
            .cloned()
            .collect();
        if whole.is_empty() {
            return Ok(());
        }

        if whole[0].content != DownloadContent::Assembly {
            self.run_files(&whole, reasons, tracker, cancel).await
        } else {
            self.run_assemblies(&whole, reasons, tracker, cancel).await
        }
    }

    pub(super) async fn run_files(
        &mut self,
        records: &[DownloadRecord],
        reasons: &mut HashMap<String, String>,
        tracker: &Arc<ProgressTracker>,
        cancel: &CancelSignal,
    ) -> Result<()> {
        let staging = self.staging.clone().expect("Staging prepared");
        let read_host = records
            .iter()
            .flat_map(|r| r.files.iter())
            .find_map(|f| endpoint_host(&f.url))
            .unwrap_or_else(|| "ftp.sra.ebi.ac.uk".to_string());
        let host_limit = self.client.limiter().max_limit(&read_host);
        let total_files: usize = records.iter().map(|r| r.files.len()).sum();
        let concurrent_files = total_files.min(host_limit).max(1);
        let sem = Arc::new(Semaphore::new(host_limit));
        let mut run_handles = JoinSet::new();

        for record in records {
            if record.files.is_empty() {
                reasons.insert(
                    record.key(),
                    "ENA has no FASTQ files for this run.".to_string(),
                );
                tracker.set_status(&record.key(), RecordDownloadStatus::Failed);
                continue;
            }
            let record = record.clone();
            let mut file_jobs = Vec::with_capacity(record.files.len());
            for remote in &record.files {
                file_jobs.push((remote.clone(), self.next_temp_file(&staging)));
            }
            let converted = is_converted(record.content).then(|| self.next_temp_file(&staging));
            let sem = Arc::clone(&sem);
            let client = Arc::clone(&self.client);
            let tracker = Arc::clone(tracker);
            let cancel = cancel.clone();

            run_handles.spawn(async move {
                let mut f_handles = Vec::with_capacity(file_jobs.len());
                for (remote, part) in &file_jobs {
                    let sem = Arc::clone(&sem);
                    let client = Arc::clone(&client);
                    let tracker = Arc::clone(&tracker);
                    let cancel = cancel.clone();
                    let remote = remote.clone();
                    let part = part.clone();
                    let key = record.key();
                    f_handles.push(tokio::spawn(async move {
                        let _permit = sem.acquire_owned().await?;
                        tracker.set_status(&key, RecordDownloadStatus::Active);
                        download_and_verify_read(
                            &client,
                            &remote,
                            &part,
                            concurrent_files,
                            &tracker,
                            &cancel,
                        )
                        .await
                    }));
                }
                let mut saved: Vec<(PathBuf, RemoteFile, u64)> = Vec::new();
                let mut first_err: Option<anyhow::Error> = None;
                for (handle, (remote, part)) in f_handles.into_iter().zip(file_jobs) {
                    match handle.await? {
                        Ok(size) => saved.push((part, remote, size)),
                        Err(err) => {
                            let _ = fs::remove_file(&part);
                            if first_err.is_none() {
                                first_err = Some(err);
                            }
                        }
                    }
                }
                // Converted records have one file.
                if let (None, Some(ready), [(part, _, _)]) =
                    (&first_err, converted, saved.as_mut_slice())
                {
                    first_err = convert_file(&record, part, &ready, &tracker, &cancel)
                        .await
                        .err();
                    *part = ready;
                }
                if let Some(err) = first_err {
                    for (part, _, _) in saved {
                        let _ = fs::remove_file(part);
                    }
                    return Ok::<_, anyhow::Error>((record, Err(err)));
                }
                Ok((record, Ok(saved)))
            });
        }

        while let Some(joined) = run_handles.join_next().await {
            let (record, outcome) = joined??;
            match outcome {
                Ok(saved) => {
                    for (part, remote, size) in saved {
                        let name = match &remote.name {
                            Some(name) => self.unique_file_name(name),
                            None => {
                                let name = url_file_name(&remote.url)
                                    .unwrap_or_else(|| record.accession.clone());
                                let (stem, extension) = split_file_name(&name, record.content);
                                self.unique_name(&safe_name(stem), extension, "-")
                            }
                        };
                        fs::rename(&part, staging.join(&name))?;
                        if remote.md5.is_none() {
                            self.files_without_md5.push(name.clone());
                        }
                        self.file_names.push(name.clone());
                        self.add_source(&record, &name, &remote.url, "", "", 0);
                        tracker.add_completed_bytes(size);
                    }
                    self.done.insert(record.key());
                    tracker.mark_done(&record.key());
                }
                Err(err) => {
                    if err.downcast_ref::<DownloadCancelled>().is_some() {
                        run_handles.abort_all();
                        return Err(err);
                    }
                    reasons.insert(record.key(), err.to_string());
                    tracker.set_status(&record.key(), RecordDownloadStatus::Failed);
                }
            }
            tracker.emit();
        }
        Ok(())
    }

    pub(super) async fn run_assemblies(
        &mut self,
        records: &[DownloadRecord],
        reasons: &mut HashMap<String, String>,
        tracker: &Arc<ProgressTracker>,
        cancel: &CancelSignal,
    ) -> Result<()> {
        let staging = self.staging.clone().expect("Staging prepared");
        let gb_host = records
            .iter()
            .filter(|r| r.source == DatabaseSource::GenBank)
            .find_map(|r| r.files.first().and_then(|f| endpoint_host(&f.url)))
            .unwrap_or_else(|| "ftp.ncbi.nlm.nih.gov".to_string());
        let ena_host = endpoint_host(&self.endpoints.ena_fasta_base)
            .unwrap_or_else(|| "www.ebi.ac.uk".to_string());

        let gb_limit = self.client.limiter().max_limit(&gb_host);
        let ena_limit = self.client.limiter().max_limit(&ena_host);
        let gb_count = records
            .iter()
            .filter(|r| r.source == DatabaseSource::GenBank)
            .count();
        let gb_concurrent = gb_count.min(gb_limit).max(1);

        let gb_sem = Arc::new(Semaphore::new(gb_limit));
        let ena_sem = Arc::new(Semaphore::new(ena_limit));
        let mut handles = JoinSet::new();

        for record in records {
            let record = record.clone();
            let raw = self.next_temp_file(&staging);
            let ready = self.next_temp_file(&staging);
            let sem = if record.source == DatabaseSource::GenBank {
                Arc::clone(&gb_sem)
            } else {
                Arc::clone(&ena_sem)
            };
            let client = Arc::clone(&self.client);
            let tracker = Arc::clone(tracker);
            let cancel = cancel.clone();
            let endpoints = self.endpoints.clone();

            handles.spawn(async move {
                let _permit = sem.acquire_owned().await?;
                cancel.throw_if_cancelled()?;
                tracker.set_status(&record.key(), RecordDownloadStatus::Active);
                let res = fetch_and_prepare_assembly(
                    &record,
                    &raw,
                    &ready,
                    gb_concurrent,
                    &client,
                    &endpoints,
                    &tracker,
                    &cancel,
                )
                .await;
                let _ = fs::remove_file(&raw);
                if res.is_err() {
                    let _ = fs::remove_file(&ready);
                }
                Ok::<_, anyhow::Error>((record, ready, res))
            });
        }

        while let Some(joined) = handles.join_next().await {
            let (record, ready, outcome) = joined??;
            match outcome {
                Ok((url, raw_size, has_md5)) => {
                    let stem = stem_of(&record);
                    let name = self.unique_name(&stem, ".fna", "_");
                    fs::rename(&ready, staging.join(&name))?;
                    if !has_md5 {
                        self.files_without_md5.push(name.clone());
                    }
                    self.file_names.push(name.clone());
                    self.add_source(&record, &name, &url, "", "", 0);
                    self.done.insert(record.key());
                    tracker.add_completed_bytes(raw_size);
                    tracker.mark_done(&record.key());
                }
                Err(err) => {
                    if err.downcast_ref::<DownloadCancelled>().is_some() {
                        handles.abort_all();
                        return Err(err);
                    }
                    reasons.insert(record.key(), err.to_string());
                    tracker.set_status(&record.key(), RecordDownloadStatus::Failed);
                }
            }
            tracker.emit();
        }
        Ok(())
    }
}

fn url_file_name(url: &str) -> Option<String> {
    let url = Url::parse(url).ok()?;
    url.path_segments()?.next_back().map(str::to_string)
}

/// Splits a file name into its stem and the extension to save it with.
fn split_file_name(name: &str, content: DownloadContent) -> (&str, &'static str) {
    if content != DownloadContent::Maf {
        let stem = FASTQ_EXT_RE.find(name).map_or(name, |m| &name[..m.start()]);
        return (stem, ".fastq.gz");
    }
    let stem = MAF_EXT_RE.find(name).map_or(name, |m| &name[..m.start()]);
    let extension = if name.ends_with(".gz") {
        ".maf.gz"
    } else {
        ".maf"
    };
    (stem, extension)
}
