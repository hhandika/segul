//! Summary writer for alignment files
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{Context, Ok, Result};
use colored::Colorize;

use crate::helper::alphabet;
use crate::helper::files;
use crate::helper::types::{DataType, TaxonRecords};
use crate::helper::utils;
use crate::stats::align_report::LocusLength;
use crate::stats::sequence::{
    CharMatrix, CharStats, CharSummary, Completeness, SiteSummary, Sites, Taxa, count_ambiguous,
    proportion,
};
use crate::writer::FileWriter;

/// `<prefix>_<name>.<extension>` in `dir`, or without the prefix.
fn output_path(dir: &Path, prefix: Option<&str>, name: &str, extension: &str) -> PathBuf {
    match prefix.filter(|prefix| !prefix.is_empty()) {
        Some(prefix) => files::path_from_stem(dir, &format!("{}_{}", prefix, name), extension),
        None => files::path_from_stem(dir, name, extension),
    }
}

/// Quote a name that would otherwise break its CSV row.
fn csv_field(text: &str) -> Cow<'_, str> {
    if text.contains([',', '"', '\n', '\r']) {
        Cow::Owned(format!("\"{}\"", text.replace('"', "\"\"")))
    } else {
        Cow::Borrowed(text)
    }
}

trait Alphabet {
    fn match_alphabet(&self, datatype: &DataType) -> &str {
        match datatype {
            DataType::Dna => alphabet::DNA_STR_UPPERCASE,
            DataType::Aa => alphabet::AA_STR_UPPERCASE,
            _ => unreachable!("Invalid data types! Use dna or aa only"),
        }
    }
}

impl Alphabet for CsvWriter<'_> {}
impl FileWriter for CsvWriter<'_> {}

pub struct CsvWriter<'a> {
    output: &'a Path,
    prefix: Option<&'a str>,
    datatype: &'a DataType,
}

impl<'a> CsvWriter<'a> {
    pub fn new(output: &'a Path, prefix: Option<&'a str>, datatype: &'a DataType) -> Self {
        Self {
            output,
            prefix,
            datatype,
        }
    }

    /// Write the per-taxon statistics of one locus to `<prefix>_<locus>.csv`,
    /// with taxa sorted by name. Returns the written path.
    pub fn write_per_locus_summary(&self, file: &Path, summary: &Taxa) -> Result<PathBuf> {
        let default_prefix = file
            .file_stem()
            .and_then(OsStr::to_str)
            .with_context(|| format!("Failed getting locus name for {}", file.display()))?;
        let output = self.create_output_fname(default_prefix);
        let mut writer = self.create_output_file(&output)?;
        let alphabet = self.match_alphabet(self.datatype);
        write!(writer, "taxon")?;
        self.write_char_header(&mut writer, alphabet)?;
        writeln!(writer)?;
        let mut records: Vec<_> = summary.records.iter().collect();
        records.sort_by(|a, b| a.0.cmp(b.0));
        for (taxon, chars) in records {
            write!(writer, "{}", csv_field(taxon))?;
            self.write_char_stats(&mut writer, &CharStats::from(chars), alphabet)?;
            writeln!(writer)?;
        }
        writer.flush()?;
        Ok(output)
    }

    pub fn write_taxon_summary(
        &self,
        taxon_summary: &BTreeMap<String, TaxonRecords>,
    ) -> Result<PathBuf> {
        let default_prefix = "taxon_summary";
        let output = self.create_output_fname(default_prefix);
        let mut writer = self.create_output_file(&output)?;
        let alphabet = self.match_alphabet(self.datatype);
        write!(writer, "taxon,loci")?;
        self.write_char_header(&mut writer, alphabet)?;
        writeln!(
            writer,
            ",min_locus_length,max_locus_length,mean_locus_length,median_locus_length"
        )?;
        for (taxon, counts) in taxon_summary {
            write!(writer, "{},{}", csv_field(taxon), counts.locus_counts)?;
            self.write_char_stats(&mut writer, &CharStats::from(counts), alphabet)?;
            match LocusLength::of(&counts.locus_lengths) {
                Some(l) => writeln!(writer, ",{},{},{},{}", l.min, l.max, l.mean, l.median)?,
                None => writeln!(writer, ",,,,")?,
            }
        }
        writer.flush()?;
        Ok(output)
    }

