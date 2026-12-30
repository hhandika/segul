mod utils;

use std::path::PathBuf;
use std::{env, fs};

const FILES: &str = "tests/files";

fn fixture(name: &str) -> PathBuf {
    env::current_dir().unwrap().join(FILES).join(name)
}

macro_rules! test_summary_plot {
    ($name: ident, [$($arg: expr_2021),+], $dir: expr_2021, $output: expr_2021, [$($chart: expr_2021),+]) => {
        #[test]
        fn $name() {
            let tmp_dir = utils::create_tmp_dir().unwrap();
            let mut cmd = utils::segul(tmp_dir.path());
            cmd.args([$($arg),+])
                .arg("-d")
                .arg(fixture($dir))
                .args(["-o", $output, "--plot"]);
            cmd.assert().success();
            let plots = tmp_dir.path().join($output).join("plots");
            $(assert!(plots.join($chart).is_file(), "Missing {}", $chart);)+
            tmp_dir.close().unwrap();
        }
    };
}

test_summary_plot!(
    test_align_summary_plot,
    ["align", "summary", "-f", "nexus", "--plot-format", "svg"],
    "alignments",
    "Align-Summary",
    ["completeness.svg", "pis-vs-length.svg", "taxon-loci.svg"]
);

test_summary_plot!(
    test_align_distance_plot,
    [
        "align",
        "distance",
        "-f",
        "nexus",
        "--long",
        "--cvd",
        "protanopia"
    ],
    "gappy",
    "Align-Distance",
    ["locus-mean.png", "matrix_gene_2.png", "locus-box.png"]
);

test_summary_plot!(
    test_read_summary_plot,
    ["read", "summary", "--mode", "complete"],
    "raw",
    "Read-Summary",
    [
        "read-count.png",
        "base-composition.png",
        "pos-qscore_read_1.png",
        "pos-composition_read_1.png",
        "q30-pct.png",
        "length-dist.png",
        "pos-qscore-box_read_1.png",
        "adapter-content_read_1.png"
    ]
);

test_summary_plot!(
    test_contig_summary_plot,
    ["contig", "summary"],
    "contigs",
    "Contig-Summary",
    ["nstats.png", "count-vs-n50.png"]
);

test_summary_plot!(
    test_maf_summary_plot,
    ["maf", "summary", "--prefix", "run"],
    "maf",
    "Maf-Summary",
    ["run_species-coverage.png", "run_file-coverage.png"]
);

#[test]
fn test_summary_without_plot() {
    let tmp_dir = utils::create_tmp_dir().unwrap();
    let mut cmd = utils::segul(tmp_dir.path());
    cmd.args(["contig", "summary", "-d"])
        .arg(fixture("contigs"))
        .args(["-o", "Contig-Summary"]);
    cmd.assert().success();
    let output = tmp_dir.path().join("Contig-Summary");
    assert!(output.join("report.json").is_file());
    assert!(!output.join("plots").exists());
    tmp_dir.close().unwrap();
}

#[test]
fn test_plot_options_require_plot() {
    let tmp_dir = utils::create_tmp_dir().unwrap();
    let mut cmd = utils::segul(tmp_dir.path());
    cmd.args(["contig", "summary", "-d"])
        .arg(fixture("contigs"))
        .args(["--plot-format", "svg"]);
    cmd.assert().failure();
    tmp_dir.close().unwrap();
}

#[test]
fn test_plot_with_per_locus() {
    let tmp_dir = utils::create_tmp_dir().unwrap();
    let mut cmd = utils::segul(tmp_dir.path());
    cmd.args(["align", "summary", "-f", "nexus", "-d"])
        .arg(fixture("alignments"))
        .args(["--per-locus", "--plot", "--plot-format", "svg"]);
    cmd.assert().success();
    let output = tmp_dir.path().join("Align-Summary");
    assert!(output.join("per_locus").join("gene_1.csv").is_file());
    assert!(output.join("plots").join("completeness.svg").is_file());
    tmp_dir.close().unwrap();
}

// Writes contig charts with `args` and returns the bytes of one.
fn contig_chart(args: &[&str], name: &str) -> Vec<u8> {
    let tmp_dir = utils::create_tmp_dir().unwrap();
    let mut cmd = utils::segul(tmp_dir.path());
    cmd.args(["contig", "summary", "-d"])
        .arg(fixture("contigs"))
        .args(["-o", "Contigs", "--plot"])
        .args(args);
    cmd.assert().success();
    let chart = tmp_dir.path().join("Contigs").join("plots").join(name);
    let bytes = fs::read(chart).unwrap();
    tmp_dir.close().unwrap();
    bytes
}

// Width in pixels from a PNG header.
fn png_width(png: &[u8]) -> u32 {
    u32::from_be_bytes(png[16..20].try_into().unwrap())
}

#[test]
fn test_plot_pdf() {
    let pdf = contig_chart(&["--plot-format", "pdf"], "nstats.pdf");
    assert!(pdf.starts_with(b"%PDF-"));
    assert!(!String::from_utf8_lossy(&pdf).contains("pdfaid"));
    let archival = contig_chart(&["--plot-format", "pdf", "--plot-archival"], "nstats.pdf");
    assert!(String::from_utf8_lossy(&archival).contains("pdfaid"));
}

#[test]
fn test_plot_typst() {
    let source = contig_chart(&["--plot-format", "typst"], "nstats.typ");
    assert!(
        String::from_utf8(source)
            .unwrap()
            .contains("#segul-chart()")
    );
}

#[test]
fn test_plot_dpi() {
    // Charts are 10 inches wide.
    assert_eq!(png_width(&contig_chart(&[], "nstats.png")), 3000);
    let draft = contig_chart(&["--plot-dpi", "72"], "nstats.png");
    assert_eq!(png_width(&draft), 720);
}
