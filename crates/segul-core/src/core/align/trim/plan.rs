//! Decide which sites of an alignment to trim. The trimming task and the
//! alignment viewers share this code, so a preview always matches the result.

use std::collections::BTreeMap;

use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::report::spec::AlignTrimCriterion;
use crate::report::stats::TrimSiteStats;
use crate::stats::sequence::SiteTally;

// Sites tallied at once.
const SITE_BLOCK: usize = 4096;
const CODON: usize = 3;
// A, C, G, T, and missing data.
const DNA_KINDS: usize = 5;

/// Which sites to remove, and how to treat their neighbors.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TrimOptions {
    /// A site is kept only when it meets every criterion.
    pub criteria: Vec<AlignTrimCriterion>,
    /// Remove the whole codon when one of its sites is removed.
    pub codon: bool,
    /// Remove sites only at the two ends of the alignment.
    pub ends_only: bool,
    /// Remove kept blocks shorter than this many sites.
    pub min_block: Option<usize>,
    /// Also write the removed sites as alignments.
    pub save_removed: bool,
}

/// Why a site was removed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemovalReason {
    MissingData,
    ParsInf,
    AutoGap,
    Singleton,
    Entropy,
    /// Another site of its codon was removed.
    Codon,
    /// The kept block around it was too short.
    ShortBlock,
}

/// Zero-based, half-open run of sites removed for one reason.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RemovedRange {
    pub start: usize,
    pub end: usize,
    pub reason: RemovalReason,
}

/// Content of one site, all that trimming needs to know about it.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct SiteRecord {
    /// Rows with a gap or missing data.
    pub missing: u32,
    /// Rows with G or C. DNA only.
    pub gc: u32,
    /// Rows with A, C, G, or T. DNA only.
    pub bases: u32,
    /// Shannon entropy, in bits.
    pub entropy: f32,
    /// Distinct states, without gaps and ambiguity codes.
    pub states: u8,
    /// States found in at least two rows.
    pub shared_states: u8,
}

/// Sites kept and removed.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TrimPlan {
    /// Sites before trimming.
    pub length: usize,
    /// Zero-based, half-open runs of kept sites, in order.
    pub kept: Vec<(usize, usize)>,
    /// Removed sites, in order.
    pub removed: Vec<RemovedRange>,
    /// Largest share of missing data kept by the automatic gap cutoff.
    pub gap_cutoff: Option<f64>,
    // First trimmed site of each kept run.
    starts: Vec<usize>,
}

impl RemovalReason {
    /// Name used in reports and tables.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::MissingData => "missing_data",
            Self::ParsInf => "pars_inf",
            Self::AutoGap => "auto_gap",
            Self::Singleton => "singleton",
            Self::Entropy => "entropy",
            Self::Codon => "codon",
            Self::ShortBlock => "short_block",
        }
    }
}

impl From<&AlignTrimCriterion> for RemovalReason {
    fn from(criterion: &AlignTrimCriterion) -> Self {
        match criterion {
            AlignTrimCriterion::MissingData { .. } => Self::MissingData,
            AlignTrimCriterion::ParsInf { .. } => Self::ParsInf,
            AlignTrimCriterion::AutoGap => Self::AutoGap,
            AlignTrimCriterion::Singletons => Self::Singleton,
            AlignTrimCriterion::Entropy { .. } => Self::Entropy,
        }
    }
}

impl TrimOptions {
    /// Options with `criteria` and nothing else.
    pub fn new(criteria: Vec<AlignTrimCriterion>) -> Self {
        Self {
            criteria,
            ..Self::default()
        }
    }

