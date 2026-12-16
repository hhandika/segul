//! Downloads one part of a file, retrying from where it stopped.

use std::collections::VecDeque;
use std::fs::OpenOptions;
use std::io::{BufWriter, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use reqwest::header::{CONTENT_RANGE, LOCATION, RANGE};
use reqwest::{Client, StatusCode, Url};
use tokio::sync::Notify;
use tokio::time::timeout;

use super::super::limiter::{HostLimiter, HostPermit, jittered_backoff};
use super::super::types::{DownloadCancelled, DownloadError};
use super::cancel::CancelSignal;
use super::{
    MAX_ATTEMPTS, MAX_REDIRECTS, READ_TIMEOUT, RESPONSE_TIMEOUT, WRITE_BUF_SIZE, is_busy,
    parse_retry_after, status_message,
};

pub(super) struct RangeChunk {
    pub(super) start: u64,
    pub(super) end: u64,
}

pub(super) enum ParallelErr {
    Cancelled,
    Fallback,
    Fatal(anyhow::Error),
}

impl ParallelErr {
    pub(super) fn from_anyhow(err: anyhow::Error) -> Self {
        if err.downcast_ref::<DownloadCancelled>().is_some() {
            Self::Cancelled
        } else {
            Self::Fatal(err)
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn run_range_worker(
    http: &Client,
    is_allowed: &(dyn Fn(&Url) -> bool + Send + Sync),
    limiter: &HostLimiter,
    retry_base: Duration,
    start_url: &Url,
    dest: &Path,
    queue: &Mutex<VecDeque<RangeChunk>>,
    cancel: &CancelSignal,
    received_total: &AtomicU64,
    retry_packed: &AtomicU64,
    retry_notify: &Notify,
) -> std::result::Result<(), ParallelErr> {
    loop {
        if cancel.is_cancelled() {
            return Err(ParallelErr::Cancelled);
        }
        let chunk = {
            let mut guard = queue.lock().unwrap_or_else(|e| e.into_inner());
            guard.pop_front()
        };
        let Some(chunk) = chunk else {
            return Ok(());
        };
        download_range_chunk(
            http,
            is_allowed,
            limiter,
            retry_base,
            start_url,
            dest,
            chunk.start,
            chunk.end,
            cancel,
            received_total,
            retry_packed,
            retry_notify,
        )
        .await?;
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn download_range_chunk(
    http: &Client,
    is_allowed: &(dyn Fn(&Url) -> bool + Send + Sync),
    limiter: &HostLimiter,
    retry_base: Duration,
    start_url: &Url,
    dest: &Path,
    range_start: u64,
    range_end: u64,
    cancel: &CancelSignal,
    received_total: &AtomicU64,
    retry_packed: &AtomicU64,
    retry_notify: &Notify,
) -> std::result::Result<(), ParallelErr> {
    let mut offset = range_start;
    for attempt in 1..=MAX_ATTEMPTS {
        if cancel.is_cancelled() {
            return Err(ParallelErr::Cancelled);
        }
        if offset > range_end {
            return Ok(());
        }

        let mut url = start_url.clone();
        let mut response_opt: Option<(reqwest::Response, Option<String>, Option<HostPermit>)> =
            None;
        let mut send_err: Option<anyhow::Error> = None;

        for _ in 0..=MAX_REDIRECTS {
            if !is_allowed(&url) {
                return Err(ParallelErr::Fatal(
                    DownloadError("The database gave an unsafe address.".to_string()).into(),
                ));
            }
            let host = url.host_str().map(str::to_string);
            let permit = if let Some(h) = host.as_deref() {
                let p = limiter
                    .acquire(h, cancel)
                    .await
                    .map_err(ParallelErr::from_anyhow)?;
                limiter
                    .pace(h, cancel)
                    .await
                    .map_err(ParallelErr::from_anyhow)?;
                Some(p)
            } else {
                None
            };
            let req = http
                .get(url.clone())
                .header(RANGE, format!("bytes={offset}-{range_end}"));
            let resp = match cancel
                .run_cancellable(async {
                    timeout(RESPONSE_TIMEOUT, req.send())
                        .await
                        .map_err(|_| anyhow::anyhow!("Timed out waiting for range"))?
                        .map_err(Into::into)
                })
                .await
            {
                Ok(resp) => resp,
                Err(err) => {
                    send_err = Some(err);
                    break;
                }
            };
            if resp.status().is_redirection()
                && let Some(loc) = resp.headers().get(LOCATION).and_then(|v| v.to_str().ok())
            {
                let next_url = url.join(loc).map_err(|_| {
                    ParallelErr::Fatal(
                        DownloadError("The database gave an unsafe address.".to_string()).into(),
                    )
                })?;
                let _ = resp.bytes().await;
                drop(permit);
                url = next_url;
                continue;
            }
            response_opt = Some((resp, host, permit));
            break;
        }

        if let Some(err) = send_err {
            if err.downcast_ref::<DownloadCancelled>().is_some() {
                return Err(ParallelErr::Cancelled);
            }
            if let Some(host) = url.host_str() {
                limiter.on_transient_error(host);
            }
            if attempt >= MAX_ATTEMPTS {
                return Err(ParallelErr::Fatal(
                    DownloadError("The connection was interrupted. Try again.".to_string()).into(),
                ));
            }
            record_retry(retry_packed, retry_notify, attempt);
            let delay = jittered_backoff(retry_base, attempt, None);
            limiter_wait(cancel, delay).await?;
            continue;
        }

        let Some((mut response, active_host, _permit)) = response_opt else {
            return Err(ParallelErr::Fatal(
                DownloadError("The database redirected too many times.".to_string()).into(),
            ));
        };
        let status = response.status();
        if status != StatusCode::PARTIAL_CONTENT {
            let retry_after = parse_retry_after(&response);
            let _ = response.bytes().await;
            if is_busy(status) {
                let delay = jittered_backoff(retry_base, attempt, retry_after);
                if let Some(host) = active_host.as_deref().or_else(|| url.host_str()) {
                    limiter.on_throttled(host, delay);
                }
                if attempt < MAX_ATTEMPTS {
                    record_retry(retry_packed, retry_notify, attempt);
                    limiter_wait(cancel, delay).await?;
                    continue;
                }
                return Err(ParallelErr::Fatal(
                    DownloadError(status_message(status)).into(),
                ));
            }
            if status == StatusCode::OK && received_total.load(Ordering::Relaxed) == 0 {
                return Err(ParallelErr::Fallback);
            }
            return Err(ParallelErr::Fatal(
                DownloadError(status_message(status)).into(),
            ));
        }

        let mut file = OpenOptions::new().write(true).open(dest).map_err(|e| {
            ParallelErr::Fatal(DownloadError(format!("Could not save the download ({e}).")).into())
        })?;
        file.seek(SeekFrom::Start(offset)).map_err(|e| {
            ParallelErr::Fatal(DownloadError(format!("Could not save the download ({e}).")).into())
        })?;
        let mut writer = BufWriter::with_capacity(WRITE_BUF_SIZE, file);
        let mut stream_err: Option<anyhow::Error> = None;
        loop {
            let next = cancel
                .run_cancellable(async {
                    timeout(READ_TIMEOUT, response.chunk())
                        .await
                        .map_err(|_| anyhow::anyhow!("Timed out reading range"))?
                        .map_err(Into::into)
                })
                .await;
            match next {
                Ok(Some(chunk)) => {
                    let remaining = (range_end - offset + 1) as usize;
                    let take = chunk.len().min(remaining);
                    writer.write_all(&chunk[..take]).map_err(|e| {
                        ParallelErr::Fatal(
                            DownloadError(format!("Could not save the download ({e}).")).into(),
                        )
                    })?;
                    offset += take as u64;
                    received_total.fetch_add(take as u64, Ordering::Relaxed);
                    if offset > range_end {
                        break;
                    }
                }
                Ok(None) => break,
                Err(err) => {
                    stream_err = Some(err);
                    break;
                }
            }
        }
        writer.flush().map_err(|e| {
            ParallelErr::Fatal(DownloadError(format!("Could not save the download ({e}).")).into())
        })?;
        drop(_permit);

        if let Some(err) = stream_err {
            if err.downcast_ref::<DownloadCancelled>().is_some() {
                return Err(ParallelErr::Cancelled);
            }
            if let Some(host) = active_host.as_deref().or_else(|| url.host_str()) {
                limiter.on_transient_error(host);
            }
            if attempt >= MAX_ATTEMPTS {
                return Err(ParallelErr::Fatal(
                    DownloadError("The connection was interrupted. Try again.".to_string()).into(),
                ));
            }
            record_retry(retry_packed, retry_notify, attempt);
            let delay = jittered_backoff(retry_base, attempt, None);
            limiter_wait(cancel, delay).await?;
            continue;
        }
        if offset > range_end {
            if let Some(host) = active_host.as_deref().or_else(|| url.host_str()) {
                limiter.on_success(host);
            }
            return Ok(());
        }
        if let Some(host) = active_host.as_deref().or_else(|| url.host_str()) {
            limiter.on_transient_error(host);
        }
        if attempt >= MAX_ATTEMPTS {
            return Err(ParallelErr::Fatal(
                DownloadError("The connection was interrupted. Try again.".to_string()).into(),
            ));
        }
        record_retry(retry_packed, retry_notify, attempt);
        let delay = jittered_backoff(retry_base, attempt, None);
        limiter_wait(cancel, delay).await?;
    }
    Ok(())
}

pub(super) fn record_retry(retry_packed: &AtomicU64, retry_notify: &Notify, attempt: u32) {
    let packed = ((attempt as u64 + 1) << 32) | (MAX_ATTEMPTS as u64);
    retry_packed.store(packed, Ordering::Relaxed);
    retry_notify.notify_one();
}

pub(super) async fn limiter_wait(
    cancel: &CancelSignal,
    delay: Duration,
) -> std::result::Result<(), ParallelErr> {
    cancel.wait(delay).await.map_err(ParallelErr::from_anyhow)
}

pub(super) fn parse_content_range_total(response: &reqwest::Response) -> Option<u64> {
    let val = response.headers().get(CONTENT_RANGE)?.to_str().ok()?;
    let slash = val.rfind('/')?;
    val[slash + 1..].trim().parse::<u64>().ok()
}
