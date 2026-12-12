use std::sync::Arc;

use segul_core::compute::{ComputeBackend, CpuBackend, PairSiteCounts, TreePairSplitResult};
use segul_core::core::tree::distance::{
    TreeDistanceMetric, TreeDistanceOptions, compute_target_distances,
    compute_tree_distances_with_compute, compute_two_set_distances,
};
use segul_core::core::tree::estimate::{
    BranchSwap, DistanceMatrix, ParsimonyOptions, ParsimonySearch, TreeEstimateOptions, TreeMethod,
    estimate_matrix_with_compute, estimate_parsimony_with_compute,
};
use segul_core::core::tree::summary::RootedMode;
use segul_core::helper::types::{DataType, SeqMatrix};
use segul_core::parser::tree::{NewickParser, ParseOptions};
use segul_core::stats::distance::{self, DistanceModel, INVALID, PairCounts};
use segul_core::writer::tree::to_newick_string;
use segul_gpu::kernels::pairwise::{pack_sequences, pad_weights};
use segul_gpu::{GpuBackendKind, GpuConfig, GpuContext, compiled_backends, probe_devices};

fn cpu_pairwise_counts(
    encoded: &[Vec<u8>],
    datatype: &DataType,
    weights: Option<&[u32]>,
) -> Vec<PairSiteCounts> {
    let ntax = encoded.len();
    let is_dna = !matches!(datatype, DataType::Aa);
    let mut out = Vec::with_capacity(ntax * (ntax - 1) / 2);
    for i in 0..ntax {
        for j in (i + 1)..ntax {
            let mut c = PairSiteCounts::default();
            match weights {
                Some(w) => {
                    for ((&a, &b), &wt) in encoded[i].iter().zip(&encoded[j]).zip(w) {
                        if wt == 0 || a == INVALID || b == INVALID {
                            continue;
                        }
                        let wt = wt as usize;
                        c.sites += wt;
                        if a != b {
                            c.diffs += wt;
                            if is_dna {
                                match (a.min(b), a.max(b)) {
                                    (0, 2) => c.ts_purine += wt,
                                    (1, 3) => c.ts_pyrimidine += wt,
                                    _ => c.transversions += wt,
                                }
                            }
                        }
                    }
                }
                None => {
                    let pc = PairCounts::new(&encoded[i], &encoded[j], datatype);
                    c = PairSiteCounts {
                        sites: pc.sites,
                        diffs: pc.diffs,
                        ts_purine: pc.ts_purine,
                        ts_pyrimidine: pc.ts_pyrimidine,
                        transversions: pc.transversions,
                    };
                }
            }
            out.push(c);
        }
    }
    out
}

fn cpu_tbr_best_bridge(
    e1_roots: &[u32],
    e1_count: usize,
    e2_roots: &[u32],
    e2_count: usize,
    pat_weights: &[u32],
    skip_pair: Option<(usize, usize)>,
) -> (usize, usize, usize) {
    let n_pat = pat_weights.len();
    let mut best = (0usize, 0usize, usize::MAX);
    for i1 in 0..e1_count {
        let r1 = &e1_roots[i1 * n_pat..(i1 + 1) * n_pat];
        for i2 in 0..e2_count {
            if skip_pair == Some((i1, i2)) {
                continue;
            }
            let r2 = &e2_roots[i2 * n_pat..(i2 + 1) * n_pat];
            let mut cost = 0usize;
            for p in 0..n_pat {
                if (r1[p] & r2[p]) == 0 {
                    cost += pat_weights[p] as usize;
                }
            }
            if cost < best.2 {
                best = (i1, i2, cost);
            }
        }
    }
    best
}

fn cpu_batch_insert_extra(
    dir_states: &[u32],
    n_pat: usize,
    edge_dirs: &[(usize, usize)],
    insert_states: &[u32],
    pat_weights: &[u32],
) -> Vec<usize> {
    edge_dirs
        .iter()
        .map(|&(du, dv)| {
            let su = &dir_states[du * n_pat..(du + 1) * n_pat];
            let sv = &dir_states[dv * n_pat..(dv + 1) * n_pat];
            let mut extra = 0usize;
            for p in 0..n_pat {
                let inter = su[p] & sv[p];
                let comb = if inter != 0 { inter } else { su[p] | sv[p] };
                if (comb & insert_states[p]) == 0 {
                    extra += pat_weights[p] as usize;
                }
            }
            extra
        })
        .collect()
}

