//! Alignment summary statistics as one JSON report.
//!
//! The report is written to `alignment-report.json` next to the summary
//! CSV files, so applications can draw their own charts without parsing
//! the CSV and text outputs.
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs;
use std::path::Path;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::helper::types::{DataType, TaxonRecords};
use crate::stats::sequence::{
    CharMatrix, CharStats, CharSummary, Completeness, SiteSummary, Sites, Taxa, count_ambiguous,
    proportion,
};

/// Every statistic of an alignment summary.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AlignReport {
    /// `dna` or `aa`.
    pub datatype: String,
    pub summary: AlignOverview,
    /// Loci with at least each share of taxa, from 100% down.
    pub completeness: Vec<CompletenessLevel>,
    /// Count of each character across all alignments.
    pub chars: BTreeMap<String, usize>,
    /// One entry per alignment, sorted by path.
    pub loci: Vec<LocusReport>,
    /// One entry per taxon, sorted by name.
    pub taxa: Vec<TaxonReport>,
    /// Taxa of each alignment, sorted by path. Only in per-locus summaries.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub per_locus: Vec<LocusTaxa>,
}

/// Totals across all alignments.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AlignOverview {
    pub taxa: usize,
    pub loci: usize,
    pub sites: usize,
    pub chars: usize,
    pub missing: usize,
    pub prop_missing: f64,
    /// Proportion of G and C among A, C, G, and T. DNA only.
    pub gc: Option<f64>,
    /// Proportion of A and T among A, C, G, and T. DNA only.
    pub at: Option<f64>,
    /// Count of nucleotides. DNA only.
    pub nucleotides: Option<usize>,
    /// DNA only.
    #[serde(default)]
    pub gc_count: Option<usize>,
    /// DNA only.
    #[serde(default)]
    pub at_count: Option<usize>,
    /// DNA only.
    #[serde(default)]
    pub prop_nucleotides: Option<f64>,
    pub min_sites: usize,
    pub max_sites: usize,
    pub mean_sites: f64,
    pub min_taxa: usize,
    pub max_taxa: usize,
    pub mean_taxa: f64,
    pub conserved: SiteTypeSummary,
    pub variable: SiteTypeSummary,
    pub informative: SiteTypeSummary,
    /// Sites where every taxon has data. None in older reports.
    #[serde(default)]
    pub complete: Option<usize>,
    #[serde(default)]
    pub prop_complete: Option<f64>,
    /// Mean Shannon entropy of the sites, in bits. None in older reports.
    #[serde(default)]
    pub mean_entropy: Option<f64>,
    /// Ambiguity codes, such as N or X. None in older reports.
    #[serde(default)]
    pub ambiguous: Option<usize>,
    /// Share of characters with data that are ambiguity codes.
    #[serde(default)]
    pub prop_ambiguous: Option<f64>,
}

/// Conserved, variable, or parsimony informative sites across alignments.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SiteTypeSummary {
    /// Loci with no variable sites for conserved sites, or with at least
    /// one site of this type for variable and informative sites.
    pub loci: usize,
    pub prop_loci: f64,
    pub sites: usize,
    pub prop_sites: f64,
    /// Fewest, most, and mean sites of this type in one locus.
    pub min: usize,
    pub max: usize,
    pub mean: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CompletenessLevel {
    /// Share of taxa, in percent.
    pub percent: usize,
    pub loci: usize,
}

