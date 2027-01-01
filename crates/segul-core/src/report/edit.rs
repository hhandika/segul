//! Reports of edits saved from a viewer. Edits fit only the file they were
//! made to, so a rerun checks that it has the original.

use std::fmt;
use std::path::{Path, PathBuf};

use anyhow::{Context, Error, Result};

use super::checksum::Checksum;
use super::paths::{resolve_base_dir, resolve_portable_path};
use super::spec::EditedSource;
use super::{RunReport, WrittenReport, report_path};

/// A saved file, and its report. The save stands when only the report fails.
#[derive(Debug)]
pub struct SavedEdits {
    pub files: Vec<PathBuf>,
    pub report: Result<WrittenReport>,
}

/// Edits cannot be repeated without the file they were made to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OriginalFileNeeded {
    /// The file found in its place, or where it was.
    pub path: PathBuf,
}

impl fmt::Display for OriginalFileNeeded {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let state = if self.path.exists() {
            "is not the file the edits were made to"
        } else {
            "was not found"
        };
        write!(
            f,
            "{} {state}. Select the original file",
            self.path.display()
        )
    }
}

impl std::error::Error for OriginalFileNeeded {}

impl EditedSource {
    /// Fails with [`OriginalFileNeeded`] unless the file at `path` is the
    /// one the edits were made to.
    pub fn check(&self, path: &Path) -> Result<()> {
        let needed = || {
            Error::new(OriginalFileNeeded {
                path: path.to_path_buf(),
            })
        };
        let size = std::fs::metadata(path).map_err(|_| needed())?.len();
        if size != self.size_bytes {
            return Err(needed());
        }
        match self.checksum() {
            Some(sum) if sum != Checksum::of_file(path, sum.algorithm)? => Err(needed()),
            _ => Ok(()),
        }
    }
}

/// Where the report of the file at `output` goes: `<name>_report.json`
/// beside it, or with a number added when another report has that name. A
/// report of the same output, which the new file replaced, is replaced too.
/// With `keeps_all`, for files edited in place, no report is replaced, since
/// earlier ones tell how the original was made.
pub fn report_path_beside(output: &Path, keeps_all: bool) -> Result<PathBuf> {
    let name = output
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .context("Failed reading the output file name")?;
    let dir = output
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut path = report_path(dir, Some(&name));
    let mut number = 2;
    while path.exists() && (keeps_all || !is_stale_report(&path, output)) {
        path = report_path(dir, Some(&format!("{name}-{number}")));
        number += 1;
    }
    Ok(path)
}

// Whether the report at `path` describes an earlier file at `output`.
fn is_stale_report(path: &Path, output: &Path) -> bool {
    let Ok(report) = RunReport::from_path(path) else {
        return false;
    };
    let dir = path.parent().unwrap_or(Path::new("."));
    let base_dir = resolve_base_dir(&report.inputs.base_dir, None);
    let same_dir = dir.join(output.file_name().unwrap_or_default());
    let has_output = report
        .outputs
        .files
        .iter()
        .any(|f| resolve_portable_path(dir, &f.path) == same_dir);
    let is_in_place = report
        .inputs
        .primary
        .iter()
        .any(|f| is_same_file(&resolve_portable_path(&base_dir, &f.path), output));
    has_output && !is_in_place
}

/// Whether `a` and `b` name the same file, following links when both exist.
pub(crate) fn is_same_file(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}
