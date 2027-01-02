//! Pooled, resumable, work-stealing HTTPS client for NCBI, EMBL-EBI, and UCSC.

use std::collections::VecDeque;
use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::Result;
use md5::{Digest, Md5};
use reqwest::header::{ACCEPT_RANGES, CONTENT_LENGTH, CONTENT_TYPE, LOCATION, RANGE, RETRY_AFTER};
use reqwest::{Client, StatusCode, Url};
use tokio::sync::Notify;
use tokio::task::JoinSet;
use tokio::time::timeout;

use super::limiter::{
    ConcurrencyProfile, HostLimiter, HostPermit, jittered_backoff, parse_retry_after_value,
};
use super::types::{DownloadCancelled, DownloadError};

mod cancel;
mod range;

pub use cancel::CancelSignal;
use range::{ParallelErr, RangeChunk, parse_content_range_total, run_range_worker};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(45);
const READ_TIMEOUT: Duration = Duration::from_secs(30);
/// Wait for more of a file that can resume, where reconnecting is cheap.
const STALL_TIMEOUT: Duration = Duration::from_secs(10);
/// Smallest gain that makes an interrupted transfer count as working.
const MIN_PROGRESS_BYTES: u64 = 16 * 1024;
const MAX_ATTEMPTS: u32 = 5;
/// Attempts in a row without progress for a file that can resume. They span
/// about two minutes, since file servers can refuse connections for a while.
const MAX_FILE_ATTEMPTS: u32 = 8;
const MAX_REDIRECTS: usize = 4;
const RETRY_BASE_DELAY: Duration = Duration::from_secs(2);
const POOL_MAX_IDLE_PER_HOST: usize = 10;
const PARALLEL_THRESHOLD_BYTES: u64 = 8 * 1024 * 1024;
const MIN_CHUNK_BYTES: u64 = 4 * 1024 * 1024;
const MAX_CHUNK_BYTES: u64 = 32 * 1024 * 1024;
const WRITE_BUF_SIZE: usize = 256 * 1024;

/// Options controlling how [`ArchiveClient::save_file`] fetches and hashes a file.
#[derive(Debug, Clone, Default)]
pub struct SaveOptions {
    pub form: Option<Vec<(String, String)>>,
    pub allow_resume: bool,
    pub allow_parallel_ranges: bool,
    pub known_size: Option<u64>,
    pub compute_md5: bool,
    /// Number of sibling files concurrently targeting the same host.
    pub concurrent_files: usize,
}

/// Outcome of [`ArchiveClient::save_file`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SaveResult {
    pub bytes_written: u64,
    pub md5: Option<String>,
}

/// Hosts of UCSC files and of its API.
const UCSC_HOSTS: [&str; 2] = ["hgdownload.soe.ucsc.edu", "api.genome.ucsc.edu"];

/// Hosts of published records and trees.
const PUBLISHED_HOSTS: [&str; 4] = [
    "zenodo.org",
    "api.figshare.com",
    "ndownloader.figshare.com",
    "api.opentreeoflife.org",
];

/// Hosts and folders that Figshare redirects file downloads to.
const FIGSHARE_STORAGE: [(&str, &str); 3] = [
    (".r2.cloudflarestorage.com", "/figshare-"),
    ("s3-eu-west-1.amazonaws.com", "/pstorage-"),
    ("s3-eu-west-1.amazonaws.com", "/pfigshare-"),
];

