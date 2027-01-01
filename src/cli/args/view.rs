use clap::builder::TypedValueParser as _;
use std::path::PathBuf;

use clap::{Args, Subcommand, builder};
use segul_core::color::Colormap;
use segul_core::core::tree::support::SupportScheme;
use segul_core::parser::tree::TreeFmt;
use segul_core::timescale::band::{AgeUnit, RankSelection};
use segul_core::timescale::theme::TimescaleTheme;

use super::IOArgs;

#[derive(Subcommand)]
pub(crate) enum ViewSubcommand {
    #[command(
        about = "View alignments in an interactive terminal viewer",
        name = "align",
        after_help = "Multiple files:\n  \
        segul view align -d alignments/            View every alignment in a folder\n  \
        segul view align -i locus1.fas locus2.fas  View several files\n  \
        segul view align -i 'loci/*.nex'           View files matching a pattern\n\n\
        The viewer opens the first file. Ctrl+PgUp / Ctrl+PgDn (Ctrl+fn+↑ / ↓ on macOS) \
        moves to the previous or next file. Ctrl+P lists the files; type to filter, \
        then Enter to open."
    )]
    Align(ViewAlignArgs),
    #[command(
        about = "Browse MAF alignment blocks in an interactive terminal viewer",
        name = "maf",
        after_help = "Examples:\n  \
        segul view maf -i chr22.maf        Browse a MAF file\n  \
        segul view maf -i chr22.maf.gz     Gzipped files open too\n\n\
        [ / ] moves to the previous or next block. Ctrl+G goes to a block, such as #12, \
        or a reference position, such as chr22:16050000. F6 hides columns where the \
        reference has a gap."
    )]
    Maf(ViewMafArgs),
    #[command(
        about = "View a summary report in an interactive terminal viewer, as tables or plots",
        name = "summary"
    )]
    Summary(ViewSummaryArgs),
    #[command(
        about = "View phylogenetic trees in an interactive terminal viewer",
        name = "tree",
        after_help = "Multiple files:\n  \
        segul view tree -d trees/             View every tree file in a folder\n  \
        segul view tree -i trees/*.nwk        View files matching a pattern\n\n\
        Files with several trees open on the first one. [ / ] moves to the previous \
        or next tree. Ctrl+PgUp / Ctrl+PgDn (Ctrl+fn+↑ / ↓ on macOS) moves to the \
        previous or next file.\n\n\
        Two trees:\n  \
        segul view tree -i host.nwk --compare parasite.nwk --associations links.csv\n\n\
        Tab moves between the trees, x switches side by side, conflicts, and one tree, \
        u untangles, and w swaps sides. b roots both trees, l scrolls them together, \
        and k colors lines of moved tips.\n\n\
        IQ-TREE concordance trees:\n  \
        segul view tree -i concord.cf.tree.nex --support-from label\n\n\
        Ctrl+K Y selects where support is read from: node labels or a value key."
    )]
    // Boxed: the tree options are much larger than the others.
    Tree(Box<ViewTreeArgs>),
}

#[derive(Args)]
pub(crate) struct ViewAlignArgs {
    #[command(flatten)]
    pub(crate) io: IOArgs,
    #[arg(
        short = 'f',
        long = "input-format",
        value_name = "SEQUENCE INPUT FORMAT",
        help = "Specify input format",
        default_value = "auto",
        value_parser = builder::PossibleValuesParser::new(["auto","fasta","nexus","phylip"]),
    )]
    pub(crate) input_fmt: String,
    #[arg(
        long = "datatype",
        help = "Specify sequence datatype. Ignore detects DNA or amino acids from the residues",
        default_value = "ignore",
        value_parser = builder::PossibleValuesParser::new(["dna", "aa", "ignore"]),
    )]
    pub(crate) datatype: String,
    #[arg(
        long = "theme",
        help = "Residue colors for a dark or light terminal",
        default_value = "dark",
        value_parser = builder::PossibleValuesParser::new(["dark", "light"]),
    )]
    pub(crate) theme: String,
    #[arg(
        long = "residue-colors",
        help = "Residue color scheme",
        default_value = "clustal",
        value_parser = builder::PossibleValuesParser::new(["clustal", "colorblind-safe"]),
    )]
    pub(crate) residue_colors: String,
    #[arg(
        long = "window",
        alias = "chunk",
        help = "Sites per window",
        default_value_t = 1000,
        value_parser = builder::PossibleValuesParser::new(["250", "500", "1000", "2000"])
            .map(|s| s.parse::<usize>().expect("Failed parsing window size")),
    )]
    pub(crate) window: usize,
    #[arg(
        long = "table",
        help = "NCBI genetic code for translated views",
        default_value = "1",
        value_name = "NUMBER",
        value_parser = builder::PossibleValuesParser::new([
            "1", "2", "3", "4", "5", "6", "9", "10", "11", "12", "13", "14", "16", "21", "22",
            "23", "24", "25", "26", "29", "30", "33",
        ]),
    )]
    pub(crate) table: String,
    #[arg(
        long = "reading-frame",
        help = "Reading frame for translated views, counted from each partition",
        default_value_t = 1,
        value_parser = builder::PossibleValuesParser::new(["1", "2", "3"])
            .map(|s| s.parse::<usize>().expect("Failed parsing reading frame")),
    )]
    pub(crate) reading_frame: usize,
}

