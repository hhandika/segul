//! GPU pairwise tree split intersection and weighted branch-length kernel.

use anyhow::{Context, Result, bail};
use cubecl::prelude::*;
use segul_core::compute::TreePairSplitResult;

use crate::GpuConfig;
use crate::kernels::{MAX_OUTPUT_CHUNK_BYTES, compute_grid};

#[cube(launch_unchecked)]
#[allow(clippy::too_many_arguments)]
fn tree_split_distances_kernel(
    tree_offsets: &[u32],
    split_ids: &[u32],
    split_weights: &[f32],
    tip_weights: &[f32],
    pair_a: &[u32],
    pair_b: &[u32],
    out_shared: &mut [u32],
    out_wrf: &mut [f32],
    out_kf_sq: &mut [f32],
    n_taxa: u32,
    n_pairs: u32,
    #[comptime] weighted: bool,
) {
    let tid = ABSOLUTE_POS as u32;
    if tid >= n_pairs {
        terminate!();
    }

    let a = pair_a[tid as usize];
    let b = pair_b[tid as usize];
    let mut ia = tree_offsets[a as usize];
    let end_a = tree_offsets[(a + 1u32) as usize];
    let mut ib = tree_offsets[b as usize];
    let end_b = tree_offsets[(b + 1u32) as usize];

    let mut shared = 0u32;
    let mut wrf = 0.0f32;
    let mut kf_sq = 0.0f32;

    while ia < end_a && ib < end_b {
        let sa = split_ids[ia as usize];
        let sb = split_ids[ib as usize];
        if sa == sb {
            shared += 1u32;
            if weighted {
                let d = split_weights[ia as usize] - split_weights[ib as usize];
                let ad = if d < 0.0f32 { -d } else { d };
                wrf += ad;
                kf_sq += d * d;
            }
            ia += 1u32;
            ib += 1u32;
        } else if sa < sb {
            if weighted {
                let w = split_weights[ia as usize];
                let aw = if w < 0.0f32 { -w } else { w };
                wrf += aw;
                kf_sq += w * w;
            }
            ia += 1u32;
        } else {
            if weighted {
                let w = split_weights[ib as usize];
                let aw = if w < 0.0f32 { -w } else { w };
                wrf += aw;
                kf_sq += w * w;
            }
            ib += 1u32;
        }
    }

    if weighted {
        while ia < end_a {
            let w = split_weights[ia as usize];
            let aw = if w < 0.0f32 { -w } else { w };
            wrf += aw;
            kf_sq += w * w;
            ia += 1u32;
        }
        while ib < end_b {
            let w = split_weights[ib as usize];
            let aw = if w < 0.0f32 { -w } else { w };
            wrf += aw;
            kf_sq += w * w;
            ib += 1u32;
        }
        let base_a = a * n_taxa;
        let base_b = b * n_taxa;
        for k in 0u32..n_taxa {
            let d = tip_weights[(base_a + k) as usize] - tip_weights[(base_b + k) as usize];
            let ad = if d < 0.0f32 { -d } else { d };
            wrf += ad;
            kf_sq += d * d;
        }
        out_wrf[tid as usize] = wrf;
        out_kf_sq[tid as usize] = kf_sq;
    }

    out_shared[tid as usize] = shared;
}

