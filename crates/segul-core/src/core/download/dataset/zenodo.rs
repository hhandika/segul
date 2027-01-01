//! Finds the files of Zenodo records.

use std::collections::BTreeSet;
use std::sync::LazyLock;

use anyhow::Result;
use regex::Regex;
use reqwest::Url;
use serde_json::Value;

use super::{
    Dataset, DatasetFile, DatasetFinder, DatasetPage, DatasetQuery, FileKind, find_doi, text,
};
use crate::core::download::types::{Citation, DatabaseSource, DownloadError};

/// The most results Zenodo gives without an account.
const PAGE: usize = 25;
/// Zenodo lists no more results than this.
const MAX_RESULTS: usize = 10_000;
const MAX_AUTHORS: usize = 3;
/// Relations of a record to a paper it holds no data for.
const CITING: [&str; 2] = ["cites", "references"];

// Record numbers, links, and DOIs that Zenodo gave.
static RECORD_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)^(?:\D*zenodo\.org/(?:api/)?records?/|.*10\.5281/zenodo\.)?(\d{1,12})(?:\D.*)?$",
    )
    .expect("Valid record regex")
});

impl DatasetFinder {
    pub(super) async fn find_zenodo(
        &self,
        text: &str,
        query: &DatasetQuery,
    ) -> Result<DatasetPage> {
        if let Some(id) = record_id(text) {
            let dataset = self.zenodo_record(id, &query.kinds).await?;
            return Ok(DatasetPage::all(dataset.into_iter().collect()));
        }
        let doi = find_doi(text);
        let terms = match doi {
            Some(doi) => doi_terms(doi),
            None => search_terms(text, &query.kinds),
        };
        if terms.is_empty() {
            return Ok(DatasetPage::default());
        }
        let page = query.page.max(1);
        let mut url = Url::parse(&format!("{}/records", self.endpoints.zenodo_api))?;
        url.query_pairs_mut()
            .append_pair("q", &terms)
            .append_pair("size", &PAGE.to_string())
            .append_pair("page", &page.to_string());
        let source = DatabaseSource::Zenodo;
        let Some(json) = self.read_json(source, &url).await? else {
            return Ok(DatasetPage::default());
        };
        let hits = &json["hits"];
        let total = hits["total"].as_u64().unwrap_or(0);
        let records = hits["hits"].as_array().cloned().unwrap_or_default();
        let datasets: Vec<Dataset> = records
            .iter()
            .filter(|record| doi.is_none_or(|doi| has_data_of(record, doi)))
            .filter_map(|record| read_record(record, &query.kinds))
            .filter(|dataset| !dataset.files.is_empty())
            .collect();
        if doi.is_some() {
            return Ok(DatasetPage::all(datasets));
        }
        let end = page as usize * PAGE;
        let has_more = end < MAX_RESULTS && (end as u64) < total;
        Ok(DatasetPage {
            datasets,
            total,
            next: has_more.then_some(page + 1),
        })
    }

    async fn zenodo_record(&self, id: &str, kinds: &[FileKind]) -> Result<Option<Dataset>> {
        let url = Url::parse(&format!("{}/records/{id}", self.endpoints.zenodo_api))?;
        let Some(json) = self.read_json(DatabaseSource::Zenodo, &url).await? else {
            return Ok(None);
        };
        let access = text(&json["metadata"]["access_right"]);
        if !matches!(&*access, "" | "open") {
            return Err(
                DownloadError(format!("The files of Zenodo record {id} are not public.")).into(),
            );
        }
        Ok(read_record(&json, kinds))
    }
}

fn record_id(text: &str) -> Option<&str> {
    RECORD_RE
        .captures(text)
        .filter(|found| {
            let id = found.get(1).expect("Matched ID");
            // Words can start with a number, such as `12 genomes`.
            id.start() > 0 || id.len() == text.len()
        })
        .map(|found| found.get(1).expect("Matched ID").as_str())
}

