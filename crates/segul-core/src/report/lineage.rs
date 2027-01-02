//! Automatic parent-report lineage discovery for chained analyses.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use super::RunReport;
use super::checksum::{Checksum, sha256_file};
use super::paths::{relative_posix, resolve_portable_path};
use super::spec::TaskKind;

/// Reference to an upstream `report.json` whose outputs fed into the current run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParentReportRef {
    /// Portable POSIX path from the current run's `output_dir` to the parent report.
    pub path: String,
    /// Task kind of the parent run.
    pub kind: TaskKind,
    /// UTC timestamp of the parent run.
    pub timestamp_utc: String,
    /// SHA-256 of the parent `report.json` file itself.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    /// Input files (relative to current `base_dir` or filename) matched to the
    /// parent report's outputs.
    pub matched_files: Vec<String>,
}

/// Inspect parent directories of `primary` and `auxiliary` input files for
/// upstream `*report.json` files whose recorded outputs match any input file.
pub fn discover_parent_reports(
    primary: &[PathBuf],
    auxiliary: &[PathBuf],
    output_dir: &Path,
    base_dir: &Path,
    input_hashes: &HashMap<PathBuf, Checksum>,
) -> Vec<ParentReportRef> {
    find_parent_reports(
        primary,
        auxiliary,
        output_dir,
        base_dir,
        input_hashes,
        false,
    )
}

/// Like [`discover_parent_reports`]. With `links_same_folder`, reports in
/// `output_dir` are linked too when checksums agree.
pub(super) fn find_parent_reports(
    primary: &[PathBuf],
    auxiliary: &[PathBuf],
    output_dir: &Path,
    base_dir: &Path,
    input_hashes: &HashMap<PathBuf, Checksum>,
    links_same_folder: bool,
) -> Vec<ParentReportRef> {
    let mut dirs: BTreeSet<PathBuf> = BTreeSet::new();
    for path in primary.iter().chain(auxiliary.iter()) {
        if let Some(parent) = path.parent() {
            let dir = if parent.as_os_str().is_empty() {
                PathBuf::from(".")
            } else {
                parent.to_path_buf()
            };
            dirs.insert(dir.clone());
            // Also check one level up (e.g. `trimmed_alignments/` inside output dir).
            if let Some(grandparent) = dir.parent()
                && !grandparent.as_os_str().is_empty()
            {
                dirs.insert(grandparent.to_path_buf());
            }
        }
    }

    // Resolving every input is slow with many files, so wait for the first
    // report that can match.
    let mut input_map: Option<HashMap<PathBuf, &Path>> = None;
    let mut seen_reports: HashSet<PathBuf> = HashSet::new();
    let mut parents: Vec<ParentReportRef> = Vec::new();
    let canonical_out = canonical_or_normalized(output_dir);

    for dir in dirs {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let candidate = entry.path();
            if !is_report_filename(&candidate) || !candidate.is_file() {
                continue;
            }
            let canon = canonical_or_normalized(&candidate);
            if !seen_reports.insert(canon.clone()) {
                continue;
            }
            // Do not self-link to a report inside the current output directory.
            let is_same_folder = canon.parent() == Some(canonical_out.as_path());
            if is_same_folder && !links_same_folder {
                continue;
            }
            let Ok(parent_report) = RunReport::from_path(&candidate) else {
                continue;
            };
            let Some(parent_dir) = candidate.parent() else {
                continue;
            };
            let input_map = input_map.get_or_insert_with(|| map_inputs(primary, auxiliary));
            let matched: BTreeSet<String> = parent_report
                .outputs
                .files
                .par_iter()
                .filter_map(|out_rec| {
                    let resolved_out = resolve_portable_path(parent_dir, &out_rec.path);
                    let out_key = canonical_or_normalized(&resolved_out);
                    let input = input_map.get(&out_key)?;
                    // If both have checksums, require them to agree.
                    let hash_ok = match (out_rec.checksum(), input_hashes.get(&out_key)) {
                        (Some(expected), Some(actual)) => expected.is_of(input, actual),
                        // Files edited in place have several reports.
                        _ => !is_same_folder,
                    };
                    hash_ok.then(|| relative_posix(input, base_dir))
                })
                .collect();
            if !matched.is_empty() {
                let sha256 = sha256_file(&candidate).ok();
                parents.push(ParentReportRef {
                    path: relative_posix(&candidate, output_dir),
                    kind: parent_report.kind,
                    timestamp_utc: parent_report.run.timestamp_utc,
                    sha256,
                    matched_files: matched.into_iter().collect(),
                });
            }
        }
    }

    parents.sort_by(|a, b| {
        a.timestamp_utc
            .cmp(&b.timestamp_utc)
            .then_with(|| a.path.cmp(&b.path))
    });
    parents
}

