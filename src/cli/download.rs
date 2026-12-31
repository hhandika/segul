use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use anyhow::{Context, Result, bail};
use colored::Colorize;
use segul_core::core::download::{
    AccessionDownload, ConcurrencyProfile, ConsoleProgress, DatabaseSource, DownloadConfig,
    DownloadContent, DownloadOptions, DownloadOutcome, MafAlignment, MafDownload, SequenceGrouping,
    SequenceNaming, find_maf_alignments, is_cancelled, parse_accessions,
};

use crate::cli::OutputCli;
use crate::cli::args::download::{
    AssemblyDownloadArgs, DownloadIOArgs, DownloadSaveArgs, MafDownloadArgs, ReadDownloadArgs,
    SequenceDownloadArgs,
};
use crate::helper::utils;

/// The variable that Entrez Direct and NCBI Datasets read.
const API_KEY_VAR: &str = "NCBI_API_KEY";

pub(in crate::cli) struct DownloadParser<'a> {
    io: &'a DownloadIOArgs,
    output: &'a Path,
    source: DatabaseSource,
    content: DownloadContent,
    options: DownloadOptions,
    trims_to_frame: bool,
}

impl OutputCli for DownloadParser<'_> {}

impl<'a> DownloadParser<'a> {
    pub(in crate::cli) fn reads(args: &'a ReadDownloadArgs) -> Self {
        Self {
            io: &args.io,
            output: &args.output,
            source: DatabaseSource::Ena,
            content: DownloadContent::Reads,
            options: DownloadOptions::default(),
            trims_to_frame: false,
        }
    }

    pub(in crate::cli) fn assembly(args: &'a AssemblyDownloadArgs) -> Self {
        Self {
            io: &args.io,
            output: &args.output,
            source: parse_source(&args.source.source),
            content: DownloadContent::Assembly,
            options: DownloadOptions::default(),
            trims_to_frame: false,
        }
    }

    pub(in crate::cli) fn sequence(args: &'a SequenceDownloadArgs) -> Self {
        Self {
            io: &args.io,
            output: &args.output,
            source: parse_source(&args.source.source),
            content: match args.content.as_str() {
                "nucleotide" => DownloadContent::Nucleotide,
                "coding" => DownloadContent::Coding,
                "protein" => DownloadContent::Protein,
                _ => unreachable!("Unknown sequence type"),
            },
            options: DownloadOptions {
                grouping: Some(if args.split {
                    SequenceGrouping::PerRecord
                } else {
                    SequenceGrouping::SingleFile
                }),
                naming: Some(match args.naming.as_str() {
                    "species" => SequenceNaming::SpeciesAccession,
                    "accession" => SequenceNaming::Accession,
                    _ => unreachable!("Unknown sequence naming"),
                }),
                gene: args.gene.clone().unwrap_or_default(),
                file_name: String::new(),
            },
            trims_to_frame: args.trim,
        }
    }

    pub(in crate::cli) fn download(&self) {
        exit_on_failure(self.run());
    }

    fn run(&self) -> Result<DownloadOutcome> {
        let is_coding = self.content == DownloadContent::Coding;
        if !is_coding && (self.trims_to_frame || !self.options.gene.is_empty()) {
            bail!("--gene and --trim need --type coding");
        }
        let accessions = self.accessions()?;
        log::info!("{:18}: {}", "Source", self.source.label());
        log::info!("{:18}: {}", "Accessions", utils::fmt_num(&accessions.len()));
        log::info!("{:18}: {}\n", "Task", self.task());
        self.check_output_dir_exist(self.output, self.io.save.force);

        let config = build_config(&self.io.save);
        let interrupted = Arc::new(AtomicBool::new(false));
        let progress = Arc::new(ConsoleProgress::new(Arc::clone(&interrupted)));
        let result =
            AccessionDownload::new(&accessions, self.source, self.content, self.output, config)
                .with_options(self.options.clone())
                .with_trimming(self.trims_to_frame)
                .with_interrupt_flag(interrupted)
                .run(progress.clone());
        progress.finish();
        let outcome = result?;
        print_outcome(&outcome, self.output);
        Ok(outcome)
    }

    fn accessions(&self) -> Result<Vec<String>> {
        let mut accessions = parse_accessions(&self.io.accessions.join(" "));
        if let Some(path) = &self.io.input {
            let text = fs::read_to_string(path)
                .with_context(|| format!("Failed reading {}", path.display()))?;
            accessions.extend(parse_accessions(&text));
        }
        if accessions.is_empty() {
            bail!("No accessions to download");
        }
        Ok(accessions)
    }

    fn task(&self) -> &'static str {
        match self.content {
            DownloadContent::Reads => "Read download",
            DownloadContent::Assembly => "Assembly download",
            _ => "Sequence download",
        }
    }
}

/// Downloads the alignments of a UCSC genome.
pub(in crate::cli) struct MafDownloadParser<'a> {
    args: &'a MafDownloadArgs,
}

impl OutputCli for MafDownloadParser<'_> {}

impl<'a> MafDownloadParser<'a> {
    pub(in crate::cli) fn new(args: &'a MafDownloadArgs) -> Self {
        Self { args }
    }

