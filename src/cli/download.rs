use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use anyhow::{Context, Result, bail};
use colored::Colorize;
use segul_core::core::download::{
    AccessionDownload, ConcurrencyProfile, ConsoleProgress, DatabaseSource, DownloadConfig,
    DownloadContent, DownloadOptions, DownloadOutcome, SequenceGrouping, SequenceNaming,
    is_cancelled, parse_accessions,
};

use crate::cli::OutputCli;
use crate::cli::args::download::{
    AssemblyDownloadArgs, DownloadIOArgs, ReadDownloadArgs, SequenceDownloadArgs,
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
        match self.run() {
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

    fn run(&self) -> Result<DownloadOutcome> {
        let is_coding = self.content == DownloadContent::Coding;
        if !is_coding && (self.trims_to_frame || !self.options.gene.is_empty()) {
            bail!("--gene and --trim need --type coding");
        }
        let accessions = self.accessions()?;
        log::info!("{:18}: {}", "Source", self.source.label());
        log::info!("{:18}: {}", "Accessions", utils::fmt_num(&accessions.len()));
        log::info!("{:18}: {}\n", "Task", self.task());
        self.check_output_dir_exist(self.output, self.io.force);

        let config = DownloadConfig {
            ncbi_api_key: std::env::var(API_KEY_VAR).ok(),
            tool_name: "segul".to_string(),
            concurrency: self.io.connections.map_or(ConcurrencyProfile::Auto, |n| {
                ConcurrencyProfile::Max(usize::from(n))
            }),
            ..Default::default()
        };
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
        self.print_outcome(&outcome);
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

    fn print_outcome(&self, outcome: &DownloadOutcome) {
        if !outcome.files.is_empty() {
            log::info!("{}", "Output".yellow());
            log::info!("{:18}: {}", "Output dir", self.output.display());
            log::info!("{:18}: {}", "Records", utils::fmt_num(&outcome.completed));
            log::info!("{:18}: {}\n", "Files", utils::fmt_num(&outcome.files.len()));
        }
        for failure in &outcome.failures {
            log::warn!("{:18}: {}", failure.accession, failure.reason);
        }
    }
}

fn parse_source(source: &str) -> DatabaseSource {
    match source {
        "genbank" => DatabaseSource::GenBank,
        "ena" => DatabaseSource::Ena,
        _ => unreachable!("Unknown database"),
    }
}
