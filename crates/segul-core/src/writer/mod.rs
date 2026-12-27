//! Writer trait and its implementations.
//!
//! The writer trait is used to write the output of the program to a file.
//! The trait is implemented for the following types:
//! 1. `SeqWriter`: write sequence data to a file.
//! 2. `PartitionWriter`: write partition data to a file.
//! 3. `SummaryWriter`: write summary data to a file.
//! 4. `ContigSummaryWriter`: write contig summary data to a file.
//! 5. `ArchiveWriter`: write archive data to a file.
//! 6. `ReadSummaryWriter`: write read summary data to a file.
pub mod archive;
#[cfg(feature = "contig")]
pub mod contigs;
pub mod partition;
#[cfg(feature = "read")]
pub mod read;
pub mod sequences;
#[cfg(feature = "align")]
pub mod summary;
#[cfg(feature = "sequence")]
pub mod text;
#[cfg(feature = "tree")]
pub mod tree;

#[cfg(any(feature = "align", feature = "read"))]
use std::borrow::Cow;
use std::fs::{self, File, OpenOptions};
use std::io::BufWriter;
use std::path::Path;

use anyhow::{Context, Result, bail};
#[cfg(feature = "read")]
use zip::ZipWriter;

/// Quote a name that would otherwise break its CSV row.
#[cfg(any(feature = "align", feature = "read"))]
fn csv_field(text: &str) -> Cow<'_, str> {
    if text.contains([',', '"', '\n', '\r']) {
        Cow::Owned(format!("\"{}\"", text.replace('"', "\"\"")))
    } else {
        Cow::Borrowed(text)
    }
}

trait FileWriter {
    /// Create `path` for writing. Existing files are never replaced, so a
    /// rerun into the same folder and prefix returns an error.
    fn create_output_file(&self, path: &Path) -> Result<BufWriter<File>> {
        let file = create_new_file(path)?;
        Ok(BufWriter::with_capacity(64 * 1024, file))
    }

    /// File trait to write zip files.
    #[cfg(feature = "read")]
    fn create_zip_writer(&self, output: &Path) -> Result<ZipWriter<File>> {
        let file = create_new_file(output)?;
        let zip: ZipWriter<File> = ZipWriter::new(file);

        Ok(zip)
    }

    fn append_output_file(&self, path: &Path) -> Result<BufWriter<File>> {
        create_parent_directory(path)?;
        let file = OpenOptions::new()
            .append(true)
            .create(true)
            .open(path)
            .with_context(|| format!("Failed appending to {}", path.display()))?;
        Ok(BufWriter::with_capacity(64 * 1024, file))
    }
}

/// Create a new output file for writing, creating its folder when needed.
///
/// Task outputs never replace existing files, so a rerun into the same
/// folder and prefix returns an error naming the file. Reports and plots are
/// the exception: they are rewritten in place.
pub fn create_new_file(path: &Path) -> Result<File> {
    create_parent_directory(path)?;
    ensure_new_file(path)?;
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .with_context(|| format!("Failed writing to {}", path.display()))
}

/// Return an error when `path` already exists. Use it before writing an
/// output file without [`create_new_file`], such as when copying one.
pub fn ensure_new_file(path: &Path) -> Result<()> {
    if path.exists() {
        bail!(
            "Output file already exists: {}. Choose another output folder or prefix.",
            path.display()
        );
    }
    Ok(())
}

/// A CSV writer on a new output file. See [`create_new_file`].
pub fn create_csv_writer(path: &Path) -> Result<csv::Writer<File>> {
    Ok(csv::Writer::from_writer(create_new_file(path)?))
}

fn create_parent_directory(path: &Path) -> Result<()> {
    let dir_name = path.parent().expect("Failed creating parent directory");
    fs::create_dir_all(dir_name)
        .with_context(|| format!("Failed creating an output directory for {}", path.display()))?;
    Ok(())
}