    pub(in crate::cli) fn download(&self) {
        exit_on_failure(self.run());
    }

    fn run(&self) -> Result<DownloadOutcome> {
        let config = build_config(&self.args.save);
        let spin = utils::set_spinner();
        spin.set_message("Looking up alignments...");
        let found = find_maf_alignments(&self.args.genome, &config);
        spin.finish_and_clear();
        let alignments = self.filter_alignments(found?)?;
        if self.args.list {
            self.print_alignments(&alignments);
            return Ok(DownloadOutcome::default());
        }
        let [alignment] = alignments.as_slice() else {
            self.print_alignments(&alignments);
            bail!(
                "{} has {} alignments. Choose one with --alignment",
                self.args.genome,
                alignments.len()
            );
        };

        log::info!("{:18}: {}", "Source", DatabaseSource::Ucsc.label());
        log::info!("{:18}: {}", "Reference", alignment.genome);
        log::info!("{:18}: {}", "Alignment", alignment.name);
        log::info!("{:18}: {}", "Genomes", alignment.genome_count);
        log::info!("{:18}: {}", "Files", utils::fmt_num(&alignment.files.len()));
        log::info!("{:18}: {}", "Size", format_size(alignment.bytes()));
        log::info!("{:18}: {}\n", "Task", "Alignment download");
        self.check_output_dir_exist(&self.args.output, self.args.save.force);

        let interrupted = Arc::new(AtomicBool::new(false));
        let progress = Arc::new(ConsoleProgress::new(Arc::clone(&interrupted)));
        let result = MafDownload::new(alignment, &self.args.output, config)
            .with_interrupt_flag(interrupted)
            .run(progress.clone());
        progress.finish();
        let outcome = result?;
        print_outcome(&outcome, &self.args.output);
        Ok(outcome)
    }

    /// Keep the alignment and chromosomes that were asked for.
    fn filter_alignments(&self, mut alignments: Vec<MafAlignment>) -> Result<Vec<MafAlignment>> {
        let genome = &self.args.genome;
        if alignments.is_empty() {
            bail!("UCSC has no multi-genome alignments of {genome}");
        }
        if let Some(name) = &self.args.alignment {
            alignments.retain(|alignment| alignment.name == *name);
            if alignments.is_empty() {
                bail!("{genome} has no alignment named {name}. See them with --list");
            }
        }
        // Chromosomes are picked only once the alignment is known.
        if self.args.chrom.is_empty() || alignments.len() > 1 {
            return Ok(alignments);
        }
        alignments
            .into_iter()
            .map(|alignment| alignment.select_chroms(&self.args.chrom))
            .collect()
    }

    fn print_alignments(&self, alignments: &[MafAlignment]) {
        log::info!("{}", "Alignments".yellow());
        for alignment in alignments {
            log::info!(
                "{:18}: {} genomes, {} {}, {}",
                alignment.name,
                alignment.genome_count,
                utils::fmt_num(&alignment.files.len()),
                if alignment.files.len() == 1 {
                    "file"
                } else {
                    "files"
                },
                format_size(alignment.bytes())
            );
        }
        if let [alignment] = alignments {
            log::info!("\n{}", "Files".yellow());
            for file in &alignment.files {
                log::info!("{:18}: {}", file.name, format_size(file.bytes));
            }
        }
    }
}

fn build_config(args: &DownloadSaveArgs) -> DownloadConfig {
    DownloadConfig {
        ncbi_api_key: std::env::var(API_KEY_VAR).ok(),
        tool_name: "segul".to_string(),
        concurrency: args.connections.map_or(ConcurrencyProfile::Auto, |n| {
            ConcurrencyProfile::Max(usize::from(n))
        }),
        ..Default::default()
    }
}

/// End the program with an error unless everything was downloaded.
fn exit_on_failure(result: Result<DownloadOutcome>) {
    match result {
        Ok(outcome) if outcome.failures.is_empty() => {}
        Ok(_) => std::process::exit(1),
        Err(err) => {
            if is_cancelled(&err) {
                log::warn!("Download stopped");
                std::process::exit(130);
            }
            log::error!("{:#}", err);
            std::process::exit(1);
        }
    }
}

fn print_outcome(outcome: &DownloadOutcome, output: &Path) {
    if !outcome.files.is_empty() {
        log::info!("{}", "Output".yellow());
        log::info!("{:18}: {}", "Output dir", output.display());
        log::info!("{:18}: {}", "Records", utils::fmt_num(&outcome.completed));
        log::info!("{:18}: {}\n", "Files", utils::fmt_num(&outcome.files.len()));
    }
    for failure in &outcome.failures {
        log::warn!("{:18}: {}", failure.accession, failure.reason);
    }
}

fn format_size(bytes: u64) -> String {
    match bytes as f64 {
        size if size >= 1e9 => format!("{:.1} GB", size / 1e9),
        size if size >= 1e6 => format!("{:.1} MB", size / 1e6),
        size => format!("{:.1} KB", size / 1e3),
    }
}

fn parse_source(source: &str) -> DatabaseSource {
    match source {
        "genbank" => DatabaseSource::GenBank,
        "ena" => DatabaseSource::Ena,
        _ => unreachable!("Unknown database"),
    }
}