/// Content of a request.
#[derive(Clone, Copy)]
enum RequestBody<'a> {
    Form(&'a [(String, String)]),
    Json(&'a str),
}

/// Whether `url` is an HTTPS address of a supported database.
pub fn is_archive_url(url: &Url) -> bool {
    if url.scheme() != "https" {
        return false;
    }
    let Some(host) = url.host_str() else {
        return false;
    };
    host.ends_with(".ncbi.nlm.nih.gov")
        || host.ends_with(".ebi.ac.uk")
        || UCSC_HOSTS.contains(&host)
        || PUBLISHED_HOSTS.contains(&host)
        || FIGSHARE_STORAGE.iter().any(|(storage, folder)| {
            let is_host = if storage.starts_with('.') {
                host.ends_with(storage)
            } else {
                host == *storage
            };
            is_host && url.path().starts_with(folder)
        })
}

/// Builds a `reqwest::ClientBuilder` using `rustls` with the `ring` crypto provider.
///
/// Installs `ring` as the process-default `rustls` provider if none is set yet.
/// On Android, configures `webpki-roots` directly so HTTPS works without
/// `rustls-platform-verifier` JNI initialization.
// Intentionally use `ring` over `aws-lc-rs` so cross-platform Flutter and
// musl builds do not need NASM or `clang-cl`.
#[allow(deprecated)]
pub(crate) fn http_client_builder() -> reqwest::ClientBuilder {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let builder = Client::builder();
    #[cfg(target_os = "android")]
    let builder = {
        let mut roots = rustls::RootCertStore::empty();
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        let mut tls = rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .expect("Failed configuring TLS protocol versions")
        .with_root_certificates(roots)
        .with_no_client_auth();
        tls.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
        builder.tls_backend_preconfigured(tls)
    };
    builder
}

/// Pooled HTTPS client with retry, `Range` resume, and work-stealing byte-range support.
pub struct ArchiveClient {
    http: Client,
    limiter: Arc<HostLimiter>,
    is_allowed: Arc<dyn Fn(&Url) -> bool + Send + Sync>,
    retry_base_delay: Duration,
}

impl ArchiveClient {
    /// Creates a production client limited to NCBI, EMBL-EBI, and UCSC.
    pub fn new(has_ncbi_key: bool) -> Result<Self> {
        Self::with_profile(has_ncbi_key, ConcurrencyProfile::Auto)
    }

    /// Creates a production client with an explicit [`ConcurrencyProfile`].
    pub fn with_profile(has_ncbi_key: bool, profile: ConcurrencyProfile) -> Result<Self> {
        Self::with_validator_and_profile(
            has_ncbi_key,
            profile,
            Arc::new(is_archive_url),
            RETRY_BASE_DELAY,
        )
    }

    /// Creates a client with a custom URL validator and retry base delay (for tests).
    pub fn with_validator(
        has_ncbi_key: bool,
        is_allowed: Arc<dyn Fn(&Url) -> bool + Send + Sync>,
        retry_base_delay: Duration,
    ) -> Result<Self> {
        Self::with_validator_and_profile(
            has_ncbi_key,
            ConcurrencyProfile::Auto,
            is_allowed,
            retry_base_delay,
        )
    }

    /// Creates a client with custom URL validator, profile, and retry base delay (for tests).
    pub fn with_validator_and_profile(
        has_ncbi_key: bool,
        profile: ConcurrencyProfile,
        is_allowed: Arc<dyn Fn(&Url) -> bool + Send + Sync>,
        retry_base_delay: Duration,
    ) -> Result<Self> {
        let http = http_client_builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(CONNECT_TIMEOUT)
            .pool_max_idle_per_host(POOL_MAX_IDLE_PER_HOST)
            .pool_idle_timeout(Duration::from_secs(15))
            .user_agent("segul-core/0.25")
            .build()?;
        Ok(Self {
            http,
            limiter: Arc::new(HostLimiter::new(has_ncbi_key, profile)),
            is_allowed,
            retry_base_delay,
        })
    }

    /// Returns the shared per-host concurrency limiter for this client.
    pub fn limiter(&self) -> &Arc<HostLimiter> {
        &self.limiter
    }

    /// Reads an HTTP response body as text, returning `(status, body)`.
    pub async fn read_text(
        &self,
        url: &Url,
        form: Option<&[(String, String)]>,
        cancel: &CancelSignal,
        on_retry: &(dyn Fn(u32, u32) + Send + Sync),
    ) -> Result<(u16, String)> {
        self.read_body(url, form.map(RequestBody::Form), cancel, on_retry)
            .await
    }

    /// Sends `json` and reads the response as [`ArchiveClient::read_text`] does.
    pub async fn post_json(
        &self,
        url: &Url,
        json: &serde_json::Value,
        cancel: &CancelSignal,
    ) -> Result<(u16, String)> {
        let json = json.to_string();
        self.read_body(url, Some(RequestBody::Json(&json)), cancel, &|_, _| {})
            .await
    }

    async fn read_body(
        &self,
        url: &Url,
        body: Option<RequestBody<'_>>,
        cancel: &CancelSignal,
        on_retry: &(dyn Fn(u32, u32) + Send + Sync),
    ) -> Result<(u16, String)> {
        self.with_retry(url, MAX_ATTEMPTS, cancel, on_retry, |is_last| async move {
            let (response, active_host, _permit) =
                self.send_request(url, body, None, true, cancel).await?;
            let status = response.status();
            if !is_last && is_busy(status) {
                let retry_after = parse_retry_after(&response);
                let _ = response.bytes().await;
                return Err(AttemptErr::Busy {
                    status,
                    retry_after,
                    host: active_host,
                });
            }
            let bytes = cancel
                .run_cancellable(async {
                    timeout(READ_TIMEOUT, response.bytes())
                        .await
                        .map_err(|_| anyhow::anyhow!("Timed out reading response"))?
                        .map_err(Into::into)
                })
                .await
                .map_err(AttemptErr::classify)?;
            if status.is_success()
                && let Some(host) = active_host.as_deref()
            {
                self.limiter.on_success(host);
            }
            Ok((
                status.as_u16(),
                String::from_utf8_lossy(&bytes).into_owned(),
            ))
        })
        .await
    }

    /// Downloads `url` to `dest`, optionally resuming, splitting ranges, or computing MD5.
    pub async fn save_file(
        &self,
        url: &Url,
        dest: &Path,
        options: &SaveOptions,
        cancel: &CancelSignal,
        on_bytes: &(dyn Fn(u64, Option<u64>) + Send + Sync),
        on_retry: &(dyn Fn(u32, u32) + Send + Sync),
    ) -> Result<SaveResult> {
        let concurrent_files = options.concurrent_files.max(1);
        let (workers, share) = url.host_str().map_or((1, 1), |host| {
            (
                self.limiter.current_limit(host),
                self.limiter.range_workers_for(host, concurrent_files),
            )
        });
        let total = if !options.allow_parallel_ranges || options.form.is_some() || workers < 2 {
            None
        } else if options.known_size.is_some() {
            options.known_size
        } else if share > 1 {
            self.probe_parallel_size(url, cancel).await?
        } else {
            None
        };

        if let Some(total) = total.filter(|&size| size >= PARALLEL_THRESHOLD_BYTES) {
            match self
                .save_parallel(
                    url,
                    dest,
                    total,
                    workers,
                    share,
                    options.compute_md5,
                    cancel,
                    on_bytes,
                    on_retry,
                )
                .await
            {
                Ok(result) => return Ok(result),
                Err(ParallelErr::Cancelled) => return Err(DownloadCancelled.into()),
                Err(ParallelErr::Fallback) => {
                    // Server refused range requests; fall back to single-stream download.
                    let _ = std::fs::remove_file(dest);
                }
                Err(ParallelErr::Fatal(err)) => return Err(err),
            }
        }
        self.save_single(url, dest, options, cancel, on_bytes, on_retry)
            .await
    }

    async fn probe_parallel_size(&self, start: &Url, cancel: &CancelSignal) -> Result<Option<u64>> {
        let Ok(resp) = self.send_head(start, cancel).await else {
            return Ok(None);
        };
        if !resp.status().is_success() {
            return Ok(None);
        }
        let accepts = resp
            .headers()
            .get(ACCEPT_RANGES)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.eq_ignore_ascii_case("bytes"));
        if !accepts {
            return Ok(None);
        }
        let len = resp
            .headers()
            .get(CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse::<u64>().ok());
        Ok(len)
    }

    /// Downloads parts of a file at once.
    ///
    /// All `workers` compete for the connections of the host, so those of a
    /// finished file go to the others. `share` is what each file gets while
    /// others are active, and sets how finely the file is split.
    #[allow(clippy::too_many_arguments)]
    async fn save_parallel(
        &self,
        url: &Url,
        dest: &Path,
        total: u64,
        workers: usize,
        share: usize,
        compute_md5: bool,
        cancel: &CancelSignal,
        on_bytes: &(dyn Fn(u64, Option<u64>) + Send + Sync),
        on_retry: &(dyn Fn(u32, u32) + Send + Sync),
    ) -> std::result::Result<SaveResult, ParallelErr> {
        let create_res = (|| -> std::io::Result<()> {
            let file = File::create(dest)?;
            file.set_len(total)?;
            Ok(())
        })();
        if let Err(err) = create_res {
            return Err(ParallelErr::Fatal(
                DownloadError(format!("Could not save the download ({err}).")).into(),
            ));
        }

        let target_chunks = (share as u64).saturating_mul(4).max(4);
        let chunk_size = total
            .div_ceil(target_chunks)
            .clamp(MIN_CHUNK_BYTES, MAX_CHUNK_BYTES);
        let mut queue = VecDeque::new();
        let mut offset = 0u64;
        while offset < total {
            let end = (offset + chunk_size - 1).min(total - 1);
            queue.push_back(RangeChunk { start: offset, end });
            offset = end + 1;
        }
        let worker_count = workers.min(queue.len()).max(1);
        let chunks = Arc::new(Mutex::new(queue));
        let received_total = Arc::new(AtomicU64::new(0));
        let retry_packed = Arc::new(AtomicU64::new(0));
        let retry_notify = Arc::new(Notify::new());
        let worker_cancel = CancelSignal::new();
        on_bytes(0, Some(total));

        let mut join_set: JoinSet<std::result::Result<(), ParallelErr>> = JoinSet::new();
        for _ in 0..worker_count {
            let queue = Arc::clone(&chunks);
            let url = url.clone();
            let dest = dest.to_path_buf();
            let cancel = worker_cancel.clone();
            let received = Arc::clone(&received_total);
            let retry_state = Arc::clone(&retry_packed);
            let retry_wake = Arc::clone(&retry_notify);
            let http = self.http.clone();
            let is_allowed = Arc::clone(&self.is_allowed);
            let limiter = Arc::clone(&self.limiter);
            let retry_base = self.retry_base_delay;
            join_set.spawn(async move {
                run_range_worker(
                    &http,
                    &*is_allowed,
                    &limiter,
                    retry_base,
                    &url,
                    &dest,
                    &queue,
                    &cancel,
                    &received,
                    &retry_state,
                    &retry_wake,
                )
                .await
            });
        }

        let mut tick = tokio::time::interval(Duration::from_millis(100));
        let mut last_retry = 0u64;
        let mut first_err: Option<ParallelErr> = None;
        let mut flush_retry = || {
            let packed = retry_packed.load(Ordering::Relaxed);
            if packed != 0 && packed != last_retry {
                last_retry = packed;
                on_retry((packed >> 32) as u32, packed as u32);
            }
        };

        while !join_set.is_empty() {
            tokio::select! {
                _ = cancel.wait_cancelled() => {
                    worker_cancel.cancel();
                    join_set.abort_all();
                    return Err(ParallelErr::Cancelled);
                }
                _ = retry_notify.notified() => {
                    flush_retry();
                }
                joined = join_set.join_next() => {
                    flush_retry();
                    match joined {
                        Some(Ok(Ok(()))) => {}
                        Some(Ok(Err(err))) => {
                            worker_cancel.cancel();
                            if first_err.is_none() {
                                first_err = Some(err);
                            }
                        }
                        Some(Err(join_err)) => {
                            worker_cancel.cancel();
                            if first_err.is_none() {
                                first_err = Some(ParallelErr::Fatal(join_err.into()));
                            }
                        }
                        None => break,
                    }
                }
                _ = tick.tick() => {
                    if cancel.is_cancelled() {
                        worker_cancel.cancel();
                        join_set.abort_all();
                        return Err(ParallelErr::Cancelled);
                    }
                    flush_retry();
                    on_bytes(received_total.load(Ordering::Relaxed), Some(total));
                }
            }
        }
        flush_retry();

        if cancel.is_cancelled() {
            return Err(ParallelErr::Cancelled);
        }
        if let Some(err) = first_err {
            return Err(err);
        }

        on_bytes(total, Some(total));
        let md5 = if compute_md5 {
            Some(
                compute_file_md5(dest, cancel)
                    .await
                    .map_err(ParallelErr::from_anyhow)?,
            )
        } else {
            None
        };
        Ok(SaveResult {
            bytes_written: total,
            md5,
        })
    }

    async fn save_single(
        &self,
        url: &Url,
        dest: &Path,
        options: &SaveOptions,
        cancel: &CancelSignal,
        on_bytes: &(dyn Fn(u64, Option<u64>) + Send + Sync),
        on_retry: &(dyn Fn(u32, u32) + Send + Sync),
    ) -> Result<SaveResult> {
        let form = options.form.as_deref();
        let can_resume = options.allow_resume && form.is_none();
        let read_timeout = if can_resume {
            STALL_TIMEOUT
        } else {
            READ_TIMEOUT
        };
        let max_attempts = if can_resume {
            MAX_FILE_ATTEMPTS
        } else {
            MAX_ATTEMPTS
        };
        let furthest = &AtomicU64::new(0);
        self.with_retry(url, max_attempts, cancel, on_retry, |is_last| async move {
            let existing = if can_resume {
                std::fs::metadata(dest).map(|m| m.len()).unwrap_or(0)
            } else {
                0
            };
            let range_header = (existing > 0).then(|| format!("bytes={existing}-"));
            let (mut response, active_host, _permit) = self
                .send_request(
                    url,
                    form.map(RequestBody::Form),
                    range_header.as_deref(),
                    true,
                    cancel,
                )
                .await?;
            let status = response.status();

            if status != StatusCode::OK && status != StatusCode::PARTIAL_CONTENT {
                let retry_after = parse_retry_after(&response);
                let _ = response.bytes().await;
                if !is_last && is_busy(status) {
                    return Err(AttemptErr::Busy {
                        status,
                        retry_after,
                        host: active_host,
                    });
                }
                return Err(AttemptErr::Fatal(
                    DownloadError(status_message(status)).into(),
                ));
            }

            let is_resumed = status == StatusCode::PARTIAL_CONTENT && existing > 0;
            let total_size = if is_resumed {
                parse_content_range_total(&response)
                    .or_else(|| response.content_length().map(|len| len + existing))
                    .or(options.known_size)
            } else {
                response.content_length().or(options.known_size)
            };

            let file = if is_resumed {
                OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(dest)
                    .map_err(AttemptErr::Fs)?
            } else {
                File::create(dest).map_err(AttemptErr::Fs)?
            };
            let mut writer = BufWriter::with_capacity(WRITE_BUF_SIZE, file);
            let mut hasher = (options.compute_md5 && !is_resumed).then(Md5::new);
            let mut received = if is_resumed { existing } else { 0 };
            on_bytes(received, total_size);

            loop {
                let chunk = cancel
                    .run_cancellable(async {
                        timeout(read_timeout, response.chunk())
                            .await
                            .map_err(|_| anyhow::anyhow!("Timed out reading stream"))?
                            .map_err(Into::into)
                    })
                    .await
                    .map_err(|err| {
                        let previous = furthest.fetch_max(received, Ordering::Relaxed);
                        let has_progress = received >= previous + MIN_PROGRESS_BYTES;
                        AttemptErr::classify(err).with_progress(can_resume && has_progress)
                    })?;
                let Some(bytes) = chunk else {
                    break;
                };
                writer.write_all(&bytes).map_err(AttemptErr::Fs)?;
                if let Some(h) = hasher.as_mut() {
                    h.update(&bytes);
                }
                received = received.saturating_add(bytes.len() as u64);
                on_bytes(received, total_size);
            }
            writer.flush().map_err(AttemptErr::Fs)?;
            drop(writer);
            if let Some(host) = active_host.as_deref() {
                self.limiter.on_success(host);
            }

            let md5 = match (options.compute_md5, hasher) {
                (false, _) => None,
                (true, Some(h)) => Some(crate::report::checksum::hex_lower(&h.finalize())),
                (true, None) => Some(
                    compute_file_md5(dest, cancel)
                        .await
                        .map_err(AttemptErr::classify)?,
                ),
            };
            Ok(SaveResult {
                bytes_written: received,
                md5,
            })
        })
        .await
    }

    async fn with_retry<T, F, Fut>(
        &self,
        url: &Url,
        max_attempts: u32,
        cancel: &CancelSignal,
        on_retry: &(dyn Fn(u32, u32) + Send + Sync),
        mut attempt: F,
    ) -> Result<T>
    where
        F: FnMut(bool) -> Fut,
        Fut: std::future::Future<Output = std::result::Result<T, AttemptErr>>,
    {
        let mut count = 0;
        loop {
            count += 1;
            cancel.throw_if_cancelled()?;
            let is_last = count >= max_attempts;
            match attempt(is_last).await {
                Ok(val) => return Ok(val),
                Err(AttemptErr::Cancelled) => return Err(DownloadCancelled.into()),
                Err(AttemptErr::Fatal(err)) => return Err(err),
                Err(AttemptErr::Fs(err)) => {
                    cancel.throw_if_cancelled()?;
                    return Err(
                        DownloadError(format!("Could not save the download ({err}).")).into(),
                    );
                }
                Err(AttemptErr::Busy {
                    status,
                    retry_after,
                    host,
                }) => {
                    let delay = jittered_backoff(self.retry_base_delay, count, retry_after);
                    if let Some(h) = host.as_deref().or_else(|| url.host_str()) {
                        self.limiter.on_throttled(h, delay);
                    }
                    if is_last {
                        return Err(DownloadError(status_message(status)).into());
                    }
                    on_retry(count + 1, max_attempts);
                    cancel.wait(delay).await?;
                }
                Err(AttemptErr::Interrupted) => {
                    // Only attempts in a row without progress count.
                    count = 0;
                    on_retry(1, max_attempts);
                    cancel.wait(resume_delay(self.retry_base_delay)).await?;
                }
                Err(AttemptErr::Transient(msg)) => {
                    if let Some(h) = url.host_str() {
                        self.limiter.on_transient_error(h);
                    }
                    if is_last {
                        return Err(DownloadError(msg).into());
                    }
                    let delay = jittered_backoff(self.retry_base_delay, count, None);
                    on_retry(count + 1, max_attempts);
                    cancel.wait(delay).await?;
                }
            }
        }
    }

    async fn send_request(
        &self,
        start: &Url,
        body: Option<RequestBody<'_>>,
        range: Option<&str>,
        apply_throttle: bool,
        cancel: &CancelSignal,
    ) -> std::result::Result<(reqwest::Response, Option<String>, Option<HostPermit>), AttemptErr>
    {
        let mut url = start.clone();
        let mut send_body = body;
        for _ in 0..=MAX_REDIRECTS {
            if !(self.is_allowed)(&url) {
                return Err(AttemptErr::Fatal(
                    DownloadError("The database gave an unsafe address.".to_string()).into(),
                ));
            }
            let host = url.host_str().map(str::to_string);
            let permit = if let Some(h) = host.as_deref() {
                let p = self
                    .limiter
                    .acquire(h, cancel)
                    .await
                    .map_err(AttemptErr::classify)?;
                if apply_throttle {
                    self.limiter
                        .pace(h, cancel)
                        .await
                        .map_err(AttemptErr::classify)?;
                }
                Some(p)
            } else {
                None
            };
            cancel.throw_if_cancelled().map_err(AttemptErr::classify)?;

            let mut req = match send_body {
                Some(RequestBody::Form(pairs)) => self.http.post(url.clone()).form(pairs),
                Some(RequestBody::Json(json)) => self
                    .http
                    .post(url.clone())
                    .header(CONTENT_TYPE, "application/json")
                    .body(json.to_string()),
                None => self.http.get(url.clone()),
            };
            if let Some(range_val) = range {
                req = req.header(RANGE, range_val);
            }
            let response = cancel
                .run_cancellable(async {
                    timeout(RESPONSE_TIMEOUT, req.send())
                        .await
                        .map_err(|_| anyhow::anyhow!("Timed out waiting for response"))?
                        .map_err(Into::into)
                })
                .await
                .map_err(AttemptErr::classify)?;

            if response.status().is_redirection()
                && let Some(loc) = response
                    .headers()
                    .get(LOCATION)
                    .and_then(|v| v.to_str().ok())
            {
                let next_url = url.join(loc).map_err(|_| {
                    AttemptErr::Fatal(
                        DownloadError("The database gave an unsafe address.".to_string()).into(),
                    )
                })?;
                if response.status() == StatusCode::SEE_OTHER {
                    send_body = None;
                }
                let _ = response.bytes().await;
                drop(permit);
                url = next_url;
                continue;
            }
            return Ok((response, host, permit));
        }
        Err(AttemptErr::Fatal(
            DownloadError("The database redirected too many times.".to_string()).into(),
        ))
    }

    async fn send_head(
        &self,
        start: &Url,
        cancel: &CancelSignal,
    ) -> std::result::Result<reqwest::Response, AttemptErr> {
        let mut url = start.clone();
        for _ in 0..=MAX_REDIRECTS {
            if !(self.is_allowed)(&url) {
                return Err(AttemptErr::Fatal(
                    DownloadError("The database gave an unsafe address.".to_string()).into(),
                ));
            }
            let permit = if let Some(host) = url.host_str() {
                let p = self
                    .limiter
                    .acquire(host, cancel)
                    .await
                    .map_err(AttemptErr::classify)?;
                self.limiter
                    .pace(host, cancel)
                    .await
                    .map_err(AttemptErr::classify)?;
                Some(p)
            } else {
                None
            };
            let response = cancel
                .run_cancellable(async {
                    timeout(CONNECT_TIMEOUT, self.http.head(url.clone()).send())
                        .await
                        .map_err(|_| anyhow::anyhow!("Timed out probing file size"))?
                        .map_err(Into::into)
                })
                .await
                .map_err(AttemptErr::classify)?;
            if response.status().is_redirection()
                && let Some(loc) = response
                    .headers()
                    .get(LOCATION)
                    .and_then(|v| v.to_str().ok())
            {
                let next_url = url.join(loc).map_err(|_| {
                    AttemptErr::Fatal(
                        DownloadError("The database gave an unsafe address.".to_string()).into(),
                    )
                })?;
                drop(permit);
                url = next_url;
                continue;
            }
            return Ok(response);
        }
        Err(AttemptErr::Fatal(
            DownloadError("The database redirected too many times.".to_string()).into(),
        ))
    }
}

