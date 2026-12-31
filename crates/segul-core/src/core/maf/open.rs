//! Track which loci can be written while a MAF file is still being read.
use std::{
    collections::{HashMap, HashSet},
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
};

use super::locus::LocusPiece;

// Loci written together.
const BATCH_LOCI: usize = 1024;
const BATCH_BYTES: usize = 16 * 1024 * 1024;

/// Regions taken by each file. A region with blocks in several files, or with
/// blocks that are out of order, is marked as repeated.
pub(crate) struct RegionClaims {
    // The file index plus one. Zero is not claimed yet.
    owners: Vec<AtomicUsize>,
    repeated: Vec<AtomicBool>,
}

impl RegionClaims {
    pub(crate) fn new(regions: usize) -> Self {
        Self {
            owners: (0..regions).map(|_| AtomicUsize::new(0)).collect(),
            repeated: (0..regions).map(|_| AtomicBool::new(false)).collect(),
        }
    }

    /// Whether the file owns the region. Marks the region when another file does.
    pub(crate) fn claim(&self, id: usize, file_idx: usize) -> bool {
        let file = file_idx + 1;
        let claimed =
            self.owners[id].compare_exchange(0, file, Ordering::Relaxed, Ordering::Relaxed);
        let is_owner = claimed.map_or_else(|owner| owner == file, |_| true);
        if !is_owner {
            self.repeat(id);
        }
        is_owner
    }

    pub(crate) fn repeat(&self, id: usize) {
        self.repeated[id].store(true, Ordering::Relaxed);
    }

    pub(crate) fn is_repeated(&self, id: usize) -> bool {
        self.repeated[id].load(Ordering::Relaxed)
    }

    pub(crate) fn has_repeats(&self) -> bool {
        self.repeated.iter().any(|r| r.load(Ordering::Relaxed))
    }
}

/// Loci of one file that can still get more blocks, and those that are complete.
#[derive(Default)]
pub(crate) struct OpenLoci {
    chrom: String,
    // Region id -> (region end, pieces).
    open: HashMap<usize, (usize, Vec<LocusPiece>)>,
    // Where the first open region ends.
    next_end: usize,
    closed: Vec<(usize, Vec<LocusPiece>)>,
    closed_bytes: usize,
    // All regions closed so far.
    past: HashSet<usize>,
}

impl OpenLoci {
    /// Close the loci that end before a block. In a sorted file, they are complete.
    pub(crate) fn close_before(&mut self, chrom: &str, start: usize) {
        if self.chrom != chrom {
            self.close_all();
            self.chrom.clear();
            self.chrom.push_str(chrom);
        } else if !self.open.is_empty() && self.next_end <= start {
            self.close(|end| end <= start);
        }
    }

    pub(crate) fn close_all(&mut self) {
        self.close(|_| true);
    }

    /// Add a piece to a region. Returns `false` when the region is already closed.
    pub(crate) fn add(&mut self, id: usize, region_end: usize, piece: LocusPiece) -> bool {
        if self.past.contains(&id) {
            return false;
        }
        self.next_end = if self.open.is_empty() {
            region_end
        } else {
            self.next_end.min(region_end)
        };
        let (_, pieces) = self
            .open
            .entry(id)
            .or_insert_with(|| (region_end, Vec::new()));
        pieces.push(piece);
        true
    }

    /// Whether enough loci are closed to write them.
    pub(crate) fn is_batch_ready(&self) -> bool {
        self.closed.len() >= BATCH_LOCI || self.closed_bytes >= BATCH_BYTES
    }

    pub(crate) fn take_closed(&mut self) -> Vec<(usize, Vec<LocusPiece>)> {
        self.closed_bytes = 0;
        std::mem::take(&mut self.closed)
    }

    fn close(&mut self, is_past: impl Fn(usize) -> bool) {
        for (id, (_, pieces)) in self.open.extract_if(|_, (end, _)| is_past(*end)) {
            self.closed_bytes += pieces.iter().map(LocusPiece::size).sum::<usize>();
            self.past.insert(id);
            self.closed.push((id, pieces));
        }
        self.next_end = self.open.values().map(|(end, _)| *end).min().unwrap_or(0);
    }
}