fn try_gpu_for_tests(mut config: GpuConfig) -> Option<GpuContext> {
    config.force_gpu = true;
    match GpuContext::try_new(config) {
        Ok(ctx) => Some(ctx),
        Err(err) => {
            eprintln!("Skipping GPU hardware test (no hardware GPU adapter): {err}");
            None
        }
    }
}

#[test]
fn test_pack_sequences_padding_and_weights() {
    for nchar in [1usize, 3, 4, 5, 1025] {
        let ntax = 3;
        let mut flat = Vec::with_capacity(ntax * nchar);
        for t in 0..ntax {
            for c in 0..nchar {
                flat.push(((t + c) % 4) as u8);
            }
        }
        let (packed, words_per_seq) = pack_sequences(&flat, ntax, nchar);
        assert_eq!(words_per_seq, nchar.div_ceil(4));
        assert_eq!(packed.len(), ntax * words_per_seq);

        for t in 0..ntax {
            for pos in 0..(words_per_seq * 4) {
                let word = packed[t * words_per_seq + (pos / 4)];
                let byte = ((word >> ((pos % 4) * 8)) & 0xFF) as u8;
                if pos < nchar {
                    assert_eq!(byte, flat[t * nchar + pos]);
                } else {
                    assert_eq!(byte, INVALID);
                }
            }
        }

        let weights: Vec<u32> = (0..nchar).map(|i| (i % 3 + 1) as u32).collect();
        let padded = pad_weights(&weights, words_per_seq);
        assert_eq!(padded.len(), words_per_seq * 4);
        assert_eq!(&padded[..nchar], &weights[..]);
        assert!(padded[nchar..].iter().all(|&w| w == 0));
    }
}

#[test]
fn test_probe_devices_non_panicking() {
    let backends = compiled_backends();
    assert!(backends.contains(&GpuBackendKind::Wgpu));
    let _devices = probe_devices();
}

#[test]
fn test_auto_threshold_respects_force_flag() {
    let Ok(auto_ctx) = GpuContext::try_new(GpuConfig::default()) else {
        return;
    };
    let encoded = vec![0u8; 4 * 20];
    assert!(
        auto_ctx
            .pairwise_counts(&encoded, 4, 20, true, None)
            .unwrap()
            .is_none()
    );
    assert!(
        auto_ctx
            .fitch_tbr_best_bridge(&[1, 2], 1, &[1, 2], 1, &[1, 1], None)
            .unwrap()
            .is_none()
    );
    assert!(
        auto_ctx
            .fitch_batch_insert_extra(&[1, 2, 1, 2], 2, &[(0, 1)], &[1, 2], &[1, 1])
            .unwrap()
            .is_none()
    );
}

#[test]
fn test_gpu_pairwise_counts_dna_unweighted_and_weighted_matches_cpu() {
    let config = GpuConfig {
        max_pairs_per_chunk: 3,
        ..GpuConfig::force_gpu()
    };
    let Some(gpu) = try_gpu_for_tests(config) else {
        return;
    };

    let ntax = 6;
    let nchar = 1503; // Spans multiple 256-word (1024-site) tiles and non-multiple of 4
    let alphabet = b"ACGTU-N?R";
    let mut encoded = Vec::with_capacity(ntax);
    let mut flat = Vec::with_capacity(ntax * nchar);
    for t in 0..ntax {
        let mut raw = Vec::with_capacity(nchar);
        for s in 0..nchar {
            let idx = (t * 37 + s * 13 + (t ^ s)) % alphabet.len();
            raw.push(alphabet[idx]);
        }
        let enc = distance::encode_bytes(&raw, &DataType::Dna);
        flat.extend_from_slice(&enc);
        encoded.push(enc);
    }

    let expected_unweighted = cpu_pairwise_counts(&encoded, &DataType::Dna, None);
    let actual_unweighted = gpu
        .pairwise_counts(&flat, ntax, nchar, true, None)
        .unwrap()
        .expect("force_gpu should run");
    assert_eq!(actual_unweighted, expected_unweighted);

    let weights: Vec<u32> = (0..nchar).map(|s| ((s * 7) % 4) as u32).collect();
    let expected_weighted = cpu_pairwise_counts(&encoded, &DataType::Dna, Some(&weights));
    let actual_weighted = gpu
        .pairwise_counts(&flat, ntax, nchar, true, Some(&weights))
        .unwrap()
        .expect("force_gpu should run");
    assert_eq!(actual_weighted, expected_weighted);
}

