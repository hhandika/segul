//! GPU Maximum Parsimony (Fitch) scoring kernels for TBR and SPR/stepwise search.

use anyhow::{Context, Result};
use cubecl::prelude::*;

use crate::GpuConfig;
use crate::kernels::{MAX_OUTPUT_CHUNK_BYTES, compute_grid};

const TILE_PATS: usize = 256;

#[cube(launch_unchecked)]
#[allow(clippy::too_many_arguments)]
fn fitch_tbr_kernel(
    e1_roots: &[u32],
    e2_roots: &[u32],
    pat_weights: &[u32],
    out_costs: &mut [u32],
    e1_offset: u32,
    e2_count: u32,
    n_pat: u32,
    tile_pats: u32,
    n_tiles: u32,
    total_jobs: u32,
) {
    let tid = ABSOLUTE_POS as u32;
    if tid >= total_jobs {
        terminate!();
    }

    let tile = tid % n_tiles;
    let pair_idx = tid / n_tiles;
    let local_i1 = pair_idx / e2_count;
    let i2 = pair_idx % e2_count;
    let i1 = e1_offset + local_i1;

    let p_start = tile * tile_pats;
    let p_end_raw = p_start + tile_pats;
    let p_end = if p_end_raw < n_pat { p_end_raw } else { n_pat };

    let b1 = i1 * n_pat;
    let b2 = i2 * n_pat;

    let mut cost = 0u32;
    for p in p_start..p_end {
        let s1 = e1_roots[(b1 + p) as usize];
        let s2 = e2_roots[(b2 + p) as usize];
        if (s1 & s2) == 0u32 {
            cost += pat_weights[p as usize];
        }
    }

    out_costs[tid as usize] = cost;
}

#[cube(launch_unchecked)]
#[allow(clippy::too_many_arguments)]
fn fitch_insert_extra_kernel(
    dir_states: &[u32],
    edge_du: &[u32],
    edge_dv: &[u32],
    insert_states: &[u32],
    pat_weights: &[u32],
    out_costs: &mut [u32],
    n_pat: u32,
    tile_pats: u32,
    n_tiles: u32,
    total_jobs: u32,
) {
    let tid = ABSOLUTE_POS as u32;
    if tid >= total_jobs {
        terminate!();
    }

    let edge_idx = tid / n_tiles;
    let tile = tid % n_tiles;

    let du = edge_du[edge_idx as usize];
    let dv = edge_dv[edge_idx as usize];
    let b1 = du * n_pat;
    let b2 = dv * n_pat;

    let p_start = tile * tile_pats;
    let p_end_raw = p_start + tile_pats;
    let p_end = if p_end_raw < n_pat { p_end_raw } else { n_pat };

    let mut extra = 0u32;
    for p in p_start..p_end {
        let su = dir_states[(b1 + p) as usize];
        let sv = dir_states[(b2 + p) as usize];
        let inter = su & sv;
        let comb = if inter != 0u32 { inter } else { su | sv };
        if (comb & insert_states[p as usize]) == 0u32 {
            extra += pat_weights[p as usize];
        }
    }

    out_costs[tid as usize] = extra;
}