/// Computes lowercase hex MD5 of `path` on a blocking thread with cancellation checks.
pub async fn compute_file_md5(path: &Path, cancel: &CancelSignal) -> Result<String> {
    let path = path.to_path_buf();
    let cancel = cancel.clone();
    tokio::task::spawn_blocking(move || {
        let mut file = File::open(&path)?;
        let mut hasher = Md5::new();
        let mut buf = vec![0u8; WRITE_BUF_SIZE];
        loop {
            cancel.throw_if_cancelled()?;
            let n = file.read(&mut buf)?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
        }
        Ok(crate::report::checksum::hex_lower(&hasher.finalize()))
    })
    .await?
}

enum AttemptErr {
    Cancelled,
    Fatal(anyhow::Error),
    Fs(std::io::Error),
    Busy {
        status: StatusCode,
        retry_after: Option<Duration>,
        host: Option<String>,
    },
    /// The connection dropped after part of the file arrived.
    Interrupted,
    Transient(String),
}

impl AttemptErr {
    fn classify(err: anyhow::Error) -> Self {
        if err.downcast_ref::<DownloadCancelled>().is_some() {
            return Self::Cancelled;
        }
        if err.downcast_ref::<DownloadError>().is_some() {
            return Self::Fatal(err);
        }
        let text = err.to_string();
        if text.contains("Timed out") {
            return Self::Transient("The database took too long to answer.".to_string());
        }
        if let Some(req_err) = err.downcast_ref::<reqwest::Error>() {
            if req_err.is_timeout() {
                return Self::Transient("The database took too long to answer.".to_string());
            }
            if req_err.is_connect() {
                return Self::Transient(
                    "Could not connect. Check your internet connection.".to_string(),
                );
            }
        }
        Self::Transient("The connection was interrupted. Try again.".to_string())
    }

