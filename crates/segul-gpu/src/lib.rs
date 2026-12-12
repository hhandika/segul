//! Cross-platform GPU compute acceleration for SEGUL powered by CubeCL.
//!
//! `segul-gpu` implements [`segul_core::compute::ComputeBackend`] using CubeCL
//! kernels written in Rust (`#[cube]`) so the same implementation targets
//! `wgpu` (Vulkan, Metal, DirectX 12), NVIDIA CUDA, and AMD HIP/ROCm.

pub mod device;
pub mod kernels;

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

use anyhow::Result;
use cubecl::device::Device;
use cubecl::prelude::Client;
use segul_core::compute::{
    ComputeBackend, ComputeDeviceInfo, CpuBackend, PairSiteCounts, TreePairSplitResult,
};

pub use device::{GpuAdapterInfo, GpuBackendKind, compiled_backends, probe_devices};

/// Default minimum `pairs * nchar` before dispatching pairwise counts to GPU.
pub const DEFAULT_PAIRWISE_WORK_THRESHOLD: usize = 2_000_000;

/// Default minimum `edges * n_pat` before dispatching parsimony kernels to GPU.
pub const DEFAULT_PARSIMONY_WORK_THRESHOLD: usize = 1_000_000;

/// Default minimum `pairs * avg_edges` before dispatching tree distance kernels to GPU.
pub const DEFAULT_TREE_DISTANCE_WORK_THRESHOLD: usize = 1_000_000;

/// Default maximum `ntax * nchar` bytes offloaded for pairwise counts on an
/// integrated GPU.
///
/// Larger alignments are slower on a shared-memory GPU than on the CPU because
/// the first launch allocates and fills buffers as big as the alignment.
pub const DEFAULT_INTEGRATED_PAIRWISE_MAX_BYTES: usize = 128 * 1024 * 1024;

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
    /// Maximum `ntax * nchar` to offload pairwise site counting on an
    /// integrated GPU.
    pub integrated_pairwise_max_bytes: usize,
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
            integrated_pairwise_max_bytes: DEFAULT_INTEGRATED_PAIRWISE_MAX_BYTES,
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

/// GPU client and device name, created on first use.
type ClientCell = OnceLock<Option<(Client, String)>>;

/// Active CubeCL compute context implementing [`ComputeBackend`].
///
/// Clones share the client and the GPU dispatch counter.
#[derive(Clone)]
pub struct GpuContext {
    config: GpuConfig,
    backend: GpuBackendKind,
    device: Device,
    is_hardware_gpu: bool,
    /// Whether the GPU shares memory with the CPU.
    is_integrated: bool,
    /// An open GPU client slows CPU work running beside it, so auto mode opens
    /// it only when a kernel is offloaded. `None` if it failed to open.
    client: Arc<ClientCell>,
    /// Kernel calls that ran on the GPU since the last reset.
    dispatches: Arc<AtomicU64>,
}

impl GpuContext {
    /// Initialize a CubeCL GPU context according to `config`.
    ///
    /// Returns an error rather than panicking if no compatible hardware GPU is
    /// found. With [`GpuConfig::force_gpu`] the GPU client opens here, so a
    /// broken driver is also an error. Otherwise it opens on the first kernel
    /// offload, and kernels fall back to the CPU if it fails to open.
    pub fn try_new(config: GpuConfig) -> Result<Self> {
        let selected = device::select_device(config.backend, config.device_index)?;
        let ctx = Self {
            config,
            backend: selected.backend,
            device: selected.device,
            is_hardware_gpu: selected.is_hardware_gpu,
            is_integrated: selected.is_integrated,
            client: Arc::new(OnceLock::new()),
            dispatches: Arc::new(AtomicU64::new(0)),
        };
        if ctx.config.force_gpu && ctx.client().is_none() {
            anyhow::bail!("Failed initializing '{}' GPU client", ctx.backend);
        }
        Ok(ctx)
    }

    /// Return the active [`GpuConfig`].
    pub fn config(&self) -> &GpuConfig {
        &self.config
    }

    /// Whether the GPU is integrated with the CPU, such as on Apple silicon.
    pub fn is_integrated(&self) -> bool {
        self.is_integrated
    }

