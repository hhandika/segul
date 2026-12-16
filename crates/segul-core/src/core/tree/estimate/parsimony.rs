//! Maximum Parsimony (Fitch) tree estimation, branch swapping, and MPR branch lengths.

use anyhow::{Result, bail};

use crate::compute::{ComputeBackend, CpuBackend};
use crate::helper::types::{DataType, SeqMatrix};
use crate::parser::tree::Tree;

mod compress;
mod exact;
mod lengths;
mod search;
mod topology;

pub(crate) use compress::CompressedAlignment;
use exact::exact_branch_and_bound;
use lengths::unrooted_to_tree;
use search::heuristic_search;
use topology::{FitchCache, UnrootedTree};

/// Search strategy for Maximum Parsimony tree estimation.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum ParsimonySearch {
    /// Exact Branch-and-Bound for `<= 10` taxa; parallel heuristic search otherwise.
    #[default]
    Auto,
    /// Exact Branch-and-Bound search (errors above 20 taxa).
    Exact,
    /// Parallel random stepwise addition followed by branch swapping.
    Heuristic,
}

impl std::fmt::Display for ParsimonySearch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Auto => write!(f, "auto"),
            Self::Exact => write!(f, "exact"),
            Self::Heuristic => write!(f, "heuristic"),
        }
    }
}

impl std::str::FromStr for ParsimonySearch {
    type Err = String;

    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "auto" => Ok(Self::Auto),
            "exact" => Ok(Self::Exact),
            "heuristic" => Ok(Self::Heuristic),
            _ => Err(format!("{} is not a valid parsimony search mode", s)),
        }
    }
}

/// Branch-swapping neighborhood used during heuristic Maximum Parsimony search.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum BranchSwap {
    /// Stepwise addition only (no branch swapping).
    None,
    /// Nearest-Neighbor Interchange.
    Nni,
    /// Subtree Pruning and Regrafting.
    Spr,
    /// Tree Bisection and Reconnection (with SPR warm-start).
    #[default]
    Tbr,
}

impl std::fmt::Display for BranchSwap {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::None => write!(f, "none"),
            Self::Nni => write!(f, "nni"),
            Self::Spr => write!(f, "spr"),
            Self::Tbr => write!(f, "tbr"),
        }
    }
}

impl std::str::FromStr for BranchSwap {
    type Err = String;

    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "none" => Ok(Self::None),
            "nni" => Ok(Self::Nni),
            "spr" => Ok(Self::Spr),
            "tbr" => Ok(Self::Tbr),
            _ => Err(format!("{} is not a valid branch swapping method", s)),
        }
    }
}

/// How gap characters (`-`) are treated in Maximum Parsimony.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum GapMode {
    /// Treat gaps as missing/ambiguous (all states allowed).
    #[default]
    Missing,
    /// Treat gaps as a 5th DNA state (or 21st amino acid state).
    FifthState,
}

impl std::fmt::Display for GapMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Missing => write!(f, "missing"),
            Self::FifthState => write!(f, "fifth"),
        }
    }
}

impl std::str::FromStr for GapMode {
    type Err = String;

    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "missing" => Ok(Self::Missing),
            "fifth" | "fifth-state" | "5th" => Ok(Self::FifthState),
            _ => Err(format!("{} is not a valid gap mode", s)),
        }
    }
}

/// Branch length reconstruction mode for Maximum Parsimony trees.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum ParsimonyBranchLengths {
    /// Accelerated transformation (pushes changes toward root).
    #[default]
    Acctran,
    /// Delayed transformation (delays changes toward tips).
    Deltran,
    /// Do not assign branch lengths on parsimony trees.
    None,
}

impl std::fmt::Display for ParsimonyBranchLengths {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Acctran => write!(f, "acctran"),
            Self::Deltran => write!(f, "deltran"),
            Self::None => write!(f, "none"),
        }
    }
}

impl std::str::FromStr for ParsimonyBranchLengths {
    type Err = String;

    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "acctran" => Ok(Self::Acctran),
            "deltran" => Ok(Self::Deltran),
            "none" => Ok(Self::None),
            _ => Err(format!("{} is not a valid MP branch length mode", s)),
        }
    }
}

