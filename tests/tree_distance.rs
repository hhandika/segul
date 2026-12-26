mod utils;

use std::env;
use std::fs;

use segul_core::report::{ReportStatistics, RunReport, TaskKind};

#[test]
fn test_tree_distance_all_vs_all_metrics_long_plot_and_rerun() {
    let tmp = utils::create_tmp_dir().unwrap();
    let input = env::current_dir()
        .unwrap()
        .join("tests/files/trees/bootstrap_unrooted.nwk");
    let out = tmp.path().join("boot_dist");

    utils::segul(tmp.path())
        .args(["tree", "distance", "-i"])
        .arg(&input)
        .args([
            "-m",
            "all",
            "--triangle",
            "lower",
            "--diagonal",
            "na",
            "--long",
            "--plot",
            "--plot-format",
            "svg",
            "--checksum",
            "all",
            "-o",
        ])
        .arg(&out)
        .assert()
        .success();

    assert!(out.join("tree_distance_summary.csv").is_file());
    assert!(out.join("tree_distance_rf.csv").is_file());
    assert!(out.join("tree_distance_nrf.csv").is_file());
    assert!(out.join("tree_distance_wrf.csv").is_file());
    assert!(out.join("tree_distance_kf.csv").is_file());
    assert!(out.join("tree_distance_pairwise_long.csv").is_file());
    assert!(out.join("plots/matrix_rf.svg").is_file());
    assert!(out.join("plots/dist-hist_rf.svg").is_file());
    assert!(out.join("plots/matrix_kf.svg").is_file());

    let rf_csv = fs::read_to_string(out.join("tree_distance_rf.csv")).unwrap();
    let rf_lines: Vec<&str> = rf_csv.lines().collect();
    assert_eq!(rf_lines.len(), 11);
    let first_row: Vec<&str> = rf_lines[1].split(',').collect();
    assert_eq!(first_row[1], "NA");
    assert_eq!(first_row[2], "");

    let long_csv = fs::read_to_string(out.join("tree_distance_pairwise_long.csv")).unwrap();
    assert_eq!(long_csv.lines().count(), 46); // 1 header + 10*9/2 pairs

    let rpath = out.join("report.json");
    let report = RunReport::from_path(&rpath).unwrap();
    assert_eq!(report.kind, TaskKind::TreeDistance);
    let Some(ReportStatistics::TreeDistance(stats)) = report.typed_statistics().unwrap() else {
        panic!("Expected TreeDistance statistics");
    };
    assert_eq!(stats.mode, "all-vs-all");
    assert_eq!(stats.trees_a, 10);
    assert!(!stats.rooted);
    assert_eq!(stats.metrics.len(), 4);
    for metric in &stats.metrics {
        let defined = metric.pairs - metric.undefined_pairs;
        let histogram = metric
            .histogram
            .as_ref()
            .expect("Missing distance histogram");
        assert!(histogram.counts.len() <= 20);
        assert_eq!(histogram.counts.iter().sum::<usize>(), defined);
    }

    utils::segul(tmp.path())
        .args(["report", "verify"])
        .arg(&rpath)
        .assert()
        .success();

    let rerun_out = tmp.path().join("boot_rerun");
    utils::segul(tmp.path())
        .args(["run"])
        .arg(&rpath)
        .args(["--verify-inputs", "-o"])
        .arg(&rerun_out)
        .assert()
        .success();
    assert_eq!(
        rf_csv,
        fs::read_to_string(rerun_out.join("tree_distance_rf.csv")).unwrap()
    );

    utils::segul(tmp.path())
        .args(["report", "methods"])
        .arg(&rpath)
        .assert()
        .success()
        .stdout(predicates::str::contains("Tree distance"));
}