    pub fn write_locus_summary(&self, stats: &[(Sites, CharMatrix, Taxa)]) -> Result<PathBuf> {
        let default_prefix = "locus_summary";
        let output = self.create_output_fname(default_prefix);
        let mut writer = self.create_output_file(&output)?;
        let alphabet = self.match_alphabet(self.datatype);
        write!(
            writer,
            "path,locus,taxa,sites,\
            conserved_sites,prop_conserved_sites,\
            variable_sites,prop_variable_sites,\
            informative_sites,prop_informative_sites"
        )?;
        self.write_char_header(&mut writer, alphabet)?;
        writeln!(writer, ",complete_sites,prop_complete_sites,mean_entropy")?;
        for (site, chars, _) in stats {
            self.write_locus_content(&mut writer, site, chars, alphabet)?;
        }
        writer.flush()?;
        log::info!("{}", "Output".yellow());
        log::info!("{:18}: {}", "Output dir", self.output.display());

        Ok(output)
    }

    fn create_output_fname(&self, default_prefix: &str) -> PathBuf {
        output_path(self.output, self.prefix, default_prefix, "csv")
    }

    // Character columns shared by the locus, taxon, and per-locus tables.
    // Counts are followed by their proportion: of bases for G+C and A+T, of
    // characters with data for ambiguity codes, and of all characters for the
    // rest. The caller ends the line.
    fn write_char_header<W: Write>(&self, writer: &mut W, alphabet: &str) -> Result<()> {
        write!(writer, ",chars,missing_data,prop_missing_data")?;
        if DataType::Dna == *self.datatype {
            write!(
                writer,
                ",gc_count,prop_gc,at_count,prop_at,nucleotides,prop_nucleotides"
            )?;
        }
        for ch in alphabet.chars() {
            write!(writer, ",{}", ch)?;
        }
        write!(writer, ",ambiguous,prop_ambiguous")?;
        Ok(())
    }

    fn write_char_stats<W: Write>(
        &self,
        writer: &mut W,
        stats: &CharStats,
        alphabet: &str,
    ) -> Result<()> {
        let prop = |count: usize| proportion(count, stats.total);
        write!(
            writer,
            ",{},{},{}",
            stats.total,
            stats.missing,
            prop(stats.missing)
        )?;
        if DataType::Dna == *self.datatype {
            write!(
                writer,
                ",{},{},{},{},{},{}",
                stats.gc,
                proportion(stats.gc, stats.nucleotides),
                stats.at,
                proportion(stats.at, stats.nucleotides),
                stats.nucleotides,
                prop(stats.nucleotides)
            )?;
        }
        for ch in alphabet.chars() {
            write!(writer, ",{}", stats.counts.get(&ch).unwrap_or(&0))?;
        }
        let ambiguous = count_ambiguous(stats.counts, self.datatype);
        write!(
            writer,
            ",{},{}",
            ambiguous,
            proportion(ambiguous, stats.filled())
        )?;
        Ok(())
    }

    fn write_locus_content<W: Write>(
        &self,
        writer: &mut W,
        site: &Sites,
        chars: &CharMatrix,
        alphabet: &str,
    ) -> Result<()> {
        let locus = site
            .path
            .file_stem()
            .and_then(OsStr::to_str)
            .with_context(|| format!("Failed getting locus name for {}", site.path.display()))?;
        write!(
            writer,
            "{},{},{},{},{},{},{},{},{},{}",
            csv_field(&site.path.display().to_string()),
            csv_field(locus),
            chars.ntax,
            site.counts,
            site.conserved,
            site.prop_cons,
            site.variable,
            site.prop_var,
            site.pars_inf,
            site.prop_pinf
        )?;
        self.write_char_stats(writer, &CharStats::from(&chars.chars), alphabet)?;
        writeln!(
            writer,
            ",{},{},{}",
            site.complete,
            proportion(site.complete, site.counts),
            site.mean_entropy
        )?;
        Ok(())
    }
}

impl Alphabet for SummaryWriter<'_> {}