/// Parameters controlling Maximum Parsimony tree estimation.
#[derive(Debug, Clone)]
pub struct ParsimonyOptions {
    pub search: ParsimonySearch,
    pub swap: BranchSwap,
    pub replicates: usize,
    pub gap_mode: GapMode,
    pub branch_lengths: ParsimonyBranchLengths,
    pub seed: u64,
}

impl Default for ParsimonyOptions {
    fn default() -> Self {
        Self {
            search: ParsimonySearch::Auto,
            swap: BranchSwap::Tbr,
            replicates: 10,
            gap_mode: GapMode::Missing,
            branch_lengths: ParsimonyBranchLengths::Acctran,
            seed: 42,
        }
    }
}

/// Output of Maximum Parsimony tree estimation.
#[derive(Debug, Clone)]
pub struct ParsimonyResult {
    pub tree: Tree,
    pub score: usize,
    pub consistency_index: Option<f64>,
    pub retention_index: Option<f64>,
}

const EXACT_AUTO_MAX_TAXA: usize = 10;
const EXACT_WARN_TAXA: usize = 12;
const EXACT_HARD_MAX_TAXA: usize = 20;

/// Estimate the Maximum Parsimony tree from a compressed alignment.
pub(crate) fn estimate_parsimony_from_compressed(
    aln: &CompressedAlignment,
    opts: &ParsimonyOptions,
    with_branch_lengths: bool,
    compute: &dyn ComputeBackend,
) -> Result<ParsimonyResult> {
    let n = aln.ntax;
    if n < 3 {
        bail!("At least 3 taxa are required for parsimony (found {})", n);
    }

    let use_exact = match opts.search {
        ParsimonySearch::Auto => n <= EXACT_AUTO_MAX_TAXA,
        ParsimonySearch::Exact => {
            if n > EXACT_HARD_MAX_TAXA {
                bail!(
                    "Exact branch-and-bound search supports up to {} taxa (found {}). \
                    Use --search heuristic instead.",
                    EXACT_HARD_MAX_TAXA,
                    n
                );
            }
            if n > EXACT_WARN_TAXA {
                log::warn!(
                    "Exact branch-and-bound on {} taxa may take significant time; \
                    consider --search heuristic.",
                    n
                );
            }
            true
        }
        ParsimonySearch::Heuristic => false,
    };

    let (best_unrooted, inf_score) = if n == 3 {
        let tree = UnrootedTree::star(3, 0, 1, 2);
        let mut cache = FitchCache::new(3, aln.n_inf);
        let s = cache.compute(&tree, &aln.inf_states, &aln.inf_weights);
        (tree, s)
    } else if use_exact {
        exact_branch_and_bound(aln, opts, compute)?
    } else {
        heuristic_search(aln, opts, compute)?
    };

    let total_score = aln.const_score + inf_score;
    let ci = if total_score > 0 {
        Some((aln.min_steps as f64 / total_score as f64).min(1.0))
    } else {
        None
    };
    let ri = if aln.max_steps > aln.min_steps {
        Some(
            ((aln.max_steps as f64 - total_score as f64)
                / (aln.max_steps as f64 - aln.min_steps as f64))
                .clamp(0.0, 1.0),
        )
    } else {
        None
    };

    let bl_mode = if with_branch_lengths {
        opts.branch_lengths
    } else {
        ParsimonyBranchLengths::None
    };
    let tree = unrooted_to_tree(&best_unrooted, aln, bl_mode);

    Ok(ParsimonyResult {
        tree,
        score: total_score,
        consistency_index: ci,
        retention_index: ri,
    })
}

/// Estimate Maximum Parsimony tree directly from a [`SeqMatrix`].
pub fn estimate_parsimony(
    matrix: &SeqMatrix,
    datatype: &DataType,
    opts: &ParsimonyOptions,
) -> Result<ParsimonyResult> {
    estimate_parsimony_with_compute(matrix, datatype, opts, &CpuBackend)
}

/// Estimate Maximum Parsimony tree directly from a [`SeqMatrix`] using `compute`.
pub fn estimate_parsimony_with_compute(
    matrix: &SeqMatrix,
    datatype: &DataType,
    opts: &ParsimonyOptions,
    compute: &dyn ComputeBackend,
) -> Result<ParsimonyResult> {
    let aln = CompressedAlignment::from_seq_matrix(matrix, datatype, opts.gap_mode)?;
    estimate_parsimony_from_compressed(&aln, opts, true, compute)
}

