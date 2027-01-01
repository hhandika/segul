//! Finds the trees of published studies in Open Tree of Life.

use std::cmp::Reverse;
use std::sync::LazyLock;

use anyhow::Result;
use regex::Regex;
use reqwest::Url;
use serde_json::{Value, json};

use super::{Dataset, DatasetFile, DatasetFinder, FileKind, find_doi, parse_answer, text};
use crate::core::download::types::{Citation, DatabaseSource};

const SOURCE: DatabaseSource = DatabaseSource::OpenTree;
const SUGGESTIONS: usize = 8;

static STUDY_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-z]{2}_\d+$").expect("Valid study regex"));
static ID_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_.-]+$").expect("Valid ID regex"));

impl DatasetFinder {
    /// Taxon names that start like `name`.
    pub async fn suggest_taxa(&self, name: &str) -> Result<Vec<String>> {
        let name = name.trim();
        if name.is_empty() {
            return Ok(Vec::new());
        }
        let found = self
            .post_open_tree("tnrs/autocomplete_name", &json!({ "name": name }))
            .await?;
        let mut names: Vec<String> = Vec::new();
        for taxon in found.iter().flat_map(Value::as_array).flatten() {
            let name = text(&taxon["unique_name"]);
            // Names that several taxa share have a note, and cannot be searched.
            if !name.is_empty() && !name.contains('(') && !names.contains(&name) {
                names.push(name);
            }
        }
        names.truncate(SUGGESTIONS);
        Ok(names)
    }

    pub(super) async fn find_open_tree(&self, text: &str) -> Result<Vec<Dataset>> {
        let mut studies = Vec::new();
        if let Some(doi) = find_doi(text) {
            let doi = format!("https://doi.org/{doi}");
            for study in self
                .open_tree_studies("find_studies", "ot:studyPublication", &doi)
                .await?
            {
                let id = super::text(&study["ot:studyId"]);
                studies.extend(self.studies_with_trees("ot:studyId", &id).await?);
            }
        } else if STUDY_RE.is_match(text) {
            studies = self.studies_with_trees("ot:studyId", text).await?;
        } else {
            let taxon = capitalize(text);
            studies = self.studies_with_trees("ot:ottTaxonName", &taxon).await?;
        }
        let mut datasets: Vec<Dataset> = studies
            .iter()
            .filter_map(|study| self.read_study(study))
            .filter(|dataset| !dataset.files.is_empty())
            .collect();
        datasets.sort_by_key(|dataset| Reverse(dataset.year));
        Ok(datasets)
    }

    async fn studies_with_trees(&self, property: &str, value: &str) -> Result<Vec<Value>> {
        self.open_tree_studies("find_trees", property, value).await
    }

    async fn open_tree_studies(
        &self,
        method: &str,
        property: &str,
        value: &str,
    ) -> Result<Vec<Value>> {
        let query = json!({ "property": property, "value": value, "verbose": true });
        let found = self
            .post_open_tree(&format!("studies/{method}"), &query)
            .await?;
        Ok(match found.map(|mut json| json["matched_studies"].take()) {
            Some(Value::Array(studies)) => studies,
            _ => Vec::new(),
        })
    }

    async fn post_open_tree(&self, method: &str, query: &Value) -> Result<Option<Value>> {
        let url = Url::parse(&format!("{}/{method}", self.endpoints.open_tree_api))?;
        let (status, body) = self.client.post_json(&url, query, &self.cancel).await?;
        parse_answer(SOURCE, status, &body)
    }

    fn read_study(&self, study: &Value) -> Option<Dataset> {
        let id = text(&study["ot:studyId"]);
        if !ID_RE.is_match(&id) {
            return None;
        }
        let trees = study["matched_trees"].as_array();
        let files = trees
            .into_iter()
            .flatten()
            .filter_map(|tree| self.read_tree(&id, tree))
            .collect();
        let publication = text(&study["ot:studyPublication"]);
        let reference = text(&study["ot:studyPublicationReference"]);
        let clade = text(&study["ot:focalCladeOTTTaxonName"]);
        Some(Dataset {
            source: SOURCE,
            title: if clade.is_empty() {
                reference.clone()
            } else {
                clade
            },
            id,
            year: study["ot:studyYear"].as_u64().map(|year| year as u32),
            citation: Citation {
                reference,
                doi: find_doi(&publication).unwrap_or_default().to_string(),
                license: String::new(),
            },
            files,
            other_files: 0,
            checksum_urls: Vec::new(),
        })
    }

    fn read_tree(&self, study: &str, tree: &Value) -> Option<DatasetFile> {
        let id = text(&tree["ot:treeId"]);
        if !ID_RE.is_match(&id) {
            return None;
        }
        let branches = match &*text(&tree["ot:branchLengthMode"]) {
            "ot:time" => "time",
            "ot:substitutionCount" => "substitutions",
            "ot:changesCount" => "changes",
            "ot:bootstrapValues" | "ot:posteriorSupport" => "support",
            _ => "",
        };
        let label = [&*text(&tree["@label"]), branches]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(", ");
        Some(DatasetFile {
            name: format!("{study}_{id}.tre"),
            label,
            kinds: vec![FileKind::Tree],
            url: format!(
                "{}/study/{study}/tree/{id}.tre?tip_label=ot:originallabel",
                self.endpoints.open_tree_api
            ),
            id,
            bytes: None,
            md5: None,
        })
    }
}

// Names are matched with their case.
fn capitalize(name: &str) -> String {
    let mut chars = name.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().collect::<String>() + chars.as_str()
    })
}