    /// Check that the options make sense together.
    pub fn validate(&self) -> anyhow::Result<()> {
        if self.criteria.is_empty() {
            anyhow::bail!("No trimming parameters provided");
        }
        for (i, criterion) in self.criteria.iter().enumerate() {
            let reason = RemovalReason::from(criterion);
            if self.criteria[..i].iter().any(|c| reason == c.into()) {
                anyhow::bail!("Trimming criterion {} is given twice", reason.as_str());
            }
            let share = match criterion {
                AlignTrimCriterion::MissingData { max_missing } => Some(max_missing),
                AlignTrimCriterion::Entropy { max_entropy, .. } => Some(max_entropy),
                _ => None,
            };
            if let Some(share) = share
                && !(0.0..=1.0).contains(share)
            {
                anyhow::bail!("{} must be between 0 and 1", reason.as_str());
            }
        }
        if self.ends_only && self.min_block.is_some() {
            anyhow::bail!("Trimming only the ends cannot be combined with a minimum block");
        }
        Ok(())
    }

    /// Plan the trimming of an alignment of `ntax` rows with `sites`.
    /// `codon_blocks` are zero-based, half-open blocks that each start a new
    /// reading frame; without them the alignment is one block.
    pub fn plan(
        &self,
        sites: &[SiteRecord],
        ntax: usize,
        is_dna: bool,
        codon_blocks: &[(usize, usize)],
    ) -> anyhow::Result<TrimPlan> {
        self.validate()?;
        let mut removed: Vec<Option<RemovalReason>> = vec![None; sites.len()];
        let mut gap_cutoff = None;
        for criterion in &self.criteria {
            let reason = RemovalReason::from(criterion);
            let mut remove = |is_kept: &dyn Fn(usize, &SiteRecord) -> bool| {
                for (i, (site, slot)) in sites.iter().zip(&mut removed).enumerate() {
                    if slot.is_none() && !is_kept(i, site) {
                        *slot = Some(reason);
                    }
                }
            };
            match *criterion {
                AlignTrimCriterion::MissingData { max_missing } => {
                    remove(&|_, site| f64::from(site.missing) / ntax as f64 <= max_missing);
                }
                AlignTrimCriterion::ParsInf { min_pars_inf } => {
                    let min = min_pars_inf.max(2);
                    remove(&|_, site| usize::from(site.shared_states) >= min);
                }
                AlignTrimCriterion::AutoGap => {
                    let cutoff = auto_gap_cutoff(sites, ntax);
                    gap_cutoff = Some(f64::from(cutoff) / ntax.max(1) as f64);
                    remove(&|_, site| site.missing <= cutoff);
                }
                AlignTrimCriterion::Singletons => {
                    // Constant sites need their state in two rows too.
                    remove(&|_, site| site.states > 0 && site.shared_states >= site.states.min(2));
                }
                AlignTrimCriterion::Entropy {
                    max_entropy,
                    window,
                } => {
                    let scores = entropy_scores(sites, ntax, is_dna, window);
                    remove(&|i, _| scores[i] <= max_entropy);
                }
            }
        }
        if self.codon {
            if !is_dna {
                anyhow::bail!("Codon trimming needs DNA alignments");
            }
            expand_codons(&mut removed, codon_blocks)?;
        }
        if self.ends_only {
            keep_interior(&mut removed);
        }
        if let Some(min_block) = self.min_block {
            remove_short_blocks(&mut removed, min_block);
        }
        Ok(TrimPlan::new(&removed, gap_cutoff))
    }
}

impl SiteRecord {
    /// Records of every site in `rows`. Short rows end in missing data.
    pub fn tally(rows: &[&[u8]], is_dna: bool) -> Vec<Self> {
        let length = rows.iter().map(|r| r.len()).max().unwrap_or(0);
        if length <= SITE_BLOCK {
            return Self::tally_block(rows, is_dna, 0, length);
        }
        let blocks: Vec<Vec<Self>> = (0..length.div_ceil(SITE_BLOCK))
            .into_par_iter()
            .map(|block| {
                let start = block * SITE_BLOCK;
                Self::tally_block(rows, is_dna, start, (start + SITE_BLOCK).min(length))
            })
            .collect();
        blocks.concat()
    }