#[test]
fn test_gpu_pairwise_counts_aa_unweighted_and_weighted_matches_cpu() {
    let Some(gpu) = try_gpu_for_tests(GpuConfig::force_gpu()) else {
        return;
    };

    let ntax = 5;
    let nchar = 1201;
    let alphabet = b"ARNDCQEGHILKMFPSTWYV-X?*";
    let mut encoded = Vec::with_capacity(ntax);
    let mut flat = Vec::with_capacity(ntax * nchar);
    for t in 0..ntax {
        let mut raw = Vec::with_capacity(nchar);
        for s in 0..nchar {
            let idx = (t * 19 + s * 29) % alphabet.len();
            raw.push(alphabet[idx]);
        }
        let enc = distance::encode_bytes(&raw, &DataType::Aa);
        flat.extend_from_slice(&enc);
        encoded.push(enc);
    }

    let expected_unweighted = cpu_pairwise_counts(&encoded, &DataType::Aa, None);
    let actual_unweighted = gpu
        .pairwise_counts(&flat, ntax, nchar, false, None)
        .unwrap()
        .expect("force_gpu should run");
    assert_eq!(actual_unweighted, expected_unweighted);

    let weights: Vec<u32> = (0..nchar).map(|s| ((s + 1) % 3) as u32).collect();
    let expected_weighted = cpu_pairwise_counts(&encoded, &DataType::Aa, Some(&weights));
    let actual_weighted = gpu
        .pairwise_counts(&flat, ntax, nchar, false, Some(&weights))
        .unwrap()
        .expect("force_gpu should run");
    assert_eq!(actual_weighted, expected_weighted);
}

#[test]
fn test_gpu_fitch_tbr_and_insert_extra_matches_cpu() {
    let Some(gpu) = try_gpu_for_tests(GpuConfig::force_gpu()) else {
        return;
    };

    let e1_count = 7;
    let e2_count = 9;
    let n_pat = 600; // > 256 tile size
    let pat_weights: Vec<u32> = (0..n_pat).map(|p| (p % 5) as u32).collect();

    let mut e1_roots = Vec::with_capacity(e1_count * n_pat);
    for i1 in 0..e1_count {
        for p in 0..n_pat {
            e1_roots.push(1u32 << ((i1 + p) % 4));
        }
    }
    let mut e2_roots = Vec::with_capacity(e2_count * n_pat);
    for i2 in 0..e2_count {
        for p in 0..n_pat {
            let mask = 1u32 << ((i2 * 3 + p) % 4);
            e2_roots.push(if p % 11 == 0 {
                mask | (1u32 << 2)
            } else {
                mask
            });
        }
    }

    // Make two pairs tie so we verify strict `<` row-major tie-breaking too
    let skip_pair = Some((0, 0));
    let expected_tbr = cpu_tbr_best_bridge(
        &e1_roots,
        e1_count,
        &e2_roots,
        e2_count,
        &pat_weights,
        skip_pair,
    );
    let actual_tbr = gpu
        .fitch_tbr_best_bridge(
            &e1_roots,
            e1_count,
            &e2_roots,
            e2_count,
            &pat_weights,
            skip_pair,
        )
        .unwrap()
        .expect("force_gpu should run");
    assert_eq!(actual_tbr, expected_tbr);

    let n_dirs = 8;
    let mut dir_states = Vec::with_capacity(n_dirs * n_pat);
    for d in 0..n_dirs {
        for p in 0..n_pat {
            dir_states.push((1u32 << ((d + p) % 4)) | if p % 7 == 0 { 0b11 } else { 0 });
        }
    }
    let edge_dirs = vec![(0, 1), (2, 3), (4, 5), (6, 7), (1, 6)];
    let insert_states: Vec<u32> = (0..n_pat).map(|p| 1u32 << (p % 4)).collect();

    let expected_ins =
        cpu_batch_insert_extra(&dir_states, n_pat, &edge_dirs, &insert_states, &pat_weights);
    let actual_ins = gpu
        .fitch_batch_insert_extra(&dir_states, n_pat, &edge_dirs, &insert_states, &pat_weights)
        .unwrap()
        .expect("force_gpu should run");
    assert_eq!(actual_ins, expected_ins);
}

