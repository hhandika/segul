//! Stops a download when the user asks.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::Result;
use tokio::sync::Notify;
use tokio::time::sleep;

use super::super::types::DownloadCancelled;

/// Cooperative cancellation signal shared across concurrent tasks.
#[derive(Debug, Clone, Default)]
pub struct CancelSignal {
    cancelled: Arc<AtomicBool>,
    notify: Arc<Notify>,
}

impl CancelSignal {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        if !self.cancelled.swap(true, Ordering::SeqCst) {
            self.notify.notify_waiters();
        }
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }

    pub fn throw_if_cancelled(&self) -> Result<()> {
        if self.is_cancelled() {
            return Err(DownloadCancelled.into());
        }
        Ok(())
    }

    pub async fn wait(&self, duration: Duration) -> Result<()> {
        if self.is_cancelled() {
            return Err(DownloadCancelled.into());
        }
        let notified = self.notify.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        if self.is_cancelled() {
            return Err(DownloadCancelled.into());
        }
        tokio::select! {
            _ = sleep(duration) => self.throw_if_cancelled(),
            _ = notified => Err(DownloadCancelled.into()),
        }
    }

    pub async fn wait_cancelled(&self) {
        loop {
            let notified = self.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.is_cancelled() {
                return;
            }
            notified.await;
        }
    }

    pub(in crate::core::download) async fn run_cancellable<T, F>(&self, fut: F) -> Result<T>
    where
        F: std::future::Future<Output = Result<T>>,
    {
        self.throw_if_cancelled()?;
        let notified = self.notify.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        self.throw_if_cancelled()?;
        tokio::select! {
            res = fut => {
                self.throw_if_cancelled()?;
                res
            }
            _ = notified => Err(DownloadCancelled.into()),
        }
    }
}