    pub(crate) fn tally_block(rows: &[&[u8]], is_dna: bool, start: usize, end: usize) -> Vec<Self> {
        if is_dna {
            return DnaTally::new(rows, start, end).records(rows.len());
        }
        let mut tally = SiteTally::new(is_dna, end - start);
        for row in rows {
            tally.add_row(&row[start.min(row.len())..end.min(row.len())]);
        }
        (0..end - start)
            .map(|site| {
                let content = tally.content(site);
                Self {
                    missing: rows.len() as u32 - content.filled,
                    gc: 0,
                    bases: 0,
                    entropy: content.entropy,
                    states: content.states as u8,
                    shared_states: content.shared_states as u8,
                }
            })
            .collect()
    }
}

// Rows with A, C, G, T, and no data at each site. Keeps one list per kind, so
// the compiler can count many sites at once, unlike `SiteTally`, which counts
// more kinds of characters.
struct DnaTally {
    counts: [Vec<u32>; DNA_KINDS],
}

impl DnaTally {
    fn new(rows: &[&[u8]], start: usize, end: usize) -> Self {
        let width = end - start;
        let mut counts: [Vec<u32>; DNA_KINDS] = std::array::from_fn(|_| vec![0; width]);
        let mut small = [[0u8; SITE_BLOCK]; DNA_KINDS];
        // Small counters fit more sites per instruction, and cannot overflow
        // within this many rows.
        for rows in rows.chunks(usize::from(u8::MAX)) {
            for row in rows {
                let cells = &row[start.min(row.len())..end.min(row.len())];
                let [a, c, g, t, missing] = &mut small;
                // ASCII lowercase letters differ from uppercase by one bit.
                count_cells(a, cells, |cell| cell | 0x20 == b'a');
                count_cells(c, cells, |cell| cell | 0x20 == b'c');
                count_cells(g, cells, |cell| cell | 0x20 == b'g');
                count_cells(t, cells, |cell| cell | 0x20 == b't');
                count_cells(missing, cells, |cell| (cell == b'-') | (cell == b'?'));
                // Sites past the end of a short row.
                for count in &mut missing[cells.len()..width] {
                    *count += 1;
                }
            }
            for (counts, small) in counts.iter_mut().zip(&mut small) {
                for (count, small) in counts.iter_mut().zip(small.iter_mut()) {
                    *count += u32::from(*small);
                    *small = 0;
                }
            }
        }
        Self { counts }
    }

    fn records(&self, ntax: usize) -> Vec<SiteRecord> {
        let logs: Vec<f64> = (0..=ntax)
            .map(|n| if n > 0 { (n as f64).log2() } else { 0.0 })
            .collect();
        let [a, c, g, t, missing] = &self.counts;
        (0..missing.len())
            .map(|i| {
                let states = [a[i], c[i], g[i], t[i]];
                let bases: u32 = states.iter().sum();
                let present = states.iter().filter(|&&n| n > 0).count();
                let entropy = if present > 1 {
                    let weighted: f64 = states
                        .iter()
                        .map(|&n| f64::from(n) * logs[n as usize])
                        .sum();
                    (logs[bases as usize] - weighted / f64::from(bases)).max(0.0) as f32
                } else {
                    0.0
                };
                SiteRecord {
                    missing: missing[i],
                    gc: c[i] + g[i],
                    bases,
                    entropy,
                    states: present as u8,
                    shared_states: states.iter().filter(|&&n| n > 1).count() as u8,
                }
            })
            .collect()
    }
}

#[inline]
fn count_cells(counts: &mut [u8; SITE_BLOCK], cells: &[u8], is_counted: impl Fn(u8) -> bool) {
    for (count, &cell) in counts.iter_mut().zip(cells) {
        *count += u8::from(is_counted(cell));
    }
}

impl TrimPlan {
    fn new(sites: &[Option<RemovalReason>], gap_cutoff: Option<f64>) -> Self {
        let mut plan = Self {
            length: sites.len(),
            gap_cutoff,
            ..Self::default()
        };
        let mut start = 0;
        let mut kept_sites = 0;
        for run in sites.chunk_by(|a, b| a == b) {
            let end = start + run.len();
            match run[0] {
                Some(reason) => plan.removed.push(RemovedRange { start, end, reason }),
                None => {
                    plan.starts.push(kept_sites);
                    plan.kept.push((start, end));
                    kept_sites += run.len();
                }
            }
            start = end;
        }
        plan
    }