#[test]
fn test_gpu_end_to_end_distance_matrix_and_parsimony() {
    let Some(gpu) = try_gpu_for_tests(GpuConfig::force_gpu()) else {
        return;
    };

    let taxa = ["T1", "T2", "T3", "T4", "T5", "T6", "T7", "T8"];
    let motifs = [
        b"AAAAAAAACCCCCCCCGGGGGGGGTTTTTTTT",
        b"AAAAAAAACCCCCCCCGGGGGGGGTTTTTTTA",
        b"CCCCCCCCAAAAAAAATTTTTTTTGGGGGGGG",
        b"CCCCCCCCAAAAAAAATTTTTTTTGGGGGGGA",
        b"GGGGGGGGTTTTTTTTAAAAAAAACCCCCCCC",
        b"GGGGGGGGTTTTTTTTAAAAAAAACCCCCCCA",
        b"TTTTTTTTGGGGGGGGCCCCCCCCAAAAAAAA",
        b"TTTTTTTTGGGGGGGGCCCCCCCCAAAAAAAC",
    ];
    let mut owned = Vec::new();
    for m in motifs {
        let mut s = Vec::with_capacity(m.len() * 10);
        for _ in 0..10 {
            s.extend_from_slice(m);
        }
        owned.push(s);
    }

    let mut matrix = SeqMatrix::new();
    for (name, seq) in taxa.iter().zip(&owned) {
        matrix.insert((*name).to_string(), seq);
    }

    for model in [
        DistanceModel::Uncorrected,
        DistanceModel::JukesCantor,
        DistanceModel::Kimura2P,
        DistanceModel::TamuraNei,
    ] {
        let dm_cpu = DistanceMatrix::from_seq_matrix(&matrix, &DataType::Dna, &model).unwrap();
        let dm_gpu =
            DistanceMatrix::from_seq_matrix_with_compute(&matrix, &DataType::Dna, &model, &gpu)
                .unwrap();
        assert_eq!(dm_cpu.values, dm_gpu.values);
    }

    let nj_opts = TreeEstimateOptions {
        method: TreeMethod::Nj,
        model: DistanceModel::Kimura2P,
        bootstrap: 5,
        seed: 42,
        ..Default::default()
    };
    let cpu_nj =
        estimate_matrix_with_compute(&matrix, &DataType::Dna, &nj_opts, &CpuBackend).unwrap();
    let gpu_nj = estimate_matrix_with_compute(&matrix, &DataType::Dna, &nj_opts, &gpu).unwrap();
    assert_eq!(
        to_newick_string(&cpu_nj.tree, &Default::default()),
        to_newick_string(&gpu_nj.tree, &Default::default())
    );

    let mp_opts = ParsimonyOptions {
        search: ParsimonySearch::Heuristic,
        swap: BranchSwap::Tbr,
        replicates: 3,
        seed: 7,
        ..Default::default()
    };
    let cpu_mp =
        estimate_parsimony_with_compute(&matrix, &DataType::Dna, &mp_opts, &CpuBackend).unwrap();
    let gpu_mp = estimate_parsimony_with_compute(&matrix, &DataType::Dna, &mp_opts, &gpu).unwrap();
    assert_eq!(cpu_mp.score, gpu_mp.score);
    assert_eq!(
        to_newick_string(&cpu_mp.tree, &Default::default()),
        to_newick_string(&gpu_mp.tree, &Default::default())
    );
}

