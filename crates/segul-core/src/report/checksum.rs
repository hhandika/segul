//! Optional checksum configuration and streaming file hashing.

use std::fs::File;
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};
use std::str::FromStr;

use anyhow::{Context, Result};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Environment variable that sets the default [`ChecksumMode`] when none is
/// supplied on the CLI or API call.
pub const ENV_CHECKSUM_MODE: &str = "SEGUL_CHECKSUM";

/// Environment variable that sets the default [`ChecksumAlgorithm`] when none
/// is supplied on the CLI or API call.
pub const ENV_CHECKSUM_ALGORITHM: &str = "SEGUL_CHECKSUM_ALGORITHM";

const HASH_BUFFER_BYTES: usize = 64 * 1024;

/// BLAKE3 splits each buffer between threads, which needs larger ones.
const BLAKE3_BUFFER_BYTES: usize = 1024 * 1024;

/// Which files receive checksums in `report.json`.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChecksumMode {
    /// Do not compute checksums (fastest).
    None,
    /// Compute checksums for written output files only.
    Outputs,
    /// Compute checksums for primary and auxiliary input files only.
    Inputs,
    /// Compute checksums for both inputs and outputs.
    #[default]
    All,
}

impl ChecksumMode {
    /// Read the default mode from `SEGUL_CHECKSUM`, falling back to `All`
    /// if unset or unrecognized.
    pub fn from_env() -> Self {
        std::env::var(ENV_CHECKSUM_MODE)
            .ok()
            .and_then(|raw| raw.parse().ok())
            .unwrap_or_default()
    }

    /// Resolve an explicit optional mode against `SEGUL_CHECKSUM` and `All`.
    pub fn resolve(explicit: Option<Self>) -> Self {
        explicit.unwrap_or_else(Self::from_env)
    }

    /// Whether input files (primary and auxiliary) should be hashed.
    pub fn includes_inputs(self) -> bool {
        matches!(self, Self::Inputs | Self::All)
    }

    /// Whether output files should be hashed.
    pub fn includes_outputs(self) -> bool {
        matches!(self, Self::Outputs | Self::All)
    }
}

impl std::fmt::Display for ChecksumMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::None => write!(f, "none"),
            Self::Outputs => write!(f, "outputs"),
            Self::Inputs => write!(f, "inputs"),
            Self::All => write!(f, "all"),
        }
    }
}

impl FromStr for ChecksumMode {
    type Err = String;

    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "none" => Ok(Self::None),
            "outputs" => Ok(Self::Outputs),
            "inputs" => Ok(Self::Inputs),
            "all" => Ok(Self::All),
            _ => Err(format!(
                "'{}' is not a valid checksum mode. Valid options: none, outputs, inputs, all",
                s
            )),
        }
    }
}

/// Hash algorithm of the checksums in `report.json`.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChecksumAlgorithm {
    #[default]
    Sha256,
    /// Faster on large files, because it uses several threads per file.
    Blake3,
}

impl ChecksumAlgorithm {
    /// Read the default algorithm from `SEGUL_CHECKSUM_ALGORITHM`, falling
    /// back to SHA-256 if unset or unrecognized.
    pub fn from_env() -> Self {
        std::env::var(ENV_CHECKSUM_ALGORITHM)
            .ok()
            .and_then(|raw| raw.parse().ok())
            .unwrap_or_default()
    }

    /// Resolve an explicit optional algorithm against
    /// `SEGUL_CHECKSUM_ALGORITHM` and SHA-256.
    pub fn resolve(explicit: Option<Self>) -> Self {
        explicit.unwrap_or_else(Self::from_env)
    }

    /// Name for display, such as `SHA-256`.
    pub fn label(self) -> &'static str {
        match self {
            Self::Sha256 => "SHA-256",
            Self::Blake3 => "BLAKE3",
        }
    }
}

impl std::fmt::Display for ChecksumAlgorithm {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Sha256 => write!(f, "sha256"),
            Self::Blake3 => write!(f, "blake3"),
        }
    }
}

