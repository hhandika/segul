//! Checks of `segul download` that need no network.

use predicates::prelude::*;

mod utils;

#[test]
fn test_download_needs_accessions() {
    let dir = utils::create_tmp_dir().unwrap();
    utils::segul(dir.path())
        .args(["download", "reads"])
        .assert()
        .failure();
    std::fs::write(dir.path().join("list.txt"), "# nothing\n").unwrap();
    utils::segul(dir.path())
        .args(["download", "reads", "-i", "list.txt"])
        .assert()
        .failure()
        .stdout(predicate::str::contains("No accessions to download"));
}

#[test]
fn test_download_gene_needs_coding_sequences() {
    let dir = utils::create_tmp_dir().unwrap();
    utils::segul(dir.path())
        .args(["download", "sequence", "U49845", "--gene", "AXL2"])
        .assert()
        .failure()
        .stdout(predicate::str::contains("need --type coding"));
}

#[test]
fn test_download_proteins_need_genbank() {
    let dir = utils::create_tmp_dir().unwrap();
    utils::segul(dir.path())
        .args(["download", "sequence", "NP_000509", "-t", "protein"])
        .args(["--source", "ena"])
        .assert()
        .failure()
        .stdout(predicate::str::contains("ENA has no proteins"));
}

#[test]
fn test_download_maf_rejects_bad_genome_names() {
    let dir = utils::create_tmp_dir().unwrap();
    utils::segul(dir.path())
        .args(["download", "maf", "mm39/../x"])
        .assert()
        .failure()
        .stdout(predicate::str::contains("not a UCSC genome name"));
}

#[test]
fn test_download_genes_rejects_bad_genome_names() {
    let dir = utils::create_tmp_dir().unwrap();
    for command in ["bed", "alignment"] {
        utils::segul(dir.path())
            .args(["download", command, "mm39/../x"])
            .assert()
            .failure()
            .stdout(predicate::str::contains("not a UCSC genome name"));
    }
}
