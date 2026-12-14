mod utils;

#[test]
fn test_view_help() {
    utils::segul(utils::create_tmp_dir().unwrap().path())
        .arg("view")
        .arg("align")
        .arg("--help")
        .assert()
        .success()
        .stdout(predicates::str::contains("--theme"));
}

#[test]
fn test_view_missing_file() {
    utils::segul(utils::create_tmp_dir().unwrap().path())
        .arg("view")
        .arg("align")
        .arg("-i")
        .arg("missing.fas")
        .assert()
        .failure()
        .stderr(predicates::str::contains("missing.fas"));
}

#[test]
fn test_view_summary_help() {
    utils::segul(utils::create_tmp_dir().unwrap().path())
        .arg("view")
        .arg("summary")
        .arg("--help")
        .assert()
        .success()
        .stdout(predicates::str::contains("alignment-report.json"))
        .stdout(predicates::str::contains("distance-report.json"))
        .stdout(predicates::str::contains("contig-report.json"));
}

#[test]
fn test_view_summary_missing_file() {
    utils::segul(utils::create_tmp_dir().unwrap().path())
        .arg("view")
        .arg("summary")
        .arg("-i")
        .arg("missing-report.json")
        .assert()
        .failure()
        .stderr(predicates::str::contains("missing-report.json"));
}

#[test]
fn test_view_summary_not_a_report() {
    utils::segul(utils::create_tmp_dir().unwrap().path())
        .arg("view")
        .arg("summary")
        .arg("-i")
        .arg(
            std::env::current_dir()
                .unwrap()
                .join("tests/files/plot/locus_summary.csv"),
        )
        .assert()
        .failure()
        .stderr(predicates::str::contains("not a segul summary report"));
}

#[test]
fn test_view_tree_missing_compare_file() {
    utils::segul(utils::create_tmp_dir().unwrap().path())
        .arg("view")
        .arg("tree")
        .arg("-i")
        .arg(
            std::env::current_dir()
                .unwrap()
                .join("tests/files/trees/compare_left.nwk"),
        )
        .arg("--compare")
        .arg("missing.nwk")
        .assert()
        .failure()
        .stderr(predicates::str::contains("missing.nwk"));
}

#[test]
fn test_view_tree_associations_need_compare() {
    utils::segul(utils::create_tmp_dir().unwrap().path())
        .arg("view")
        .arg("tree")
        .arg("-i")
        .arg("tree.nwk")
        .arg("--associations")
        .arg("links.csv")
        .assert()
        .failure()
        .stderr(predicates::str::contains("--compare"));
}

#[test]
fn test_view_tree_unknown_support_source() {
    utils::segul(utils::create_tmp_dir().unwrap().path())
        .arg("view")
        .arg("tree")
        .arg("-i")
        .arg(
            std::env::current_dir()
                .unwrap()
                .join("tests/files/trees/iqtree_concord.cf.tree.nex"),
        )
        .arg("--support-from")
        .arg("sCF")
        .assert()
        .failure()
        .stderr(predicates::str::contains("label"));
}

#[test]
fn test_view_maf_help() {
    utils::segul(utils::create_tmp_dir().unwrap().path())
        .arg("view")
        .arg("maf")
        .arg("--help")
        .assert()
        .success()
        .stdout(predicates::str::contains("gzipped"));
}

#[test]
fn test_view_maf_missing_file() {
    utils::segul(utils::create_tmp_dir().unwrap().path())
        .arg("view")
        .arg("maf")
        .arg("-i")
        .arg("missing.maf")
        .assert()
        .failure()
        .stderr(predicates::str::contains("missing.maf"));
}

#[test]
fn test_view_maf_not_a_maf() {
    utils::segul(utils::create_tmp_dir().unwrap().path())
        .arg("view")
        .arg("maf")
        .arg("-i")
        .arg(
            std::env::current_dir()
                .unwrap()
                .join("tests/files/simple.fas"),
        )
        .assert()
        .failure()
        .stderr(predicates::str::contains("Not a MAF file"));
}