/// Compute pairwise tree split distances on the CubeCL `client`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn compute_tree_split_distances(
    client: &Client,
    config: &GpuConfig,
    tree_offsets: &[u32],
    split_ids: &[u32],
    split_weights: &[f32],
    tip_weights: &[f32],
    n_taxa: usize,
    pair_a: &[u32],
    pair_b: &[u32],
    weighted: bool,
) -> Result<Option<Vec<TreePairSplitResult>>> {
    if pair_a.is_empty() {
        return Ok(Some(Vec::new()));
    }
    if pair_a.len() != pair_b.len() {
        bail!(
            "Mismatched tree pair index slices: pair_a={} vs pair_b={}",
            pair_a.len(),
            pair_b.len()
        );
    }
    if tree_offsets.len() < 2 {
        bail!("Invalid tree_offsets length: {}", tree_offsets.len());
    }

    let n_trees = tree_offsets.len() - 1;
    u32::try_from(n_trees).context("Tree count exceeds u32::MAX")?;
    u32::try_from(n_taxa).context("Taxon count exceeds u32::MAX")?;
    if !tree_offsets.windows(2).all(|w| w[0] <= w[1]) {
        bail!("tree_offsets must be non-decreasing");
    }
    let last_offset = *tree_offsets.last().expect("tree_offsets has >= 2 entries") as usize;
    if last_offset > split_ids.len() {
        bail!(
            "tree_offsets end ({}) exceeds split_ids length ({})",
            last_offset,
            split_ids.len()
        );
    }
    if let Some(&bad) = pair_a
        .iter()
        .chain(pair_b.iter())
        .find(|&&idx| (idx as usize) >= n_trees)
    {
        bail!(
            "Tree index {} in pair slice is out of bounds for {} trees",
            bad,
            n_trees
        );
    }
    if weighted {
        if split_weights.len() < split_ids.len() {
            bail!(
                "split_weights length ({}) is shorter than split_ids length ({})",
                split_weights.len(),
                split_ids.len()
            );
        }
        let expected_tips = n_trees
            .checked_mul(n_taxa)
            .filter(|&total| u32::try_from(total).is_ok())
            .context("Tip weight array length overflows u32")?;
        if tip_weights.len() < expected_tips {
            bail!(
                "tip_weights length ({}) is shorter than expected n_trees * n_taxa ({})",
                tip_weights.len(),
                expected_tips
            );
        }
    }

    let avg_edges = (split_ids.len() / n_trees.max(1)) + if weighted { n_taxa } else { 0 };
    let work = pair_a.len().saturating_mul(avg_edges.max(1));
    if !config.force_gpu && work < config.tree_distance_work_threshold {
        return Ok(None);
    }

    let bytes_per_pair = if weighted {
        std::mem::size_of::<u32>() + 2 * std::mem::size_of::<f32>()
    } else {
        std::mem::size_of::<u32>()
    };
    let max_pairs_by_mem = (MAX_OUTPUT_CHUNK_BYTES / bytes_per_pair).max(1);
    let chunk_cap = config.max_pairs_per_chunk.max(1).min(max_pairs_by_mem);

    let offsets_handle = client.create_from_slice(u32::as_bytes(tree_offsets));
    let (splits_handle, splits_len) = if split_ids.is_empty() {
        (client.empty(std::mem::size_of::<u32>()), 1usize)
    } else {
        (
            client.create_from_slice(u32::as_bytes(split_ids)),
            split_ids.len(),
        )
    };
    let (sw_handle, sw_len) = if weighted && !split_weights.is_empty() {
        (
            client.create_from_slice(f32::as_bytes(split_weights)),
            split_weights.len(),
        )
    } else {
        (client.empty(std::mem::size_of::<f32>()), 1usize)
    };
    let (tw_handle, tw_len) = if weighted && !tip_weights.is_empty() {
        (
            client.create_from_slice(f32::as_bytes(tip_weights)),
            tip_weights.len(),
        )
    } else {
        (client.empty(std::mem::size_of::<f32>()), 1usize)
    };

    let mut out = Vec::with_capacity(pair_a.len());
    for (chunk_a, chunk_b) in pair_a.chunks(chunk_cap).zip(pair_b.chunks(chunk_cap)) {
        let n_pairs = chunk_a.len();
        let a_handle = client.create_from_slice(u32::as_bytes(chunk_a));
        let b_handle = client.create_from_slice(u32::as_bytes(chunk_b));
        let shared_handle = client.empty(std::mem::size_of_val(chunk_a));
        let (wrf_handle, wrf_len) = if weighted {
            (client.empty(n_pairs * std::mem::size_of::<f32>()), n_pairs)
        } else {
            (client.empty(std::mem::size_of::<f32>()), 1usize)
        };
        let (kf_handle, kf_len) = if weighted {
            (client.empty(n_pairs * std::mem::size_of::<f32>()), n_pairs)
        } else {
            (client.empty(std::mem::size_of::<f32>()), 1usize)
        };

        let (cube_count, cube_dim) = compute_grid(n_pairs);
        unsafe {
            tree_split_distances_kernel::launch_unchecked(
                client,
                cube_count,
                cube_dim,
                BufferArg::from_raw_parts(offsets_handle.clone(), tree_offsets.len()),
                BufferArg::from_raw_parts(splits_handle.clone(), splits_len),
                BufferArg::from_raw_parts(sw_handle.clone(), sw_len),
                BufferArg::from_raw_parts(tw_handle.clone(), tw_len),
                BufferArg::from_raw_parts(a_handle, n_pairs),
                BufferArg::from_raw_parts(b_handle, n_pairs),
                BufferArg::from_raw_parts(shared_handle.clone(), n_pairs),
                BufferArg::from_raw_parts(wrf_handle.clone(), wrf_len),
                BufferArg::from_raw_parts(kf_handle.clone(), kf_len),
                n_taxa as u32,
                n_pairs as u32,
                weighted,
            );
        }

        let shared_bytes = client
            .read_one(shared_handle)
            .context("Failed reading tree split intersection counts from GPU buffer")?;
        let shared_vals = u32::from_bytes(&shared_bytes);

        if weighted {
            let wrf_bytes = client
                .read_one(wrf_handle)
                .context("Failed reading tree wRF values from GPU buffer")?;
            let kf_bytes = client
                .read_one(kf_handle)
                .context("Failed reading tree KF values from GPU buffer")?;
            let wrf_vals = f32::from_bytes(&wrf_bytes);
            let kf_vals = f32::from_bytes(&kf_bytes);

            for i in 0..n_pairs {
                out.push(TreePairSplitResult {
                    shared_splits: shared_vals[i],
                    wrf: f64::from(wrf_vals[i]),
                    kf_sq: f64::from(kf_vals[i]),
                });
            }
        } else {
            for &shared in shared_vals.iter().take(n_pairs) {
                out.push(TreePairSplitResult {
                    shared_splits: shared,
                    wrf: 0.0,
                    kf_sq: 0.0,
                });
            }
        }
    }

    Ok(Some(out))
}