    /// Sites left after trimming.
    pub fn kept_sites(&self) -> usize {
        self.length - self.removed_sites()
    }

    pub fn removed_sites(&self) -> usize {
        self.removed.iter().map(|r| r.end - r.start).sum()
    }

    /// Sites removed for each reason.
    pub fn reasons(&self) -> BTreeMap<RemovalReason, usize> {
        let mut counts = BTreeMap::new();
        for range in &self.removed {
            *counts.entry(range.reason).or_default() += range.end - range.start;
        }
        counts
    }

    /// Position of zero-based `site` after trimming, or none when removed.
    pub fn trimmed_site(&self, site: usize) -> Option<usize> {
        let run = self.kept.partition_point(|&(_, end)| end <= site);
        let &(start, _) = self.kept.get(run)?;
        (start <= site).then(|| self.starts[run] + site - start)
    }

    /// Kept sites before zero-based `site`.
    pub fn kept_before(&self, site: usize) -> usize {
        let run = self.kept.partition_point(|&(_, end)| end <= site);
        match self.kept.get(run) {
            Some(&(start, _)) => self.starts[run] + site.saturating_sub(start),
            None => self.kept_sites(),
        }
    }

    /// Reason that zero-based `site` is removed.
    pub fn reason_at(&self, site: usize) -> Option<RemovalReason> {
        let index = self.removed.partition_point(|r| r.end <= site);
        let range = self.removed.get(index)?;
        (range.start <= site).then_some(range.reason)
    }

    /// Statistics of the kept sites.
    pub fn stats_after(&self, sites: &[SiteRecord], ntax: usize, is_dna: bool) -> TrimSiteStats {
        let kept = self
            .kept
            .iter()
            .flat_map(|&(start, end)| &sites[start..end]);
        site_stats(kept, ntax, is_dna)
    }
}

/// Statistics of `sites` from an alignment of `ntax` rows.
pub fn site_stats<'a>(
    sites: impl IntoIterator<Item = &'a SiteRecord>,
    ntax: usize,
    is_dna: bool,
) -> TrimSiteStats {
    let mut stats = TrimSiteStats::default();
    let mut entropy = 0.0;
    for site in sites {
        stats.sites += 1;
        stats.missing += site.missing as usize;
        stats.informative += usize::from(site.shared_states >= 2);
        if site.states > 0 {
            stats.data_sites += 1;
            entropy += f64::from(site.entropy);
        }
        if is_dna {
            *stats.gc_count.get_or_insert(0) += site.gc as usize;
            *stats.nucleotides.get_or_insert(0) += site.bases as usize;
        }
    }
    stats.chars = stats.sites * ntax;
    stats.mean_entropy = entropy / stats.data_sites.max(1) as f64;
    stats
}

// Largest number of missing rows to keep. Sites are ordered by missing rows,
// which draws a curve of missing rows against the number of sites. Each slope
// spans three points, and the cutoff is where it grows the most from either of
// the two slopes before it, as gap-rich sites begin. Written from the
// description of `gappyout` in Capella-Gutiérrez et al. (2009), and agrees with
// trimAl on most alignments. When no slope grows, or there are too few points
// to tell, trimAl keeps little, but here only sites without data are removed.
fn auto_gap_cutoff(sites: &[SiteRecord], ntax: usize) -> u32 {
    let mut counts = vec![0usize; ntax + 1];
    for site in sites {
        counts[site.missing as usize] += 1;
    }
    let mut total = 0;
    let mut curve: Vec<(u32, f64)> = Vec::new();
    for (missing, &count) in counts.iter().enumerate() {
        if count > 0 {
            total += count;
            curve.push((missing as u32, total as f64));
        }
    }
    let slopes: Vec<f64> = curve
        .windows(3)
        .map(|p| f64::from(p[2].0 - p[0].0) / (p[2].1 - p[0].1))
        .collect();
    let most = (ntax as u32).saturating_sub(1);
    let mut steepest = 1.0;
    let mut cutoff = most;
    for i in 1..slopes.len() {
        for before in &slopes[i.saturating_sub(2)..i] {
            let change = slopes[i] / before;
            if change > steepest {
                steepest = change;
                cutoff = curve[i].0;
            }
        }
    }
    cutoff.min(most)
}

