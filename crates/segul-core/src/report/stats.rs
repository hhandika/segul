//! Structured statistics payloads embedded inside `RunReport::statistics`.

use std::collections::BTreeMap;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[cfg(feature = "align")]
use crate::stats::align_report::AlignReport;
#[cfg(feature = "contig")]
use crate::stats::contig_report::ContigReport;
#[cfg(feature = "align")]
use crate::stats::distance_report::DistanceReport;
#[cfg(feature = "read")]
use crate::stats::fastq::report::ReadReport;

use super::spec::TaskKind;

/// Typed `statistics` payload for any SEGUL task, dispatched by [`TaskKind`].
#[derive(Debug, Clone, PartialEq)]
// A run holds one of these, so the size of the largest does not matter.
#[allow(clippy::large_enum_variant)]
pub enum ReportStatistics {
    #[cfg(feature = "align")]
    Align(AlignReport),
    #[cfg(feature = "align")]
    Distance(DistanceReport),
    #[cfg(feature = "contig")]
    Contig(ContigReport),
    #[cfg(feature = "read")]
    Read(ReadReport),
    MafSummary(MafSummaryReport),
    MafConvert(MafConvertStats),
    Concat(ConcatStats),
    Filter(FilterStats),
    Trim(TrimStats),
    AlignEdit(AlignEditStats),
    TreeEdit(TreeEditStats),
    TreeInfer(TreeInferStats),
    TreeSummary(TreeSummaryStats),
    TreeDistance(TreeDistanceStats),
    Download(DownloadStats),
    Counts(TaskCounts),
    Raw(Value),
}

impl ReportStatistics {
    /// Parse `statistics` JSON using the report's `kind`.
    pub fn from_json_value(kind: TaskKind, value: &Value) -> Result<Self> {
        let v = value.clone();
        let parsed = match kind {
            #[cfg(feature = "align")]
            TaskKind::AlignSummary => Self::Align(serde_json::from_value(v)?),
            #[cfg(feature = "align")]
            TaskKind::AlignDistance => Self::Distance(serde_json::from_value(v)?),
            #[cfg(feature = "contig")]
            TaskKind::ContigSummary => Self::Contig(serde_json::from_value(v)?),
            #[cfg(feature = "read")]
            TaskKind::ReadSummary => Self::Read(serde_json::from_value(v)?),
            TaskKind::MafSummary => Self::MafSummary(serde_json::from_value(v)?),
            TaskKind::MafConvert => Self::MafConvert(serde_json::from_value(v)?),
            TaskKind::AlignConcat => Self::Concat(serde_json::from_value(v)?),
            TaskKind::AlignFilter => Self::Filter(serde_json::from_value(v)?),
            TaskKind::AlignTrim => Self::Trim(serde_json::from_value(v)?),
            TaskKind::AlignEdit => Self::AlignEdit(serde_json::from_value(v)?),
            TaskKind::TreeEdit => Self::TreeEdit(serde_json::from_value(v)?),
            TaskKind::TreeInfer => Self::TreeInfer(serde_json::from_value(v)?),
            TaskKind::TreeSummary => Self::TreeSummary(serde_json::from_value(v)?),
            TaskKind::TreeDistance => Self::TreeDistance(serde_json::from_value(v)?),
            TaskKind::Download => Self::Download(serde_json::from_value(v)?),
            _ => match serde_json::from_value::<TaskCounts>(v.clone()) {
                Ok(counts) => Self::Counts(counts),
                Err(_) => Self::Raw(v),
            },
        };
        Ok(parsed)
    }

    /// Serialize `statistics` to a JSON value.
    pub fn to_json_value(&self) -> Result<Value> {
        let res = match self {
            #[cfg(feature = "align")]
            Self::Align(r) => serde_json::to_value(r),
            #[cfg(feature = "align")]
            Self::Distance(r) => serde_json::to_value(r),
            #[cfg(feature = "contig")]
            Self::Contig(r) => serde_json::to_value(r),
            #[cfg(feature = "read")]
            Self::Read(r) => serde_json::to_value(r),
            Self::MafSummary(r) => serde_json::to_value(r),
            Self::MafConvert(r) => serde_json::to_value(r),
            Self::Concat(r) => serde_json::to_value(r),
            Self::Filter(r) => serde_json::to_value(r),
            Self::Trim(r) => serde_json::to_value(r),
            Self::AlignEdit(r) => serde_json::to_value(r),
            Self::TreeEdit(r) => serde_json::to_value(r),
            Self::TreeInfer(r) => serde_json::to_value(r),
            Self::TreeSummary(r) => serde_json::to_value(r),
            Self::TreeDistance(r) => serde_json::to_value(r),
            Self::Download(r) => serde_json::to_value(r),
            Self::Counts(r) => serde_json::to_value(r),
            Self::Raw(v) => Ok(v.clone()),
        };
        res.context("Failed serializing report statistics")
    }
}