impl FromStr for ChecksumAlgorithm {
    type Err = String;

    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "sha256" => Ok(Self::Sha256),
            "blake3" => Ok(Self::Blake3),
            _ => Err(format!(
                "'{}' is not a valid checksum algorithm. Valid options: sha256, blake3",
                s
            )),
        }
    }
}

/// Checksum of a file, and the algorithm that computed it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checksum {
    pub algorithm: ChecksumAlgorithm,
    /// Lowercase hex digest.
    pub digest: String,
}

impl Checksum {
    /// Compute the checksum of the file at `path`.
    pub fn of_file(path: &Path, algorithm: ChecksumAlgorithm) -> Result<Self> {
        let digest = match algorithm {
            ChecksumAlgorithm::Sha256 => sha256_file(path)?,
            ChecksumAlgorithm::Blake3 => blake3_file(path)?,
        };
        Ok(Self { algorithm, digest })
    }

    /// Checksum from the `sha256` and `blake3` fields of a record.
    pub(crate) fn from_fields(sha256: &Option<String>, blake3: &Option<String>) -> Option<Self> {
        let (algorithm, digest) = match (sha256, blake3) {
            (Some(digest), _) => (ChecksumAlgorithm::Sha256, digest),
            (None, Some(digest)) => (ChecksumAlgorithm::Blake3, digest),
            (None, None) => return None,
        };
        Some(Self {
            algorithm,
            digest: digest.clone(),
        })
    }

    /// The digest when computed with `algorithm`, to fill its record field.
    pub(crate) fn digest_of(&self, algorithm: ChecksumAlgorithm) -> Option<String> {
        (self.algorithm == algorithm).then(|| self.digest.clone())
    }

    /// Whether the file at `path`, with checksum `found`, has this checksum.
    /// Reads the file only when `found` is of another algorithm.
    pub(crate) fn is_of(&self, path: &Path, found: &Self) -> bool {
        if self.algorithm == found.algorithm {
            return self.digest == found.digest;
        }
        Self::of_file(path, self.algorithm).is_ok_and(|actual| actual == *self)
    }
}

/// Compute lowercase hex SHA-256 of a file using a 64 KiB streaming buffer.
pub fn sha256_file(path: &Path) -> Result<String> {
    let file = File::open(path).with_context(|| format!("Failed opening {}", path.display()))?;
    let mut reader = BufReader::with_capacity(HASH_BUFFER_BYTES, file);
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; HASH_BUFFER_BYTES];
    loop {
        let read = reader
            .read(&mut buffer)
            .with_context(|| format!("Failed reading {}", path.display()))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    let digest = hasher.finalize();
    Ok(hex_lower(&digest))
}

/// Compute lowercase hex BLAKE3 of a file, splitting large files between
/// threads.
pub fn blake3_file(path: &Path) -> Result<String> {
    let mut file =
        File::open(path).with_context(|| format!("Failed opening {}", path.display()))?;
    // One more byte than the file finds its end without growing the buffer.
    let size = file
        .metadata()
        .map_or(0, |meta| meta.len())
        .saturating_add(1);
    let capacity = size.clamp(1, BLAKE3_BUFFER_BYTES as u64) as usize;
    let mut buffer = Vec::with_capacity(capacity);
    let mut hasher = blake3::Hasher::new();
    loop {
        buffer.clear();
        let read = (&mut file)
            .take(capacity as u64)
            .read_to_end(&mut buffer)
            .with_context(|| format!("Failed reading {}", path.display()))?;
        if read == 0 {
            break;
        }
        hasher.update_rayon(&buffer);
    }
    Ok(hasher.finalize().to_hex().to_string())
}