// Entropy of each site from 0 to 1. With a window, sites with fewer gaps
// weigh more, as in BMGE (Criscuolo and Gribaldo 2010).
fn entropy_scores(sites: &[SiteRecord], ntax: usize, is_dna: bool, window: usize) -> Vec<f64> {
    let largest = if is_dna { 4f64 } else { 20f64 }.log2();
    let scaled = |site: &SiteRecord| (f64::from(site.entropy) / largest).min(1.0);
    if window == 0 {
        return sites.iter().map(scaled).collect();
    }
    (0..sites.len())
        .map(|i| {
            let near = &sites[i.saturating_sub(window)..(i + window + 1).min(sites.len())];
            let mut sum = 0.0;
            let mut weights = 0.0;
            for site in near {
                let weight = 1.0 - f64::from(site.missing) / ntax as f64;
                sum += weight * scaled(site);
                weights += weight;
            }
            if weights > 0.0 { sum / weights } else { 0.0 }
        })
        .collect()
}

fn expand_codons(
    removed: &mut [Option<RemovalReason>],
    blocks: &[(usize, usize)],
) -> anyhow::Result<()> {
    let whole = [(0, removed.len())];
    let blocks = if blocks.is_empty() { &whole } else { blocks };
    for &(start, end) in blocks {
        if !(end - start).is_multiple_of(CODON) {
            anyhow::bail!(
                "Codon trimming needs a length divisible by 3, but sites {}-{} hold {}",
                start + 1,
                end,
                end - start
            );
        }
        for codon in removed[start..end].chunks_mut(CODON) {
            if codon.iter().any(Option::is_some) {
                for site in codon {
                    site.get_or_insert(RemovalReason::Codon);
                }
            }
        }
    }
    Ok(())
}

// Keep every site between the first and the last kept ones.
fn keep_interior(removed: &mut [Option<RemovalReason>]) {
    let first = removed.iter().position(Option::is_none);
    let last = removed.iter().rposition(Option::is_none);
    if let (Some(first), Some(last)) = (first, last) {
        removed[first..=last].fill(None);
    }
}

fn remove_short_blocks(removed: &mut [Option<RemovalReason>], min_block: usize) {
    for run in removed.chunk_by_mut(|a, b| a.is_none() == b.is_none()) {
        if run[0].is_none() && run.len() < min_block {
            run.fill(Some(RemovalReason::ShortBlock));
        }
    }
}

#[cfg(test)]
mod test {
    use super::*;

    const MISSING: fn(f64) -> AlignTrimCriterion =
        |max_missing| AlignTrimCriterion::MissingData { max_missing };

    fn plan_of(rows: &[&str], options: &TrimOptions) -> TrimPlan {
        let rows: Vec<&[u8]> = rows.iter().map(|r| r.as_bytes()).collect();
        let sites = SiteRecord::tally(&rows, true);
        options.plan(&sites, rows.len(), true, &[]).unwrap()
    }

    #[test]
    fn test_missing_data_keeps_sites_at_the_threshold() {
        // 0, 1, 2, and 4 of 4 rows are missing.
        let rows = ["AAA-", "AAA?", "AA--", "A--?"];
        let kept = |max| plan_of(&rows, &TrimOptions::new(vec![MISSING(max)])).kept_sites();
        assert_eq!(kept(0.0), 1);
        assert_eq!(kept(0.25), 2);
        assert_eq!(kept(0.49), 2);
        assert_eq!(kept(0.5), 3);
        assert_eq!(kept(1.0), 4);
    }