#[allow(clippy::too_many_arguments)]
fn cpu_tree_split_distances(
    tree_offsets: &[u32],
    split_ids: &[u32],
    split_weights: &[f32],
    tip_weights: &[f32],
    n_taxa: usize,
    pair_a: &[u32],
    pair_b: &[u32],
    weighted: bool,
) -> Vec<TreePairSplitResult> {
    pair_a
        .iter()
        .zip(pair_b.iter())
        .map(|(&a, &b)| {
            let mut ia = tree_offsets[a as usize] as usize;
            let end_a = tree_offsets[a as usize + 1] as usize;
            let mut ib = tree_offsets[b as usize] as usize;
            let end_b = tree_offsets[b as usize + 1] as usize;
            let mut shared = 0u32;
            let mut wrf = 0.0f64;
            let mut kf_sq = 0.0f64;
            while ia < end_a && ib < end_b {
                let sa = split_ids[ia];
                let sb = split_ids[ib];
                if sa == sb {
                    shared += 1;
                    if weighted {
                        let d = f64::from(split_weights[ia]) - f64::from(split_weights[ib]);
                        wrf += d.abs();
                        kf_sq += d * d;
                    }
                    ia += 1;
                    ib += 1;
                } else if sa < sb {
                    if weighted {
                        let w = f64::from(split_weights[ia]);
                        wrf += w.abs();
                        kf_sq += w * w;
                    }
                    ia += 1;
                } else {
                    if weighted {
                        let w = f64::from(split_weights[ib]);
                        wrf += w.abs();
                        kf_sq += w * w;
                    }
                    ib += 1;
                }
            }
            if weighted {
                while ia < end_a {
                    let w = f64::from(split_weights[ia]);
                    wrf += w.abs();
                    kf_sq += w * w;
                    ia += 1;
                }
                while ib < end_b {
                    let w = f64::from(split_weights[ib]);
                    wrf += w.abs();
                    kf_sq += w * w;
                    ib += 1;
                }
                let ba = a as usize * n_taxa;
                let bb = b as usize * n_taxa;
                for k in 0..n_taxa {
                    let d = f64::from(tip_weights[ba + k]) - f64::from(tip_weights[bb + k]);
                    wrf += d.abs();
                    kf_sq += d * d;
                }
            }
            TreePairSplitResult {
                shared_splits: shared,
                wrf,
                kf_sq,
            }
        })
        .collect()
}

#[test]
fn test_gpu_tree_split_distances_equivalence_and_chunking() {
    let config = GpuConfig {
        max_pairs_per_chunk: 3,
        ..GpuConfig::force_gpu()
    };
    let Some(gpu) = try_gpu_for_tests(config) else {
        return;
    };

    // 4 trees over 5 taxa; tree 3 is a star tree with 0 internal splits
    let tree_offsets = [0u32, 2, 4, 6, 6];
    let split_ids = [0u32, 2, 0, 3, 1, 2];
    let split_weights = [0.2f32, 0.5, 0.25, 0.7, 0.15, 0.4];
    let tip_weights = [
        0.1f32, 0.2, 0.3, 0.4, 0.5, // tree 0
        0.1, 0.25, 0.3, 0.45, 0.5, // tree 1
        0.2, 0.2, 0.35, 0.4, 0.55, // tree 2
        0.1, 0.1, 0.1, 0.1, 0.1, // tree 3 (star)
    ];
    let pair_a = [0u32, 0, 0, 1, 1, 2];
    let pair_b = [1u32, 2, 3, 2, 3, 3];

    for weighted in [false, true] {
        let expected = cpu_tree_split_distances(
            &tree_offsets,
            &split_ids,
            &split_weights,
            &tip_weights,
            5,
            &pair_a,
            &pair_b,
            weighted,
        );
        let actual = gpu
            .tree_split_distances(
                &tree_offsets,
                &split_ids,
                &split_weights,
                &tip_weights,
                5,
                &pair_a,
                &pair_b,
                weighted,
            )
            .unwrap()
            .expect("force_gpu should run");
        assert_eq!(actual.len(), expected.len());
        for (a, e) in actual.iter().zip(expected.iter()) {
            assert_eq!(a.shared_splits, e.shared_splits);
            if weighted {
                assert!((a.wrf - e.wrf).abs() < 1e-4, "{} vs {}", a.wrf, e.wrf);
                assert!(
                    (a.kf_sq - e.kf_sq).abs() < 1e-4,
                    "{} vs {}",
                    a.kf_sq,
                    e.kf_sq
                );
            }
        }
    }

    // Also test empty split_ids (all star trees)
    let star_offsets = [0u32, 0, 0];
    let star_tips = [0.1f32, 0.2, 0.3, 0.2, 0.4, 0.3];
    let actual_star = gpu
        .tree_split_distances(&star_offsets, &[], &[], &star_tips, 3, &[0], &[1], true)
        .unwrap()
        .expect("force_gpu should run for star trees");
    assert_eq!(actual_star[0].shared_splits, 0);
    assert!((actual_star[0].wrf - 0.3).abs() < 1e-5);
}

