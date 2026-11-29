//! CubeCL compute kernels for SEGUL.

pub mod pairwise;
pub mod parsimony;
pub mod tree_distance;

use cubecl::prelude::*;

pub(crate) const CUBE_DIM_X: u32 = 256;
pub(crate) const MAX_CUBES_PER_DIM: usize = 65_535;
pub(crate) const MAX_OUTPUT_CHUNK_BYTES: usize = 32 * 1024 * 1024;

/// Compute a `(CubeCount, CubeDim)` launch grid that respects the 65,535
/// per-axis WebGPU/Vulkan/DX12 workgroup limit.
pub(crate) fn compute_grid(total_jobs: usize) -> (CubeCount, CubeDim) {
    let num_cubes = total_jobs.div_ceil(CUBE_DIM_X as usize).max(1);
    let cube_dim = CubeDim::new_1d(CUBE_DIM_X);
    if num_cubes <= MAX_CUBES_PER_DIM {
        (CubeCount::Static(num_cubes as u32, 1, 1), cube_dim)
    } else {
        let gx = MAX_CUBES_PER_DIM;
        let gy = num_cubes.div_ceil(gx).min(MAX_CUBES_PER_DIM);
        (CubeCount::Static(gx as u32, gy as u32, 1), cube_dim)
    }
}
