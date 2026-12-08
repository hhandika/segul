//! Explicit workspace mount table with path-traversal and symlink-escape protection.
//!
//! MCP `roots` was deprecated in the 2026-07-28 specification (`SEP-2577`);
//! `segul-mcp` relies exclusively on user-configured mounts supplied at launch.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::Serialize;
use walkdir::WalkDir;

use crate::config::{MountMode, MountSpec, expand_tilde};

/// Diagnostic status for a configured mount returned by [`MountTable::check_specs`].
#[derive(Debug, Clone)]
pub struct MountCheck {
    pub alias: String,
    pub mode: MountMode,
    pub resolved_path: PathBuf,
    pub exists: bool,
    pub entry_count: Option<usize>,
}

/// Public metadata for one mount exposed via `segul_list_mounts`.
#[derive(Debug, Clone, Serialize)]
pub struct MountInfo {
    pub alias: String,
    pub writable: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host_path: Option<String>,
}

#[derive(Debug, Clone)]
struct MountEntry {
    alias: String,
    root: PathBuf,
    mode: MountMode,
}

/// Validated, canonicalized directory mounts.
#[derive(Debug, Clone, Default)]
pub struct MountTable {
    entries: BTreeMap<String, MountEntry>,
}

impl MountTable {
    /// Build a mount table from user-supplied mount specifications.
    ///
    /// Read-write mount roots are created if they do not exist yet; read-only
    /// mount roots must already exist as directories.
    pub fn from_specs(specs: &[MountSpec]) -> Result<Self> {
        let mut entries = BTreeMap::new();
        for spec in specs {
            if entries.contains_key(&spec.alias) {
                bail!("Duplicate mount alias '{}'", spec.alias);
            }
            let expanded = expand_tilde(&spec.path);
            if spec.mode == MountMode::ReadWrite && !expanded.exists() {
                fs::create_dir_all(&expanded).with_context(|| {
                    format!(
                        "Failed creating read-write mount directory '{}' for '{}'",
                        expanded.display(),
                        spec.alias
                    )
                })?;
            }
            let canonical = fs::canonicalize(&expanded).with_context(|| {
                format!(
                    "Mount '{}' path '{}' does not exist or cannot be accessed",
                    spec.alias,
                    expanded.display()
                )
            })?;
            if !canonical.is_dir() {
                bail!(
                    "Mount '{}' path '{}' must point to a directory",
                    spec.alias,
                    canonical.display()
                );
            }
            entries.insert(
                spec.alias.clone(),
                MountEntry {
                    alias: spec.alias.clone(),
                    root: canonical,
                    mode: spec.mode,
                },
            );
        }
        Ok(Self { entries })
    }