#[test]
fn test_gpu_tree_distance_end_to_end_modes() {
    let Some(gpu) = try_gpu_for_tests(GpuConfig::force_gpu()) else {
        return;
    };
    let gpu: Arc<dyn ComputeBackend> = Arc::new(gpu);
    let cpu: Arc<dyn ComputeBackend> = Arc::new(CpuBackend);

    let parse =
        |s: &str| NewickParser::parse_bytes(s.as_bytes(), &ParseOptions::default()).unwrap();
    let trees = vec![
        parse("(((A:0.1,B:0.2):0.3,C:0.4):0.5,(D:0.6,E:0.7):0.8);"),
        parse("(((A:0.12,B:0.18):0.31,D:0.42):0.49,(C:0.61,E:0.68):0.82);"),
        parse("((A:0.1,C:0.2):0.3,(B:0.4,(D:0.5,E:0.6):0.7):0.8);"),
        parse("(A:0.1,B:0.2,C:0.3,D:0.4,E:0.5);"),
    ];
    let target = parse("(((A:0.1,B:0.2):0.3,C:0.4):0.5,(D:0.6,E:0.7):0.8);");

    for rooted_mode in [RootedMode::Unrooted, RootedMode::Rooted] {
        let opts = TreeDistanceOptions {
            metrics: TreeDistanceMetric::ALL.to_vec(),
            rooted_mode,
            ..Default::default()
        };
        let cpu_all = compute_tree_distances_with_compute(&trees, &opts, Arc::clone(&cpu)).unwrap();
        let gpu_all = compute_tree_distances_with_compute(&trees, &opts, Arc::clone(&gpu)).unwrap();
        assert_eq!(cpu_all.pairs.len(), gpu_all.pairs.len());
        for (c, g) in cpu_all.pairs.iter().zip(gpu_all.pairs.iter()) {
            assert_eq!(c.rf, g.rf);
            assert_eq!(c.nrf, g.nrf);
            assert!((c.wrf.unwrap() - g.wrf.unwrap()).abs() < 1e-4);
            assert!((c.kf.unwrap() - g.kf.unwrap()).abs() < 1e-4);
        }

        let cpu_tgt = compute_target_distances(&trees, &target, &opts, Arc::clone(&cpu)).unwrap();
        let gpu_tgt = compute_target_distances(&trees, &target, &opts, Arc::clone(&gpu)).unwrap();
        for (c, g) in cpu_tgt.pairs.iter().zip(gpu_tgt.pairs.iter()) {
            assert_eq!(c.rf, g.rf);
            assert_eq!(c.nrf, g.nrf);
            assert!((c.wrf.unwrap() - g.wrf.unwrap()).abs() < 1e-4);
            assert!((c.kf.unwrap() - g.kf.unwrap()).abs() < 1e-4);
        }

        let cpu_two =
            compute_two_set_distances(&trees[..2], &trees[2..], &opts, Arc::clone(&cpu)).unwrap();
        let gpu_two =
            compute_two_set_distances(&trees[..2], &trees[2..], &opts, Arc::clone(&gpu)).unwrap();
        for (c, g) in cpu_two.pairs.iter().zip(gpu_two.pairs.iter()) {
            assert_eq!(c.rf, g.rf);
            assert_eq!(c.nrf, g.nrf);
            assert!((c.wrf.unwrap() - g.wrf.unwrap()).abs() < 1e-4);
            assert!((c.kf.unwrap() - g.kf.unwrap()).abs() < 1e-4);
        }
    }
}

#[test]
fn test_gpu_tree_split_distances_rejects_mismatched_buffers() {
    let Some(gpu) = try_gpu_for_tests(GpuConfig::force_gpu()) else {
        return;
    };

    let tree_offsets = [0u32, 1, 2];
    let split_ids = [0u32, 1];
    let split_weights = [0.2f32, 0.4];
    let tip_weights = [0.1f32, 0.2, 0.3, 0.4, 0.5, 0.6];

    // Short split_weights when weighted=true
    assert!(
        gpu.tree_split_distances(
            &tree_offsets,
            &split_ids,
            &[0.2f32],
            &tip_weights,
            3,
            &[0],
            &[1],
            true,
        )
        .is_err()
    );

    // Short tip_weights when weighted=true
    assert!(
        gpu.tree_split_distances(
            &tree_offsets,
            &split_ids,
            &split_weights,
            &[0.1f32, 0.2],
            3,
            &[0],
            &[1],
            true,
        )
        .is_err()
    );

    // Out-of-bounds pair index
    assert!(
        gpu.tree_split_distances(&tree_offsets, &split_ids, &[], &[], 3, &[0], &[2], false)
            .is_err()
    );

    // Out-of-bounds tree_offsets
    assert!(
        gpu.tree_split_distances(&[0u32, 1, 5], &split_ids, &[], &[], 3, &[0], &[1], false)
            .is_err()
    );
}

