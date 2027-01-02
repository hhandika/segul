//! Command line interface for parsing and executing commands.
mod align;
mod args;
mod commands;
mod contig;
mod download;
mod history;
mod maf;
#[cfg(feature = "mcp")]
mod mcp;
mod plot;
mod read;
mod report;
mod sequence;
mod tree;
mod view;

#[cfg(target_os = "windows")]
use glob::glob;
#[cfg(target_os = "windows")]
use std::ffi::OsStr;

use std::fs;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::time::Instant;

use clap::Parser;
use colored::Colorize;
use dialoguer::{Confirm, theme::ColorfulTheme};

use segul_core::report::{ChecksumAlgorithm, ChecksumMode, FrontendInfo, ReportContext};

use crate::cli::args::{Cli, MainSubcommand, ReportSubcommand};
use crate::helper::finder::{ContigFileFinder, SeqFileFinder, SeqReadFinder};
use crate::helper::types::{ContigFmt, DataType, InputFmt, OutputFmt, PartitionFmt, SeqReadFmt};
use crate::helper::{logger, utils};

/// Parse command line arguments and execute commands.
pub fn parse_cli() {
    let time = Instant::now();
    let args = Cli::parse();
    if let Some(threads) = args.threads {
        limit_threads(threads);
    }
    // Viewers take over the screen, and machine-readable report commands emit
    // clean stdout, so skip the banner and log file for them.
    if let MainSubcommand::View(subcommand) = &args.subcommand {
        commands::match_view_subcommand(subcommand, &report_context(&args));
        return;
    }
    #[cfg(feature = "mcp")]
    if let MainSubcommand::Mcp(mcp_args) = &args.subcommand {
        mcp::McpCliParser::run(mcp_args);
        return;
    }
    #[cfg(feature = "mcp")]
    if let MainSubcommand::McpWorker(worker_args) = &args.subcommand {
        mcp::McpCliParser::run_worker(worker_args);
        return;
    }
    if let MainSubcommand::History(subcommand) = &args.subcommand {
        history::HistoryCliParser::run(subcommand);
        return;
    }
    if let MainSubcommand::Report(subcommand) = &args.subcommand {
        match subcommand {
            ReportSubcommand::Verify(v) => {
                crate::cli::report::ReportCliParser::verify(v);
                return;
            }
            ReportSubcommand::Methods(m) => {
                crate::cli::report::ReportCliParser::methods(m);
                return;
            }
            ReportSubcommand::Workflow(_) => {}
        }
    }
    let report_ctx = report_context(&args);
    logger::init_logger(&args.log).expect("Failed setting up a log file.");
    utils::print_welcome_text(clap::crate_version!());
    commands::match_cli_subcommand(&args.subcommand, &report_ctx);
    log::info!("{:18}: {}", "Log file", args.log.display());
    let duration = time.elapsed();
    println!();
    utils::print_execution_time(duration);
}

/// Without this, `rayon` uses `RAYON_NUM_THREADS` or all available cores.
fn limit_threads(threads: NonZeroUsize) {
    rayon::ThreadPoolBuilder::new()
        .num_threads(threads.get())
        .build_global()
        .expect("Failed setting the number of threads");
}

fn report_context(args: &Cli) -> ReportContext {
    ReportContext::new(
        FrontendInfo::cli(clap::crate_version!()),
        ChecksumMode::resolve(args.checksum),
    )
    .with_checksum_algorithm(ChecksumAlgorithm::resolve(args.checksum_algorithm))
    .with_history(history::active_store(args.no_history))
}

/// Run time in milliseconds, seconds, or minutes.
pub(in crate::cli) fn format_runtime(ms: u64) -> String {
    match ms {
        0..1_000 => format!("{ms} ms"),
        1_000..60_000 => format!("{:.1} s", ms as f64 / 1_000.0),
        _ => format!("{} min {} s", ms / 60_000, (ms % 60_000) / 1_000),
    }
}

macro_rules! check_output_path {
    ($type: ident, $execution: ident, $path: ident, $prompt: expr_2021, $err_msg: expr_2021) => {
        if $path.$type() {
            let selection = Confirm::with_theme(&ColorfulTheme::default())
                .with_prompt($prompt)
                .interact();
            match selection {
                Ok(yes) => {
                    if yes {
                        fs::$execution($path).expect($err_msg);
                        println!();
                    } else {
                        println!("{}", "Aborted!".red());
                        println!(
                            "Use different name for the directory \
                        or rename conflicting directory!"
                        );
                        std::process::exit(0);
                    }
                }
                Err(err) => panic!("Failed parsing user input: {}", err),
            }
        }
    };
}

macro_rules! collect_paths {
    ($self: ident, $dir: ident, $input_fmt: ident) => {
        match &$dir {
            Some(dir) => {
                $self.input_dir = Some(PathBuf::from(&dir));
                $self.glob_paths(&dir, &$input_fmt)
            }
            None => $self.collect_paths(&$self.args.io.input),
        }
    };
}

pub(crate) use collect_paths;

trait InputCli {
    #[cfg(target_os = "windows")]
    fn collect_paths(&self, input: &Option<String>) -> Vec<PathBuf> {
        let inputs = input
            .iter()
            .map(|t| OsStr::new(t).to_string_lossy())
            .collect::<Vec<_>>();
        let files: Vec<PathBuf> = inputs
            .iter()
            .flat_map(|i| {
                let matches = glob(i)
                    .expect("Failed finding files")
                    .filter_map(|ok| ok.ok())
                    .collect::<Vec<PathBuf>>();
                // A plain path that matches nothing is kept, so the task
                // reports the missing file as it does on other platforms.
                if matches.is_empty() && !i.contains(['*', '?', '[']) {
                    vec![PathBuf::from(i.to_string())]
                } else {
                    matches
                }
            })
            .collect();
        assert!(
            !files.is_empty(),
            "No input files match {}",
            inputs.join(", ")
        );
        files
    }

