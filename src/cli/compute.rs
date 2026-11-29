use std::sync::Arc;

use segul_core::compute::{ComputeBackend, CpuBackend, DevicePreference};

pub(in crate::cli) fn resolve_compute_backend(pref: DevicePreference) -> Arc<dyn ComputeBackend> {
    match pref {
        DevicePreference::Cpu => Arc::new(CpuBackend),
        DevicePreference::Auto => try_auto_gpu(),
        DevicePreference::Gpu => require_gpu(),
    }
}

#[cfg(all(feature = "gpu", not(target_env = "musl")))]
fn try_auto_gpu() -> Arc<dyn ComputeBackend> {
    match segul_gpu::GpuContext::try_new(segul_gpu::GpuConfig::default()) {
        Ok(ctx) => Arc::new(ctx),
        Err(err) => {
            log::debug!("GPU backend unavailable in auto mode ({}); using CPU", err);
            Arc::new(CpuBackend)
        }
    }
}

#[cfg(not(all(feature = "gpu", not(target_env = "musl"))))]
fn try_auto_gpu() -> Arc<dyn ComputeBackend> {
    Arc::new(CpuBackend)
}

#[cfg(all(feature = "gpu", not(target_env = "musl")))]
fn require_gpu() -> Arc<dyn ComputeBackend> {
    match segul_gpu::GpuContext::try_new(segul_gpu::GpuConfig::force_gpu()) {
        Ok(ctx) => Arc::new(ctx),
        Err(err) => {
            log::error!("Failed initializing GPU compute backend: {:#}", err);
            std::process::exit(1);
        }
    }
}

#[cfg(not(all(feature = "gpu", not(target_env = "musl"))))]
fn require_gpu() -> Arc<dyn ComputeBackend> {
    log::error!(
        "This segul binary was built without GPU support (for example musl static build or --no-default-features). \
        Use --device cpu or --device auto."
    );
    std::process::exit(1);
}

pub(in crate::cli) fn print_gpu_info() {
    #[cfg(all(feature = "gpu", not(target_env = "musl")))]
    {
        let backends = segul_gpu::compiled_backends();
        let backend_names: Vec<&str> = backends.iter().map(|b| b.as_str()).collect();
        println!("GPU support       : enabled");
        println!("Compiled backends : {}", backend_names.join(", "));
        let devices = segul_gpu::probe_devices();
        if devices.is_empty() {
            println!("Detected devices  : none");
            return;
        }
        println!("Detected devices  : {}", devices.len());
        for dev in devices {
            let accel = if dev.is_hardware_gpu {
                "hardware"
            } else {
                "software"
            };
            println!(
                "  [{}:{}] {} ({}, {})",
                dev.backend, dev.index, dev.name, dev.kind, accel
            );
        }
    }

    #[cfg(not(all(feature = "gpu", not(target_env = "musl"))))]
    {
        println!("GPU support       : disabled in this build (CPU-only)");
    }
}
