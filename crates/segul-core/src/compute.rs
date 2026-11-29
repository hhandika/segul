//! Compute backend abstraction for optional GPU acceleration.
//!
//! `segul-core` stays pure CPU by default; crates such as `segul-gpu`
//! implement [`ComputeBackend`] and are attached to tasks via builder methods.

use std::str::FromStr;
use std::sync::Arc;

use anyhow::Result;

/// Environment variable that sets the default [`DevicePreference`] when none
/// is supplied explicitly on the CLI.
pub const ENV_COMPUTE_DEVICE: &str = "SEGUL_DEVICE";

/// User preference for compute device selection.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum DevicePreference {
    /// Automatically use GPU when available and the workload exceeds crossover thresholds.
    #[default]
    Auto,
    /// Force CPU execution using `rayon`.
    Cpu,
    /// Force GPU execution for supported kernels (errors if no GPU is available).
    Gpu,
}

impl DevicePreference {
    /// Read the preference from `SEGUL_DEVICE`, falling back to `Auto` if unset.
    pub fn from_env() -> Self {
        match std::env::var(ENV_COMPUTE_DEVICE) {
            Ok(raw) => raw.trim().to_ascii_lowercase().parse().unwrap_or_default(),
            Err(_) => Self::Auto,
        }
    }

    /// Resolve an optional explicit preference against `SEGUL_DEVICE` and `Auto`.
    pub fn resolve(explicit: Option<Self>) -> Self {
        explicit.unwrap_or_else(Self::from_env)
    }
}

impl std::fmt::Display for DevicePreference {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Auto => write!(f, "auto"),
            Self::Cpu => write!(f, "cpu"),
            Self::Gpu => write!(f, "gpu"),
        }
    }
}

impl FromStr for DevicePreference {
    type Err = String;

    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "auto" => Ok(Self::Auto),
            "cpu" => Ok(Self::Cpu),
            "gpu" => Ok(Self::Gpu),
            _ => Err(format!(
                "'{}' is not a valid compute device. Valid options: auto, cpu, gpu",
                s
            )),
        }
    }
}

/// Human-readable description of an active compute backend.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComputeDeviceInfo {
    /// Backend identifier (e.g., `"cpu"`, `"wgpu"`, `"cuda"`, `"hip"`).
    pub backend: String,
    /// Device or runtime name (e.g., `"CPU (rayon)"` or GPU adapter name).
    pub name: String,
    /// Whether this backend dispatches kernels to a GPU / accelerator.
    pub is_gpu: bool,
}

impl std::fmt::Display for ComputeDeviceInfo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} ({})", self.name, self.backend)
    }
}

/// Pairwise site counts returned by [`ComputeBackend::pairwise_counts`].
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct PairSiteCounts {
    /// Number of compared sites where both taxa carry valid characters.
    pub sites: usize,
    /// Number of differing valid sites.
    pub diffs: usize,
    /// A <-> G transitions (DNA only).
    pub ts_purine: usize,
    /// C <-> T transitions (DNA only).
    pub ts_pyrimidine: usize,
    /// Transversions (DNA only).
    pub transversions: usize,
}

/// Pairwise tree split counts and branch-length differences returned by
/// [`ComputeBackend::tree_split_distances`].
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct TreePairSplitResult {
    /// Exact count of shared nontrivial internal splits.
    pub shared_splits: u32,
    /// Weighted Robinson-Foulds distance (internal splits + terminal edges).
    pub wrf: f64,
    /// Sum of squared branch-length differences (internal splits + terminal edges).
    pub kf_sq: f64,
}

/// Pluggable compute backend for accelerating data-parallel SEGUL kernels.
///
/// Methods return `Ok(Some(...))` when handled by the backend, or `Ok(None)`
/// to signal that the caller should run its native CPU (`rayon`) implementation
/// (for example when workload size is below the GPU crossover threshold).
pub trait ComputeBackend: Send + Sync {
    /// Return metadata describing the active device.
    fn device_info(&self) -> ComputeDeviceInfo;