/// Inputs by canonical path.
fn map_inputs<'a>(primary: &'a [PathBuf], auxiliary: &'a [PathBuf]) -> HashMap<PathBuf, &'a Path> {
    primary
        .par_iter()
        .chain(auxiliary.par_iter())
        .map(|path| (canonical_or_normalized(path), path.as_path()))
        .collect::<Vec<_>>()
        .into_iter()
        .collect()
}

pub(super) fn is_report_filename(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    name == "report.json" || name.ends_with("_report.json")
}

pub(super) fn canonical_or_normalized(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| {
        if path.is_absolute() {
            path.to_path_buf()
        } else {
            std::env::current_dir()
                .map(|cwd| cwd.join(path))
                .unwrap_or_else(|_| path.to_path_buf())
        }
    })
}

#[cfg(test)]
mod test {
    use tempfile::TempDir;

    use super::super::{FrontendInfo, ReportContext, RunReportBuilder};
    use super::*;
    use crate::report::{ChecksumAlgorithm, ChecksumMode};

    /// Write two files to `dir` with a report that lists them as outputs.
    fn write_parent(dir: &Path) -> Vec<PathBuf> {
        let files: Vec<PathBuf> = ["a.fas", "b.fas"].iter().map(|f| dir.join(f)).collect();
        for file in &files {
            fs::write(file, ">t1\nACGT\n").unwrap();
        }
        let ctx = ReportContext::new(FrontendInfo::core(), ChecksumMode::Outputs);
        RunReportBuilder::new(TaskKind::AlignConvert, &ctx)
            .outputs(dir, files.iter().map(|p| ("alignment", p.clone())))
            .write_to(&dir.join("report.json"))
            .unwrap();
        files
    }

    fn discover(
        primary: &[PathBuf],
        auxiliary: &[PathBuf],
        base_dir: &Path,
        hashes: &HashMap<PathBuf, Checksum>,
    ) -> Vec<ParentReportRef> {
        let output_dir = base_dir.join("next");
        discover_parent_reports(primary, auxiliary, &output_dir, base_dir, hashes)
    }

    #[test]
    fn test_match_primary_and_auxiliary_inputs() {
        let dir = TempDir::new().unwrap();
        let files = write_parent(dir.path());
        let unrelated = dir.path().join("c.fas");
        fs::write(&unrelated, ">t1\nACGT\n").unwrap();
        let primary = [files[1].clone(), unrelated];

        let parents = discover(&primary, &files[..1], dir.path(), &HashMap::new());
        assert_eq!(parents.len(), 1);
        assert_eq!(parents[0].path, "../report.json");
        assert_eq!(parents[0].matched_files, ["a.fas", "b.fas"]);
    }

    #[test]
    fn test_skip_inputs_changed_since_parent() {
        let dir = TempDir::new().unwrap();
        let files = write_parent(dir.path());
        let hashes = HashMap::from([(
            canonical_or_normalized(&files[0]),
            Checksum {
                algorithm: ChecksumAlgorithm::default(),
                digest: String::from("other"),
            },
        )]);

        let parents = discover(&files, &[], dir.path(), &hashes);
        assert_eq!(parents[0].matched_files, ["b.fas"]);
        assert!(discover(&files[..1], &[], dir.path(), &hashes).is_empty());
    }

    #[test]
    fn test_match_inputs_with_other_algorithm() {
        let dir = TempDir::new().unwrap();
        let files = write_parent(dir.path());
        // Same size, so only the checksum tells it apart.
        fs::write(&files[0], ">t1\nTTTT\n").unwrap();
        for algorithm in [ChecksumAlgorithm::Sha256, ChecksumAlgorithm::Blake3] {
            let hashes: HashMap<PathBuf, Checksum> = files
                .iter()
                .map(|file| {
                    let checksum = Checksum::of_file(file, algorithm).unwrap();
                    (canonical_or_normalized(file), checksum)
                })
                .collect();
            let parents = discover(&files, &[], dir.path(), &hashes);
            assert_eq!(parents[0].matched_files, ["b.fas"]);
        }
    }

    #[test]
    fn test_skip_invalid_and_unrelated_reports() {
        let dir = TempDir::new().unwrap();
        write_parent(dir.path());
        fs::write(dir.path().join("bad_report.json"), "not json").unwrap();
        fs::create_dir(dir.path().join("dir_report.json")).unwrap();
        let unrelated = [dir.path().join("c.fas")];
        assert!(discover(&unrelated, &[], dir.path(), &HashMap::new()).is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn test_match_symlinked_input() {
        let dir = TempDir::new().unwrap();
        let files = write_parent(dir.path());
        let link = dir.path().join("link.fas");
        std::os::unix::fs::symlink(&files[0], &link).unwrap();
        let parents = discover(&[link], &[], dir.path(), &HashMap::new());
        assert_eq!(parents[0].matched_files, ["link.fas"]);
    }
}