    /// Validate mount specifications without creating missing read-write directories.
    ///
    /// Intended for local CLI diagnostics (`segul mcp check` and `segul mcp config`).
    pub fn check_specs(specs: &[MountSpec]) -> Result<Vec<MountCheck>> {
        let mut seen = BTreeSet::new();
        let mut results = Vec::with_capacity(specs.len());
        for spec in specs {
            if !seen.insert(spec.alias.clone()) {
                bail!("Duplicate mount alias '{}'", spec.alias);
            }
            let expanded = expand_tilde(&spec.path);
            if expanded.exists() {
                let canonical = fs::canonicalize(&expanded).with_context(|| {
                    format!(
                        "Mount '{}' path '{}' cannot be accessed",
                        spec.alias,
                        expanded.display()
                    )
                })?;
                if !canonical.is_dir() {
                    bail!(
                        "Mount '{}' path '{}' must point to a directory",
                        spec.alias,
                        canonical.display()
                    );
                }
                let entries = fs::read_dir(&canonical).with_context(|| {
                    format!(
                        "Mount '{}' directory '{}' is not readable",
                        spec.alias,
                        canonical.display()
                    )
                })?;
                let mut count = 0usize;
                for item in entries {
                    let Ok(entry) = item else {
                        continue;
                    };
                    if !is_hidden_or_report(&entry.path()) {
                        count += 1;
                    }
                }
                results.push(MountCheck {
                    alias: spec.alias.clone(),
                    mode: spec.mode,
                    resolved_path: canonical,
                    exists: true,
                    entry_count: Some(count),
                });
            } else {
                match spec.mode {
                    MountMode::ReadOnly => {
                        bail!(
                            "Mount '{}' path '{}' does not exist or cannot be accessed",
                            spec.alias,
                            expanded.display()
                        );
                    }
                    MountMode::ReadWrite => {
                        let resolved = resolve_pending_mount_path(&expanded, &spec.alias)?;
                        results.push(MountCheck {
                            alias: spec.alias.clone(),
                            mode: spec.mode,
                            resolved_path: resolved,
                            exists: false,
                            entry_count: None,
                        });
                    }
                }
            }
        }
        Ok(results)
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// List mounts. Real host paths are only included when `include_host_paths` is true.
    pub fn list(&self, include_host_paths: bool) -> Vec<MountInfo> {
        self.entries
            .values()
            .map(|e| MountInfo {
                alias: e.alias.clone(),
                writable: e.mode == MountMode::ReadWrite,
                host_path: if include_host_paths {
                    Some(e.root.to_string_lossy().into_owned())
                } else {
                    None
                },
            })
            .collect()
    }

    /// Resolve an existing file or directory inside a mounted alias (read-only or read-write).
    pub fn resolve_read(&self, alias: &str, relative: Option<&str>) -> Result<PathBuf> {
        let entry = self
            .entries
            .get(alias)
            .with_context(|| format!("Unknown mount alias '{}'", alias))?;
        let candidate = match relative.filter(|s| !s.is_empty()) {
            Some(rel) => entry.root.join(validate_relative_path(rel)?),
            None => entry.root.clone(),
        };
        let canonical = fs::canonicalize(&candidate)
            .with_context(|| format!("Path inside mount '{}' does not exist", alias))?;
        if !canonical.starts_with(&entry.root) {
            bail!(
                "Access denied: path escapes mount '{}' via symlink or traversal",
                alias
            );
        }
        Ok(canonical)
    }

    /// Resolve an output directory path inside a read-write mount.
    ///
    /// The target subdirectory may not exist yet; its deepest existing ancestor
    /// is canonicalized and checked against the mount root to block symlink escapes.
    pub fn resolve_write_dir(&self, alias: &str, relative: Option<&str>) -> Result<PathBuf> {
        let entry = self
            .entries
            .get(alias)
            .with_context(|| format!("Unknown mount alias '{}'", alias))?;
        if entry.mode != MountMode::ReadWrite {
            bail!(
                "Mount '{}' is read-only; pass --mount-rw to allow writing outputs",
                alias
            );
        }
        let rel = match relative.filter(|s| !s.is_empty()) {
            Some(r) => validate_relative_path(r)?,
            None => return Ok(entry.root.clone()),
        };

        let mut current = entry.root.clone();
        let mut pending = Vec::new();
        let mut diverged = false;
        for comp in rel.components() {
            if let Component::Normal(seg) = comp {
                if !diverged {
                    let next = current.join(seg);
                    if next.exists() {
                        let canon = fs::canonicalize(&next).with_context(|| {
                            format!("Failed resolving path inside mount '{}'", alias)
                        })?;
                        if !canon.starts_with(&entry.root) {
                            bail!(
                                "Access denied: output path escapes mount '{}' via symlink",
                                alias
                            );
                        }
                        current = canon;
                    } else {
                        diverged = true;
                        pending.push(seg.to_os_string());
                    }
                } else {
                    pending.push(seg.to_os_string());
                }
            }
        }
        for seg in pending {
            current.push(seg);
        }
        if !current.starts_with(&entry.root) {
            bail!("Access denied: output path escapes mount '{}'", alias);
        }
        Ok(current)
    }

    /// Collect sorted regular files inside a resolved path (file or directory).
    /// Symlinks that resolve outside the mount root are skipped.
    pub fn collect_files(&self, alias: &str, relative: Option<&str>) -> Result<Vec<PathBuf>> {
        let entry = self
            .entries
            .get(alias)
            .with_context(|| format!("Unknown mount alias '{}'", alias))?;
        let resolved = self.resolve_read(alias, relative)?;
        if resolved.is_file() {
            return Ok(vec![resolved]);
        }
        let mut files = Vec::new();
        for item in WalkDir::new(&resolved).follow_links(false).into_iter() {
            let Ok(dir_entry) = item else {
                continue;
            };
            if !dir_entry.file_type().is_file() {
                continue;
            }
            if is_hidden_or_report(dir_entry.path()) {
                continue;
            }
            let Ok(canon) = fs::canonicalize(dir_entry.path()) else {
                continue;
            };
            if canon.starts_with(&entry.root) {
                files.push(canon);
            }
        }
        alphanumeric_sort::sort_path_slice(&mut files);
        if files.is_empty() {
            bail!("No input files found in mount '{}'", alias);
        }
        Ok(files)
    }

    /// Check whether a path is already inside any configured mount and return its
    /// `mount://<alias>/<relative>` representation.
    pub fn to_mount_uri(&self, path: &Path) -> Option<String> {
        let probe = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        for entry in self.entries.values() {
            if let Ok(rel) = probe.strip_prefix(&entry.root) {
                let rel_posix = path_to_posix(rel);
                return if rel_posix.is_empty() {
                    Some(format!("mount://{}", entry.alias))
                } else {
                    Some(format!("mount://{}/{}", entry.alias, rel_posix))
                };
            }
        }
        None
    }

    /// Replace any host mount roots, home directory, or temp directory prefixes in
    /// arbitrary text (e.g., error messages or Methods output).
    pub fn redact_paths_in_text(&self, input: &str) -> String {
        let mut text = input.to_string();
        // Sort longest root first so nested mounts redact cleanly.
        let mut roots: Vec<(&String, String)> = self
            .entries
            .values()
            .map(|e| (&e.alias, e.root.to_string_lossy().into_owned()))
            .collect();
        roots.sort_by_key(|a| std::cmp::Reverse(a.1.len()));

        for (alias, root_str) in roots {
            if !root_str.is_empty() {
                let replacement = format!("mount://{}", alias);
                text = text.replace(&root_str, &replacement);
                let posix_root = root_str.replace('\\', "/");
                if posix_root != root_str {
                    text = text.replace(&posix_root, &replacement);
                }
            }
        }
        if let Some(home) = dirs::home_dir() {
            let home_str = home.to_string_lossy().into_owned();
            if !home_str.is_empty() {
                text = text.replace(&home_str, "<redacted-home>");
            }
        }
        let tmp_str = std::env::temp_dir().to_string_lossy().into_owned();
        let trimmed_tmp = tmp_str.trim_end_matches(['/', '\\']);
        if !trimmed_tmp.is_empty() && trimmed_tmp.len() > 1 {
            text = text.replace(trimmed_tmp, "<redacted-tmp>");
        }
        text
    }
}

/// Validate a user/agent-supplied relative path string inside a mount.
pub fn validate_relative_path(raw: &str) -> Result<PathBuf> {
    if raw.contains('\0') {
        bail!("Path contains null byte");
    }
    let normalized = raw.replace('\\', "/");
    let path = Path::new(&normalized);
    if path.is_absolute() {
        bail!("Absolute paths are not allowed; specify a mount alias and relative path");
    }
    let mut clean = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::Normal(seg) => clean.push(seg),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                bail!("Path traversal ('..') or root prefixes are not allowed");
            }
        }
    }
    Ok(clean)
}

