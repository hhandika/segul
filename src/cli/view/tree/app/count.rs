//! Counts the trees of a large file in the background.

use std::path::Path;
use std::sync::mpsc::{self, Receiver};
use std::thread;

use segul_core::core::tree::view::count_trees;
use segul_core::parser::tree::TreeFmt;

use super::App;

impl<'a> App<'a> {
    /// Whether trees in the file are still being counted.
    pub(in crate::cli::view::tree) fn is_counting(&self) -> bool {
        self.counter.is_some()
    }

    /// Picks up the tree count and timescale update when they finish.
    pub(in crate::cli::view::tree) fn poll_count(&mut self) {
        if let Some(note) = self.timescale.poll_update() {
            self.message = Some(note);
        }
        poll_counter(&mut self.counter, &mut self.tree_count);
        if let Some(compare) = &mut self.compare {
            let other = &mut compare.other;
            poll_counter(&mut other.counter, &mut other.tree_count);
        }
    }

    // Counts trees on another thread, so large files open at once.
    pub(super) fn count_trees(&mut self) {
        self.tree_count = None;
        self.counter = Some(spawn_count(self.path(), self.input_fmt));
    }
}

// Counts trees in `path` on another thread, so large files open at once.
pub(in crate::cli::view::tree) fn spawn_count(path: &Path, fmt: TreeFmt) -> Receiver<usize> {
    let (tx, rx) = mpsc::channel();
    let path = path.to_path_buf();
    thread::spawn(move || {
        if let Ok(count) = count_trees(&path, fmt) {
            let _ = tx.send(count);
        }
    });
    rx
}

// Picks up a tree count once it is in.
pub(super) fn poll_counter(counter: &mut Option<Receiver<usize>>, tree_count: &mut Option<usize>) {
    if let Some(rx) = counter {
        match rx.try_recv() {
            Ok(count) => {
                *tree_count = Some(count);
                *counter = None;
            }
            Err(mpsc::TryRecvError::Disconnected) => *counter = None,
            Err(mpsc::TryRecvError::Empty) => (),
        }
    }
}
