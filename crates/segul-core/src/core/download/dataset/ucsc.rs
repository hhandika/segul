//! Finds the multi-genome alignments of UCSC and their trees.

use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::sync::LazyLock;

use anyhow::Result;
use regex::Regex;
use serde_json::Value;

use super::{Dataset, DatasetFile, DatasetFinder, FileKind};
use crate::core::download::maf::{MafAlignment, find_alignments, list_files};
use crate::core::download::types::{Citation, DatabaseSource};

// Folder, alignment, number of genomes, and file name.
static TREE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(goldenPath/[^/]+/([a-z]+(\d+)way))/([^/]+\.nh)$").expect("Valid tree regex")
});

impl DatasetFinder {
    /// Alignments of `genome`, or their trees when `kinds` has only trees.
    pub(super) async fn find_ucsc(&self, genome: &str, kinds: &[FileKind]) -> Result<Vec<Dataset>> {
        let (client, endpoints, cancel) = (&self.client, &self.endpoints, &self.cancel);
        if kinds.contains(&FileKind::Tree) {
            let files = list_files(genome, client, endpoints, cancel).await?;
            return Ok(group_trees(genome, &files, &endpoints.ucsc_files));
        }
        let found = find_alignments(genome, client, endpoints, cancel).await?;
        Ok(found.into_iter().map(read_alignment).collect())
    }
}

fn read_alignment(alignment: MafAlignment) -> Dataset {
    let files = alignment.files.into_iter().map(|file| {
        let name = file.url.rsplit('/').next().unwrap_or(&file.name);
        DatasetFile {
            name: name.to_string(),
            label: String::new(),
            kinds: vec![FileKind::Maf],
            bytes: Some(file.bytes),
            md5: None,
            id: file.name.clone(),
            url: file.url.clone(),
        }
    });
    dataset(
        &alignment.genome,
        &alignment.name,
        alignment.genome_count,
        files.collect(),
        alignment.checksum_urls,
    )
}

fn group_trees(genome: &str, files: &[Value], base: &str) -> Vec<Dataset> {
    let folder = format!("goldenPath/{genome}/");
    let paths: Vec<&str> = files
        .iter()
        .filter_map(|file| file["url"].as_str())
        .collect();
    let mut groups: BTreeMap<(Reverse<usize>, String), Dataset> = BTreeMap::new();
    for file in files {
        let path = file["url"].as_str().unwrap_or_default();
        let Some(found) = TREE_RE.captures(path).filter(|_| path.starts_with(&folder)) else {
            continue;
        };
        let count = found[3].parse().unwrap_or(0);
        let list = format!("{}/md5sum.txt", &found[1]);
        let group = groups
            .entry((Reverse(count), found[2].to_string()))
            .or_insert_with(|| {
                let lists = paths
                    .iter()
                    .filter(|path| **path == list)
                    .map(|path| format!("{base}/{path}"))
                    .collect();
                dataset(genome, &found[2], count, Vec::new(), lists)
            });
        let name = found[4].to_string();
        group.files.push(DatasetFile {
            label: if name.contains(".scientificNames.") {
                "scientific names".to_string()
            } else if name.contains(".commonNames.") {
                "common names".to_string()
            } else {
                "genome names".to_string()
            },
            id: name.clone(),
            name,
            kinds: vec![FileKind::Tree],
            url: format!("{base}/{path}"),
            bytes: file["sizeBytes"].as_u64(),
            md5: None,
        });
    }
    groups.into_values().collect()
}

fn dataset(
    genome: &str,
    name: &str,
    genome_count: usize,
    files: Vec<DatasetFile>,
    checksum_urls: Vec<String>,
) -> Dataset {
    let title = format!("{genome} {name}, {genome_count} genomes");
    Dataset {
        source: DatabaseSource::Ucsc,
        id: format!("{genome}/{name}"),
        citation: Citation {
            reference: format!("UCSC Genome Browser. {title}."),
            ..Citation::default()
        },
        title,
        year: None,
        files,
        other_files: 0,
        checksum_urls,
    }
}
