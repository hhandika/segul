use std::path::PathBuf;

use clap::Subcommand;
use clap::builder::TypedValueParser as _;
use clap::{Args, builder};

use super::{CommonConcatArgs, CommonSeqInput, CommonSeqOutput, IOArgs, PlotFlags};
use crate::core::align::summarize::DEFAULT_INTERVAL;

#[derive(Subcommand)]
pub(crate) enum AlignmentSubcommand {
    #[command(about = "Concatenate alignments", name = "concat")]
    Concat(AlignConcatArgs),
    #[command(about = "Convert sequence formats", name = "convert")]
    Convert(AlignConvertArgs),
    #[command(about = "Compute pairwise genetic distances", name = "distance")]
    Distance(AlignDistanceArgs),
    #[command(about = "Filter alignments", name = "filter")]
    Filter(AlignFilterArgs),
    #[command(about = "Split alignment by partitions", name = "split")]
    Split(AlignSplitArgs),
    #[command(about = "Compute Alignment Statistics", name = "summary")]
    Summary(AlignSummaryArgs),
    #[command(about = "Trim alignment", name = "trim")]
    Trim(AlignTrimArgs),
    #[command(about = "Convert alignment to unaligned sequences", name = "unalign")]
    Unalign(UnalignArgs),
}

#[derive(Subcommand)]
pub(crate) enum PartitionSubcommand {
    #[command(about = "Convert partition formats", name = "convert")]
    Convert(PartitionArgs),
}

#[derive(Args)]
pub(crate) struct AlignConcatArgs {
    #[command(flatten)]
    pub(crate) io: IOArgs,
    #[command(flatten)]
    pub(crate) in_fmt: CommonSeqInput,
    #[command(flatten)]
    pub(crate) out_fmt: CommonSeqOutput,
    #[command(flatten)]
    pub(crate) concat: CommonConcatArgs,
    #[arg(short, long, help = "Output path", default_value = "Align-Concat")]
    pub(crate) output: PathBuf,
    #[arg(long = "sort", help = "Sort sequences by IDs alphabetically")]
    pub(crate) sort: bool,
}

#[derive(Args)]
pub(crate) struct AlignConvertArgs {
    #[command(flatten)]
    pub(crate) io: IOArgs,
    #[command(flatten)]
    pub(crate) in_fmt: CommonSeqInput,
    #[command(flatten)]
    pub(crate) out_fmt: CommonSeqOutput,
    #[arg(short, long, help = "Output path", default_value = "Align-Convert")]
    pub(crate) output: PathBuf,
    #[arg(long = "sort", help = "Sort sequences by IDs alphabetically")]
    pub(crate) sort: bool,
}

#[derive(Args)]
pub(crate) struct AlignDistanceArgs {
    #[command(flatten)]
    pub(crate) io: IOArgs,
    #[command(flatten)]
    pub(crate) in_fmt: CommonSeqInput,
    #[arg(
        long = "model",
        help = "Specify distance model. Use k2p and tn93 for DNA, poisson for amino acid",
        default_value = "p",
        value_parser = builder::PossibleValuesParser::new(["p", "jc69", "k2p", "tn93", "poisson"]),
    )]
    pub(crate) model: String,
    #[arg(
        long = "triangle",
        help = "Write the full matrix, or only its lower or upper triangle",
        default_value = "full",
        value_parser = builder::PossibleValuesParser::new(["full", "lower", "upper"]),
    )]
    pub(crate) triangle: String,
    #[arg(
        long = "diagonal",
        help = "Write zero, blank, or NA on the diagonal. With grouping, mean or max writes \
            the within-group mean or highest distance on the group matrices \
            [default: zero, within-group mean on group matrices]",
        value_parser = builder::PossibleValuesParser::new(["zero", "blank", "na", "mean", "max"]),
    )]
    pub(crate) diagonal: Option<String>,
    #[arg(short, long, help = "Output path", default_value = "Align-Distance")]
    pub(crate) output: PathBuf,
    #[arg(long = "prefix", help = "Specify prefix for the output files")]
    pub(crate) prefix: Option<String>,
    #[arg(
        long = "long",
        help = "Also write pairwise distances and group statistics of all loci as long tables"
    )]
    pub(crate) long: bool,
    #[arg(
        long = "group-delimiter",
        help = "Group samples by splitting IDs on this character, e.g. _",
        requires = "group_fields",
        conflicts_with_all(["group_regex", "group_file", "group_auto"]),
    )]
    pub(crate) group_delimiter: Option<char>,
    #[arg(
        long = "group-fields",
        help = "Number of leading ID fields that name the group, used with --group-delimiter",
        requires = "group_delimiter",
        value_parser = builder::RangedU64ValueParser::<usize>::new().range(1..),
    )]
    pub(crate) group_fields: Option<usize>,
    #[arg(
        long = "group-regex",
        help = "Group samples by a regex. Uses the first capture group or the whole match",
        conflicts_with_all(["group_file", "group_auto"]),
    )]
    pub(crate) group_regex: Option<String>,
    #[arg(
        long = "group-file",
        help = "Group samples using a CSV/TSV file with a header and sample and group columns",
        conflicts_with = "group_auto"
    )]
    pub(crate) group_file: Option<PathBuf>,
    #[arg(
        long = "group-auto",
        help = "Detect the group delimiter and field count from sample IDs"
    )]
    pub(crate) group_auto: bool,
    #[command(flatten)]
    pub(crate) plot: PlotFlags,
}

