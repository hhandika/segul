//! Counts the blocks of a FASTQ file on any free rayon worker.
//!
//! Workers are not tied to a file. When several files are read at once, tying
//! them could leave one file with a single worker while others wait.
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Mutex, MutexGuard, PoisonError};

use anyhow::Result;

use super::accumulate::ReadAccumulator;
use super::chunk::{Chunk, recycle};

/// Counts blocks in parallel, using `create` for new counts and `add` to
/// count one block.
pub(crate) struct BlockCounter<C, A> {
    create: C,
    add: A,
    /// Returns buffers to the reader.
    recycled: Sender<Vec<u8>>,
    /// Counts not in use. Grows to the most blocks counted at once.
    counts: Mutex<Vec<ReadAccumulator>>,
    /// First error. No new blocks are taken after it.
    error: Mutex<Option<anyhow::Error>>,
    /// Blocks handed to rayon that no worker has started.
    waiting: AtomicUsize,
}

impl<C, A> BlockCounter<C, A>
where
    C: Fn() -> ReadAccumulator + Sync,
    A: Fn(&mut ReadAccumulator, &Chunk) -> Result<()> + Sync,
{
    pub(crate) fn new(create: C, add: A, recycled: Sender<Vec<u8>>) -> Self {
        Self {
            create,
            add,
            recycled,
            counts: Mutex::new(Vec::new()),
            error: Mutex::new(None),
            waiting: AtomicUsize::new(0),
        }
    }

    /// Count every block from `blocks` and merge the counts. At most
    /// `max_waiting` blocks wait for a free worker. Past that, the calling
    /// thread counts blocks itself.
    pub(crate) fn count(
        self,
        blocks: Receiver<Chunk>,
        max_waiting: usize,
    ) -> Result<ReadAccumulator> {
        let counter = &self;
        // Leaving the loop drops `blocks`, which stops the reader.
        rayon::scope(move |scope| {
            for block in blocks {
                if lock(&counter.error).is_some() {
                    break;
                }
                if counter.waiting.load(Ordering::Relaxed) >= max_waiting {
                    counter.count_block(block);
                    continue;
                }
                counter.waiting.fetch_add(1, Ordering::Relaxed);
                scope.spawn(move |_| {
                    counter.waiting.fetch_sub(1, Ordering::Relaxed);
                    counter.count_block(block);
                });
            }
        });
        if let Some(error) = lock(&self.error).take() {
            return Err(error);
        }
        let counts = std::mem::take(&mut *lock(&self.counts));
        Ok(counts
            .into_iter()
            .reduce(|a, b| a.merge(b))
            .unwrap_or_else(&self.create))
    }

    fn count_block(&self, block: Chunk) {
        let unused = lock(&self.counts).pop();
        let mut counts = unused.unwrap_or_else(&self.create);
        match (self.add)(&mut counts, &block) {
            Ok(()) => {
                recycle(&self.recycled, block.data);
                lock(&self.counts).push(counts);
            }
            Err(error) => {
                lock(&self.error).get_or_insert(error);
            }
        }
    }
}

/// Lock without failing after a panic, which rayon passes on by itself.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
