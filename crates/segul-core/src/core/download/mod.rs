//! Downloads sequences, reads, alignments, and trees from public databases.

pub mod assembly;
pub mod client;
pub mod dataset;
pub mod fasta;
mod genes;
pub mod job;
pub mod limiter;
pub mod lookup;
pub mod maf;
pub(crate) mod report;
pub mod task;
#[cfg(test)]
mod test_server;
pub mod types;

pub use client::{ArchiveClient, CancelSignal};
pub use dataset::{
    Dataset, DatasetDownload, DatasetFile, DatasetFinder, DatasetPage, DatasetQuery, FileKind,
};
pub use job::DownloadJob;
pub use limiter::{ConcurrencyProfile, HostLimiter};
pub use lookup::{PageCursor, RecordFinder, RecordPage, RecordQuery};
pub use maf::{MafAlignment, MafDownload, MafFile, find_maf_alignments};
pub use task::{
    AccessionDownload, ConsoleProgress, DownloadOutcome, is_cancelled, parse_accessions,
};
pub use types::{
    Citation, CompletedDownload, DatabaseSource, DownloadCancelled, DownloadConfig,
    DownloadContent, DownloadError, DownloadFailure, DownloadOptions, DownloadProgress,
    DownloadProgressReporter, DownloadRecord, DownloadReport, DownloadStage, RecordDownloadStatus,
    RemoteFile, SequenceGrouping, SequenceNaming,
};