/// Statistics of one alignment. Each count has its proportion next to it:
/// site types over `sites`, characters over `chars`, G+C and A+T over bases.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LocusReport {
    pub path: String,
    pub name: String,
    pub ntax: usize,
    pub chars: usize,
    pub sites: usize,
    pub conserved: usize,
    #[serde(default)]
    pub prop_conserved: f64,
    pub variable: usize,
    #[serde(default)]
    pub prop_variable: f64,
    pub informative: usize,
    #[serde(default)]
    pub prop_informative: f64,
    pub missing: usize,
    pub prop_missing: f64,
    /// Proportion of G and C among A, C, G, and T. DNA only.
    pub gc: Option<f64>,
    /// Proportion of A and T among A, C, G, and T. DNA only.
    pub at: Option<f64>,
    /// DNA only.
    #[serde(default)]
    pub gc_count: Option<usize>,
    /// DNA only.
    #[serde(default)]
    pub at_count: Option<usize>,
    /// DNA only.
    #[serde(default)]
    pub nucleotides: Option<usize>,
    /// DNA only.
    #[serde(default)]
    pub prop_nucleotides: Option<f64>,
    /// Sites where every taxon has data. None in older reports.
    #[serde(default)]
    pub complete: Option<usize>,
    #[serde(default)]
    pub prop_complete: Option<f64>,
    /// Mean Shannon entropy of the sites, in bits. None in older reports.
    #[serde(default)]
    pub mean_entropy: Option<f64>,
    /// Ambiguity codes, such as N or X. None in older reports.
    #[serde(default)]
    pub ambiguous: Option<usize>,
    /// Share of characters with data that are ambiguity codes.
    #[serde(default)]
    pub prop_ambiguous: Option<f64>,
    /// Count of each character.
    #[serde(default)]
    pub char_counts: BTreeMap<String, usize>,
}

/// Statistics of one taxon. Each count has its proportion of `chars`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TaxonReport {
    pub name: String,
    /// Loci the taxon appears in.
    pub loci: usize,
    pub chars: usize,
    pub missing: usize,
    pub prop_missing: f64,
    /// Proportion of G and C among A, C, G, and T. DNA only.
    pub gc: Option<f64>,
    /// Proportion of A and T among A, C, G, and T. DNA only.
    pub at: Option<f64>,
    /// DNA only.
    #[serde(default)]
    pub gc_count: Option<usize>,
    /// DNA only.
    #[serde(default)]
    pub at_count: Option<usize>,
    /// DNA only.
    #[serde(default)]
    pub nucleotides: Option<usize>,
    /// DNA only.
    #[serde(default)]
    pub prop_nucleotides: Option<f64>,
    /// Ambiguity codes, such as N or X. None in older reports.
    #[serde(default)]
    pub ambiguous: Option<usize>,
    /// Share of characters with data that are ambiguity codes.
    #[serde(default)]
    pub prop_ambiguous: Option<f64>,
    /// Sequence length across the taxon's loci. None in older reports and
    /// in the taxa of one alignment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locus_length: Option<LocusLength>,
    /// Count of each character.
    #[serde(default)]
    pub char_counts: BTreeMap<String, usize>,
}

/// Sequence length of one taxon across its loci, without gaps and missing
/// data.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LocusLength {
    pub min: usize,
    pub max: usize,
    pub mean: f64,
    pub median: f64,
}

/// Taxa of one alignment in a per-locus summary.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LocusTaxa {
    pub path: String,
    pub name: String,
    /// One entry per taxon, sorted by name.
    pub taxa: Vec<LocusTaxon>,
}

/// Counts of one taxon in one alignment. Proportions follow from the counts,
/// and `per_locus/<locus>.csv` has them with the count of each character.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocusTaxon {
    pub name: String,
    pub chars: usize,
    pub missing: usize,
    /// Ambiguity codes, such as N or X. None in older reports.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ambiguous: Option<usize>,
    /// DNA only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gc_count: Option<usize>,
    /// DNA only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at_count: Option<usize>,
}

