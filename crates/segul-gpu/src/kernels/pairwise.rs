//! GPU pairwise genetic distance site counting kernel.

use anyhow::{Context, Result};
use cubecl::prelude::*;
use segul_core::compute::PairSiteCounts;

use crate::GpuConfig;
use crate::kernels::{MAX_OUTPUT_CHUNK_BYTES, compute_grid};

const TILE_WORDS: usize = 256;
const COUNTS_STRIDE: usize = 5;

#[cube(launch_unchecked)]
#[allow(clippy::too_many_arguments)]
fn pairwise_counts_kernel(
    packed_seqs: &[u32],
    weights: &[u32],
    pair_i: &[u32],
    pair_j: &[u32],
    out_counts: &mut [u32],
    words_per_seq: u32,
    tile_words: u32,
    n_tiles: u32,
    total_jobs: u32,
    #[comptime] is_dna: bool,
    #[comptime] weighted: bool,
) {
    let tid = ABSOLUTE_POS as u32;
    if tid >= total_jobs {
        terminate!();
    }

    let local_pair = tid / n_tiles;
    let tile = tid % n_tiles;
    let i = pair_i[local_pair as usize];
    let j = pair_j[local_pair as usize];

    let w_start = tile * tile_words;
    let w_end_raw = w_start + tile_words;
    let w_end = if w_end_raw < words_per_seq {
        w_end_raw
    } else {
        words_per_seq
    };

    let base_a = i * words_per_seq;
    let base_b = j * words_per_seq;

    let mut sites = 0u32;
    let mut diffs = 0u32;
    let mut ts_purine = 0u32;
    let mut ts_pyrimidine = 0u32;
    let mut transversions = 0u32;

    for w_idx in w_start..w_end {
        let word_a = packed_seqs[(base_a + w_idx) as usize];
        let word_b = packed_seqs[(base_b + w_idx) as usize];

        #[unroll]
        for k in 0u32..4u32 {
            let shift = k * 8u32;
            let a = (word_a >> shift) & 0xFFu32;
            let b = (word_b >> shift) & 0xFFu32;
            let mut wt = 1u32;
            if weighted {
                wt = weights[(w_idx * 4u32 + k) as usize];
            }

            if wt != 0u32 && a != 255u32 && b != 255u32 {
                sites += wt;
                if a != b {
                    diffs += wt;
                    if is_dna {
                        if (a ^ b) == 2u32 {
                            if (a & 1u32) == 0u32 {
                                ts_purine += wt;
                            } else {
                                ts_pyrimidine += wt;
                            }
                        } else {
                            transversions += wt;
                        }
                    }
                }
            }
        }
    }

    let out_base = (tid * 5u32) as usize;
    out_counts[out_base] = sites;
    out_counts[out_base + 1usize] = diffs;
    out_counts[out_base + 2usize] = ts_purine;
    out_counts[out_base + 3usize] = ts_pyrimidine;
    out_counts[out_base + 4usize] = transversions;
}

/// Pack row-major `[ntax * nchar]` encoded bytes into 4-bytes-per-`u32` words.
///
/// Trailing padding bytes in the final word of each sequence are filled with
/// `0xFF` (`INVALID`) so they are skipped during site comparison.
pub fn pack_sequences(encoded_flat: &[u8], ntax: usize, nchar: usize) -> (Vec<u32>, usize) {
    let words_per_seq = nchar.div_ceil(4).max(1);
    let mut packed = vec![0xFFFF_FFFFu32; ntax * words_per_seq];
    for t in 0..ntax {
        let src = &encoded_flat[t * nchar..(t + 1) * nchar];
        let dst = &mut packed[t * words_per_seq..(t + 1) * words_per_seq];
        for (w, chunk) in src.chunks(4).enumerate() {
            let mut word = 0xFFFF_FFFFu32;
            for (k, &byte) in chunk.iter().enumerate() {
                let shift = k * 8;
                word = (word & !(0xFFu32 << shift)) | (u32::from(byte) << shift);
            }
            dst[w] = word;
        }
    }
    (packed, words_per_seq)
}

/// Pad `weights` up to `words_per_seq * 4` with trailing zeros.
pub fn pad_weights(weights: &[u32], words_per_seq: usize) -> Vec<u32> {
    let target_len = words_per_seq * 4;
    let mut padded = vec![0u32; target_len];
    let copy_len = weights.len().min(target_len);
    padded[..copy_len].copy_from_slice(&weights[..copy_len]);
    padded
}