/// Evaluate all `(e1_idx, e2_idx)` Fitch bridge costs on GPU and return the
/// minimum-cost pair `(best_e1, best_e2, min_cost)` with strict `<` row-major tie-breaking.
#[allow(clippy::too_many_arguments)]
pub(crate) fn compute_tbr_best_bridge(
    client: &Client,
    config: &GpuConfig,
    e1_roots: &[u32],
    e1_count: usize,
    e2_roots: &[u32],
    e2_count: usize,
    pat_weights: &[u32],
    skip_pair: Option<(usize, usize)>,
) -> Result<Option<(usize, usize, usize)>> {
    let n_pat = pat_weights.len();
    if e1_count == 0 || e2_count == 0 || n_pat == 0 {
        return Ok(None);
    }

    let work = e1_count.saturating_mul(e2_count).saturating_mul(n_pat);
    if !config.force_gpu && work < config.parsimony_work_threshold {
        return Ok(None);
    }

    let n_tiles = n_pat.div_ceil(TILE_PATS).max(1);
    let bytes_per_e1_row = e2_count * n_tiles * std::mem::size_of::<u32>();
    let chunk_e1 = (MAX_OUTPUT_CHUNK_BYTES / bytes_per_e1_row)
        .max(1)
        .min(e1_count);

    let e1_handle = client.create_from_slice(u32::as_bytes(e1_roots));
    let e2_handle = client.create_from_slice(u32::as_bytes(e2_roots));
    let w_handle = client.create_from_slice(u32::as_bytes(pat_weights));

    let mut best_i1 = 0usize;
    let mut best_i2 = 0usize;
    let mut best_cost = usize::MAX;
    let mut found = false;

    let mut offset = 0usize;
    while offset < e1_count {
        let rows = (e1_count - offset).min(chunk_e1);
        let total_jobs = rows * e2_count * n_tiles;
        let out_handle = client.empty(total_jobs * std::mem::size_of::<u32>());
        let (cube_count, cube_dim) = compute_grid(total_jobs);

        unsafe {
            fitch_tbr_kernel::launch_unchecked(
                client,
                cube_count,
                cube_dim,
                BufferArg::from_raw_parts(e1_handle.clone(), e1_roots.len()),
                BufferArg::from_raw_parts(e2_handle.clone(), e2_roots.len()),
                BufferArg::from_raw_parts(w_handle.clone(), n_pat),
                BufferArg::from_raw_parts(out_handle.clone(), total_jobs),
                offset as u32,
                e2_count as u32,
                n_pat as u32,
                TILE_PATS as u32,
                n_tiles as u32,
                total_jobs as u32,
            );
        }

        let bytes = client
            .read_one(out_handle)
            .context("Failed reading TBR bridge costs from GPU buffer")?;
        let raw = u32::from_bytes(&bytes);

        for local_i1 in 0..rows {
            let i1 = offset + local_i1;
            for i2 in 0..e2_count {
                if skip_pair == Some((i1, i2)) {
                    continue;
                }
                let base = (local_i1 * e2_count + i2) * n_tiles;
                let mut cost = 0usize;
                for t in 0..n_tiles {
                    cost += raw[base + t] as usize;
                }
                if !found || cost < best_cost {
                    found = true;
                    best_cost = cost;
                    best_i1 = i1;
                    best_i2 = i2;
                }
            }
        }

        offset += rows;
    }

    if found {
        Ok(Some((best_i1, best_i2, best_cost)))
    } else {
        Ok(None)
    }
}

/// Evaluate batched Fitch insertion costs for candidate edges `(du, dv)`.
pub(crate) fn compute_batch_insert_extra(
    client: &Client,
    config: &GpuConfig,
    dir_states: &[u32],
    n_pat: usize,
    edge_dirs: &[(usize, usize)],
    insert_states: &[u32],
    pat_weights: &[u32],
) -> Result<Option<Vec<usize>>> {
    let n_edges = edge_dirs.len();
    if n_edges == 0 || n_pat == 0 {
        return Ok(None);
    }

    let work = n_edges.saturating_mul(n_pat);
    if !config.force_gpu && work < config.parsimony_work_threshold {
        return Ok(None);
    }

    let n_tiles = n_pat.div_ceil(TILE_PATS).max(1);
    let total_jobs = n_edges * n_tiles;

    let du: Vec<u32> = edge_dirs.iter().map(|&(u, _)| u as u32).collect();
    let dv: Vec<u32> = edge_dirs.iter().map(|&(_, v)| v as u32).collect();

    let dir_handle = client.create_from_slice(u32::as_bytes(dir_states));
    let du_handle = client.create_from_slice(u32::as_bytes(&du));
    let dv_handle = client.create_from_slice(u32::as_bytes(&dv));
    let ins_handle = client.create_from_slice(u32::as_bytes(insert_states));
    let w_handle = client.create_from_slice(u32::as_bytes(pat_weights));
    let out_handle = client.empty(total_jobs * std::mem::size_of::<u32>());

    let (cube_count, cube_dim) = compute_grid(total_jobs);
    unsafe {
        fitch_insert_extra_kernel::launch_unchecked(
            client,
            cube_count,
            cube_dim,
            BufferArg::from_raw_parts(dir_handle, dir_states.len()),
            BufferArg::from_raw_parts(du_handle, n_edges),
            BufferArg::from_raw_parts(dv_handle, n_edges),
            BufferArg::from_raw_parts(ins_handle, insert_states.len()),
            BufferArg::from_raw_parts(w_handle, n_pat),
            BufferArg::from_raw_parts(out_handle.clone(), total_jobs),
            n_pat as u32,
            TILE_PATS as u32,
            n_tiles as u32,
            total_jobs as u32,
        );
    }

    let bytes = client
        .read_one(out_handle)
        .context("Failed reading parsimony insertion costs from GPU buffer")?;
    let raw = u32::from_bytes(&bytes);

    let mut costs = Vec::with_capacity(n_edges);
    for e in 0..n_edges {
        let base = e * n_tiles;
        let mut total = 0usize;
        for t in 0..n_tiles {
            total += raw[base + t] as usize;
        }
        costs.push(total);
    }

    Ok(Some(costs))
}
