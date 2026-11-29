//! Cross-platform GPU compute acceleration for SEGUL powered by CubeCL.
//!
//! `segul-gpu` implements [`segul_core::compute::ComputeBackend`] using CubeCL
//! kernels written in Rust (`#[cube]`) so the same implementation targets
//! `wgpu` (Vulkan, Metal, DirectX 12), NVIDIA CUDA, and AMD HIP/ROCm.

pub mod device;
pub mod kernels;

use anyhow::Result;
use cubecl::prelude::Client;
use segul_core::compute::{ComputeBackend, ComputeDeviceInfo, PairSiteCounts, TreePairSplitResult};

pub use device::{GpuAdapterInfo, GpuBackendKind, compiled_backends, probe_devices};

/// Default minimum `pairs * nchar` before dispatching pairwise counts to GPU.
pub const DEFAULT_PAIRWISE_WORK_THRESHOLD: usize = 2_000_000;

/// Default minimum `edges * n_pat` before dispatching parsimony kernels to GPU.
pub const DEFAULT_PARSIMONY_WORK_THRESHOLD: usize = 1_000_000;

/// Default minimum `pairs * avg_edges` before dispatching tree distance kernels to GPU.
pub const DEFAULT_TREE_DISTANCE_WORK_THRESHOLD: usize = 1_000_000;

/// Default cap on pairs per kernel launch to stay safely below VRAM limits.
pub const DEFAULT_MAX_PAIRS_PER_CHUNK: usize = 65_536;

/// Configuration for [`GpuContext`] initialization and dispatch thresholds.
#[derive(Debug, Clone)]
pub struct GpuConfig {
    /// Preferred CubeCL backend (`None` auto-selects CUDA -> HIP -> Metal -> WGPU).
    pub backend: Option<GpuBackendKind>,
    /// Index of the hardware device within the chosen backend.
    pub device_index: usize,
    /// Bypass crossover thresholds and always run supported kernels on GPU.
    pub force_gpu: bool,
    /// Minimum `pairs * nchar` to offload pairwise site counting.
    pub pairwise_work_threshold: usize,
    /// Minimum edge-pattern operations to offload Fitch parsimony scoring.
    pub parsimony_work_threshold: usize,
    /// Minimum `pairs * avg_edges` to offload tree split distance computation.
    pub tree_distance_work_threshold: usize,
    /// Maximum upper-triangular pairs evaluated in a single kernel launch.
    pub max_pairs_per_chunk: usize,
}

impl Default for GpuConfig {
    fn default() -> Self {
        Self {
            backend: None,
            device_index: 0,
            force_gpu: false,
            pairwise_work_threshold: DEFAULT_PAIRWISE_WORK_THRESHOLD,
            parsimony_work_threshold: DEFAULT_PARSIMONY_WORK_THRESHOLD,
            tree_distance_work_threshold: DEFAULT_TREE_DISTANCE_WORK_THRESHOLD,
            max_pairs_per_chunk: DEFAULT_MAX_PAIRS_PER_CHUNK,
        }
    }
}

impl GpuConfig {
    /// Create a configuration that forces GPU execution regardless of dataset size.
    pub fn force_gpu() -> Self {
        Self {
            force_gpu: true,
            ..Self::default()
        }
    }
}

/// Active CubeCL compute context implementing [`ComputeBackend`].
#[derive(Clone)]
pub struct GpuContext {
    config: GpuConfig,
    info: ComputeDeviceInfo,
    client: Client,
}

impl GpuContext {
    /// Initialize a CubeCL GPU context according to `config`.
    ///
    /// Returns an error rather than panicking if no compatible hardware GPU or
    /// driver is available.
    pub fn try_new(config: GpuConfig) -> Result<Self> {
        let (backend, device, is_hw) = device::select_device(config.backend, config.device_index)?;
        let client = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| device.client()))
            .map_err(|_| anyhow::anyhow!("Failed initializing '{}' GPU client", backend))?;
        let name = client.properties().identity.name.clone();
        let info = ComputeDeviceInfo {
            backend: backend.to_string(),
            name,
            is_gpu: is_hw,
        };
        Ok(Self {
            config,
            info,
            client,
        })
    }

    /// Return the active [`GpuConfig`].
    pub fn config(&self) -> &GpuConfig {
        &self.config
    }
}

impl ComputeBackend for GpuContext {
    fn device_info(&self) -> ComputeDeviceInfo {
        self.info.clone()
    }

    fn pairwise_counts(
        &self,
        encoded_flat: &[u8],
        ntax: usize,
        nchar: usize,
        is_dna: bool,
        weights: Option<&[u32]>,
    ) -> Result<Option<Vec<PairSiteCounts>>> {
        kernels::pairwise::compute_pairwise_counts(
            &self.client,
            &self.config,
            encoded_flat,
            ntax,
            nchar,
            is_dna,
            weights,
        )
    }

    fn fitch_tbr_best_bridge(
        &self,
        e1_roots: &[u32],
        e1_count: usize,
        e2_roots: &[u32],
        e2_count: usize,
        pat_weights: &[u32],
        skip_pair: Option<(usize, usize)>,
    ) -> Result<Option<(usize, usize, usize)>> {
        kernels::parsimony::compute_tbr_best_bridge(
            &self.client,
            &self.config,
            e1_roots,
            e1_count,
            e2_roots,
            e2_count,
            pat_weights,
            skip_pair,
        )
    }

    fn fitch_batch_insert_extra(
        &self,
        dir_states: &[u32],
        n_pat: usize,
        edge_dirs: &[(usize, usize)],
        insert_states: &[u32],
        pat_weights: &[u32],
    ) -> Result<Option<Vec<usize>>> {
        kernels::parsimony::compute_batch_insert_extra(
            &self.client,
            &self.config,
            dir_states,
            n_pat,
            edge_dirs,
            insert_states,
            pat_weights,
        )
    }

    fn tree_split_distances(
        &self,
        tree_offsets: &[u32],
        split_ids: &[u32],
        split_weights: &[f32],
        tip_weights: &[f32],
        n_taxa: usize,
        pair_a: &[u32],
        pair_b: &[u32],
        weighted: bool,
    ) -> Result<Option<Vec<TreePairSplitResult>>> {
        kernels::tree_distance::compute_tree_split_distances(
            &self.client,
            &self.config,
            tree_offsets,
            split_ids,
            split_weights,
            tip_weights,
            n_taxa,
            pair_a,
            pair_b,
            weighted,
        )
    }
}