pub struct SummaryWriter<'s> {
    site: &'s SiteSummary,
    chars: &'s CharSummary,
    complete: &'s Completeness,
    datatype: &'s DataType,
}

impl FileWriter for SummaryWriter<'_> {}

impl<'s> SummaryWriter<'s> {
    pub fn new(
        site: &'s SiteSummary,
        chars: &'s CharSummary,
        complete: &'s Completeness,
        datatype: &'s DataType,
    ) -> Self {
        Self {
            site,
            chars,
            complete,
            datatype,
        }
    }

    pub fn write(&self, output_dir: &Path, prefix: Option<&str>) -> Result<PathBuf> {
        let default_prefix = "alignment_summary";
        let output = output_path(output_dir, prefix, default_prefix, "txt");
        let mut writer = self.create_output_file(&output)?;
        self.write_to_file(&mut writer)?;
        writer.flush()?;
        Ok(output)
    }

    fn write_to_file<W: Write>(&self, writer: &mut W) -> Result<()> {
        self.write_gen_sum(writer)?;
        self.write_aln_sum(writer)?;
        self.write_tax_sum(writer)?;
        self.write_char_count(writer)?;
        self.write_matrix_comp(writer)?;
        self.write_cons_seq(writer)?;
        self.write_var_seq(writer)?;
        self.write_pars_inf(writer)?;
        Ok(())
    }

    fn write_gen_sum<W: Write>(&self, writer: &mut W) -> Result<()> {
        let summary = "General Summary";
        writeln!(writer, "{}", summary)?;
        let total_taxa = format!(
            "{:18}: {}",
            "Total taxa",
            utils::fmt_num(&self.complete.total_tax)
        );
        writeln!(writer, "{}", total_taxa)?;

        let total_loci = format!(
            "{:18}: {}",
            "Total loci",
            utils::fmt_num(&self.site.total_loci)
        );
        writeln!(writer, "{}", total_loci)?;

        let total_sites = format!(
            "{:18}: {}",
            "Total sites",
            utils::fmt_num(&self.site.total_sites)
        );

        writeln!(writer, "{}", total_sites)?;

        let total_chars = format!(
            "{:18}: {}",
            "Total characters",
            utils::fmt_num(&self.chars.total_chars)
        );
        writeln!(writer, "{}", total_chars)?;

        let missing_data = format!(
            "{:18}: {}",
            "Missing data",
            utils::fmt_num(&self.chars.missing_data)
        );
        writeln!(writer, "{}", missing_data)?;
        let prop_missing_data = format!(
            "{:18}: {:.2}%",
            "%Missing data",
            self.chars.prop_missing_data * 100.0
        );
        writeln!(writer, "{}", prop_missing_data)?;
        let ambiguous = count_ambiguous(&self.chars.chars, self.datatype);
        let filled = self
            .chars
            .total_chars
            .saturating_sub(self.chars.missing_data);
        writeln!(writer, "{:18}: {}", "Ambiguous", utils::fmt_num(&ambiguous))?;
        writeln!(
            writer,
            "{:18}: {:.2}%",
            "%Ambiguous",
            proportion(ambiguous, filled) * 100.0
        )?;

        match self.datatype {
            DataType::Dna => self.write_dna_sum(writer)?,
            DataType::Aa => self.write_aa_sum(writer)?,
            _ => unreachable!("Invalid data types! Use dna or aa only"),
        };

        Ok(())
    }

    fn write_aa_sum<W: Write>(&self, writer: &mut W) -> Result<()> {
        let characters = format!(
            "{:18}: {}",
            "Characters",
            utils::fmt_num(&self.chars.total_chars)
        );
        writeln!(writer, "{}", characters)?;

        Ok(())
    }

    fn write_dna_sum<W: Write>(&self, writer: &mut W) -> Result<()> {
        let gc_content = format!("{:18}: {:.2}", "GC content", self.chars.gc_content);
        writeln!(writer, "{}", gc_content)?;

        let at_content = format!("{:18}: {:.2}", "AT content", self.chars.at_content);

        writeln!(writer, "{}", at_content)?;

        let characters = format!(
            "{:18}: {}",
            "Characters",
            utils::fmt_num(&self.chars.total_chars)
        );
        writeln!(writer, "{}", characters)?;

        let nucleotides = format!(
            "{:18}: {}",
            "Nucleotides",
            utils::fmt_num(&self.chars.total_nucleotides)
        );
        writeln!(writer, "{}", nucleotides)?;

        Ok(())
    }

