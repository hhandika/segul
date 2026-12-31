//! Concurrent GenBank, ENA, and UCSC downloader.

pub mod assembly;
pub mod client;
pub mod fasta;
pub mod job;
pub mod limiter;
pub mod lookup;
pub mod maf;
pub mod task;
#[cfg(test)]
mod test_server;
pub mod types;

pub use client::{ArchiveClient, CancelSignal};
pub use job::DownloadJob;
pub use limiter::{ConcurrencyProfile, HostLimiter};
pub use lookup::{PageCursor, RecordFinder, RecordPage, RecordQuery};
pub use maf::{MafAlignment, MafDownload, MafFile, find_maf_alignments};
pub use task::{
    AccessionDownload, ConsoleProgress, DownloadOutcome, is_cancelled, parse_accessions,
};
pub use types::{
    CompletedDownload, DatabaseSource, DownloadCancelled, DownloadConfig, DownloadContent,
    DownloadError, DownloadFailure, DownloadOptions, DownloadProgress, DownloadProgressReporter,
    DownloadRecord, DownloadReport, DownloadStage, RecordDownloadStatus, RemoteFile,
    SequenceGrouping, SequenceNaming,
};