    #[test]
    fn test_informative_and_singletons() {
        // Constant, singleton, informative, one residue only, and gaps.
        let rows = ["AAAA-", "AAA--", "AAC--", "ACC--"];
        let plan = plan_of(
            &rows,
            &TrimOptions::new(vec![AlignTrimCriterion::Singletons]),
        );
        assert_eq!(plan.kept, vec![(0, 1), (2, 3)]);
        let informative = AlignTrimCriterion::ParsInf { min_pars_inf: 1 };
        let plan = plan_of(&rows, &TrimOptions::new(vec![informative]));
        assert_eq!(plan.kept, vec![(2, 3)]);
    }

    #[test]
    fn test_entropy() {
        let rows = ["AAA", "AAC", "ACG", "ACT"];
        let entropy = |max_entropy, window| {
            let criterion = AlignTrimCriterion::Entropy {
                max_entropy,
                window,
            };
            plan_of(&rows, &TrimOptions::new(vec![criterion])).kept_sites()
        };
        // Scaled entropy is 0, 0.5, and 1, or 0.25, 0.5, and 0.75 smoothed.
        assert_eq!(entropy(0.0, 0), 1);
        assert_eq!(entropy(0.5, 0), 2);
        assert_eq!(entropy(1.0, 0), 3);
        assert_eq!(entropy(0.2, 1), 0);
        assert_eq!(entropy(0.8, 1), 3);
    }

    #[test]
    fn test_first_failed_criterion_is_the_reason() {
        let options = TrimOptions::new(vec![MISSING(0.5), AlignTrimCriterion::Singletons]);
        let plan = plan_of(&["AAA-", "AAA-", "AAA-", "ACA-"], &options);
        assert_eq!(plan.reason_at(1), Some(RemovalReason::Singleton));
        assert_eq!(plan.reason_at(2), None);
        assert_eq!(plan.reason_at(3), Some(RemovalReason::MissingData));
        assert_eq!(plan.reasons().values().sum::<usize>(), 2);
        assert_eq!(plan.trimmed_site(2), Some(1));
        assert_eq!(plan.trimmed_site(3), None);
    }

    #[test]
    fn test_codon() {
        let mut options = TrimOptions::new(vec![MISSING(0.0)]);
        options.codon = true;
        let plan = plan_of(&["AAAAAA", "AAAA-A"], &options);
        assert_eq!(plan.kept, vec![(0, 3)]);
        assert_eq!(plan.reason_at(3), Some(RemovalReason::Codon));
        assert_eq!(plan.reason_at(4), Some(RemovalReason::MissingData));

        let sites = SiteRecord::tally(&[b"AAAA"], true);
        assert!(options.plan(&sites, 1, true, &[]).is_err());
        assert!(options.plan(&sites[..3], 1, false, &[]).is_err());
        // Each block starts its own frame.
        let sites = SiteRecord::tally(&[b"AAAAAAAAA", b"AAAAA-AAA"], true);
        let plan = options.plan(&sites, 2, true, &[(0, 3), (3, 9)]).unwrap();
        assert_eq!(plan.kept, vec![(0, 3), (6, 9)]);
    }

    #[test]
    fn test_ends_only_and_min_block() {
        let rows = ["-AA-A-", "-AA-A-"];
        let mut options = TrimOptions::new(vec![MISSING(0.5)]);
        options.ends_only = true;
        assert_eq!(plan_of(&rows, &options).kept, vec![(1, 5)]);
        options.min_block = Some(2);
        assert!(options.validate().is_err());
        options.ends_only = false;
        let plan = plan_of(&rows, &options);
        assert_eq!(plan.kept, vec![(1, 3)]);
        assert_eq!(plan.reason_at(4), Some(RemovalReason::ShortBlock));
    }