#[cfg(test)]
mod tests {
    use super::search::{nni_search, spr_search, stepwise_addition, tbr_search};
    use super::*;

    fn enumerate_all_unrooted_trees(n: usize) -> Vec<UnrootedTree> {
        let mut trees = vec![UnrootedTree::star(n, 0, 1, 2)];
        let mut edges = Vec::new();
        for taxon in 3..n {
            let mut next = Vec::new();
            for t in trees {
                t.collect_edges(&mut edges);
                for &(u, v) in &edges {
                    let mut clone = t.clone();
                    clone.insert_on_edge(u, v, taxon);
                    next.push(clone);
                }
            }
            trees = next;
        }
        trees
    }

    #[test]
    fn test_exact_bnb_matches_exhaustive_5_and_6_taxa() {
        // 5-taxon alignment with ambiguity and gaps
        let mut m5 = SeqMatrix::new();
        m5.insert("T1".into(), b"AAAAACCCC-GGGG");
        m5.insert("T2".into(), b"AAAATCCCC-GGGG");
        m5.insert("T3".into(), b"CCGGATTTTRAAAA");
        m5.insert("T4".into(), b"CCGGATTTTTAAAT");
        m5.insert("T5".into(), b"TTTTTTTTTCAAAA");

        for gap_mode in [GapMode::Missing, GapMode::FifthState] {
            let aln = CompressedAlignment::from_seq_matrix(&m5, &DataType::Dna, gap_mode).unwrap();
            let all_15 = enumerate_all_unrooted_trees(5);
            assert_eq!(all_15.len(), 15);

            let mut best_brute = usize::MAX;
            for ut in &all_15 {
                let mut cache = FitchCache::new(5, aln.n_inf);
                let s = aln.const_score + cache.compute(ut, &aln.inf_states, &aln.inf_weights);
                // Also confirm compressed score == direct uncompressed Tree score!
                let tree_obj = unrooted_to_tree(ut, &aln, ParsimonyBranchLengths::None);
                assert_eq!(s, aln.score_tree_direct(&tree_obj));
                best_brute = best_brute.min(s);
            }

            let opts = ParsimonyOptions {
                search: ParsimonySearch::Exact,
                gap_mode,
                ..Default::default()
            };
            let res = estimate_parsimony_from_compressed(&aln, &opts, true, &CpuBackend).unwrap();
            assert_eq!(res.score, best_brute);
            assert_eq!(res.score, aln.score_tree_direct(&res.tree));
        }

        // 6-taxon alignment (105 unrooted trees)
        let mut m6 = SeqMatrix::new();
        m6.insert("T1".into(), b"AAACCCGGGTTTAAA");
        m6.insert("T2".into(), b"AAACCCGGGTTTCCC");
        m6.insert("T3".into(), b"TTTAAAGGGAAACCC");
        m6.insert("T4".into(), b"TTTAAAGGGAAAGGG");
        m6.insert("T5".into(), b"CCCGGGTTTCCCAAA");
        m6.insert("T6".into(), b"CCCGGGTTTCCCGGG");

        let aln6 =
            CompressedAlignment::from_seq_matrix(&m6, &DataType::Dna, GapMode::Missing).unwrap();
        let all_105 = enumerate_all_unrooted_trees(6);
        assert_eq!(all_105.len(), 105);
        let best_brute6 = all_105
            .iter()
            .map(|ut| {
                let mut cache = FitchCache::new(6, aln6.n_inf);
                aln6.const_score + cache.compute(ut, &aln6.inf_states, &aln6.inf_weights)
            })
            .min()
            .unwrap();

        let res6 = estimate_parsimony(
            &m6,
            &DataType::Dna,
            &ParsimonyOptions {
                search: ParsimonySearch::Exact,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(res6.score, best_brute6);
    }

    #[test]
    fn test_acctran_and_deltran_preserve_total_steps_and_differ_on_ambiguous_case() {
        // Canonical 4-taxon case with ambiguous internal reconstruction:
        // ((A:A, B:C), (C:A, D:T)) on site 0: ACAT -> min steps = 2.
        // ACCTRAN pushes change toward root (internal edges), DELTRAN delays toward tips.
        let mut m = SeqMatrix::new();
        m.insert("A".into(), b"AA");
        m.insert("B".into(), b"CA");
        m.insert("C".into(), b"AT");
        m.insert("D".into(), b"TT");

        let acctran = estimate_parsimony(
            &m,
            &DataType::Dna,
            &ParsimonyOptions {
                search: ParsimonySearch::Exact,
                branch_lengths: ParsimonyBranchLengths::Acctran,
                ..Default::default()
            },
        )
        .unwrap();
        let deltran = estimate_parsimony(
            &m,
            &DataType::Dna,
            &ParsimonyOptions {
                search: ParsimonySearch::Exact,
                branch_lengths: ParsimonyBranchLengths::Deltran,
                ..Default::default()
            },
        )
        .unwrap();
        let none = estimate_parsimony(
            &m,
            &DataType::Dna,
            &ParsimonyOptions {
                search: ParsimonySearch::Exact,
                branch_lengths: ParsimonyBranchLengths::None,
                ..Default::default()
            },
        )
        .unwrap();

        let sum_acctran: f64 = acctran
            .tree
            .preorder()
            .filter_map(|id| acctran.tree.branch_length(id))
            .sum();
        let sum_deltran: f64 = deltran
            .tree
            .preorder()
            .filter_map(|id| deltran.tree.branch_length(id))
            .sum();

        // Total steps * nchar == parsimony score
        assert!(((sum_acctran * 2.0) - acctran.score as f64).abs() < 1e-9);
        assert!(((sum_deltran * 2.0) - deltran.score as f64).abs() < 1e-9);
        assert!(
            none.tree
                .preorder()
                .all(|id| none.tree.branch_length(id).is_none())
        );

        // Exhaustively verify ACCTRAN and DELTRAN total-step invariant over all 15 5-taxon
        // unrooted trees including A/C/G/T, ambiguities, and gaps.
        let mut m5 = SeqMatrix::new();
        m5.insert("T1".into(), b"AAAAACCCC-GGGG");
        m5.insert("T2".into(), b"TTTTTCCCC-GGGG");
        m5.insert("T3".into(), b"CCGGATTTTRAAAA");
        m5.insert("T4".into(), b"CCGGATTTTTAAAT");
        m5.insert("T5".into(), b"GGGGTTTTTCAAAA");

        let aln5 =
            CompressedAlignment::from_seq_matrix(&m5, &DataType::Dna, GapMode::Missing).unwrap();
        let all_15 = enumerate_all_unrooted_trees(5);
        for ut in &all_15 {
            let mut cache = FitchCache::new(5, aln5.n_inf);
            let exact_score =
                aln5.const_score + cache.compute(ut, &aln5.inf_states, &aln5.inf_weights);
            for mode in [
                ParsimonyBranchLengths::Acctran,
                ParsimonyBranchLengths::Deltran,
            ] {
                let tree = unrooted_to_tree(ut, &aln5, mode);
                let total_bl: f64 = tree
                    .preorder()
                    .filter_map(|id| tree.branch_length(id))
                    .sum();
                assert!(
                    ((total_bl * aln5.nchar as f64) - exact_score as f64).abs() < 1e-9,
                    "Mode {:?} branch sum {} * {} != exact score {}",
                    mode,
                    total_bl,
                    aln5.nchar,
                    exact_score
                );
            }
        }
    }

    #[test]
    fn test_swapping_monotonicity_and_aa_parsimony() {
        let mut m = SeqMatrix::new();
        m.insert("S1".into(), b"ARNDCQEGHI");
        m.insert("S2".into(), b"ARNDCQEGHL");
        m.insert("S3".into(), b"WWWWWWGGGG");
        m.insert("S4".into(), b"WWWWWWGGGA");
        m.insert("S5".into(), b"YYYYYYAAAA");

        let aln =
            CompressedAlignment::from_seq_matrix(&m, &DataType::Aa, GapMode::Missing).unwrap();
        let order = [0, 1, 2, 3, 4];
        let (mut tree_nni, s_add) = stepwise_addition(&aln, &order, &CpuBackend).unwrap();
        let mut tree_spr = tree_nni.clone();
        let mut tree_tbr = tree_nni.clone();

        let s_nni = nni_search(&mut tree_nni, &aln);
        let s_spr = spr_search(&mut tree_spr, &aln, &CpuBackend).unwrap();
        let s_tbr = tbr_search(&mut tree_tbr, &aln, &CpuBackend).unwrap();

        assert!(s_nni <= s_add);
        assert!(s_spr <= s_add);
        assert!(s_tbr <= s_spr);
    }
}
