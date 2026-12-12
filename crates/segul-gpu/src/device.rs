//! GPU adapter discovery and CubeCL device selection.

use anyhow::{Result, bail};
use cubecl::device::{Device, RuntimeId, WgpuDeviceKind};

/// Compiled CubeCL runtime backends supported by `segul-gpu`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GpuBackendKind {
    /// Cross-platform WebGPU backend (Vulkan, Metal, DirectX 12).
    Wgpu,
    /// Native NVIDIA CUDA backend.
    Cuda,
    /// Native AMD ROCm/HIP backend.
    Hip,
    /// Native Apple Metal backend.
    Metal,
    /// CubeCL CPU runtime backend.
    Cpu,
}

impl GpuBackendKind {
    /// Short lowercase identifier for logs and diagnostics.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Wgpu => "wgpu",
            Self::Cuda => "cuda",
            Self::Hip => "hip",
            Self::Metal => "metal",
            Self::Cpu => "cpu",
        }
    }

    fn from_runtime_id(id: RuntimeId) -> Self {
        match id {
            RuntimeId::Wgpu => Self::Wgpu,
            RuntimeId::Cuda => Self::Cuda,
            RuntimeId::Hip => Self::Hip,
            RuntimeId::Metal => Self::Metal,
            RuntimeId::Cpu => Self::Cpu,
        }
    }

    fn priority(self) -> u8 {
        match self {
            Self::Cuda => 0,
            Self::Hip => 1,
            Self::Metal => 2,
            Self::Wgpu => 3,
            Self::Cpu => 4,
        }
    }
}

impl std::fmt::Display for GpuBackendKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.as_str())
    }
}

/// Information about a GPU or compute device discovered at runtime.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GpuAdapterInfo {
    /// CubeCL runtime backend for this device.
    pub backend: GpuBackendKind,
    /// Index among enumerated devices for the same backend.
    pub index: usize,
    /// Device name reported by the driver or runtime.
    pub name: String,
    /// Human-readable device category (e.g. `"Discrete GPU"`, `"Integrated GPU"`).
    pub kind: String,
    /// Whether this device is hardware-accelerated (false for software/CPU rasterizers).
    pub is_hardware_gpu: bool,
}

/// Return the CubeCL backends compiled into this build of `segul-gpu`.
pub fn compiled_backends() -> Vec<GpuBackendKind> {
    let mut backends = Vec::new();
    if cfg!(feature = "cuda") {
        backends.push(GpuBackendKind::Cuda);
    }
    if cfg!(feature = "hip") {
        backends.push(GpuBackendKind::Hip);
    }
    if cfg!(feature = "wgpu") {
        backends.push(GpuBackendKind::Wgpu);
    }
    if cfg!(feature = "cpu") {
        backends.push(GpuBackendKind::Cpu);
    }
    backends
}

/// Probe all devices visible to the compiled CubeCL backends without panicking.
pub fn probe_devices() -> Vec<GpuAdapterInfo> {
    let Ok(devices) = std::panic::catch_unwind(Device::enumerate_all) else {
        return Vec::new();
    };

    let mut counters = [0usize; 5];
    let mut out = Vec::with_capacity(devices.len());
    for device in devices {
        let backend = GpuBackendKind::from_runtime_id(device.runtime());
        let counter_idx = backend.priority() as usize;
        let index = counters[counter_idx];
        counters[counter_idx] += 1;

        let (kind, is_hardware_gpu) = classify_device(&device);
        let name = probe_device_name(&device).unwrap_or_else(|| format!("{device:?}"));
        out.push(GpuAdapterInfo {
            backend,
            index,
            name,
            kind: kind.to_string(),
            is_hardware_gpu,
        });
    }
    out
}

/// Device picked by [`select_device`].
pub(crate) struct SelectedDevice {
    pub backend: GpuBackendKind,
    pub device: Device,
    pub is_hardware_gpu: bool,
    pub is_integrated: bool,
}