    /// Compute upper-triangular pairwise site counts for `ntax` encoded sequences
    /// of length `nchar`.
    ///
    /// `encoded_flat` is row-major `[ntax * nchar]` with `0..=3` for DNA,
    /// `0..=19` for amino acids, and `255` (`u8::MAX`) for gaps/missing/ambiguous.
    /// When `Some`, returns `(0,1), (0,2), ..., (0,ntax-1), (1,2), ..., (ntax-2, ntax-1)`
    /// of length `ntax * (ntax - 1) / 2`.
    fn pairwise_counts(
        &self,
        _encoded_flat: &[u8],
        _ntax: usize,
        _nchar: usize,
        _is_dna: bool,
        _weights: Option<&[u32]>,
    ) -> Result<Option<Vec<PairSiteCounts>>> {
        Ok(None)
    }

    /// Evaluate all `(e1_idx, e2_idx)` Fitch bridge costs in a TBR reconnection
    /// matrix and return the minimum-cost `(best_e1, best_e2, min_bridge_cost)`
    /// using strict `<` row-major tie-breaking, skipping `skip_pair` if provided.
    fn fitch_tbr_best_bridge(
        &self,
        _e1_roots: &[u32],
        _e1_count: usize,
        _e2_roots: &[u32],
        _e2_count: usize,
        _pat_weights: &[u32],
        _skip_pair: Option<(usize, usize)>,
    ) -> Result<Option<(usize, usize, usize)>> {
        Ok(None)
    }

    /// Evaluate batched Fitch insertion costs for candidate edges `(du, dv)`
    /// against `insert_states`, returning one cost per entry in `edge_dirs`.
    fn fitch_batch_insert_extra(
        &self,
        _dir_states: &[u32],
        _n_pat: usize,
        _edge_dirs: &[(usize, usize)],
        _insert_states: &[u32],
        _pat_weights: &[u32],
    ) -> Result<Option<Vec<usize>>> {
        Ok(None)
    }

    /// Compute pairwise tree split intersection counts and optional branch-length
    /// differences from sorted CSR split arrays.
    #[allow(clippy::too_many_arguments)]
    fn tree_split_distances(
        &self,
        _tree_offsets: &[u32],
        _split_ids: &[u32],
        _split_weights: &[f32],
        _tip_weights: &[f32],
        _n_taxa: usize,
        _pair_a: &[u32],
        _pair_b: &[u32],
        _weighted: bool,
    ) -> Result<Option<Vec<TreePairSplitResult>>> {
        Ok(None)
    }
}

/// Default CPU compute backend delegating to `segul-core`'s native `rayon` loops.
#[derive(Debug, Default, Clone, Copy)]
pub struct CpuBackend;

impl ComputeBackend for CpuBackend {
    fn device_info(&self) -> ComputeDeviceInfo {
        ComputeDeviceInfo {
            backend: String::from("cpu"),
            name: String::from("CPU (rayon)"),
            is_gpu: false,
        }
    }
}

/// Construct the default CPU compute backend.
pub fn default_compute_backend() -> Arc<dyn ComputeBackend> {
    Arc::new(CpuBackend)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_device_preference_round_trip() {
        for (raw, expected) in [
            ("auto", DevicePreference::Auto),
            ("CPU", DevicePreference::Cpu),
            ("Gpu", DevicePreference::Gpu),
        ] {
            let parsed: DevicePreference = raw.parse().unwrap();
            assert_eq!(parsed, expected);
            assert_eq!(parsed.to_string(), raw.to_ascii_lowercase());
        }
        assert!("tpu".parse::<DevicePreference>().is_err());
    }

    #[test]
    fn test_cpu_backend_defaults() {
        let cpu = CpuBackend;
        let info = cpu.device_info();
        assert!(!info.is_gpu);
        assert_eq!(info.backend, "cpu");
        assert!(
            cpu.pairwise_counts(&[], 0, 0, true, None)
                .unwrap()
                .is_none()
        );
        assert!(
            cpu.fitch_tbr_best_bridge(&[], 0, &[], 0, &[], None)
                .unwrap()
                .is_none()
        );
        assert!(
            cpu.fitch_batch_insert_extra(&[], 0, &[], &[], &[])
                .unwrap()
                .is_none()
        );
        assert!(
            cpu.tree_split_distances(&[], &[], &[], &[], 0, &[], &[], false)
                .unwrap()
                .is_none()
        );
    }
}