impl AlignReport {
    /// Build the report from the statistics of an alignment summary.
    pub fn new(
        sites: &SiteSummary,
        chars: &CharSummary,
        complete: &Completeness,
        stats: &[(Sites, CharMatrix, Taxa)],
        taxa: &BTreeMap<String, TaxonRecords>,
        datatype: &DataType,
    ) -> Self {
        let is_dna = DataType::Dna == *datatype;
        let dna = |value: f64| if is_dna { Some(value) } else { None };
        let ambiguous = count_ambiguous(&chars.chars, datatype);
        let summary = AlignOverview {
            taxa: complete.total_tax,
            loci: sites.total_loci,
            sites: sites.total_sites,
            chars: chars.total_chars,
            missing: chars.missing_data,
            prop_missing: chars.prop_missing_data,
            gc: dna(chars.gc_content),
            at: dna(chars.at_content),
            nucleotides: is_dna.then_some(chars.total_nucleotides),
            gc_count: is_dna.then(|| stats.iter().map(|s| s.1.chars.gc_count).sum()),
            at_count: is_dna.then(|| stats.iter().map(|s| s.1.chars.at_count).sum()),
            prop_nucleotides: dna(proportion(chars.total_nucleotides, chars.total_chars)),
            min_sites: sites.min_sites,
            max_sites: sites.max_sites,
            mean_sites: sites.mean_sites,
            min_taxa: chars.min_tax,
            max_taxa: chars.max_tax,
            mean_taxa: chars.mean_tax,
            conserved: SiteTypeSummary {
                loci: sites.cons_loci,
                prop_loci: sites.prop_cons_loci,
                sites: sites.total_cons_site,
                prop_sites: sites.prop_cons_site,
                min: sites.min_cons_site,
                max: sites.max_cons_site,
                mean: sites.mean_cons_site,
            },
            variable: SiteTypeSummary {
                loci: sites.var_loci,
                prop_loci: sites.prop_var_loci,
                sites: sites.total_var_site,
                prop_sites: sites.prop_var_site,
                min: sites.min_var_site,
                max: sites.max_var_site,
                mean: sites.mean_var_site,
            },
            informative: SiteTypeSummary {
                loci: sites.inf_loci,
                prop_loci: sites.prop_inf_loci,
                sites: sites.total_inf_site,
                prop_sites: sites.prop_inf_site,
                min: sites.min_inf_site,
                max: sites.max_inf_site,
                mean: sites.mean_inf_site,
            },
            complete: Some(sites.total_complete_site),
            prop_complete: Some(sites.prop_complete_site),
            mean_entropy: Some(sites.mean_entropy),
            ambiguous: Some(ambiguous),
            prop_ambiguous: Some(proportion(
                ambiguous,
                chars.total_chars.saturating_sub(chars.missing_data),
            )),
        };
        let loci = stats
            .iter()
            .map(|(site, matrix, _)| locus_report(site, matrix, datatype))
            .collect();
        let taxa = taxa
            .iter()
            .map(|(name, taxon)| TaxonReport {
                locus_length: LocusLength::of(&taxon.locus_lengths),
                ..taxon_report(name, taxon.locus_counts, &CharStats::from(taxon), datatype)
            })
            .collect();
        Self {
            datatype: if is_dna { "dna" } else { "aa" }.to_string(),
            summary,
            completeness: complete
                .completeness
                .iter()
                .map(|(percent, loci)| CompletenessLevel {
                    percent: *percent,
                    loci: *loci,
                })
                .collect(),
            chars: chars
                .chars
                .iter()
                .map(|(ch, count)| (ch.to_string(), *count))
                .collect(),
            loci,
            taxa,
            per_locus: Vec::new(),
        }
    }

    /// Add the taxa of each alignment, for per-locus summaries.
    pub fn with_per_locus(
        mut self,
        stats: &[(Sites, CharMatrix, Taxa)],
        datatype: &DataType,
    ) -> Self {
        self.per_locus = stats
            .iter()
            .map(|(site, _, taxa)| {
                let mut records: Vec<_> = taxa.records.iter().collect();
                records.sort_by(|a, b| a.0.cmp(b.0));
                LocusTaxa {
                    path: site.path.display().to_string(),
                    name: locus_name(&site.path),
                    taxa: records
                        .into_iter()
                        .map(|(name, chars)| locus_taxon(name, &CharStats::from(chars), datatype))
                        .collect(),
                }
            })
            .collect();
        self
    }

    /// Read a report written by `segul align summary`.
    pub fn from_path(path: &Path) -> Result<Self> {
        let text = fs::read_to_string(path)
            .with_context(|| format!("Failed reading {}", path.display()))?;
        Self::from_json(&text).with_context(|| format!("Failed parsing {}", path.display()))
    }

    pub fn from_json(json: &str) -> Result<Self> {
        crate::report::compat::parse_report_payload(json)
    }