pub(crate) fn select_device(
    preferred_backend: Option<GpuBackendKind>,
    device_index: usize,
) -> Result<SelectedDevice> {
    let devices = std::panic::catch_unwind(Device::enumerate_all)
        .map_err(|_| anyhow::anyhow!("GPU device enumeration panicked"))?;

    let mut candidates: Vec<(u8, u8, GpuBackendKind, Device, bool)> = devices
        .into_iter()
        .filter_map(|device| {
            let backend = GpuBackendKind::from_runtime_id(device.runtime());
            if let Some(req) = preferred_backend
                && backend != req
            {
                return None;
            }
            let (_, is_hw) = classify_device(&device);
            if !is_hw && preferred_backend != Some(GpuBackendKind::Cpu) {
                return None;
            }
            let tier = device_tier(&device);
            Some((backend.priority(), tier, backend, device, is_hw))
        })
        .collect();

    if candidates.is_empty() {
        if let Some(req) = preferred_backend {
            bail!("No hardware GPU devices available for backend '{}'", req);
        }
        bail!("No hardware GPU devices detected on this system");
    }

    candidates.sort_by_key(|(bp, tier, _, _, _)| (*bp, *tier));
    let chosen_backend = candidates[0].2;
    let backend_matches: Vec<_> = candidates
        .into_iter()
        .filter(|(_, _, b, _, _)| *b == chosen_backend)
        .collect();

    let picked = backend_matches
        .get(device_index)
        .or_else(|| backend_matches.first())
        .expect("At least one matching candidate exists");

    Ok(SelectedDevice {
        backend: picked.2,
        device: picked.3.clone(),
        is_hardware_gpu: picked.4,
        is_integrated: is_integrated_gpu(&picked.3),
    })
}

/// Whether the device shares memory with the CPU, such as Apple silicon GPUs.
fn is_integrated_gpu(device: &Device) -> bool {
    match device {
        Device::Wgpu(w) => matches!(w.kind, WgpuDeviceKind::IntegratedGpu(_)),
        Device::Metal(_) => cfg!(all(target_os = "macos", target_arch = "aarch64")),
        _ => false,
    }
}

fn classify_device(device: &Device) -> (&'static str, bool) {
    match device {
        Device::Cuda(_) => ("CUDA GPU", true),
        Device::Hip(_) => ("HIP GPU", true),
        Device::Metal(_) => ("Metal GPU", true),
        Device::Wgpu(w) => match w.kind {
            WgpuDeviceKind::DiscreteGpu(_) => ("Discrete GPU", true),
            WgpuDeviceKind::IntegratedGpu(_) => ("Integrated GPU", true),
            WgpuDeviceKind::VirtualGpu(_) => ("Virtual GPU", true),
            WgpuDeviceKind::Other(_) => ("Other GPU", true),
            WgpuDeviceKind::DefaultDevice => ("Default GPU", true),
            WgpuDeviceKind::Existing(_) => ("Existing GPU", true),
            WgpuDeviceKind::Cpu => ("Software Rasterizer", false),
        },
        Device::Cpu(_) => ("CPU (CubeCL)", false),
        _ => ("Unknown Device", false),
    }
}

fn device_tier(device: &Device) -> u8 {
    match device {
        Device::Wgpu(w) => match w.kind {
            WgpuDeviceKind::DiscreteGpu(_) => 0,
            WgpuDeviceKind::IntegratedGpu(_) => 1,
            WgpuDeviceKind::DefaultDevice => 2,
            WgpuDeviceKind::VirtualGpu(_) => 3,
            WgpuDeviceKind::Other(_) | WgpuDeviceKind::Existing(_) => 4,
            WgpuDeviceKind::Cpu => 5,
        },
        _ => 0,
    }
}

fn probe_device_name(device: &Device) -> Option<String> {
    let cloned = device.clone();
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
        cloned.client().properties().identity.name.clone()
    }))
    .ok()
}
