//! Finds the multi-genome alignments of UCSC, their trees and genes, and the
//! positions of genes.

use std::cmp::Reverse;
use std::collections::{BTreeMap, HashSet};
use std::sync::LazyLock;

use anyhow::Result;
use regex::{Captures, Regex};
use serde_json::Value;

use super::{Dataset, DatasetFile, DatasetFinder, FileKind};
use crate::core::download::maf::{MafAlignment, find_alignments, list_files};
use crate::core::download::types::{Citation, DatabaseSource};

// Folder, alignment, number of genomes, and file name.
static TREE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(goldenPath/[^/]+/([a-z]+(\d+)way))/([^/]+\.nh)$").expect("Valid tree regex")
});

// Folder, alignment, number of genomes, gene table, and sequence type.
static GENE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(goldenPath/[^/]+/([a-z]+(\d+)way)/alignments)/([^/.]+)\.exon(Nuc|AA)\.fa\.gz$")
        .expect("Valid gene regex")
});

/// Tables of gene positions, with the best for one transcript per gene first.
const GENE_TABLES: [(&str, &str); 6] = [
    ("ncbiRefSeqSelect", "RefSeq Select"),
    ("ncbiRefSeqCurated", "RefSeq curated"),
    ("ncbiRefSeq", "RefSeq with predicted genes"),
    ("refGene", "RefSeq aligned by UCSC"),
    ("ensGene", "Ensembl"),
    ("sgdGene", "SGD"),
];
/// Gene tables with one transcript per gene.
const SINGLE_TRANSCRIPT_TABLES: [&str; 2] = ["knownCanonical", "ncbiRefSeqSelect"];

impl DatasetFinder {
    /// Trees, gene positions, or gene alignments when `kinds` asks for them.
    /// Otherwise, multi-genome alignments.
    pub(super) async fn find_ucsc(&self, genome: &str, kinds: &[FileKind]) -> Result<Vec<Dataset>> {
        let (client, endpoints, cancel) = (&self.client, &self.endpoints, &self.cancel);
        if kinds.contains(&FileKind::Tree) {
            let files = list_files(genome, client, endpoints, cancel).await?;
            return Ok(group_trees(genome, &files, &endpoints.ucsc_files));
        }
        if kinds.contains(&FileKind::Bed) {
            let files = list_files(genome, client, endpoints, cancel).await?;
            return Ok(find_gene_tables(genome, &files, &endpoints.ucsc_files));
        }
        if kinds.contains(&FileKind::Sequence) {
            let files = list_files(genome, client, endpoints, cancel).await?;
            return Ok(group_genes(genome, &files, &endpoints.ucsc_files));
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
        format!(
            "{} {}, {} genomes",
            alignment.genome, alignment.name, alignment.genome_count
        ),
        files.collect(),
        alignment.checksum_urls,
    )
}

fn group_trees(genome: &str, files: &[Value], base: &str) -> Vec<Dataset> {
    group_alignment_files(genome, files, base, &TREE_RE, |found| {
        let name = found[4].to_string();
        let label = if name.contains(".scientificNames.") {
            "scientific names"
        } else if name.contains(".commonNames.") {
            "common names"
        } else {
            "genome names"
        };
        (name.clone(), name, label.to_string(), FileKind::Tree)
    })
}

fn group_genes(genome: &str, files: &[Value], base: &str) -> Vec<Dataset> {
    let mut datasets = group_alignment_files(genome, files, base, &GENE_RE, |found| {
        let (table, sequence) = (&found[4], &found[5]);
        let label = format!(
            "{}, {}",
            if sequence == "AA" {
                "proteins"
            } else {
                "coding sequences"
            },
            if SINGLE_TRANSCRIPT_TABLES.contains(&table) {
                "one transcript per gene"
            } else {
                "all transcripts"
            }
        );
        let id = format!("{table}.exon{sequence}");
        let name = format!("{genome}.{}.{id}.zip", &found[2]);
        (id, name, label, FileKind::Archive)
    });
    for dataset in &mut datasets {
        dataset.files.sort_by_key(|file| {
            let (table, sequence) = file.id.split_once('.').unwrap_or_default();
            (
                !SINGLE_TRANSCRIPT_TABLES.contains(&table),
                sequence == "exonAA",
                file.id.clone(),
            )
        });
    }
    datasets
}

/// Groups the files that `pattern` matches by alignment, with the most genomes
/// first. `describe` gives the ID, name, label, and type of a file.
fn group_alignment_files(
    genome: &str,
    files: &[Value],
    base: &str,
    pattern: &Regex,
    describe: impl Fn(&Captures<'_>) -> (String, String, String, FileKind),
) -> Vec<Dataset> {
    let folder = format!("goldenPath/{genome}/");
    let paths: HashSet<&str> = files
        .iter()
        .filter_map(|file| file["url"].as_str())
        .collect();
    let mut groups: BTreeMap<(Reverse<usize>, String), Dataset> = BTreeMap::new();
    for file in files {
        let path = file["url"].as_str().unwrap_or_default();
        let Some(found) = pattern.captures(path).filter(|_| path.starts_with(&folder)) else {
            continue;
        };
        let count = found[3].parse().unwrap_or(0);
        let group = groups
            .entry((Reverse(count), found[2].to_string()))
            .or_insert_with(|| {
                let list = format!("{}/md5sum.txt", &found[1]);
                let list = paths.contains(&*list).then(|| format!("{base}/{list}"));
                let title = format!("{genome} {}, {count} genomes", &found[2]);
                dataset(
                    genome,
                    &found[2],
                    title,
                    Vec::new(),
                    list.into_iter().collect(),
                )
            });
        let (id, name, label, kind) = describe(&found);
        group.files.push(DatasetFile {
            id,
            name,
            label,
            kinds: vec![kind],
            url: format!("{base}/{path}"),
            bytes: file["sizeBytes"].as_u64(),
            md5: None,
        });
    }
    groups.into_values().collect()
}

fn find_gene_tables(genome: &str, files: &[Value], base: &str) -> Vec<Dataset> {
    let tables = GENE_TABLES.iter().filter_map(|(table, label)| {
        let path = format!("goldenPath/{genome}/database/{table}.txt.gz");
        let file = files.iter().find(|file| file["url"] == path.as_str())?;
        Some(DatasetFile {
            id: table.to_string(),
            name: format!("{genome}.{table}.bed"),
            label: label.to_string(),
            kinds: vec![FileKind::Bed],
            url: format!("{base}/{path}"),
            bytes: file["sizeBytes"].as_u64(),
            md5: None,
        })
    });
    let tables: Vec<DatasetFile> = tables.collect();
    if tables.is_empty() {
        return Vec::new();
    }
    let title = format!("{genome} gene positions");
    vec![dataset(genome, "genes", title, tables, Vec::new())]
}

fn dataset(
    genome: &str,
    name: &str,
    title: String,
    files: Vec<DatasetFile>,
    checksum_urls: Vec<String>,
) -> Dataset {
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