    fn write_aln_sum<W: Write>(&self, writer: &mut W) -> Result<()> {
        let aln_summary = "Alignment Summary";
        writeln!(writer, "\n{}", aln_summary)?;

        let min_site = format!(
            "{:18}: {} bp",
            "Min length",
            utils::fmt_num(&self.site.min_sites)
        );
        writeln!(writer, "{}", min_site)?;

        let max_site = format!(
            "{:18}: {} bp",
            "Max length",
            utils::fmt_num(&self.site.max_sites)
        );
        writeln!(writer, "{}", max_site)?;

        let mean_site = format!("{:18}: {:.2} bp", "Mean length", self.site.mean_sites);

        writeln!(writer, "{}", mean_site)?;
        writeln!(
            writer,
            "{:18}: {}",
            "Complete sites",
            utils::fmt_num(&self.site.total_complete_site)
        )?;
        writeln!(
            writer,
            "{:18}: {:.2}%",
            "%Complete sites",
            self.site.prop_complete_site * 100.0
        )?;
        writeln!(
            writer,
            "{:18}: {:.4} bits",
            "Mean entropy", self.site.mean_entropy
        )?;

        Ok(())
    }

    fn write_tax_sum<W: Write>(&self, writer: &mut W) -> Result<()> {
        let taxon_summary = "Taxon Summary";
        writeln!(writer, "\n{}", taxon_summary)?;

        let min_tax = format!("{:18}: {}", "Min taxa", utils::fmt_num(&self.chars.min_tax));
        writeln!(writer, "{}", min_tax)?;

        let max_tax = format!("{:18}: {}", "Max taxa", utils::fmt_num(&self.chars.max_tax));
        writeln!(writer, "{}", max_tax)?;

        let mean_tax = format!("{:18}: {:.2}", "Mean taxa", self.chars.mean_tax);
        writeln!(writer, "{}", mean_tax)?;

        Ok(())
    }

    fn write_char_count<W: Write>(&self, writer: &mut W) -> Result<()> {
        let char_count = "Character Count";
        writeln!(writer, "\n{}", char_count)?;
        let alphabet = self.match_alphabet(self.datatype);

        for ch in alphabet.chars() {
            if let Some(count) = self.chars.chars.get(&ch) {
                let count = format!("{:18}: {}", ch, utils::fmt_num(count));
                writeln!(writer, "{}", count)?;
            }
        }
        Ok(())
    }

    fn write_matrix_comp<W: Write>(&self, writer: &mut W) -> Result<()> {
        let matrix_summary = "Matrix Completeness";
        writeln!(writer, "\n{}", matrix_summary)?;
        self.complete
            .completeness
            .iter()
            .for_each(|(percent, ntax)| {
                let percent_str = format!("{}% taxa", percent);
                let percent_str = format!("{:18}: {}", percent_str, utils::fmt_num(ntax));
                writeln!(writer, "{}", percent_str).expect("Failed to write matrix completeness");
            });
        Ok(())
    }