#[derive(Args)]
pub(crate) struct AlignFilterArgs {
    #[command(flatten)]
    pub(crate) io: IOArgs,
    #[command(flatten)]
    pub(crate) in_fmt: CommonSeqInput,
    #[command(flatten)]
    pub(crate) out_fmt: CommonSeqOutput,
    #[command(flatten)]
    pub(crate) partition: CommonConcatArgs,
    #[arg(short, long, help = "Output path", default_value = "Align-Filter")]
    pub(crate) output: String,
    #[arg(long = "concat", help = "Concat filtered alignments")]
    pub(crate) concat: bool,
    #[arg(long, help = "Filter by minimum sequence length")]
    pub(crate) min_len: Option<usize>,
    #[arg(long, help = "Filter by maximum sequence length")]
    pub(crate) max_len: Option<usize>,
    #[arg(long = "missing-data", help = "Filter by proportion of missing data")]
    pub(crate) missing: Option<f64>,
    #[arg(
        long = "npercent",
        help = "Filter by multiple minimal taxon percentage"
    )]
    pub(crate) npercent: Option<Vec<f64>>,
    #[arg(long = "min-ntax", help = "Filter by minimal taxon number")]
    pub(crate) min_ntax: Option<usize>,
    #[arg(long = "percent", help = "Filter by minimal taxon percentage")]
    pub(crate) percent: Option<f64>,
    #[arg(
        long = "percent-inf",
        help = "Filter by minimal parsimony informative percentage."
    )]
    pub(crate) percent_inf: Option<f64>,
    #[arg(long, help = "Filter by minimal parsimony informative sites")]
    pub(crate) min_pinf: Option<usize>,
    #[arg(
        long = "max-pinf",
        help = "Filter by maximum parsimony informative sites"
    )]
    pub(crate) max_pinf: Option<usize>,
    #[arg(long = "taxon-id", help = "Filter by taxon ID in a text file")]
    pub(crate) ids: Option<PathBuf>,
}

#[derive(Args)]
pub(crate) struct AlignSplitArgs {
    #[arg(short = 'i', long = "input", help = "Input alignment path")]
    pub(crate) input: PathBuf,
    #[command(flatten)]
    pub(crate) in_fmt: CommonSeqInput,
    #[command(flatten)]
    pub(crate) out_fmt: CommonSeqOutput,
    #[arg(short, long, help = "Output path", default_value = "Align-Split")]
    pub(crate) output: PathBuf,
    #[arg(short = 'I', long = "input-partition", help = "Input partition path")]
    pub(crate) input_partition: Option<PathBuf>,
    #[arg(long = "skip-checking", help = "Skip checking partition format")]
    pub(crate) skip_checking: bool,
    #[arg(long, help = "Force overwriting existing output files/directory")]
    pub(crate) force: bool,
    #[arg(long = "prefix", help = "Specify prefix for output files")]
    pub(crate) prefix: Option<String>,
    #[arg(
        short = 'p',
        long = "partition-format",
        help = "Specify partition format",
        value_parser = builder::PossibleValuesParser::new(["charset", "nexus", "raxml"]),
    )]
    pub(crate) part_fmt: Option<String>,
}

#[derive(Args)]
pub(crate) struct AlignSummaryArgs {
    #[command(flatten)]
    pub(crate) io: IOArgs,
    #[command(flatten)]
    pub(crate) fmt: CommonSeqInput,
    #[arg(short, long, help = "Output path", default_value = "Align-Summary")]
    pub(crate) output: PathBuf,
    #[arg(long = "prefix", help = "Specify prefix for output files")]
    pub(crate) prefix: Option<String>,
    #[arg(
        long = "interval",
        help = "Specify interval value for counting data matrix completeness",
        default_value_t = DEFAULT_INTERVAL,
        value_parser = builder::PossibleValuesParser::new(["1", "2", "5", "10"])
            .map(|x| x.parse::<usize>().unwrap_or(DEFAULT_INTERVAL)),
    )]
    pub(crate) interval: usize,
    #[arg(long = "per-locus", help = "Also write taxon summaries for each locus")]
    pub(crate) per_locus: bool,
    #[command(flatten)]
    pub(crate) plot: PlotFlags,
}

