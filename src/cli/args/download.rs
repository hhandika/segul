use std::path::PathBuf;

use clap::{Args, Subcommand, builder};

#[derive(Subcommand)]
pub(crate) enum DownloadSubcommand {
    #[command(about = "Download FASTQ files from ENA", name = "reads")]
    Reads(ReadDownloadArgs),
    #[command(about = "Download genome assemblies", name = "assembly")]
    Assembly(AssemblyDownloadArgs),
    #[command(about = "Download sequences", name = "sequence")]
    Sequence(SequenceDownloadArgs),
    #[command(about = "Download multi-genome alignments from UCSC", name = "maf")]
    Maf(MafDownloadArgs),
    #[command(about = "Download published trees", name = "tree")]
    Tree(TreeDownloadArgs),
    #[command(about = "Download files of Zenodo records", name = "zenodo")]
    Zenodo(ZenodoDownloadArgs),
    #[command(about = "Download files of Figshare records", name = "figshare")]
    Figshare(FigshareDownloadArgs),
    #[command(about = "Download gene positions from UCSC as BED", name = "bed")]
    Bed(BedDownloadArgs),
    #[command(about = "Download gene alignments from UCSC", name = "alignment")]
    Alignment(AlignmentDownloadArgs),
}

#[derive(Args)]
pub(crate) struct DownloadIOArgs {
    #[arg(
        value_name = "ACCESSION",
        help = "Accessions to download",
        required_unless_present = "input"
    )]
    pub(crate) accessions: Vec<String>,
    #[arg(short, long, value_name = "FILE", help = "Text file with accessions")]
    pub(crate) input: Option<PathBuf>,
    #[command(flatten)]
    pub(crate) save: DownloadSaveArgs,
}

#[derive(Args)]
pub(crate) struct DownloadSaveArgs {
    #[arg(
        short,
        long,
        value_name = "NUMBER",
        help = "Maximum connections per server [default: the server's limit]",
        value_parser = clap::value_parser!(u16).range(1..),
    )]
    pub(crate) connections: Option<u16>,
    #[arg(long, help = "Force overwriting existing output files/directory")]
    pub(crate) force: bool,
}

#[derive(Args)]
#[command(after_help = "Files can be very large. Check their size with --list first.")]
pub(crate) struct MafDownloadArgs {
    #[arg(
        value_name = "GENOME",
        help = "UCSC name of the reference genome, such as mm39"
    )]
    pub(crate) genome: String,
    #[arg(
        long,
        value_name = "NAME",
        help = "Alignment to download. Needed when a genome has several"
    )]
    pub(crate) alignment: Option<String>,
    #[arg(
        long,
        value_name = "LIST",
        value_delimiter = ',',
        help = "Download only these chromosomes (comma-separated)"
    )]
    pub(crate) chrom: Vec<String>,
    #[arg(long, help = "List alignments and their size without downloading")]
    pub(crate) list: bool,
    #[command(flatten)]
    pub(crate) save: DownloadSaveArgs,
    #[arg(short, long, help = "Output path", default_value = "Download-MAF")]
    pub(crate) output: PathBuf,
}

#[derive(Args)]
#[command(after_help = "See the trees with --list first. A large group can have hundreds.")]
pub(crate) struct TreeDownloadArgs {
    #[arg(
        value_name = "TAXON|STUDY|DOI|GENOME",
        help = "Taxon, study ID, or DOI in Open Tree of Life, or a UCSC genome"
    )]
    pub(crate) query: String,
    #[arg(
        long,
        help = "Database to download from",
        default_value = "opentree",
        value_parser = builder::PossibleValuesParser::new(["opentree", "ucsc"]),
    )]
    pub(crate) source: String,
    #[arg(
        long,
        value_name = "LIST",
        value_delimiter = ',',
        help = "Download only these trees (comma-separated)"
    )]
    pub(crate) tree: Vec<String>,
    #[arg(long, help = "List trees without downloading")]
    pub(crate) list: bool,
    #[command(flatten)]
    pub(crate) save: DownloadSaveArgs,
    #[arg(short, long, help = "Output path", default_value = "Download-Tree")]
    pub(crate) output: PathBuf,
}

#[derive(Args)]
#[command(after_help = "Archives are saved as they are. Check file sizes with --list first.")]
pub(crate) struct ZenodoDownloadArgs {
    #[command(flatten)]
    pub(crate) files: RecordFileArgs,
    #[command(flatten)]
    pub(crate) save: DownloadSaveArgs,
    #[arg(short, long, help = "Output path", default_value = "Download-Zenodo")]
    pub(crate) output: PathBuf,
}

#[derive(Args)]
#[command(after_help = "Archives are saved as they are. Check file sizes with --list first.")]
pub(crate) struct FigshareDownloadArgs {
    #[command(flatten)]
    pub(crate) files: RecordFileArgs,
    #[command(flatten)]
    pub(crate) save: DownloadSaveArgs,
    #[arg(short, long, help = "Output path", default_value = "Download-Figshare")]
    pub(crate) output: PathBuf,
}