#[derive(Args)]
pub(crate) struct ViewMafArgs {
    #[arg(
        short = 'i',
        long = "input",
        value_name = "MAF",
        help = "MAF file, plain or gzipped"
    )]
    pub(crate) input: PathBuf,
    #[arg(
        long = "theme",
        help = "Residue colors for a dark or light terminal",
        default_value = "dark",
        value_parser = builder::PossibleValuesParser::new(["dark", "light"]),
    )]
    pub(crate) theme: String,
    #[arg(
        long = "residue-colors",
        help = "Residue color scheme",
        default_value = "clustal",
        value_parser = builder::PossibleValuesParser::new(["clustal", "colorblind-safe"]),
    )]
    pub(crate) residue_colors: String,
}

#[derive(Args)]
pub(crate) struct ViewTreeArgs {
    #[command(flatten)]
    pub(crate) io: IOArgs,
    #[arg(
        short = 'f',
        long = "input-format",
        value_name = "TREE INPUT FORMAT",
        help = "Specify input tree format",
        default_value = "auto",
        value_parser = builder::PossibleValuesParser::new([
            "auto", "newick", "enewick", "nexus", "phyloxml", "nexml",
        ])
        .map(|x| x.parse::<TreeFmt>().expect("Invalid tree input format")),
    )]
    pub(crate) input_fmt: TreeFmt,
    #[arg(
        long = "theme",
        help = "Colors for a dark or light terminal",
        default_value = "dark",
        value_parser = builder::PossibleValuesParser::new(["dark", "light"]),
    )]
    pub(crate) theme: String,
    #[arg(
        long,
        help = "Colormap for coloring branches by a value",
        default_value_t = Colormap::Viridis,
        value_parser = builder::PossibleValuesParser::new([
            "viridis", "cividis", "magma", "inferno", "plasma", "blues", "greens",
            "ylgnbu", "ylorrd", "rdbu", "puor", "brbg",
        ])
            .map(|x| x.parse::<Colormap>().expect("Invalid colormap")),
    )]
    pub(crate) colormap: Colormap,
    #[arg(
        long = "timescale",
        value_name = "CHART",
        help = "Geologic timescale for dated trees: auto (checks for updates), bundled, off, or a JSON file",
        default_value = "auto"
    )]
    pub(crate) timescale: String,
    #[arg(
        long = "timescale-theme",
        help = "Timescale colors",
        default_value_t = TimescaleTheme::IcsAccessible,
        value_parser = builder::PossibleValuesParser::new(["ics-accessible", "ics", "greyscale", "segul"])
            .map(|x| x.parse::<TimescaleTheme>().expect("Invalid timescale theme")),
    )]
    pub(crate) timescale_theme: TimescaleTheme,
    #[arg(
        long = "timescale-ranks",
        value_name = "RANKS",
        help = "Timescale divisions: auto, or any of supereon,eon,era,period,subperiod,epoch,age",
        default_value = "auto",
        value_parser = |s: &str| s.parse::<RankSelection>(),
    )]
    pub(crate) timescale_ranks: RankSelection,
    #[arg(
        long = "age-unit",
        help = "Units of node ages",
        default_value_t = AgeUnit::Ma,
        value_parser = builder::PossibleValuesParser::new(["ma", "ka", "years"])
            .map(|x| x.parse::<AgeUnit>().expect("Invalid age unit")),
    )]
    pub(crate) age_unit: AgeUnit,
    #[arg(
        long = "tip-age",
        value_name = "MA",
        help = "Age of the youngest tip in Ma",
        default_value_t = 0.0
    )]
    pub(crate) tip_age: f64,
    #[arg(
        long = "scale-bar-values",
        help = "Values the scale bar measures",
        default_value = "match",
        value_parser = builder::PossibleValuesParser::new([
            "match", "height", "height-median", "length", "length-median",
        ]),
    )]
    pub(crate) scale_bar_values: String,
    #[arg(
        long = "scale-bar-unit",
        value_name = "UNIT",
        help = "Scale bar unit: auto, none, or any text, such as subs/site or Myr",
        default_value = "auto"
    )]
    pub(crate) scale_bar_unit: String,
    #[arg(
        long = "axis-unit",
        value_name = "UNIT",
        help = "Axis unit: auto, none, or any text, such as Ma",
        default_value = "auto"
    )]
    pub(crate) axis_unit: String,
    #[arg(
        long = "node-symbols",
        value_name = "SCHEME",
        help = "Mark node support: off, bootstrap, ufboot, posterior, alrt-ufboot, \
        or cutoffs such as 50,70",
        default_value = "off",
        value_parser = parse_node_symbols,
    )]
    pub(crate) node_symbols: String,
    #[arg(
        long = "support-from",
        value_name = "SOURCE",
        help = "Read node support from: auto, node-label, or a value key such as label or gCF",
        default_value = "auto"
    )]
    pub(crate) support_from: String,
    #[arg(
        long = "node-shape",
        help = "Shape of node support symbols",
        default_value = "circle",
        value_parser = builder::PossibleValuesParser::new(["circle", "square", "diamond", "triangle"]),
    )]
    pub(crate) node_shape: String,
    #[arg(
        long = "support-labels",
        value_name = "NAMES",
        help = "Names for the values in support labels such as 82.1/99, \
        e.g. SH-aLRT,UFboot",
        value_delimiter = ','
    )]
    pub(crate) support_labels: Vec<String>,
    #[arg(long, help = "Show the legend")]
    pub(crate) legend: bool,
    #[arg(
        long,
        value_name = "CUTOFF",
        help = "Collapse branches with support below this value, e.g. 70 or 0.95",
        value_parser = parse_collapse,
    )]
    pub(crate) collapse: Option<f64>,
    #[arg(
        long,
        value_name = "TREE FILE",
        help = "Second tree to compare with, shown side by side"
    )]
    pub(crate) compare: Option<PathBuf>,
    #[arg(
        long,
        value_name = "CSV",
        requires = "compare",
        help = "Tip links between the trees: a .csv or .tsv with a header and two columns, \
        a tip of each tree. Default: tips with the same name"
    )]
    pub(crate) associations: Option<PathBuf>,
    #[arg(
        long = "compare-view",
        requires = "compare",
        help = "Show two trees side by side, or one tree with conflicts marked",
        default_value = "tangle",
        value_parser = builder::PossibleValuesParser::new(["tangle", "conflict"]),
    )]
    pub(crate) compare_view: String,
    #[arg(
        long = "keep-order",
        requires = "compare",
        help = "Keep clades in file order instead of untangling lines between trees"
    )]
    pub(crate) keep_order: bool,
}