    fn with_progress(self, has_progress: bool) -> Self {
        match self {
            Self::Transient(_) if has_progress => Self::Interrupted,
            other => other,
        }
    }
}

/// Short wait before resuming a transfer that was working.
fn resume_delay(retry_base: Duration) -> Duration {
    jittered_backoff(retry_base / 8, 1, None)
}

fn is_busy(status: StatusCode) -> bool {
    status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error()
}

fn status_message(status: StatusCode) -> String {
    if status == StatusCode::NOT_FOUND {
        "Not found in the database.".to_string()
    } else if is_busy(status) {
        "The database is busy. Try again later.".to_string()
    } else {
        format!("The database refused the request ({}).", status.as_u16())
    }
}

fn parse_retry_after(response: &reqwest::Response) -> Option<Duration> {
    let val = response.headers().get(RETRY_AFTER)?.to_str().ok()?;
    parse_retry_after_value(val)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use tempfile::TempDir;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    fn test_client() -> ArchiveClient {
        ArchiveClient::with_validator(
            false,
            Arc::new(|u| u.host_str() == Some("127.0.0.1")),
            Duration::from_millis(10),
        )
        .unwrap()
    }

    #[tokio::test]
    async fn test_range_resume_and_md5() {
        let payload: Vec<u8> = (0..120_000).map(|i| (i % 251) as u8).collect();
        let expected_md5 = crate::report::checksum::hex_lower(&Md5::digest(&payload));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_srv = Arc::clone(&calls);
        let payload_srv = payload.clone();

        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let c = calls_srv.fetch_add(1, Ordering::SeqCst);
                let data = payload_srv.clone();
                tokio::spawn(async move {
                    let mut buf = [0u8; 2048];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    if c == 0 {
                        let half = data.len() / 2;
                        let hdr = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            data.len()
                        );
                        let _ = sock.write_all(hdr.as_bytes()).await;
                        let _ = sock.write_all(&data[..half]).await;
                        let _ = sock.shutdown().await;
                    } else if let Some(line) = req
                        .lines()
                        .find(|l| l.to_ascii_lowercase().starts_with("range:"))
                    {
                        let start: usize = line
                            .split('=')
                            .nth(1)
                            .unwrap()
                            .trim_end_matches('-')
                            .trim()
                            .parse()
                            .unwrap();
                        let slice = &data[start..];
                        let hdr = format!(
                            "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {}-{}/{}\r\nConnection: close\r\n\r\n",
                            slice.len(),
                            start,
                            data.len() - 1,
                            data.len()
                        );
                        let _ = sock.write_all(hdr.as_bytes()).await;
                        let _ = sock.write_all(slice).await;
                    }
                });
            }
        });

        let dir = TempDir::new().unwrap();
        let dest = dir.path().join("resumed.bin");
        let url = Url::parse(&format!("http://127.0.0.1:{}/file", addr.port())).unwrap();
        let retries = Arc::new(AtomicUsize::new(0));
        let retries_cb = Arc::clone(&retries);
        let res = test_client()
            .save_file(
                &url,
                &dest,
                &SaveOptions {
                    allow_resume: true,
                    compute_md5: true,
                    ..Default::default()
                },
                &CancelSignal::new(),
                &|_, _| {},
                &move |_, _| {
                    retries_cb.fetch_add(1, Ordering::SeqCst);
                },
            )
            .await
            .unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        assert_eq!(retries.load(Ordering::SeqCst), 1);
        assert_eq!(res.bytes_written as usize, payload.len());
        assert_eq!(res.md5.as_deref(), Some(expected_md5.as_str()));
        assert_eq!(std::fs::read(&dest).unwrap(), payload);
    }

    #[tokio::test]
    async fn test_parallel_four_ranges_download() {
        let payload: Vec<u8> = (0..9_000_000).map(|i| (i % 241) as u8).collect();
        let expected_md5 = crate::report::checksum::hex_lower(&Md5::digest(&payload));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let range_gets = Arc::new(AtomicUsize::new(0));
        let range_gets_srv = Arc::clone(&range_gets);
        let payload_srv = Arc::new(payload.clone());

        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let gets = Arc::clone(&range_gets_srv);
                let data = Arc::clone(&payload_srv);
                tokio::spawn(async move {
                    let mut buf = [0u8; 2048];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    if req.starts_with("HEAD ") {
                        let hdr = format!(
                            "HTTP/1.1 200 OK\r\nAccept-Ranges: bytes\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            data.len()
                        );
                        let _ = sock.write_all(hdr.as_bytes()).await;
                        return;
                    }
                    if let Some(line) = req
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
        let dest = dir.path().join("parallel.bin");
        let url = Url::parse(&format!("http://127.0.0.1:{}/big.fastq.gz", addr.port())).unwrap();
        let res = test_client()
            .save_file(
                &url,
                &dest,
                &SaveOptions {
                    allow_resume: true,
                    allow_parallel_ranges: true,
                    compute_md5: true,
                    ..Default::default()
                },
                &CancelSignal::new(),
                &|_, _| {},
                &|_, _| {},
            )
            .await
            .unwrap();
        assert!(range_gets.load(Ordering::SeqCst) >= 3);
        assert_eq!(res.md5.as_deref(), Some(expected_md5.as_str()));
        assert_eq!(std::fs::read(&dest).unwrap(), payload);
    }

    #[tokio::test]
    async fn test_work_stealing_recovers_mid_chunk_failure() {
        let payload: Vec<u8> = (0..9_000_000).map(|i| (i % 199) as u8).collect();
        let expected_md5 = crate::report::checksum::hex_lower(&Md5::digest(&payload));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let range_gets = Arc::new(AtomicUsize::new(0));
        let range_gets_srv = Arc::clone(&range_gets);
        let payload_srv = Arc::new(payload.clone());

        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let gets = Arc::clone(&range_gets_srv);
                let data = Arc::clone(&payload_srv);
                tokio::spawn(async move {
                    let mut buf = [0u8; 2048];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    if req.starts_with("HEAD ") {
                        let hdr = format!(
                            "HTTP/1.1 200 OK\r\nAccept-Ranges: bytes\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            data.len()
                        );
                        let _ = sock.write_all(hdr.as_bytes()).await;
                        return;
                    }
                    if let Some(line) = req
                        .lines()
                        .find(|l| l.to_ascii_lowercase().starts_with("range:"))
                    {
                        let n_req = gets.fetch_add(1, Ordering::SeqCst);
                        let spec = line.split('=').nth(1).unwrap().trim();
                        let mut parts = spec.split('-');
                        let start: usize = parts.next().unwrap().parse().unwrap();
                        let end: usize = parts.next().unwrap().parse().unwrap();
                        let slice = &data[start..=end];
                        // Truncate the very first chunk GET mid-stream to force offset resume.
                        let send_slice = if n_req == 0 {
                            &slice[..slice.len() / 2]
                        } else {
                            slice
                        };
                        let hdr = format!(
                            "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {}-{}/{}\r\nConnection: close\r\n\r\n",
                            slice.len(),
                            start,
                            end,
                            data.len()
                        );
                        let _ = sock.write_all(hdr.as_bytes()).await;
                        let _ = sock.write_all(send_slice).await;
                    }
                });
            }
        });

        let dir = TempDir::new().unwrap();
        let dest = dir.path().join("recovered.bin");
        let url = Url::parse(&format!("http://127.0.0.1:{}/big.fastq.gz", addr.port())).unwrap();
        let retries = Arc::new(AtomicUsize::new(0));
        let retries_cb = Arc::clone(&retries);
        let res = test_client()
            .save_file(
                &url,
                &dest,
                &SaveOptions {
                    allow_resume: true,
                    allow_parallel_ranges: true,
                    compute_md5: true,
                    ..Default::default()
                },
                &CancelSignal::new(),
                &|_, _| {},
                &move |_, _| {
                    retries_cb.fetch_add(1, Ordering::SeqCst);
                },
            )
            .await
            .unwrap();
        assert!(range_gets.load(Ordering::SeqCst) >= 4);
        assert!(retries.load(Ordering::SeqCst) >= 1);
        assert_eq!(res.md5.as_deref(), Some(expected_md5.as_str()));
        assert_eq!(std::fs::read(&dest).unwrap(), payload);
    }

    #[tokio::test]
    async fn test_single_worker_skips_head_probe() {
        let payload = vec![b'A'; 128];
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let head_calls = Arc::new(AtomicUsize::new(0));
        let head_srv = Arc::clone(&head_calls);
        let payload_srv = Arc::new(payload.clone());

        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let heads = Arc::clone(&head_srv);
                let data = Arc::clone(&payload_srv);
                tokio::spawn(async move {
                    let mut buf = [0u8; 2048];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    if req.starts_with("HEAD ") {
                        heads.fetch_add(1, Ordering::SeqCst);
                    }
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        data.len()
                    );
                    let _ = sock.write_all(hdr.as_bytes()).await;
                    let _ = sock.write_all(&data).await;
                });
            }
        });

        let dir = TempDir::new().unwrap();
        let dest = dir.path().join("single.bin");
        let url = Url::parse(&format!("http://127.0.0.1:{}/small.fastq.gz", addr.port())).unwrap();
        let res = test_client()
            .save_file(
                &url,
                &dest,
                &SaveOptions {
                    allow_resume: true,
                    allow_parallel_ranges: true,
                    concurrent_files: 8,
                    ..Default::default()
                },
                &CancelSignal::new(),
                &|_, _| {},
                &|_, _| {},
            )
            .await
            .unwrap();
        assert_eq!(head_calls.load(Ordering::SeqCst), 0);
        assert_eq!(res.bytes_written as usize, payload.len());
    }

    #[tokio::test]
    async fn test_retry_after_and_keep_alive_reuse() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let connections = Arc::new(AtomicUsize::new(0));
        let connections_srv = Arc::clone(&connections);
        let requests = Arc::new(AtomicUsize::new(0));
        let requests_srv = Arc::clone(&requests);

        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                connections_srv.fetch_add(1, Ordering::SeqCst);
                let reqs = Arc::clone(&requests_srv);
                tokio::spawn(async move {
                    let mut buf = [0u8; 2048];
                    while let Ok(n) = sock.read(&mut buf).await {
                        if n == 0 {
                            break;
                        }
                        let num = reqs.fetch_add(1, Ordering::SeqCst);
                        if num == 0 {
                            let resp = "HTTP/1.1 429 Too Many Requests\r\nRetry-After: 0\r\nContent-Length: 4\r\n\r\nbusy";
                            let _ = sock.write_all(resp.as_bytes()).await;
                        } else {
                            let resp = "HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok";
                            let _ = sock.write_all(resp.as_bytes()).await;
                        }
                    }
                });
            }
        });

        let client = test_client();
        let url = Url::parse(&format!("http://127.0.0.1:{}/ping", addr.port())).unwrap();
        let retries = Arc::new(AtomicUsize::new(0));
        let retries_cb = Arc::clone(&retries);
        let (status, body) = client
            .read_text(&url, None, &CancelSignal::new(), &move |_, _| {
                retries_cb.fetch_add(1, Ordering::SeqCst);
            })
            .await
            .unwrap();
        assert_eq!(status, 200);
        assert_eq!(body, "ok");
        assert_eq!(retries.load(Ordering::SeqCst), 1);

        let (status2, body2) = client
            .read_text(&url, None, &CancelSignal::new(), &|_, _| {})
            .await
            .unwrap();
        assert_eq!((status2, body2.as_str()), (200, "ok"));
        assert_eq!(connections.load(Ordering::SeqCst), 1);
        assert_eq!(requests.load(Ordering::SeqCst), 3);
    }

    fn requested_range(request: &str, len: usize) -> (usize, usize) {
        request
            .lines()
            .find_map(|line| line.strip_prefix("range: bytes="))
            .map_or((0, len - 1), |range| {
                let (start, end) = range.trim().split_once('-').unwrap();
                (start.parse().unwrap(), end.parse().unwrap_or(len - 1))
            })
    }

    /// Serves `payload` slowly, but drops the first `refusals` requests for its first part.
    async fn refusing_server(payload: Vec<u8>, refusals: usize) -> (Url, Arc<AtomicUsize>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let refused = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&refused);
        let payload = Arc::new(payload);
        tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                let data = Arc::clone(&payload);
                let count = Arc::clone(&counter);
                tokio::spawn(async move {
                    let mut buf = [0u8; 2048];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    let request = String::from_utf8_lossy(&buf[..n]).to_ascii_lowercase();
                    let (start, end) = requested_range(&request, data.len());
                    if start == 0 && count.load(Ordering::SeqCst) < refusals {
                        count.fetch_add(1, Ordering::SeqCst);
                        return;
                    }
                    let header = format!(
                        "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {start}-{end}/{}\r\nConnection: close\r\n\r\n",
                        end - start + 1,
                        data.len()
                    );
                    let _ = sock.write_all(header.as_bytes()).await;
                    for piece in data[start..=end].chunks(20_000) {
                        let _ = sock.write_all(piece).await;
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    }
                });
            }
        });
        let url = Url::parse(&format!("http://127.0.0.1:{}/reads.fastq.gz", addr.port())).unwrap();
        (url, refused)
    }

    /// Serves `payload`, but drops the first `drops` transfers after `sent` bytes.
    async fn dropping_server(
        payload: Vec<u8>,
        drops: usize,
        sent: usize,
    ) -> (Url, Arc<AtomicUsize>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let requests = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&requests);
        let payload = Arc::new(payload);
        tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                let data = Arc::clone(&payload);
                let count = Arc::clone(&counter);
                tokio::spawn(async move {
                    let mut buf = [0u8; 2048];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    let request = String::from_utf8_lossy(&buf[..n]).to_ascii_lowercase();
                    assert!(!request.starts_with("head "), "No size check is needed");
                    let (start, end) = requested_range(&request, data.len());
                    let body = &data[start..=end];
                    let is_dropped = count.fetch_add(1, Ordering::SeqCst) < drops;
                    let body_len = if is_dropped {
                        sent.min(body.len())
                    } else {
                        body.len()
                    };
                    let status = if request.contains("range: ") {
                        "206 Partial Content"
                    } else {
                        "200 OK"
                    };
                    let header = format!(
                        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nContent-Range: bytes {start}-{end}/{}\r\nConnection: close\r\n\r\n",
                        body.len(),
                        data.len()
                    );
                    let _ = sock.write_all(header.as_bytes()).await;
                    let _ = sock.write_all(&body[..body_len]).await;
                });
            }
        });
        let url = Url::parse(&format!("http://127.0.0.1:{}/reads.fastq.gz", addr.port())).unwrap();
        (url, requests)
    }

    async fn save_resumable(url: &Url, dest: &Path, size: usize) -> Result<SaveResult> {
        test_client()
            .save_file(
                url,
                dest,
                &SaveOptions {
                    allow_resume: true,
                    allow_parallel_ranges: true,
                    known_size: Some(size as u64),
                    compute_md5: true,
                    concurrent_files: 8,
                    ..Default::default()
                },
                &CancelSignal::new(),
                &|_, _| {},
                &|_, _| {},
            )
            .await
    }

    #[tokio::test]
    async fn test_transfers_with_progress_outlast_the_retry_limit() {
        let dir = TempDir::new().unwrap();
        let dest = dir.path().join("reads.fastq.gz");
        // A single stream, then parts of a larger file.
        for size in [1_000_000, 9_000_000] {
            let payload: Vec<u8> = (0..size).map(|i| (i % 199) as u8).collect();
            let drops = 3 * MAX_FILE_ATTEMPTS as usize;
            let (url, requests) = dropping_server(payload.clone(), drops, 40_000).await;
            let _ = std::fs::remove_file(&dest);
            let saved = save_resumable(&url, &dest, size).await.unwrap();
            let md5 = crate::report::checksum::hex_lower(&Md5::digest(&payload));
            assert_eq!(saved.md5, Some(md5));
            assert!(requests.load(Ordering::SeqCst) > drops);
        }
    }

    #[tokio::test]
    async fn test_transfers_without_progress_stop() {
        let dir = TempDir::new().unwrap();
        let dest = dir.path().join("reads.fastq.gz");
        let (url, requests) = dropping_server(vec![b'A'; 100_000], usize::MAX, 0).await;
        assert!(save_resumable(&url, &dest, 100_000).await.is_err());
        assert_eq!(requests.load(Ordering::SeqCst), MAX_FILE_ATTEMPTS as usize);
    }

    #[tokio::test]
    async fn test_refused_part_waits_while_others_progress() {
        let dir = TempDir::new().unwrap();
        let dest = dir.path().join("reads.fastq.gz");
        let size = 12_000_000;
        let payload: Vec<u8> = (0..size).map(|i| (i % 199) as u8).collect();
        let refusals = 2 * MAX_FILE_ATTEMPTS as usize;
        let (url, refused) = refusing_server(payload.clone(), refusals).await;
        let saved = save_resumable(&url, &dest, size).await.unwrap();
        let md5 = crate::report::checksum::hex_lower(&Md5::digest(&payload));
        assert_eq!(saved.md5, Some(md5));
        assert_eq!(refused.load(Ordering::SeqCst), refusals);
    }

    #[tokio::test]
    async fn test_refused_part_stops_after_others_finish() {
        let dir = TempDir::new().unwrap();
        let dest = dir.path().join("reads.fastq.gz");
        let size = 9_000_000;
        let (url, refused) = refusing_server(vec![b'A'; size], usize::MAX).await;
        assert!(save_resumable(&url, &dest, size).await.is_err());
        assert!(refused.load(Ordering::SeqCst) > MAX_FILE_ATTEMPTS as usize);
    }

    #[test]
    fn test_figshare_storage_is_allowed() {
        let is_allowed = |url: &str| is_archive_url(&Url::parse(url).unwrap());
        for url in [
            "https://ndownloader.figshare.com/files/1",
            "https://abc.r2.cloudflarestorage.com/figshare-com-storage/1/a.tre?X-Amz=1",
            "https://s3-eu-west-1.amazonaws.com/pstorage-tf-1/1/a.tre",
        ] {
            assert!(is_allowed(url), "{url}");
        }
        for url in [
            "http://ndownloader.figshare.com/files/1",
            "https://abc.r2.cloudflarestorage.com/other/a.tre",
            "https://r2.cloudflarestorage.com.example.org/figshare-com-storage/a.tre",
            "https://s3-eu-west-1.amazonaws.com/other/pstorage-tf/a.tre",
            "https://figshare.com.example.org/files/1",
        ] {
            assert!(!is_allowed(url), "{url}");
        }
    }
}