    /// Open the GPU client on first use, returning `None` if it fails.
    fn client(&self) -> Option<&Client> {
        self.client
            .get_or_init(|| {
                let device = self.device.clone();
                let opened = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                    let client = device.client();
                    let name = client.properties().identity.name.clone();
                    (client, name)
                }));
                match opened {
                    Ok(opened) => Some(opened),
                    Err(_) => {
                        log::warn!("Failed initializing '{}' GPU client", self.backend);
                        None
                    }
                }
            })
            .as_ref()
            .map(|(client, _)| client)
    }

    /// Count a kernel call that ran on the GPU and pass its result through.
    fn track<T>(
        &self,
        result: Result<Option<T>>,
        ran_on_gpu: impl Fn(&T) -> bool,
    ) -> Result<Option<T>> {
        if let Ok(Some(value)) = &result
            && ran_on_gpu(value)
        {
            self.dispatches.fetch_add(1, Ordering::Relaxed);
        }
        result
    }
}

impl ComputeBackend for GpuContext {
    fn device_info(&self) -> ComputeDeviceInfo {
        self.client();
        match self.client.get().and_then(Option::as_ref) {
            Some((_, name)) => ComputeDeviceInfo {
                backend: self.backend.to_string(),
                name: name.clone(),
                is_gpu: self.is_hardware_gpu,
            },
            None => CpuBackend.device_info(),
        }
    }

    /// Skips opening the GPU client when no kernel ran on it.
    fn used_device_info(&self) -> ComputeDeviceInfo {
        if self.gpu_dispatches() == Some(0) {
            CpuBackend.device_info()
        } else {
            self.device_info()
        }
    }

    fn gpu_dispatches(&self) -> Option<u64> {
        Some(self.dispatches.load(Ordering::Relaxed))
    }

    fn reset_gpu_dispatches(&self) {
        self.dispatches.store(0, Ordering::Relaxed);
    }

    /// Auto mode offloads pairwise counts above the work threshold, except
    /// alignments over `integrated_pairwise_max_bytes` on an integrated GPU.
    fn offloads_pairwise_counts(&self, ntax: usize, nchar: usize) -> bool {
        if ntax < 2 || nchar == 0 || !self.is_hardware_gpu {
            return false;
        }
        if self.config.force_gpu {
            return true;
        }
        let work = (ntax * (ntax - 1) / 2).saturating_mul(nchar);
        work >= self.config.pairwise_work_threshold
            && (!self.is_integrated
                || ntax.saturating_mul(nchar) <= self.config.integrated_pairwise_max_bytes)
    }

    /// Parsimony search launches one small kernel per rearrangement and reads
    /// the result back each time. On integrated GPUs that round trip costs
    /// more than the CPU search, so auto mode keeps parsimony on the CPU there.
    fn offloads_parsimony(&self) -> bool {
        self.is_hardware_gpu && (self.config.force_gpu || !self.is_integrated)
    }

    fn pairwise_counts(
        &self,
        encoded_flat: &[u8],
        ntax: usize,
        nchar: usize,
        is_dna: bool,
        weights: Option<&[u32]>,
    ) -> Result<Option<Vec<PairSiteCounts>>> {
        if !self.offloads_pairwise_counts(ntax, nchar) {
            return Ok(None);
        }
        let Some(client) = self.client() else {
            return Ok(None);
        };
        let result = kernels::pairwise::compute_pairwise_counts(
            client,
            &self.config,
            encoded_flat,
            ntax,
            nchar,
            is_dna,
            weights,
        );
        self.track(result, |_| true)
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
        if !self.offloads_parsimony() {
            return Ok(None);
        }
        let Some(client) = self.client() else {
            return Ok(None);
        };
        let result = kernels::parsimony::compute_tbr_best_bridge(
            client,
            &self.config,
            e1_roots,
            e1_count,
            e2_roots,
            e2_count,
            pat_weights,
            skip_pair,
        );
        self.track(result, |_| true)
    }

    fn fitch_batch_insert_extra(
        &self,
        dir_states: &[u32],
        n_pat: usize,
        edge_dirs: &[(usize, usize)],
        insert_states: &[u32],
        pat_weights: &[u32],
    ) -> Result<Option<Vec<usize>>> {
        if !self.offloads_parsimony() {
            return Ok(None);
        }
        let Some(client) = self.client() else {
            return Ok(None);
        };
        let result = kernels::parsimony::compute_batch_insert_extra(
            client,
            &self.config,
            dir_states,
            n_pat,
            edge_dirs,
            insert_states,
            pat_weights,
        );
        self.track(result, |_| true)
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
        let Some(client) = self.client() else {
            return Ok(None);
        };
        let result = kernels::tree_distance::compute_tree_split_distances(
            client,
            &self.config,
            tree_offsets,
            split_ids,
            split_weights,
            tip_weights,
            n_taxa,
            pair_a,
            pair_b,
            weighted,
        );
        // An empty pair list returns an empty result without a launch.
        self.track(result, |pairs| !pairs.is_empty())
    }
}