#[test]
fn test_tree_distance_target_and_partial_taxa() {
    let tmp = utils::create_tmp_dir().unwrap();
    let input = env::current_dir()
        .unwrap()
        .join("tests/files/trees/gene_trees_partial.nwk");
    let target = env::current_dir()
        .unwrap()
        .join("tests/files/trees/species_target.nwk");
    let out = tmp.path().join("partial_target");

    // Fails without --allow-partial-taxa
    utils::segul(tmp.path())
        .args(["tree", "distance", "-i"])
        .arg(&input)
        .arg("--target")
        .arg(&target)
        .arg("-o")
        .arg(tmp.path().join("should_fail"))
        .assert()
        .failure();

    utils::segul(tmp.path())
        .args(["tree", "distance", "-i"])
        .arg(&input)
        .arg("--target")
        .arg(&target)
        .args([
            "-m",
            "all",
            "--allow-partial-taxa",
            "--unrooted",
            "--plot",
            "--plot-format",
            "svg",
            "-o",
        ])
        .arg(&out)
        .assert()
        .success();

    let target_csv = fs::read_to_string(out.join("tree_distance_target.csv")).unwrap();
    let lines: Vec<&str> = target_csv.lines().collect();
    assert_eq!(lines.len(), 5); // header + 4 gene trees
    assert!(lines[1].ends_with(",4,1,1,1,0,0.000000,5.200000,2.408319"));
    // Tree 2 shares only 3 taxa with target -> NA in unrooted mode
    assert!(lines[2].ends_with(",3,0,0,0,NA,NA,NA,NA"));
    // Tree 3 has RF=2 vs target
    assert!(lines[3].contains(",4,1,1,0,2,1.000000,"));
    // Tree 4 prunes to ((A,B),(C,D)) -> RF=0
    assert!(lines[4].contains(",4,1,1,1,0,0.000000,"));

    assert!(out.join("plots/target-dist_rf.svg").is_file());
    assert!(out.join("plots/dist-hist_rf.svg").is_file());
}

#[test]
fn test_tree_distance_two_set_file_and_dir_with_rerun() {
    let tmp = utils::create_tmp_dir().unwrap();
    let set_a = env::current_dir()
        .unwrap()
        .join("tests/files/trees/bootstrap_unrooted.nwk");
    let set_b_dir = tmp.path().join("against_dir");
    fs::create_dir_all(&set_b_dir).unwrap();
    let b1 = set_b_dir.join("ref1.nwk");
    let b2 = set_b_dir.join("ref2.nwk");
    fs::write(
        &b1,
        "((A:0.1,B:0.1):0.2,(C:0.1,D:0.1):0.2,(E:0.1,F:0.1):0.2);\n",
    )
    .unwrap();
    fs::write(
        &b2,
        "((A:0.1,B:0.1):0.2,(C:0.1,E:0.1):0.2,(D:0.1,F:0.1):0.2);\n",
    )
    .unwrap();

    let out = tmp.path().join("two_set");
    utils::segul(tmp.path())
        .args(["tree", "distance", "-i"])
        .arg(&set_a)
        .arg("--against")
        .arg(&set_b_dir)
        .args(["-m", "rf", "--prefix", "cmp", "-o"])
        .arg(&out)
        .assert()
        .success();

    let mat = fs::read_to_string(out.join("cmp_rf.csv")).unwrap();
    let rows: Vec<&str> = mat.lines().collect();
    assert_eq!(rows.len(), 11);
    assert_eq!(rows[0], ",ref1,ref2");

    let rpath = out.join("cmp_report.json");
    let rerun_out = tmp.path().join("two_set_rerun");
    utils::segul(tmp.path())
        .args(["run"])
        .arg(&rpath)
        .arg("-o")
        .arg(&rerun_out)
        .assert()
        .success();
    assert_eq!(
        mat,
        fs::read_to_string(rerun_out.join("cmp_rf.csv")).unwrap()
    );
}

#[test]
fn test_tree_distance_rooted_burnin() {
    let tmp = utils::create_tmp_dir().unwrap();
    let input = env::current_dir()
        .unwrap()
        .join("tests/files/trees/posterior_beast.trees");
    let out = tmp.path().join("beast_dist");

    utils::segul(tmp.path())
        .args(["tree", "distance", "-i"])
        .arg(&input)
        .args(["--rooted", "--burnin", "20%", "-m", "nrf", "-o"])
        .arg(&out)
        .assert()
        .success();

    let rpath = out.join("report.json");
    let report = RunReport::from_path(&rpath).unwrap();
    let Some(ReportStatistics::TreeDistance(stats)) = report.typed_statistics().unwrap() else {
        panic!("Expected TreeDistance statistics");
    };
    assert_eq!(stats.trees_a, 8);
    assert_eq!(stats.trees_burned_in, 2);
    assert!(stats.rooted);
}