    pub fn to_json(&self) -> Result<String> {
        Ok(serde_json::to_string(self)?)
    }

    /// Write the report as JSON to `path`.
    pub fn write(&self, path: &Path) -> Result<()> {
        fs::write(path, self.to_json()?)
            .with_context(|| format!("Failed writing {}", path.display()))
    }
}

impl LocusLength {
    /// Summarize the length of each locus. None without loci.
    pub fn of(lengths: &[usize]) -> Option<Self> {
        let mut sorted = lengths.to_vec();
        sorted.sort_unstable();
        let (min, max) = (*sorted.first()?, *sorted.last()?);
        let count = sorted.len();
        // The two middle loci, or the same one twice when the count is odd.
        let middle = sorted[(count - 1) / 2] + sorted[count / 2];
        Some(Self {
            min,
            max,
            mean: sorted.iter().sum::<usize>() as f64 / count as f64,
            median: middle as f64 / 2.0,
        })
    }
}

fn locus_name(path: &Path) -> String {
    path.file_stem()
        .and_then(OsStr::to_str)
        .unwrap_or_default()
        .to_string()
}

fn locus_report(site: &Sites, matrix: &CharMatrix, datatype: &DataType) -> LocusReport {
    let chars = CharStats::from(&matrix.chars);
    let counts = CharCounts::new(&chars, datatype);
    LocusReport {
        path: site.path.display().to_string(),
        name: locus_name(&site.path),
        ntax: matrix.ntax,
        chars: chars.total,
        sites: site.counts,
        conserved: site.conserved,
        prop_conserved: proportion(site.conserved, site.counts),
        variable: site.variable,
        prop_variable: proportion(site.variable, site.counts),
        informative: site.pars_inf,
        prop_informative: proportion(site.pars_inf, site.counts),
        complete: Some(site.complete),
        prop_complete: Some(proportion(site.complete, site.counts)),
        mean_entropy: Some(site.mean_entropy),
        missing: chars.missing,
        prop_missing: proportion(chars.missing, chars.total),
        gc: counts.gc,
        at: counts.at,
        gc_count: counts.gc_count,
        at_count: counts.at_count,
        nucleotides: counts.nucleotides,
        prop_nucleotides: counts.prop_nucleotides,
        ambiguous: Some(counts.ambiguous),
        prop_ambiguous: Some(counts.prop_ambiguous),
        char_counts: counts.char_counts,
    }
}

fn taxon_report(name: &str, loci: usize, chars: &CharStats, datatype: &DataType) -> TaxonReport {
    let counts = CharCounts::new(chars, datatype);
    TaxonReport {
        name: name.to_string(),
        loci,
        chars: chars.total,
        missing: chars.missing,
        prop_missing: proportion(chars.missing, chars.total),
        gc: counts.gc,
        at: counts.at,
        gc_count: counts.gc_count,
        at_count: counts.at_count,
        nucleotides: counts.nucleotides,
        prop_nucleotides: counts.prop_nucleotides,
        ambiguous: Some(counts.ambiguous),
        prop_ambiguous: Some(counts.prop_ambiguous),
        locus_length: None,
        char_counts: counts.char_counts,
    }
}

fn locus_taxon(name: &str, chars: &CharStats, datatype: &DataType) -> LocusTaxon {
    let is_dna = DataType::Dna == *datatype;
    LocusTaxon {
        name: name.to_string(),
        chars: chars.total,
        missing: chars.missing,
        ambiguous: Some(count_ambiguous(chars.counts, datatype)),
        gc_count: is_dna.then_some(chars.gc),
        at_count: is_dna.then_some(chars.at),
    }
}

// DNA-only counts with their proportions, and the count of each character.
struct CharCounts {
    gc: Option<f64>,
    at: Option<f64>,
    gc_count: Option<usize>,
    at_count: Option<usize>,
    nucleotides: Option<usize>,
    prop_nucleotides: Option<f64>,
    ambiguous: usize,
    prop_ambiguous: f64,
    char_counts: BTreeMap<String, usize>,
}