#[derive(Args)]
pub(crate) struct RecordFileArgs {
    #[arg(
        value_name = "RECORD|DOI|LINK",
        help = "Record number, DOI of the record or its paper, or link"
    )]
    pub(crate) record: String,
    #[arg(
        short = 't',
        long = "type",
        value_name = "TYPE",
        value_delimiter = ',',
        help = "Download only these file types (comma-separated)",
        value_parser = builder::PossibleValuesParser::new([
            "sequence", "tree", "reads", "contigs", "maf", "bed", "partition", "archive",
        ]),
    )]
    pub(crate) kinds: Vec<String>,
    #[arg(
        long,
        value_name = "LIST",
        value_delimiter = ',',
        help = "Download only these files (comma-separated)"
    )]
    pub(crate) file: Vec<String>,
    #[arg(long, help = "List files and their size without downloading")]
    pub(crate) list: bool,
}

#[derive(Args)]
#[command(after_help = "Each gene keeps the transcript with the longest coding sequence.")]
pub(crate) struct BedDownloadArgs {
    #[command(flatten)]
    pub(crate) genes: GeneDownloadArgs,
    #[command(flatten)]
    pub(crate) save: DownloadSaveArgs,
    #[arg(short, long, help = "Output path", default_value = "Download-BED")]
    pub(crate) output: PathBuf,
}

#[derive(Args)]
#[command(
    after_help = "Saves a ZIP with a FASTA file per gene. Files can be very large. \
        Check their size with --list first."
)]
pub(crate) struct AlignmentDownloadArgs {
    #[command(flatten)]
    pub(crate) genes: GeneDownloadArgs,
    #[command(flatten)]
    pub(crate) save: DownloadSaveArgs,
    #[arg(
        short,
        long,
        help = "Output path",
        default_value = "Download-Alignment"
    )]
    pub(crate) output: PathBuf,
}

#[derive(Args)]
pub(crate) struct GeneDownloadArgs {
    #[arg(
        value_name = "GENOME",
        help = "UCSC name of the reference genome, such as mm39"
    )]
    pub(crate) genome: String,
    #[arg(
        long,
        value_name = "LIST",
        value_delimiter = ',',
        help = "Download these files (comma-separated) [default: the first listed]"
    )]
    pub(crate) file: Vec<String>,
    #[arg(long, help = "List files and their size without downloading")]
    pub(crate) list: bool,
}

#[derive(Args)]
#[command(after_help = "Runs, experiments, samples, and studies are accepted.")]
pub(crate) struct ReadDownloadArgs {
    #[command(flatten)]
    pub(crate) io: DownloadIOArgs,
    #[arg(short, long, help = "Output path", default_value = "Download-Reads")]
    pub(crate) output: PathBuf,
}

#[derive(Args)]
#[command(after_help = API_KEY_HELP)]
pub(crate) struct AssemblyDownloadArgs {
    #[command(flatten)]
    pub(crate) io: DownloadIOArgs,
    #[command(flatten)]
    pub(crate) source: DownloadSourceArgs,
    #[arg(short, long, help = "Output path", default_value = "Download-Assembly")]
    pub(crate) output: PathBuf,
}

#[derive(Args)]
#[command(after_help = API_KEY_HELP)]
pub(crate) struct SequenceDownloadArgs {
    #[command(flatten)]
    pub(crate) io: DownloadIOArgs,
    #[command(flatten)]
    pub(crate) source: DownloadSourceArgs,
    #[arg(
        short = 't',
        long = "type",
        value_name = "TYPE",
        help = "Sequences to download. ENA has no proteins",
        default_value = "nucleotide",
        value_parser = builder::PossibleValuesParser::new(["nucleotide", "coding", "protein"]),
    )]
    pub(crate) content: String,
    #[arg(long, help = "Keep only coding sequences of this gene")]
    pub(crate) gene: Option<String>,
    #[arg(long, help = "Start coding sequences at the first complete codon")]
    pub(crate) trim: bool,
    #[arg(long, help = "Write a file per record")]
    pub(crate) split: bool,
    #[arg(
        long,
        help = "Sequence names",
        default_value = "species",
        value_parser = builder::PossibleValuesParser::new(["species", "accession"]),
    )]
    pub(crate) naming: String,
    #[arg(short, long, help = "Output path", default_value = "Download-Sequence")]
    pub(crate) output: PathBuf,
}

#[derive(Args)]
pub(crate) struct DownloadSourceArgs {
    #[arg(
        long,
        help = "Database to download from",
        default_value = "genbank",
        value_parser = builder::PossibleValuesParser::new(["genbank", "ena"]),
    )]
    pub(crate) source: String,
}

const API_KEY_HELP: &str = "Set NCBI_API_KEY to raise the GenBank request limit.";
