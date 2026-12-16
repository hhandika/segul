//! Progress of the streams of a download job.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::super::types::{
    DownloadProgress, DownloadProgressReporter, DownloadRecord, DownloadStage, RecordDownloadStatus,
};

pub(super) struct TrackerInner {
    pub(super) total: u32,
    pub(super) done: u32,
    pub(super) completed_bytes: u64,
    pub(super) static_bytes_total: u64,
    pub(super) in_flight: HashMap<u64, (u64, Option<u64>)>,
    pub(super) stage: DownloadStage,
    pub(super) retry_attempt: Option<u32>,
    pub(super) retry_max: Option<u32>,
    pub(super) statuses: HashMap<String, RecordDownloadStatus>,
    pub(super) order: Vec<String>,
    pub(super) last_emit: Instant,
    pub(super) last_sample_at: Instant,
    pub(super) last_sample_bytes: u64,
    pub(super) ema_bps: Option<f64>,
}

pub(super) struct ProgressTracker {
    pub(super) inner: Mutex<TrackerInner>,
    pub(super) next_stream_id: AtomicU64,
    pub(super) reporter: Option<Arc<dyn DownloadProgressReporter>>,
}

impl ProgressTracker {
    pub(super) fn new(
        records: &[DownloadRecord],
        done_keys: &HashSet<String>,
        static_bytes_total: u64,
        reporter: Option<Arc<dyn DownloadProgressReporter>>,
    ) -> Self {
        let mut statuses = HashMap::new();
        let mut order = Vec::with_capacity(records.len());
        for record in records {
            let key = record.key();
            let status = if done_keys.contains(&key) {
                RecordDownloadStatus::Done
            } else {
                RecordDownloadStatus::Pending
            };
            statuses.insert(key.clone(), status);
            order.push(key);
        }
        let now = Instant::now();
        Self {
            inner: Mutex::new(TrackerInner {
                total: records.len() as u32,
                done: done_keys.len() as u32,
                completed_bytes: 0,
                static_bytes_total,
                in_flight: HashMap::new(),
                stage: DownloadStage::Connecting,
                retry_attempt: None,
                retry_max: None,
                statuses,
                order,
                last_emit: now - Duration::from_secs(1),
                last_sample_at: now,
                last_sample_bytes: 0,
                ema_bps: None,
            }),
            next_stream_id: AtomicU64::new(1),
            reporter,
        }
    }

    pub(super) fn alloc_stream(&self) -> u64 {
        self.next_stream_id.fetch_add(1, Ordering::Relaxed)
    }

    pub(super) fn update_stream(&self, id: u64, received: u64, total: Option<u64>) {
        let snapshot = {
            let mut inner = self.inner.lock().expect("Tracker lock");
            inner.in_flight.insert(id, (received, total));
            if inner.last_emit.elapsed() < Duration::from_millis(120) {
                return;
            }
            Self::build_snapshot(&mut inner)
        };
        if let Some(reporter) = self.reporter.as_ref() {
            reporter.on_progress(snapshot);
        }
    }

    pub(super) fn finish_stream(&self, id: u64) {
        let mut inner = self.inner.lock().expect("Tracker lock");
        inner.in_flight.remove(&id);
    }

    pub(super) fn add_completed_bytes(&self, bytes: u64) {
        let mut inner = self.inner.lock().expect("Tracker lock");
        inner.completed_bytes = inner.completed_bytes.saturating_add(bytes);
    }

    pub(super) fn set_stage(&self, stage: DownloadStage, attempt: Option<u32>, max: Option<u32>) {
        let snapshot = {
            let mut inner = self.inner.lock().expect("Tracker lock");
            if inner.stage == stage && inner.retry_attempt == attempt && inner.retry_max == max {
                return;
            }
            inner.stage = stage;
            inner.retry_attempt = attempt;
            inner.retry_max = max;
            Self::build_snapshot(&mut inner)
        };
        if let Some(reporter) = self.reporter.as_ref() {
            reporter.on_progress(snapshot);
        }
    }

    pub(super) fn set_status(&self, key: &str, status: RecordDownloadStatus) {
        let snapshot = {
            let mut inner = self.inner.lock().expect("Tracker lock");
            let changed = inner.statuses.get(key) != Some(&status);
            inner.statuses.insert(key.to_string(), status);
            if !changed {
                return;
            }
            Self::build_snapshot(&mut inner)
        };
        if let Some(reporter) = self.reporter.as_ref() {
            reporter.on_progress(snapshot);
        }
    }

    pub(super) fn mark_done(&self, key: &str) {
        let snapshot = {
            let mut inner = self.inner.lock().expect("Tracker lock");
            if inner.statuses.get(key) != Some(&RecordDownloadStatus::Done) {
                inner.done += 1;
            }
            inner
                .statuses
                .insert(key.to_string(), RecordDownloadStatus::Done);
            Self::build_snapshot(&mut inner)
        };
        if let Some(reporter) = self.reporter.as_ref() {
            reporter.on_progress(snapshot);
        }
    }

    pub(super) fn emit(&self) {
        let snapshot = {
            let mut inner = self.inner.lock().expect("Tracker lock");
            Self::build_snapshot(&mut inner)
        };
        if let Some(reporter) = self.reporter.as_ref() {
            reporter.on_progress(snapshot);
        }
    }

    pub(super) fn build_snapshot(inner: &mut TrackerInner) -> DownloadProgress {
        let now = Instant::now();
        inner.last_emit = now;
        let in_flight_sum: u64 = inner.in_flight.values().map(|(b, _)| *b).sum();
        let bytes = inner.completed_bytes.saturating_add(in_flight_sum);

        let bytes_total = if inner.static_bytes_total > 0 {
            inner.static_bytes_total
        } else if !inner.in_flight.is_empty() && inner.in_flight.values().all(|(_, t)| t.is_some())
        {
            inner
                .completed_bytes
                .saturating_add(inner.in_flight.values().filter_map(|(_, t)| *t).sum())
        } else {
            0
        };

        let dt = now.duration_since(inner.last_sample_at).as_secs_f64();
        if dt >= 0.5 {
            let delta = bytes.saturating_sub(inner.last_sample_bytes) as f64;
            let inst = delta / dt;
            inner.ema_bps = Some(match inner.ema_bps {
                Some(prev) => 0.3 * inst + 0.7 * prev,
                None => inst,
            });
            inner.last_sample_at = now;
            inner.last_sample_bytes = bytes;
        }

        let statuses = inner
            .order
            .iter()
            .filter_map(|k| inner.statuses.get(k).map(|&s| (k.clone(), s)))
            .collect();

        DownloadProgress {
            done: inner.done,
            total: inner.total,
            bytes,
            bytes_total,
            bytes_per_second: inner.ema_bps.map(|v| v.max(0.0) as u64),
            stage: inner.stage,
            retry_attempt: inner.retry_attempt,
            retry_max: inner.retry_max,
            statuses,
        }
    }
}

pub(super) fn spawn_heartbeat(tracker: Arc<ProgressTracker>) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_millis(500)).await;
            tracker.emit();
        }
    })
}