impl CharCounts {
    fn new(chars: &CharStats, datatype: &DataType) -> Self {
        let is_dna = DataType::Dna == *datatype;
        // Shares of bases, so gaps do not lower them.
        let prop = |count: usize| is_dna.then(|| proportion(count, chars.nucleotides));
        let ambiguous = count_ambiguous(chars.counts, datatype);
        Self {
            gc: prop(chars.gc),
            at: prop(chars.at),
            gc_count: is_dna.then_some(chars.gc),
            at_count: is_dna.then_some(chars.at),
            nucleotides: is_dna.then_some(chars.nucleotides),
            prop_nucleotides: is_dna.then(|| proportion(chars.nucleotides, chars.total)),
            ambiguous,
            prop_ambiguous: proportion(ambiguous, chars.filled()),
            char_counts: chars
                .counts
                .iter()
                .map(|(ch, count)| (ch.to_string(), *count))
                .collect(),
        }
    }
}

#[cfg(test)]
mod test {
    use super::*;

    #[test]
    fn test_older_per_locus_taxon_opens() {
        let json = r#"{"name": "a", "loci": 1, "chars": 9, "missing": 2, "gc": 0.5,
            "prop_missing": 0.2, "gc_count": 3, "at_count": 4, "char_counts": {"A": 4}}"#;
        let taxon: LocusTaxon = serde_json::from_str(json).unwrap();
        assert_eq!((taxon.chars, taxon.missing), (9, 2));
        assert_eq!((taxon.gc_count, taxon.ambiguous), (Some(3), None));
    }

    #[test]
    fn test_locus_length() {
        assert_eq!(LocusLength::of(&[]), None);
        let odd = LocusLength::of(&[30, 0, 12]).unwrap();
        assert_eq!((odd.min, odd.max), (0, 30));
        assert_eq!((odd.mean, odd.median), (14.0, 12.0));
        assert_eq!(LocusLength::of(&[4, 1, 2, 3]).unwrap().median, 2.5);
    }

    #[test]
    fn test_reads_report_without_new_fields() {
        let json = r#"{
            "datatype": "aa",
            "summary": {
                "taxa": 1, "loci": 1, "sites": 2, "chars": 2, "missing": 0,
                "prop_missing": 0.0, "gc": null, "at": null, "nucleotides": null,
                "min_sites": 2, "max_sites": 2, "mean_sites": 2.0,
                "min_taxa": 1, "max_taxa": 1, "mean_taxa": 1.0,
                "conserved": {"loci": 1, "prop_loci": 1.0, "sites": 2, "prop_sites": 1.0,
                    "min": 2, "max": 2, "mean": 2.0},
                "variable": {"loci": 0, "prop_loci": 0.0, "sites": 0, "prop_sites": 0.0,
                    "min": 0, "max": 0, "mean": 0.0},
                "informative": {"loci": 0, "prop_loci": 0.0, "sites": 0, "prop_sites": 0.0,
                    "min": 0, "max": 0, "mean": 0.0}
            },
            "completeness": [{"percent": 100, "loci": 1}],
            "chars": {"M": 2},
            "loci": [{"path": "a.fas", "name": "a", "ntax": 1, "chars": 2, "sites": 2,
                "conserved": 2, "variable": 0, "informative": 0, "missing": 0,
                "prop_missing": 0.0, "gc": null, "at": null}],
            "taxa": [{"name": "x", "loci": 1, "chars": 2, "missing": 0,
                "prop_missing": 0.0, "gc": null, "at": null}]
        }"#;
        let report = AlignReport::from_json(json).unwrap();
        assert!(report.per_locus.is_empty());
        assert!(report.loci[0].char_counts.is_empty());
        assert_eq!(report.taxa[0].nucleotides, None);
        assert_eq!(report.summary.mean_entropy, None);
        assert_eq!(report.loci[0].complete, None);
        assert_eq!(report.taxa[0].ambiguous, None);
        assert_eq!(report.taxa[0].locus_length, None);
        // Per-locus taxa are left out of reports that have none.
        assert!(!report.to_json().unwrap().contains("per_locus"));
    }
}