    fn write_cons_seq<W: Write>(&self, writer: &mut W) -> Result<()> {
        let conserved_seq = "Conserved Sequences";
        writeln!(writer, "\n{}", conserved_seq)?;

        let conserved_loci = format!(
            "{:18}: {}",
            "Conserved loci",
            utils::fmt_num(&self.site.cons_loci)
        );

        writeln!(writer, "{}", conserved_loci)?;

        let prop_cons_loci = format!(
            "{:18}: {:.2}%",
            "%Con. loci",
            self.site.prop_cons_loci * 100.0
        );

        writeln!(writer, "{}", prop_cons_loci)?;

        let conserved_sites = format!(
            "{:18}: {}",
            "Conserved sites",
            utils::fmt_num(&self.site.total_cons_site)
        );

        writeln!(writer, "{}", conserved_sites)?;

        let prop_cons_sites = format!(
            "{:18}: {:.2}%",
            "%Con. sites",
            &self.site.prop_cons_site * 100.0
        );

        writeln!(writer, "{}", prop_cons_sites)?;

        let min_cons_site = format!(
            "{:18}: {}",
            "Min con. sites",
            utils::fmt_num(&self.site.min_cons_site)
        );

        writeln!(writer, "{}", min_cons_site)?;

        let max_cons_site = format!(
            "{:18}: {}",
            "Max con. sites",
            utils::fmt_num(&self.site.max_cons_site)
        );

        writeln!(writer, "{}", max_cons_site)?;

        let mean_cons_site = format!("{:18}: {:.2}", "Mean con. sites", self.site.mean_cons_site);

        writeln!(writer, "{}", mean_cons_site)?;

        Ok(())
    }

    fn write_var_seq<W: Write>(&self, writer: &mut W) -> Result<()> {
        let var_seq = "Variable Sequences";

        writeln!(writer, "\n{}", var_seq)?;

        let var_loci = format!(
            "{:18}: {}",
            "Var. loci",
            utils::fmt_num(&self.site.var_loci)
        );

        writeln!(writer, "{}", var_loci)?;

        let prop_var_loci = format!(
            "{:18}: {:.2}%",
            "%Var. loci",
            self.site.prop_var_loci * 100.0
        );

        writeln!(writer, "{}", prop_var_loci)?;

        let var_sites = format!(
            "{:18}: {}",
            "Var. sites",
            utils::fmt_num(&self.site.total_var_site)
        );

        writeln!(writer, "{}", var_sites)?;

        let prop_var_sites = format!(
            "{:18}: {:.2}%",
            "%Var. sites",
            &self.site.prop_var_site * 100.0
        );

        writeln!(writer, "{}", prop_var_sites)?;

        let min_var_site = format!(
            "{:18}: {}",
            "Min var. sites",
            utils::fmt_num(&self.site.min_var_site)
        );

        writeln!(writer, "{}", min_var_site)?;

        let max_var_site = format!(
            "{:18}: {}",
            "Max var. sites",
            utils::fmt_num(&self.site.max_var_site)
        );

        writeln!(writer, "{}", max_var_site)?;

        let mean_var_site = format!("{:18}: {:.2}", "Mean var. sites", self.site.mean_var_site);

        writeln!(writer, "{}", mean_var_site)?;

        Ok(())
    }

    fn write_pars_inf<W: Write>(&self, writer: &mut W) -> Result<()> {
        let pars_inf = "Parsimony Informative";
        writeln!(writer, "\n{}", pars_inf)?;

        let inf_loci = format!(
            "{:18}: {}",
            "Inf. loci",
            utils::fmt_num(&self.site.inf_loci)
        );

        writeln!(writer, "{}", inf_loci)?;

        let prop_inf_loci = format!(
            "{:18}: {:.2}%",
            "%Inf. loci",
            self.site.prop_inf_loci * 100.0
        );

        writeln!(writer, "{}", prop_inf_loci)?;

        let inf_sites = format!(
            "{:18}: {}",
            "Inf. sites",
            utils::fmt_num(&self.site.total_inf_site)
        );

        writeln!(writer, "{}", inf_sites)?;

        let prop_inf_sites = format!(
            "{:18}: {:.2}%",
            "%Inf. sites",
            self.site.prop_inf_site * 100.0
        );

        writeln!(writer, "{}", prop_inf_sites)?;

        let min_inf_site = format!(
            "{:18}: {}",
            "Min inf. sites",
            utils::fmt_num(&self.site.min_inf_site)
        );

        writeln!(writer, "{}", min_inf_site)?;

        let max_inf_site = format!(
            "{:18}: {}",
            "Max inf. sites",
            utils::fmt_num(&self.site.max_inf_site)
        );

        writeln!(writer, "{}", max_inf_site)?;

        let mean_inf_site = format!("{:18}: {:.2}", "Mean inf. sites", self.site.mean_inf_site);
        writeln!(writer, "{}", mean_inf_site)?;

        log::info!("");

        Ok(())
    }
}