fn doi_terms(doi: &str) -> String {
    format!(r#"doi:"{doi}" OR conceptdoi:"{doi}" OR related.identifier:"{doi}""#)
}

// Quoted words have no syntax in them, and all must match.
fn search_terms(text: &str, kinds: &[FileKind]) -> String {
    let words: Vec<String> = text
        .split(|c: char| c.is_whitespace() || matches!(c, '"' | '\\'))
        .filter(|word| word.chars().any(char::is_alphanumeric))
        .map(|word| format!(r#""{word}""#))
        .collect();
    if words.is_empty() {
        return String::new();
    }
    let kinds = if kinds.is_empty() {
        &FileKind::ALL
    } else {
        kinds
    };
    // Zenodo knows only the last extension of a name.
    let mut extensions = BTreeSet::new();
    for kind in kinds {
        extensions.extend(kind.extensions());
        if kind.reads_gzip() || *kind == FileKind::Archive {
            extensions.insert("gz");
        }
    }
    let extensions: Vec<&str> = extensions.into_iter().collect();
    format!(
        "{} AND access_right:open AND files.entries.ext:({})",
        words.join(" AND "),
        extensions.join(" OR ")
    )
}

// Whether the record has this DOI, or holds the data of the paper with it.
fn has_data_of(record: &Value, doi: &str) -> bool {
    let is_doi = |value: &Value| value.as_str().is_some_and(|v| v.eq_ignore_ascii_case(doi));
    if is_doi(&record["doi"]) || is_doi(&record["conceptdoi"]) {
        return true;
    }
    let related = record["metadata"]["related_identifiers"].as_array();
    related.into_iter().flatten().any(|related| {
        let found = related["identifier"].as_str().unwrap_or_default();
        let relation = related["relation"].as_str().unwrap_or_default();
        found.to_lowercase().ends_with(&doi.to_lowercase()) && !CITING.contains(&relation)
    })
}

fn read_record(record: &Value, kinds: &[FileKind]) -> Option<Dataset> {
    let id = match &record["id"] {
        Value::Number(id) => id.to_string(),
        id => text(id),
    };
    if id.is_empty() {
        return None;
    }
    let metadata = &record["metadata"];
    let title = text(&metadata["title"]);
    let year = text(&metadata["publication_date"])
        .get(..4)
        .and_then(|year| year.parse().ok());
    let mut files = Vec::new();
    let mut other_files = 0;
    for file in record["files"].as_array().into_iter().flatten() {
        match read_file(file, kinds) {
            Some(file) => files.push(file),
            None => other_files += 1,
        }
    }
    files.sort_by(|a, b| alphanumeric_sort::compare_str(&a.name, &b.name));
    Some(Dataset {
        source: DatabaseSource::Zenodo,
        id,
        citation: Citation {
            reference: reference(metadata, &title, year),
            doi: text(&metadata["doi"]),
            license: text(&metadata["license"]["id"]),
        },
        title,
        year,
        files,
        other_files,
        checksum_urls: Vec::new(),
    })
}

fn read_file(file: &Value, kinds: &[FileKind]) -> Option<DatasetFile> {
    let name = text(&file["key"]);
    let url = text(&file["links"]["self"]);
    let found = FileKind::of(&name);
    let is_wanted =
        !found.is_empty() && (kinds.is_empty() || found.iter().any(|kind| kinds.contains(kind)));
    if !is_wanted || url.is_empty() {
        return None;
    }
    Some(DatasetFile {
        id: name.clone(),
        name,
        label: String::new(),
        kinds: found,
        url,
        bytes: file["size"].as_u64(),
        md5: text(&file["checksum"])
            .strip_prefix("md5:")
            .map(str::to_string),
    })
}

fn reference(metadata: &Value, title: &str, year: Option<u32>) -> String {
    let creators = metadata["creators"].as_array();
    let mut authors: Vec<String> = creators
        .into_iter()
        .flatten()
        .map(|creator| text(&creator["name"]))
        .filter(|name| !name.is_empty())
        .collect();
    if authors.len() > MAX_AUTHORS {
        authors.truncate(1);
        authors.push("et al.".to_string());
    }
    let year = year.map_or_else(|| "n.d.".to_string(), |year| year.to_string());
    let separator = if authors.last().is_some_and(|a| a == "et al.") {
        " "
    } else {
        "; "
    };
    format!("{} ({year}). {title}. Zenodo.", authors.join(separator))
        .trim_start()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_record_ids() {
        for text in [
            "4963526",
            "https://zenodo.org/records/4963526",
            "zenodo.org/record/4963526#files",
            "https://doi.org/10.5281/zenodo.4963526",
            "10.5281/zenodo.4963526",
        ] {
            assert_eq!(record_id(text), Some("4963526"), "{text}");
        }
        for text in ["12 genomes", "10.1111/evo.13657", "shrew 2020", "x 10"] {
            assert_eq!(record_id(text), None, "{text}");
        }
    }

    #[test]
    fn test_search_terms_have_no_syntax() {
        let terms = search_terms(r#"uce OR (sh"rew:*) -"#, &[FileKind::Archive]);
        assert_eq!(
            terms,
            r#""uce" AND "OR" AND "(sh" AND "rew:*)" AND access_right:open AND files.entries.ext:(gz OR tgz OR zip)"#
        );
        assert!(search_terms("* -", &[]).is_empty());
    }
}
