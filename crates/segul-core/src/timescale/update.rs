//! Download the latest chart release from the ICS.
//!
//! Releases are listed by the ICS chart repository on GitHub. segul only
//! contacts the GitHub API (to find the latest release) and
//! raw.githubusercontent.com (to download `chart.ttl` at that release).
//! Downloads are converted and validated before they replace the cache.
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use anyhow::{Context, Result, bail};
use reqwest::Client;

use super::Chart;
use super::chart::{ChartVersion, cached_chart, save_cached_chart};
use super::ttl::{chart_from_release_ttl, release_url};

/// Latest release of the ICS chart data.
pub const RELEASES_URL: &str =
    "https://api.github.com/repos/i-c-stratigraphy/chart/releases/latest";

/// How often automatic checks contact GitHub.
pub const CHECK_INTERVAL: Duration = Duration::from_secs(7 * 24 * 60 * 60);

const STAMP_FILE: &str = "last-check";
const TIMEOUT: Duration = Duration::from_secs(30);
// The chart file is about 0.6 MB; refuse anything far larger.
const MAX_CHART_BYTES: usize = 20 * 1024 * 1024;

/// Result of an update.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateOutcome {
    /// A newer chart was downloaded to `path`.
    Updated { release: String, path: PathBuf },
    /// The current chart is already the latest release.
    UpToDate { release: String },
}

/// The tag of the latest chart release, such as `v2026-06.9`.
pub async fn latest_release() -> Result<String> {
    let body = client()?
        .get(RELEASES_URL)
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .context("Failed contacting GitHub")?
        .error_for_status()
        .context("Failed reading the latest chart release")?
        .text()
        .await?;
    let json: serde_json::Value =
        serde_json::from_str(&body).context("Failed reading the release list")?;
    let tag = json["tag_name"]
        .as_str()
        .context("Release list has no tag name")?
        .to_string();
    ChartVersion::parse(&tag)?;
    Ok(tag)
}

/// Download, convert, and validate the chart at `release`.
pub async fn fetch_chart(release: &str) -> Result<Chart> {
    ChartVersion::parse(release)?;
    let url = release_url(release);
    let bytes = client()?
        .get(&url)
        .send()
        .await
        .context("Failed downloading the chart")?
        .error_for_status()
        .context("Failed downloading the chart")?
        .bytes()
        .await?;
    if bytes.len() > MAX_CHART_BYTES {
        bail!("Chart file is too large ({} bytes)", bytes.len());
    }
    let ttl = std::str::from_utf8(&bytes).context("Chart file is not UTF-8 text")?;
    chart_from_release_ttl(ttl, release)
}

/// Download the latest chart into `cache_dir` if it is newer than both the
/// cached and the bundled chart, or always when `force` is set.
pub async fn update_cache(cache_dir: &Path, force: bool) -> Result<UpdateOutcome> {
    let latest = latest_release().await?;
    mark_checked(cache_dir);
    let latest_version = ChartVersion::parse(&latest)?;
    let current = current_version(cache_dir);
    if !force && current.is_some_and(|v| v >= latest_version) {
        return Ok(UpdateOutcome::UpToDate { release: latest });
    }
    let chart = fetch_chart(&latest).await?;
    let path = save_cached_chart(&chart, cache_dir)?;
    Ok(UpdateOutcome::Updated {
        release: latest,
        path,
    })
}

/// [`update_cache`] for callers without an async runtime.
pub fn update_cache_blocking(cache_dir: &Path, force: bool) -> Result<UpdateOutcome> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .context("Failed starting the downloader")?
        .block_on(update_cache(cache_dir, force))
}

/// Whether an automatic check is due: never checked, or checked more than
/// [`CHECK_INTERVAL`] ago.
pub fn is_check_due(cache_dir: &Path) -> bool {
    let stamp = cache_dir.join(STAMP_FILE);
    let checked = fs::metadata(stamp).and_then(|m| m.modified());
    match checked {
        Ok(time) => SystemTime::now()
            .duration_since(time)
            .is_ok_and(|age| age >= CHECK_INTERVAL),
        Err(_) => true,
    }
}

fn mark_checked(cache_dir: &Path) {
    if fs::create_dir_all(cache_dir).is_ok() {
        let _ = fs::write(cache_dir.join(STAMP_FILE), today());
    }
}

fn current_version(cache_dir: &Path) -> Option<ChartVersion> {
    let bundled = Chart::bundled().version().ok();
    let cached = cached_chart(cache_dir)
        .ok()
        .flatten()
        .and_then(|c| c.version().ok());
    bundled.max(cached)
}

fn client() -> Result<Client> {
    Ok(crate::core::download::client::http_client_builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(TIMEOUT)
        .user_agent(concat!("segul-core/", env!("CARGO_PKG_VERSION")))
        .build()?)
}

fn today() -> String {
    chrono::Local::now().format("%Y-%m-%d").to_string()
}

#[cfg(test)]
mod test {
    use tempfile::TempDir;

    use super::*;

    #[test]
    fn test_check_due() {
        let dir = TempDir::new().unwrap();
        assert!(is_check_due(dir.path()));
        mark_checked(dir.path());
        assert!(!is_check_due(dir.path()));
    }
}