fn resolve_pending_mount_path(path: &Path, alias: &str) -> Result<PathBuf> {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .context("Failed determining current working directory")?
            .join(path)
    };
    let mut current = abs.as_path();
    let mut missing = Vec::new();
    while !current.exists() {
        let Some(name) = current.file_name() else {
            bail!(
                "Mount '{}' path '{}' has no existing parent directory",
                alias,
                path.display()
            );
        };
        missing.push(name.to_os_string());
        let Some(parent) = current.parent() else {
            bail!(
                "Mount '{}' path '{}' has no existing parent directory",
                alias,
                path.display()
            );
        };
        current = parent;
    }
    let mut resolved = fs::canonicalize(current).with_context(|| {
        format!(
            "Mount '{}' parent path '{}' cannot be accessed",
            alias,
            current.display()
        )
    })?;
    if !resolved.is_dir() {
        bail!(
            "Mount '{}' parent path '{}' is not a directory",
            alias,
            resolved.display()
        );
    }
    for seg in missing.into_iter().rev() {
        resolved.push(seg);
    }
    Ok(resolved)
}

fn is_hidden_or_report(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    name.starts_with('.') || name == "report.json" || name.ends_with("_report.json")
}

fn path_to_posix(path: &Path) -> String {
    path.components()
        .filter_map(|c| match c {
            Component::Normal(s) => Some(s.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/")
}

#[cfg(test)]
mod test {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn test_mount_blocks_traversal_and_absolute_paths() {
        let dir = TempDir::with_prefix("mcp-mount").unwrap();
        let file = dir.path().join("sample.fas");
        fs::write(&file, ">a\nACGT\n").unwrap();

        let table = MountTable::from_specs(&[MountSpec {
            alias: "data".to_string(),
            path: dir.path().to_path_buf(),
            mode: MountMode::ReadOnly,
        }])
        .unwrap();

        assert!(table.resolve_read("data", Some("sample.fas")).is_ok());
        assert!(table.resolve_read("data", Some("../etc/passwd")).is_err());
        assert!(table.resolve_read("data", Some("/etc/passwd")).is_err());
        assert!(table.resolve_write_dir("data", Some("out")).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn test_mount_blocks_symlink_escape() {
        use std::os::unix::fs::symlink;

        let allowed = TempDir::with_prefix("mcp-allowed").unwrap();
        let outside = TempDir::with_prefix("mcp-outside").unwrap();
        let secret = outside.path().join("secret.txt");
        fs::write(&secret, "top-secret").unwrap();
        symlink(&secret, allowed.path().join("escape.fas")).unwrap();

        let table = MountTable::from_specs(&[MountSpec {
            alias: "data".to_string(),
            path: allowed.path().to_path_buf(),
            mode: MountMode::ReadOnly,
        }])
        .unwrap();

        assert!(table.resolve_read("data", Some("escape.fas")).is_err());
    }

    #[test]
    fn test_check_specs_validates_without_creating_rw_dir() {
        let dir = TempDir::with_prefix("mcp-check").unwrap();
        let ro_dir = dir.path().join("loci");
        fs::create_dir_all(&ro_dir).unwrap();
        fs::write(ro_dir.join("gene1.fas"), ">a\nACGT\n").unwrap();
        let pending_rw = dir.path().join("future_out");

        let checks = MountTable::check_specs(&[
            MountSpec {
                alias: "loci".to_string(),
                path: ro_dir.clone(),
                mode: MountMode::ReadOnly,
            },
            MountSpec {
                alias: "out".to_string(),
                path: pending_rw.clone(),
                mode: MountMode::ReadWrite,
            },
        ])
        .unwrap();

        assert_eq!(checks.len(), 2);
        assert!(checks[0].exists);
        assert_eq!(checks[0].entry_count, Some(1));
        assert!(!checks[1].exists);
        assert!(!pending_rw.exists());

        let missing = dir.path().join("missing_ro");
        let err = MountTable::check_specs(&[MountSpec {
            alias: "missing".to_string(),
            path: missing.clone(),
            mode: MountMode::ReadOnly,
        }])
        .unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("missing_ro"), "expected path in error: {msg}");
    }
}