/// Concatenation summary statistics.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConcatStats {
    pub taxa: usize,
    pub loci: usize,
    pub sites: usize,
    pub partitions: usize,
}

/// Alignment filtering statistics, including resolved auto-thresholds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FilterStats {
    pub input_loci: usize,
    pub retained_loci: usize,
    pub dropped_loci: usize,
    pub resolved_min_taxa: Option<usize>,
    pub resolved_min_pinf: Option<usize>,
}

/// What edits changed in an alignment.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlignEditStats {
    pub taxa: usize,
    pub sites: usize,
    pub taxa_removed: usize,
    pub taxa_renamed: usize,
    pub is_reordered: bool,
    pub sites_removed: usize,
}

/// What edits changed in a tree.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TreeEditStats {
    pub tips: usize,
    pub trees_written: usize,
    pub tips_renamed: usize,
    pub is_rerooted: bool,
    pub branches_collapsed: usize,
}

/// Trimming result for a single alignment file.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
pub struct TrimEntry {
    pub path: String,
    pub initial_sites: usize,
    pub final_sites: usize,
    pub removed_sites: usize,
    /// Fields from here on are missing in reports of older versions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<TrimStatus>,
    /// Sites removed for each reason, such as `missing_data`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub reasons: BTreeMap<String, usize>,
    /// Largest share of missing data kept by the automatic gap cutoff.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gap_cutoff: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<TrimSiteStats>,
    /// Missing when no sites are left.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<TrimSiteStats>,
    /// Taxa with data before trimming but none after.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub emptied_taxa: Vec<String>,
}

/// What trimming did to an alignment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrimStatus {
    Trimmed,
    Unchanged,
    /// No sites were left, so the alignment was not written.
    Emptied,
}

/// Sites and characters of an alignment before or after trimming.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
pub struct TrimSiteStats {
    pub sites: usize,
    /// Parsimony informative sites.
    pub informative: usize,
    /// Sites times taxa.
    pub chars: usize,
    /// Gaps and missing data.
    pub missing: usize,
    /// Sites with at least one residue besides ambiguity codes.
    pub data_sites: usize,
    /// Mean Shannon entropy of `data_sites`, in bits.
    pub mean_entropy: f64,
    /// G and C. DNA only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gc_count: Option<usize>,
    /// A, C, G, and T. DNA only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nucleotides: Option<usize>,
}

impl TrimSiteStats {
    /// Share of gaps and missing data, from 0 to 1.
    pub fn prop_missing(&self) -> f64 {
        self.missing as f64 / self.chars.max(1) as f64
    }

    /// Share of G and C among nucleotides, from 0 to 1.
    pub fn gc(&self) -> Option<f64> {
        match (self.gc_count, self.nucleotides) {
            (Some(gc), Some(bases)) if bases > 0 => Some(gc as f64 / bases as f64),
            _ => None,
        }
    }

    /// Add the sites of another alignment.
    pub fn add(&mut self, other: &Self) {
        let data_sites = self.data_sites + other.data_sites;
        if data_sites > 0 {
            self.mean_entropy = (self.mean_entropy * self.data_sites as f64
                + other.mean_entropy * other.data_sites as f64)
                / data_sites as f64;
        }
        self.data_sites = data_sites;
        self.sites += other.sites;
        self.informative += other.informative;
        self.chars += other.chars;
        self.missing += other.missing;
        for (sum, count) in [
            (&mut self.gc_count, other.gc_count),
            (&mut self.nucleotides, other.nucleotides),
        ] {
            if let Some(count) = count {
                *sum.get_or_insert(0) += count;
            }
        }
    }
}

/// What trimming did to one taxon over all alignments.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrimTaxon {
    pub name: String,
    /// Alignments with data for the taxon, before and after trimming.
    pub initial_loci: usize,
    pub final_loci: usize,
    /// Characters besides gaps and missing data, before and after trimming.
    pub initial_residues: usize,
    pub final_residues: usize,
}

/// Trimming summary across all processed alignments.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
pub struct TrimStats {
    pub files: usize,
    pub entries: Vec<TrimEntry>,
    /// Totals over all alignments, missing in reports of older versions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<TrimSiteStats>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<TrimSiteStats>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub taxa: Vec<TrimTaxon>,
}

/// MAF conversion counts (mirrors `MafConvertReport`).
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MafConvertStats {
    pub files: usize,
    pub blocks_read: usize,
    pub blocks_no_ref: usize,
    pub blocks_filtered: usize,
    pub blocks_unmatched: usize,
    pub duplicate_rows: usize,
    pub overlapping_pieces: usize,
    pub loci_written: usize,
    pub loci_empty: usize,
}