#[derive(Args)]
pub(crate) struct PartitionArgs {
    #[arg(short, long, help = "Input a path (allow wildcard)")]
    #[cfg(target_os = "windows")]
    pub(crate) input: Option<String>,
    #[arg(short, long, help = "Input a path (allow wildcard)")]
    #[cfg(not(target_os = "windows"))]
    pub(crate) input: Option<Vec<PathBuf>>,
    #[command(flatten)]
    pub(crate) in_fmt: CommonSeqInput,
    #[command(flatten)]
    pub(crate) out_fmt: CommonSeqOutput,
    #[arg(
        short,
        long,
        help = "Output directory path (defaults to input file directory)"
    )]
    pub(crate) output: Option<PathBuf>,
    #[arg(
        short = 'p',
        long = "input-partition",
        help = "Specify partition format",
        value_parser = builder::PossibleValuesParser::new(["charset", "nexus", "raxml"]),
    )]
    pub(crate) part_fmt: Option<String>,
    #[arg(long = "codon", help = "Set codon model partition format")]
    pub(crate) codon: bool,
    #[arg(
        short = 'P',
        long = "output-partition",
        help = "Specify partition format",
        default_value = "nexus",
        value_parser = builder::PossibleValuesParser::new(["charset", "nexus", "raxml"]),
    )]
    pub(crate) out_part: String,
    #[arg(long, help = "Force overwriting existing output files/directory")]
    pub(crate) force: bool,
    #[arg(long = "skip-checking", help = "Skip checking partition formats")]
    pub(crate) skip_checking: bool,
}

#[derive(Args)]
pub(crate) struct AlignTrimArgs {
    #[command(flatten)]
    pub(crate) io: IOArgs,
    #[command(flatten)]
    pub(crate) in_fmt: CommonSeqInput,
    #[command(flatten)]
    pub(crate) out_fmt: CommonSeqOutput,
    #[arg(short, long, help = "Output path", default_value = "Align-Trim")]
    pub(crate) output: PathBuf,
    #[arg(
        long = "missing-data",
        help = "Keep sites with at most this share of gaps and missing data, from 0 to 1",
        value_name = "SHARE"
    )]
    pub(crate) missing: Option<f64>,
    #[arg(
        long = "pinf",
        help = "Keep parsimony informative sites with at least this many shared states",
        value_name = "STATES"
    )]
    pub(crate) pars_inf: Option<usize>,
    #[arg(
        long = "auto-gap",
        help = "Keep sites under a gap cutoff found for each alignment"
    )]
    pub(crate) auto_gap: bool,
    #[arg(
        long = "remove-singletons",
        help = "Keep only parsimony informative and constant sites"
    )]
    pub(crate) singletons: bool,
    #[arg(
        long = "entropy",
        help = "Keep sites with at most this Shannon entropy, scaled from 0 to 1",
        value_name = "ENTROPY"
    )]
    pub(crate) entropy: Option<f64>,
    #[arg(
        long = "entropy-window",
        help = "Average entropy over this many sites on each side",
        value_name = "SITES",
        default_value_t = 0,
        requires = "entropy"
    )]
    pub(crate) entropy_window: usize,
    #[arg(long = "codon", help = "Remove whole codons")]
    pub(crate) codon: bool,
    #[arg(
        long = "ends-only",
        help = "Trim only the ends of alignments",
        conflicts_with = "min_block"
    )]
    pub(crate) ends_only: bool,
    #[arg(
        long = "min-block",
        help = "Remove kept blocks shorter than this many sites",
        value_name = "SITES"
    )]
    pub(crate) min_block: Option<usize>,
    #[arg(long = "save-removed", help = "Also write the removed sites")]
    pub(crate) save_removed: bool,
    #[arg(
        short = 'I',
        long = "input-partition",
        help = "Partition file to update, for a single alignment",
        value_name = "PATH"
    )]
    pub(crate) partition: Option<PathBuf>,
}

#[derive(Args)]
pub(crate) struct UnalignArgs {
    #[command(flatten)]
    pub(crate) io: IOArgs,
    #[command(flatten)]
    pub(crate) in_fmt: CommonSeqInput,
    #[arg(
        short = 'F',
        long = "output-format",
        help = "Specify output format",
        default_value = "fasta-int",
        value_parser = builder::PossibleValuesParser::new(
            ["fasta", "fasta-int"]),
    )]
    pub(crate) output_fmt: String,
    #[arg(
        short,
        long,
        help = "Output directory path",
        default_value = "Align-Unalign"
    )]
    pub(crate) output: PathBuf,
}