fn parse_collapse(text: &str) -> Result<f64, String> {
    text.parse::<f64>()
        .ok()
        .filter(|v| v.is_finite() && *v >= 0.0)
        .ok_or_else(|| format!("Invalid collapse cutoff: {text}"))
}

// Accepts `off` or anything a support scheme reads.
fn parse_node_symbols(text: &str) -> Result<String, String> {
    if text == "off" {
        return Ok(text.to_string());
    }
    text.parse::<SupportScheme>()
        .map(|_| text.to_string())
        .map_err(|e| e.to_string())
}

#[derive(Args)]
pub(crate) struct ViewSummaryArgs {
    #[arg(
        short = 'i',
        long = "input",
        value_name = "REPORT",
        help = "report.json (or legacy alignment-report.json, read-report.json, \
        distance-report.json, contig-report.json) from a SEGUL run"
    )]
    pub(crate) input: PathBuf,
    #[arg(
        long = "theme",
        help = "Colors for a dark or light terminal",
        default_value = "dark",
        value_parser = builder::PossibleValuesParser::new(["dark", "light"]),
    )]
    pub(crate) theme: String,
    #[arg(
        long,
        help = "Colormap for the heatmap",
        default_value_t = Colormap::Viridis,
        value_parser = builder::PossibleValuesParser::new([
            "viridis", "cividis", "magma", "inferno", "plasma", "blues", "greens",
            "ylgnbu", "ylorrd", "rdbu", "puor", "brbg",
        ])
            .map(|x| x.parse::<Colormap>().expect("Invalid colormap")),
    )]
    pub(crate) colormap: Colormap,
}