/// MAF summary statistics across files and species.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MafSummaryReport {
    pub ref_species: String,
    pub files: Vec<MafFileSummaryReport>,
    pub species: Vec<MafSpeciesSummaryReport>,
}

/// Per-MAF-file summary statistics.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MafFileSummaryReport {
    pub path: String,
    pub blocks: usize,
    pub blocks_no_ref: usize,
    pub species: usize,
    pub ref_chromosomes: usize,
    pub ref_chrom_size_total: usize,
    pub ref_bases: usize,
    pub ref_genome_coverage: Option<f64>,
    pub aligned_columns: usize,
    pub mean_block_columns: Option<f64>,
    pub min_block_columns: usize,
    pub max_block_columns: usize,
    pub mean_block_ref_len: Option<f64>,
    pub mean_species_per_block: Option<f64>,
    pub mean_score: Option<f64>,
    pub gap_proportion: Option<f64>,
    pub duplicate_rows: usize,
}

/// Per-species MAF summary statistics (per file or `"all"` combined).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MafSpeciesSummaryReport {
    pub path: String,
    pub name: String,
    pub blocks_present: usize,
    pub block_proportion: Option<f64>,
    pub aligned_columns: usize,
    pub bases: usize,
    pub gaps: usize,
    pub gap_proportion: Option<f64>,
    pub n_count: usize,
    pub ref_bases_covered: usize,
    pub ref_coverage: Option<f64>,
}

/// Per-locus summary statistics for phylogenetic tree inference.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LocusTreeInferStats {
    pub locus: String,
    pub ntax: usize,
    pub nchar: usize,
    pub parsimony_score: Option<usize>,
    pub ci: Option<f64>,
    pub ri: Option<f64>,
    pub tree_length: Option<f64>,
    pub bootstrap_replicates: usize,
    pub rooted: bool,
    pub undefined_pairs: usize,
}

/// Tree inference summary across all processed alignments.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TreeInferStats {
    pub files: usize,
    pub trees_written: usize,
    pub method: String,
    pub entries: Vec<LocusTreeInferStats>,
}

/// Per-file tree counts recorded during a `tree.summary` run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TreeSummaryFileStats {
    pub path: String,
    pub trees_read: usize,
    pub trees_burned_in: usize,
    pub trees_retained: usize,
}

/// Summary statistics recorded inside `report.json` for `tree.summary`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TreeSummaryStats {
    pub files: usize,
    pub trees_read: usize,
    pub trees_burned_in: usize,
    pub trees_summarized: usize,
    pub unique_topologies: usize,
    pub credible_set_95_topologies: Option<usize>,
    pub map_topology_frequency: Option<f64>,
    pub ntax: usize,
    pub union_ntax: usize,
    pub rooted: bool,
    pub method: String,
    pub summary_internal_nodes: usize,
    pub mean_support: Option<f64>,
    pub median_support: Option<f64>,
    pub tree_length: Option<f64>,
    pub tree_height: Option<f64>,
    pub mcc_log_score: Option<f64>,
    pub per_file: Vec<TreeSummaryFileStats>,
    /// Support of the summary tree's internal nodes, from 0 to 1.
    #[serde(default)]
    pub support_histogram: Option<ValueHistogram>,
    /// Most frequent topologies, up to [`TOP_TOPOLOGIES`].
    #[serde(default)]
    pub top_topologies: Vec<TopologyFrequency>,
}

/// Most topologies kept in [`TreeSummaryStats::top_topologies`].
pub const TOP_TOPOLOGIES: usize = 20;

/// Share of trees with one topology, in rank order.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TopologyFrequency {
    pub rank: usize,
    pub frequency: f64,
    pub cumulative_frequency: f64,
}

/// Counts of values in bins of equal width, the first starting at `start`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ValueHistogram {
    pub start: f64,
    pub bin_width: f64,
    pub counts: Vec<usize>,
}

impl ValueHistogram {
    /// `bins` bins of `bin_width` from `start`. Values below the first bin
    /// are counted in it and values beyond the last in the last.
    pub fn fixed(values: &[f64], start: f64, bin_width: f64, bins: usize) -> Self {
        let mut counts = vec![0; bins.max(1)];
        let last = counts.len() - 1;
        for &value in values.iter().filter(|v| v.is_finite()) {
            let bin = ((value - start) / bin_width).floor().max(0.0) as usize;
            counts[bin.min(last)] += 1;
        }
        Self {
            start,
            bin_width,
            counts,
        }
    }