#[test]
fn test_gpu_dispatch_counter_tracks_kernels_that_ran() {
    let Ok(auto_ctx) = GpuContext::try_new(GpuConfig::default()) else {
        return;
    };
    let encoded = vec![0u8; 4 * 20];
    assert_eq!(auto_ctx.gpu_dispatches(), Some(0));
    assert!(
        auto_ctx
            .pairwise_counts(&encoded, 4, 20, true, None)
            .unwrap()
            .is_none()
    );
    assert!(!auto_ctx.offloads_pairwise_counts(4, 20));
    assert_eq!(auto_ctx.gpu_dispatches(), Some(0));
    let used = auto_ctx.used_device_info();
    assert!(!used.is_gpu);
    assert_eq!(used.backend, "cpu");

    let Some(gpu) = try_gpu_for_tests(GpuConfig::default()) else {
        return;
    };
    let shared = gpu.clone();
    assert!(
        gpu.pairwise_counts(&encoded, 4, 20, true, None)
            .unwrap()
            .is_some()
    );
    assert!(
        gpu.fitch_batch_insert_extra(&[1, 2, 1, 2], 2, &[(0, 1)], &[1, 2], &[1, 1])
            .unwrap()
            .is_some()
    );
    // An empty pair list launches nothing.
    assert!(
        gpu.tree_split_distances(&[0, 0], &[], &[], &[], 3, &[], &[], false)
            .unwrap()
            .is_some()
    );
    assert_eq!(gpu.gpu_dispatches(), Some(2));
    assert_eq!(shared.gpu_dispatches(), Some(2));
    assert_eq!(gpu.used_device_info(), gpu.device_info());

    shared.reset_gpu_dispatches();
    assert_eq!(gpu.gpu_dispatches(), Some(0));
    assert!(!gpu.used_device_info().is_gpu);
}

#[test]
fn test_auto_mode_integrated_gpu_offload_policy() {
    let config = GpuConfig {
        pairwise_work_threshold: 0,
        parsimony_work_threshold: 0,
        integrated_pairwise_max_bytes: 40,
        ..GpuConfig::default()
    };
    let Ok(auto_ctx) = GpuContext::try_new(config.clone()) else {
        return;
    };
    let integrated = auto_ctx.is_integrated();
    assert_eq!(auto_ctx.offloads_parsimony(), !integrated);
    assert!(auto_ctx.offloads_pairwise_counts(4, 10));
    assert_eq!(auto_ctx.offloads_pairwise_counts(4, 20), !integrated);
    assert!(!auto_ctx.offloads_pairwise_counts(1, 20));

    let small = vec![0u8; 4 * 10];
    let large = vec![0u8; 4 * 20];
    let small_counts = auto_ctx.pairwise_counts(&small, 4, 10, true, None).unwrap();
    assert!(small_counts.is_some());
    let large_counts = auto_ctx.pairwise_counts(&large, 4, 20, true, None).unwrap();
    assert_eq!(large_counts.is_none(), integrated);

    let insert = auto_ctx
        .fitch_batch_insert_extra(&[1, 2, 1, 2], 2, &[(0, 1)], &[1, 2], &[1, 1])
        .unwrap();
    assert_eq!(insert.is_none(), integrated);
    let bridge = auto_ctx
        .fitch_tbr_best_bridge(&[1, 2], 1, &[1, 2], 1, &[1, 1], None)
        .unwrap();
    assert_eq!(bridge.is_none(), integrated);

    let expected = if integrated { 1 } else { 4 };
    assert_eq!(auto_ctx.gpu_dispatches(), Some(expected));

    // Forcing the GPU bypasses the integrated GPU policy.
    let Some(forced) = try_gpu_for_tests(config) else {
        return;
    };
    assert!(forced.offloads_parsimony());
    assert!(forced.offloads_pairwise_counts(4, 20));
    assert!(
        forced
            .pairwise_counts(&large, 4, 20, true, None)
            .unwrap()
            .is_some()
    );
    assert!(
        forced
            .fitch_tbr_best_bridge(&[1, 2], 1, &[1, 2], 1, &[1, 1], None)
            .unwrap()
            .is_some()
    );
    assert_eq!(forced.gpu_dispatches(), Some(2));
}