    #[cfg(not(target_os = "windows"))]
    fn collect_paths(&self, input: &Option<Vec<PathBuf>>) -> Vec<PathBuf> {
        match input {
            Some(paths) => paths.to_vec(),
            None => panic!("No input files!"),
        }
    }
}

trait AlignSeqInput {
    fn parse_input_fmt(&self, input_fmt: &str) -> InputFmt {
        match input_fmt {
            "auto" => InputFmt::Auto,
            "fasta" => InputFmt::Fasta,
            "nexus" => InputFmt::Nexus,
            "phylip" => InputFmt::Phylip,
            _ => unreachable!("Unknown input format. Supported format: auto, fasta, nexus, phylip"),
        }
    }

    fn parse_datatype(&self, datatype: &str) -> DataType {
        match datatype {
            "aa" => DataType::Aa,
            "dna" => DataType::Dna,
            "ignore" => DataType::Ignore,
            _ => unreachable!(),
        }
    }

    fn glob_paths(&self, dir: &str, input_fmt: &InputFmt) -> Vec<PathBuf> {
        SeqFileFinder::new(Path::new(dir)).find(input_fmt)
    }
}

trait RawInputCli {
    fn glob_paths(&self, dir: &str, input_fmt: &SeqReadFmt) -> Vec<PathBuf> {
        SeqReadFinder::new(Path::new(dir)).find(input_fmt)
    }
}

trait ContigInputCli {
    fn glob_paths(&self, dir: &str, input_fmt: &ContigFmt) -> Vec<PathBuf> {
        ContigFileFinder::new(Path::new(dir)).find(input_fmt)
    }
}

trait OutputCli {
    fn parse_output_fmt(&self, output_fmt: &str) -> OutputFmt {
        match output_fmt {
            "nexus" => OutputFmt::Nexus,
            "phylip" => OutputFmt::Phylip,
            "fasta" => OutputFmt::Fasta,
            "nexus-int" => OutputFmt::NexusInt,
            "fasta-int" => OutputFmt::FastaInt,
            "phylip-int" => OutputFmt::PhylipInt,
            _ => unreachable!("Please, specify the correct output format!"),
        }
    }

    fn check_output_dir_exist(&self, path: &Path, overwrite: bool) {
        let rm_err_msg = "Failed removing a directory";
        if overwrite {
            if path.is_dir() {
                log::warn!(
                    "\n{} Removing existing directory: {}\n",
                    "WARNING!".red(),
                    path.display()
                );
                fs::remove_dir_all(path).expect(rm_err_msg);
            }
        } else {
            let error_msg = format!("Output dir already exists: {}. Remove?", path.display());
            check_output_path!(is_dir, remove_dir_all, path, error_msg, rm_err_msg)
        }
    }

    fn check_output_file_exist(&self, path: &Path, overwrite: bool) {
        let rm_err_msg = "Failed removing existing output files";
        if overwrite {
            if path.is_file() {
                log::warn!(
                    "{} Overwriting existing files: {}\n",
                    "WARNING!".red(),
                    path.display()
                );
                fs::remove_file(path).expect(rm_err_msg);
            }
        } else {
            let error_msg = format!("Output file already exists: {}. Remove?", path.display());
            check_output_path!(is_file, remove_file, path, error_msg, rm_err_msg);
        }
    }
}

trait ConcatCli {
    fn parse_prefix(&self, prefix: &Option<PathBuf>, output_dir: &Path) -> PathBuf {
        match prefix {
            Some(prefix) => prefix.to_path_buf(),
            None => output_dir.to_path_buf(),
        }
    }

    fn parse_partition_fmt(&self, part_fmt: &str, codon: bool) -> PartitionFmt {
        if codon {
            self.parse_partition_fmt_codon(part_fmt)
        } else {
            self.parse_partition_fmt_std(part_fmt)
        }
    }

    fn parse_partition_fmt_std(&self, part_fmt: &str) -> PartitionFmt {
        match part_fmt {
            "nexus" => PartitionFmt::Nexus,
            "raxml" => PartitionFmt::Raxml,
            "charset" => PartitionFmt::Charset,
            _ => PartitionFmt::Nexus,
        }
    }

    fn parse_partition_fmt_codon(&self, part_fmt: &str) -> PartitionFmt {
        match part_fmt {
            "charset" => PartitionFmt::CharsetCodon,
            "nexus" => PartitionFmt::NexusCodon,
            "raxml" => PartitionFmt::RaxmlCodon,
            _ => PartitionFmt::NexusCodon,
        }
    }

    fn check_partition_format(&self, output_fmt: &OutputFmt, part_fmt: &PartitionFmt) {
        match output_fmt {
            OutputFmt::Nexus | OutputFmt::NexusInt => (),
            _ => {
                if let PartitionFmt::Charset | PartitionFmt::CharsetCodon = part_fmt {
                    panic!(
                        "Cannot write embedded-nexus partition 'charset' to non-nexus output. \
                Maybe you mean to write the partition to 'nexus' instead."
                    )
                }
            }
        }
    }
}