#[test]
fn test_tree_distance_multi_metric_and_mixed_target_format() {
    let tmp = utils::create_tmp_dir().unwrap();
    let input = env::current_dir()
        .unwrap()
        .join("tests/files/trees/bootstrap_unrooted.nwk");
    let out = tmp.path().join("multi_metric");

    utils::segul(tmp.path())
        .args(["tree", "distance", "-i"])
        .arg(&input)
        .args(["-m", "rf,wrf", "-o"])
        .arg(&out)
        .assert()
        .success();

    assert!(out.join("tree_distance_rf.csv").is_file());
    assert!(out.join("tree_distance_wrf.csv").is_file());
    assert!(!out.join("tree_distance_kf.csv").is_file());

    // Invalid metric still fails at CLI parse time
    utils::segul(tmp.path())
        .args(["tree", "distance", "-i"])
        .arg(&input)
        .args(["-m", "foo", "-o"])
        .arg(tmp.path().join("bad_metric"))
        .assert()
        .failure();

    // Mixed input format (-f nexus) with Newick --target
    let nex_input = env::current_dir()
        .unwrap()
        .join("tests/files/trees/posterior_beast.trees");
    let nwk_target = tmp.path().join("target.nwk");
    fs::write(&nwk_target, "((A:0.1,B:0.1):0.2,(C:0.1,D:0.1):0.2);").unwrap();
    let mixed_out = tmp.path().join("mixed_target");
    utils::segul(tmp.path())
        .args(["tree", "distance", "-f", "nexus", "-i"])
        .arg(&nex_input)
        .arg("--target")
        .arg(&nwk_target)
        .args(["--allow-partial-taxa", "-o"])
        .arg(&mixed_out)
        .assert()
        .success();
    assert!(mixed_out.join("tree_distance_target.csv").is_file());
}

#[test]
fn test_tree_distance_thin_and_sample() {
    let tmp = utils::create_tmp_dir().unwrap();
    let input = env::current_dir()
        .unwrap()
        .join("tests/files/trees/posterior_beast.trees");

    let cases: [(&[&str], usize, usize); 2] = [
        (&["--sample", "4"], 4, 6),
        (&["--burnin", "20%", "--thin", "3"], 3, 5),
    ];
    for (i, (flags, kept, thinned)) in cases.into_iter().enumerate() {
        let out = tmp.path().join(format!("subsample_{i}"));
        utils::segul(tmp.path())
            .args(["tree", "distance", "-i"])
            .arg(&input)
            .args(flags)
            .arg("-o")
            .arg(&out)
            .assert()
            .success();

        let report = RunReport::from_path(&out.join("report.json")).unwrap();
        let Some(ReportStatistics::TreeDistance(stats)) = report.typed_statistics().unwrap() else {
            panic!("Expected TreeDistance statistics");
        };
        assert_eq!(stats.trees_a, kept);
        assert_eq!(stats.trees_thinned, thinned);
    }

    utils::segul(tmp.path())
        .args(["tree", "distance", "-i"])
        .arg(&input)
        .args(["--thin", "2", "--sample", "3"])
        .assert()
        .failure();
}

/// `--long` keeps every pair in memory, while the default computes one matrix at a time.
#[test]
fn test_tree_distance_matrices_match_with_and_without_long() {
    let tmp = utils::create_tmp_dir().unwrap();
    let input = tmp.path().join("named.nex");
    fs::write(
        &input,
        "#NEXUS\nBegin trees;\n\
         tree 'one,two' = ((A:1,B:2):0.5,(C:1,D:1.5):0.25,E:3);\n\
         tree second = ((A:1,C:2):0.5,(B:1,D:1.5):0.25,E:3);\n\
         tree third = ((A:1.25,B:2):1,C:1,(D:1.5,E:2):0.75);\n\
         tree star = (A:1,B:1,C:1,D:1,E:1);\nEnd;\n",
    )
    .unwrap();

    for triangle in ["full", "lower", "upper"] {
        let run = |name: &str, extra: &[&str]| {
            let out = tmp.path().join(format!("{name}_{triangle}"));
            utils::segul(tmp.path())
                .args([
                    "tree",
                    "distance",
                    "-m",
                    "all",
                    "--triangle",
                    triangle,
                    "-i",
                ])
                .arg(&input)
                .args(extra)
                .arg("-o")
                .arg(&out)
                .assert()
                .success();
            out
        };
        let compact = run("compact", &[]);
        let long = run("long", &["--long"]);
        for table in ["rf", "nrf", "wrf", "kf", "summary"] {
            let name = format!("tree_distance_{table}.csv");
            assert_eq!(
                fs::read_to_string(compact.join(&name)).unwrap(),
                fs::read_to_string(long.join(&name)).unwrap(),
                "{name}, {triangle}"
            );
        }
        let statistics = |out: &std::path::Path| {
            let report = fs::read_to_string(out.join("report.json")).unwrap();
            let report: serde_json::Value = serde_json::from_str(&report).unwrap();
            assert!(report["statistics"]["metrics"].is_array());
            report["statistics"].clone()
        };
        assert_eq!(statistics(&compact), statistics(&long));
    }
    let rf = fs::read_to_string(tmp.path().join("compact_full/tree_distance_rf.csv")).unwrap();
    assert!(rf.lines().nth(1).unwrap().starts_with("\"one,two\",0,4,"));
}