/// Compute checksums for `paths` in parallel, preserving order.
///
/// Pipes and other special files get no checksum. Their data is gone once the
/// task has read it, and opening a named pipe again would wait forever.
pub fn hash_files(
    paths: &[PathBuf],
    algorithm: ChecksumAlgorithm,
) -> Result<Vec<Option<Checksum>>> {
    paths
        .par_iter()
        .map(|path| match path.metadata() {
            Ok(meta) if !meta.is_file() => Ok(None),
            _ => Checksum::of_file(path, algorithm).map(Some),
        })
        .collect()
}

pub(crate) fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use tempfile::NamedTempFile;

    use super::*;

    #[test]
    fn test_checksum_mode_roundtrip() {
        for mode in [
            ChecksumMode::None,
            ChecksumMode::Outputs,
            ChecksumMode::Inputs,
            ChecksumMode::All,
        ] {
            let parsed: ChecksumMode = mode.to_string().parse().unwrap();
            assert_eq!(parsed, mode);
        }
        assert!("invalid".parse::<ChecksumMode>().is_err());
    }

    #[test]
    fn test_default_checksum_mode() {
        assert_eq!(ChecksumMode::default(), ChecksumMode::All);
        assert_eq!(
            ChecksumMode::resolve(Some(ChecksumMode::None)),
            ChecksumMode::None
        );
    }

    #[test]
    fn test_hash_files_errors_on_missing_file() {
        let dir = tempfile::tempdir().unwrap();
        let missing = [dir.path().join("missing.fas")];
        for algorithm in [ChecksumAlgorithm::Sha256, ChecksumAlgorithm::Blake3] {
            assert!(hash_files(&missing, algorithm).is_err());
        }
    }

    #[test]
    fn test_checksum_algorithm_roundtrip() {
        assert_eq!(ChecksumAlgorithm::default(), ChecksumAlgorithm::Sha256);
        for algorithm in [ChecksumAlgorithm::Sha256, ChecksumAlgorithm::Blake3] {
            let parsed: ChecksumAlgorithm = algorithm.to_string().parse().unwrap();
            assert_eq!(parsed, algorithm);
        }
        assert!("md5".parse::<ChecksumAlgorithm>().is_err());
    }

    #[test]
    fn test_blake3_file() {
        let mut file = NamedTempFile::new().unwrap();
        // Digest of an empty file, from the BLAKE3 test vectors.
        assert_eq!(
            blake3_file(file.path()).unwrap(),
            "af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262"
        );
        file.write_all(b"abc").unwrap();
        assert_eq!(
            blake3_file(file.path()).unwrap(),
            "6437b3ac38465133ffb63b75273a8db548c558465d79db03fd359c6cd5bd9d85"
        );
    }

    #[test]
    fn test_blake3_file_larger_than_buffer() {
        for size in [
            BLAKE3_BUFFER_BYTES - 1,
            BLAKE3_BUFFER_BYTES,
            BLAKE3_BUFFER_BYTES * 2 + 3,
        ] {
            let data: Vec<u8> = (0..size).map(|i| (i % 251) as u8).collect();
            let mut file = NamedTempFile::new().unwrap();
            file.write_all(&data).unwrap();
            assert_eq!(
                blake3_file(file.path()).unwrap(),
                blake3::hash(&data).to_hex().as_str()
            );
        }
    }

    #[test]
    fn test_checksum_matches_across_algorithms() {
        let mut file = NamedTempFile::new().unwrap();
        file.write_all(b"abc").unwrap();
        let sha256 = Checksum::of_file(file.path(), ChecksumAlgorithm::Sha256).unwrap();
        let blake3 = Checksum::of_file(file.path(), ChecksumAlgorithm::Blake3).unwrap();
        assert!(sha256.is_of(file.path(), &blake3));
        file.write_all(b"d").unwrap();
        assert!(!sha256.is_of(file.path(), &blake3));
    }

    #[test]
    fn test_sha256_file() {
        let mut file = NamedTempFile::new().unwrap();
        file.write_all(b"abc").unwrap();
        let digest = sha256_file(file.path()).unwrap();
        assert_eq!(
            digest,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
}