    /// At most `max_bins` bins of a round width (1, 2, or 5 times a power
    /// of ten) covering every finite value. `None` without finite values.
    pub fn of(values: &[f64], max_bins: usize) -> Option<Self> {
        let finite = || values.iter().copied().filter(|v| v.is_finite());
        let min = finite().reduce(f64::min)?;
        let max = finite().reduce(f64::max)?;
        let max_bins = max_bins.max(1);
        let width = round_step((max - min) / max_bins as f64);
        let mut start = (min / width).floor() * width;
        let mut bins = (((max - start) / width).floor() as usize + 1).max(1);
        // Rounding can leave one bin too many; widen to the next step.
        let width = if bins > max_bins {
            let wider = round_step(width * 1.000_001);
            start = (min / wider).floor() * wider;
            bins = ((max - start) / wider).floor() as usize + 1;
            wider
        } else {
            width
        };
        Some(Self::fixed(values, start, width, bins.min(max_bins)))
    }
}

/// The smallest of 1, 2, or 5 times a power of ten that is at least `raw`.
fn round_step(raw: f64) -> f64 {
    if raw <= 0.0 || !raw.is_finite() {
        return 1.0;
    }
    let scale = 10_f64.powf(raw.log10().floor());
    [1.0, 2.0, 5.0, 10.0]
        .into_iter()
        .map(|s| s * scale)
        .find(|&s| s >= raw)
        .unwrap_or(10.0 * scale)
}

/// Summary statistics for a single tree distance metric.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TreeDistanceMetricSummary {
    pub metric: String,
    pub pairs: usize,
    pub undefined_pairs: usize,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub mean: Option<f64>,
    pub median: Option<f64>,
    pub sd: Option<f64>,
    /// Distances of defined pairs.
    #[serde(default)]
    pub histogram: Option<ValueHistogram>,
}

/// Summary statistics recorded inside `report.json` for `tree.distance`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TreeDistanceStats {
    pub mode: String,
    pub files_a: usize,
    pub files_b: usize,
    pub trees_a: usize,
    pub trees_b: usize,
    pub trees_burned_in: usize,
    /// Trees dropped by thinning or sampling after burn-in.
    #[serde(default)]
    pub trees_thinned: usize,
    pub ntax: usize,
    pub union_ntax: usize,
    pub rooted: bool,
    pub allow_partial_taxa: bool,
    pub mean_shared_taxa: Option<f64>,
    pub metrics: Vec<TreeDistanceMetricSummary>,
}

/// Result of a download.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DownloadStats {
    /// Records asked for.
    pub records: usize,
    pub records_saved: usize,
    pub files: usize,
    pub size_bytes: u64,
    /// Records that were not saved.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failures: Vec<DownloadFailureStats>,
    /// Saved files that the database gives no MD5 for.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files_without_md5: Vec<String>,
    /// Files that differ from those of the run this one repeats.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changed_files: Vec<String>,
}

/// A record that was not saved.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DownloadFailureStats {
    pub accession: String,
    pub reason: String,
}

/// Concise counts for transform and utility tasks.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskCounts {
    pub files_read: usize,
    pub files_written: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub items_processed: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub items_skipped: Option<usize>,
}

#[cfg(test)]
mod test {
    use super::*;

    #[test]
    fn test_fixed_histogram() {
        let h = ValueHistogram::fixed(&[0.0, 0.05, 0.95, 1.0, f64::NAN], 0.0, 0.1, 10);
        assert_eq!(h.counts.len(), 10);
        assert_eq!(h.counts[0], 2);
        assert_eq!(h.counts[9], 2);
        assert_eq!(h.counts.iter().sum::<usize>(), 4);
    }

    #[test]
    fn test_round_histogram() {
        let values: Vec<f64> = (0..=37).map(f64::from).collect();
        let h = ValueHistogram::of(&values, 20).unwrap();
        assert!(h.counts.len() <= 20);
        assert_eq!(h.bin_width, 2.0);
        assert_eq!(h.start, 0.0);
        assert_eq!(h.counts.iter().sum::<usize>(), values.len());
        let single = ValueHistogram::of(&[4.0, 4.0], 20).unwrap();
        assert_eq!(single.counts, vec![2]);
        assert!(ValueHistogram::of(&[f64::NAN], 20).is_none());
    }

    #[test]
    fn test_old_tree_stats() {
        let json = r#"{"files":1,"trees_read":2,"trees_burned_in":0,
            "trees_summarized":2,"unique_topologies":1,
            "credible_set_95_topologies":1,"map_topology_frequency":1.0,
            "ntax":4,"union_ntax":4,"rooted":false,"method":"majority",
            "summary_internal_nodes":1,"mean_support":1.0,
            "median_support":1.0,"tree_length":null,"tree_height":null,
            "mcc_log_score":null,"per_file":[]}"#;
        let stats: TreeSummaryStats = serde_json::from_str(json).unwrap();
        assert!(stats.support_histogram.is_none());
        assert!(stats.top_topologies.is_empty());
    }
}