    #[test]
    fn test_auto_gap_drops_gappy_sites() {
        // Most sites miss 0 to 2 of 10 rows, and a few miss 8 or 9.
        let site = |missing| SiteRecord {
            missing,
            ..SiteRecord::default()
        };
        let missing = [(0, 50), (1, 30), (2, 15), (8, 3), (9, 2)];
        let sites: Vec<SiteRecord> = missing
            .iter()
            .flat_map(|&(missing, count)| vec![site(missing); count])
            .collect();
        let options = TrimOptions::new(vec![AlignTrimCriterion::AutoGap]);
        let plan = options.plan(&sites, 10, true, &[]).unwrap();
        assert_eq!(plan.gap_cutoff, Some(0.2));
        assert_eq!(plan.reasons()[&RemovalReason::AutoGap], 5);
        // Too few points for a cutoff: only sites without data go.
        let sites = [site(0), site(10)];
        assert_eq!(options.plan(&sites, 10, true, &[]).unwrap().kept_sites(), 1);
    }

    #[test]
    fn test_empty_and_invalid() {
        let options = TrimOptions::new(vec![MISSING(0.5)]);
        let plan = options.plan(&[], 0, true, &[]).unwrap();
        assert_eq!(plan.kept_sites(), 0);
        assert!(TrimOptions::default().validate().is_err());
        assert!(TrimOptions::new(vec![MISSING(1.5)]).validate().is_err());
        assert!(
            TrimOptions::new(vec![MISSING(f64::NAN)])
                .validate()
                .is_err()
        );
        let twice = vec![MISSING(0.5), MISSING(0.2)];
        assert!(TrimOptions::new(twice).validate().is_err());
    }

    #[test]
    fn test_dna_tally_matches_site_tally() {
        // More rows than the small counters hold, with a short one.
        let mut state = 7u32;
        let mut rows: Vec<Vec<u8>> = (0..600)
            .map(|_| {
                (0..50)
                    .map(|site| {
                        state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                        let codes = b"ACGTacgt-?NRYn.A";
                        codes[(state >> 16) as usize % (1 + site % codes.len())]
                    })
                    .collect()
            })
            .collect();
        rows[3].truncate(20);
        let rows: Vec<&[u8]> = rows.iter().map(Vec::as_slice).collect();
        let mut tally = SiteTally::new(true, 50);
        rows.iter().for_each(|row| tally.add_row(row));
        for (site, record) in SiteRecord::tally(&rows, true).iter().enumerate() {
            let content = tally.content(site);
            assert_eq!(record.missing, rows.len() as u32 - content.filled);
            assert_eq!(u32::from(record.states), content.states);
            assert_eq!(u32::from(record.shared_states), content.shared_states);
            assert_eq!(record.entropy, content.entropy);
            assert_eq!((record.gc, record.bases), tally.gc(site));
        }
    }

    #[test]
    fn test_kept_before() {
        let plan = TrimPlan::new(
            &[
                None,
                Some(RemovalReason::Entropy),
                None,
                None,
                Some(RemovalReason::Codon),
            ],
            None,
        );
        let before: Vec<usize> = (0..=5).map(|site| plan.kept_before(site)).collect();
        assert_eq!(before, [0, 1, 1, 2, 3, 3]);
    }

    #[test]
    fn test_blocks_match_one_pass() {
        let row: Vec<u8> = (0..SITE_BLOCK * 2 + 7).map(|i| b"ACGT-N"[i % 6]).collect();
        let other: Vec<u8> = row.iter().rev().copied().collect();
        let rows: Vec<&[u8]> = vec![&row, &other];
        let sites = SiteRecord::tally(&rows, true);
        assert_eq!(sites.len(), row.len());
        let (first, rest) = sites.split_at(SITE_BLOCK);
        assert_eq!(
            first,
            SiteRecord::tally(&[&row[..SITE_BLOCK], &other[..SITE_BLOCK]], true)
        );
        let rows: Vec<&[u8]> = rows.iter().map(|r| &r[SITE_BLOCK..]).collect();
        assert_eq!(rest, SiteRecord::tally(&rows, true));
    }
}
