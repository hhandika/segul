//! Filter MAF blocks before conversion.
use std::path::Path;

use anyhow::{Context, Result};

use super::block::RefBlock;

/// Criteria a MAF block must meet to be converted.
/// Blocks are checked in this order: species, length, score.
#[derive(Debug, Default, Clone)]
pub struct BlockFilter {
    /// Minimum number of reference bases (gaps excluded).
    pub min_ref_len: Option<usize>,
    /// Minimum number of species, counting the reference.
    pub min_species: Option<usize>,
    /// Minimum block score. Blocks without a score pass.
    pub min_score: Option<f64>,
    /// Write only these species. The reference is still used for coordinates.
    pub species: Option<Vec<String>>,
}

impl BlockFilter {
    /// Parse a comma-separated species list, ignoring blank entries.
    /// # Example
    /// ```
    /// use segul_core::core::maf::BlockFilter;
    ///
    /// assert_eq!(BlockFilter::parse_species_list(" hg18, mm4 ,,"), ["hg18", "mm4"]);
    /// ```
    pub fn parse_species_list(list: &str) -> Vec<String> {
        list.split(',')
            .map(|name| name.trim())
            .filter(|name| !name.is_empty())
            .map(|name| name.to_string())
            .collect()
    }

    /// Read one species per line, ignoring blank lines and lines starting with `#`.
    pub fn read_species_file(path: &Path) -> Result<Vec<String>> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("Failed reading species file {}", path.display()))?;
        Ok(text
            .lines()
            .map(|line| line.trim())
            .filter(|line| !line.is_empty() && !line.starts_with('#'))
            .map(|line| line.to_string())
            .collect())
    }

    pub(crate) fn passes(&self, block: &RefBlock) -> bool {
        let species = block.nrows() + usize::from(!block.has_ref_row);
        if self.min_species.is_some_and(|min| species < min) {
            return false;
        }
        if self
            .min_ref_len
            .is_some_and(|min| block.end - block.start < min)
        {
            return false;
        }
        match (self.min_score, block.score) {
            (Some(min), Some(score)) => score >= min,
            _ => true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::maf::block::{BlockReader, SampleNaming, SpeciesResolver};

    /// Whether a block with these rows passes. The reference is `ref`.
    fn passes(filter: &BlockFilter, samples: &[&str], score: Option<f64>) -> bool {
        let mut text = match score {
            Some(score) => format!("a score={score}\n"),
            None => String::from("a\n"),
        };
        for sample in samples {
            text.push_str(&format!("s {sample}.chr1 0 10 + 100 AAAAAAAAAA\n"));
        }
        let resolver =
            SpeciesResolver::new(SampleNaming::AssemblyPrefix, filter.species.as_deref());
        let mut reader = BlockReader::new(text.as_bytes(), Path::new("a.maf"), &resolver, "ref");
        let block = reader.next_block().unwrap().unwrap().unwrap();
        filter.passes(&block)
    }

    #[test]
    fn test_each_filter() {
        let samples = ["ref", "a"];
        assert!(passes(&BlockFilter::default(), &samples, Some(5.0)));
        let min_species = BlockFilter {
            min_species: Some(3),
            ..Default::default()
        };
        assert!(!passes(&min_species, &samples, Some(5.0)));
        let min_len = BlockFilter {
            min_ref_len: Some(11),
            ..Default::default()
        };
        assert!(!passes(&min_len, &samples, Some(5.0)));
        let min_score = BlockFilter {
            min_score: Some(6.0),
            ..Default::default()
        };
        assert!(!passes(&min_score, &samples, Some(5.0)));
        assert!(passes(&min_score, &["ref"], None));
    }

    #[test]
    fn test_reference_counts_when_not_written() {
        let filter = BlockFilter {
            min_species: Some(3),
            species: Some(vec!["a".to_string(), "b".to_string()]),
            ..Default::default()
        };
        assert!(passes(&filter, &["ref", "a", "b"], None));
        assert!(!passes(&filter, &["ref", "a", "c"], None));
    }
}