/// Compute upper-triangular [`PairSiteCounts`] on the CubeCL `client`.
pub(crate) fn compute_pairwise_counts(
    client: &Client,
    config: &GpuConfig,
    encoded_flat: &[u8],
    ntax: usize,
    nchar: usize,
    is_dna: bool,
    weights: Option<&[u32]>,
) -> Result<Option<Vec<PairSiteCounts>>> {
    if ntax < 2 || nchar == 0 {
        return Ok(None);
    }
    let total_pairs = ntax * (ntax - 1) / 2;
    let work = total_pairs.saturating_mul(nchar);
    if !config.force_gpu && work < config.pairwise_work_threshold {
        return Ok(None);
    }

    let (packed, words_per_seq) = pack_sequences(encoded_flat, ntax, nchar);
    let n_tiles = words_per_seq.div_ceil(TILE_WORDS).max(1);
    let bytes_per_pair = n_tiles * COUNTS_STRIDE * std::mem::size_of::<u32>();
    let max_pairs_by_mem = (MAX_OUTPUT_CHUNK_BYTES / bytes_per_pair).max(1);
    let chunk_cap = config.max_pairs_per_chunk.max(1).min(max_pairs_by_mem);

    let seq_handle = client.create_from_slice(u32::as_bytes(&packed));
    let (weight_handle, weight_len, is_weighted) = match weights {
        Some(w) => {
            let padded = pad_weights(w, words_per_seq);
            let len = padded.len();
            (client.create_from_slice(u32::as_bytes(&padded)), len, true)
        }
        None => (client.empty(std::mem::size_of::<u32>()), 1usize, false),
    };

    let mut all_counts = Vec::with_capacity(total_pairs);
    let mut pair_i_buf = Vec::with_capacity(chunk_cap);
    let mut pair_j_buf = Vec::with_capacity(chunk_cap);

    for i in 0..ntax {
        for j in (i + 1)..ntax {
            pair_i_buf.push(i as u32);
            pair_j_buf.push(j as u32);
            if pair_i_buf.len() == chunk_cap {
                run_pair_chunk(
                    client,
                    &seq_handle,
                    packed.len(),
                    &weight_handle,
                    weight_len,
                    &pair_i_buf,
                    &pair_j_buf,
                    words_per_seq,
                    n_tiles,
                    is_dna,
                    is_weighted,
                    &mut all_counts,
                )?;
                pair_i_buf.clear();
                pair_j_buf.clear();
            }
        }
    }

    if !pair_i_buf.is_empty() {
        run_pair_chunk(
            client,
            &seq_handle,
            packed.len(),
            &weight_handle,
            weight_len,
            &pair_i_buf,
            &pair_j_buf,
            words_per_seq,
            n_tiles,
            is_dna,
            is_weighted,
            &mut all_counts,
        )?;
    }

    Ok(Some(all_counts))
}

#[allow(clippy::too_many_arguments)]
fn run_pair_chunk(
    client: &Client,
    seq_handle: &cubecl::server::Handle,
    seq_len: usize,
    weight_handle: &cubecl::server::Handle,
    weight_len: usize,
    pair_i: &[u32],
    pair_j: &[u32],
    words_per_seq: usize,
    n_tiles: usize,
    is_dna: bool,
    is_weighted: bool,
    out: &mut Vec<PairSiteCounts>,
) -> Result<()> {
    let n_pairs = pair_i.len();
    let total_jobs = n_pairs * n_tiles;
    let out_len = total_jobs * COUNTS_STRIDE;

    let i_handle = client.create_from_slice(u32::as_bytes(pair_i));
    let j_handle = client.create_from_slice(u32::as_bytes(pair_j));
    let out_handle = client.empty(out_len * std::mem::size_of::<u32>());

    let (cube_count, cube_dim) = compute_grid(total_jobs);
    unsafe {
        pairwise_counts_kernel::launch_unchecked(
            client,
            cube_count,
            cube_dim,
            BufferArg::from_raw_parts(seq_handle.clone(), seq_len),
            BufferArg::from_raw_parts(weight_handle.clone(), weight_len),
            BufferArg::from_raw_parts(i_handle, n_pairs),
            BufferArg::from_raw_parts(j_handle, n_pairs),
            BufferArg::from_raw_parts(out_handle.clone(), out_len),
            words_per_seq as u32,
            TILE_WORDS as u32,
            n_tiles as u32,
            total_jobs as u32,
            is_dna,
            is_weighted,
        );
    }

    let bytes = client
        .read_one(out_handle)
        .context("Failed reading pairwise counts from GPU buffer")?;
    let raw = u32::from_bytes(&bytes);

    for p in 0..n_pairs {
        let mut acc = PairSiteCounts::default();
        for t in 0..n_tiles {
            let base = (p * n_tiles + t) * COUNTS_STRIDE;
            acc.sites += raw[base] as usize;
            acc.diffs += raw[base + 1] as usize;
            acc.ts_purine += raw[base + 2] as usize;
            acc.ts_pyrimidine += raw[base + 3] as usize;
            acc.transversions += raw[base + 4] as usize;
        }
        out.push(acc);
    }

    Ok(())
}
