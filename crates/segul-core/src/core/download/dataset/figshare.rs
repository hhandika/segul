//! Finds the files of Figshare records.

use std::sync::LazyLock;

use anyhow::Result;
use regex::Regex;
use reqwest::Url;
use serde_json::{Value, json};

use super::{
    Dataset, DatasetFile, DatasetFinder, DatasetPage, DatasetQuery, FileKind, find_doi,
    parse_answer, reference, text,
};
use crate::core::download::types::{Citation, DatabaseSource, DownloadError};

/// Results of a page. Each needs another request for its files.
const PAGE: usize = 10;
/// Pages to read until one has files SEGUL reads.
const MAX_PAGES: u32 = 2;
/// Types of records that can hold data. Figures, theses, and talks cannot.
const DATA_TYPES: [&str; 4] = [
    "dataset",
    "online resource",
    "journal contribution",
    "software",
];

// Record numbers, links, and DOIs that Figshare gave, with their version.
static RECORD_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?i)^(?:(\d{1,12})",
        r"|\S*figshare\.com/(?:[^?#\s]*/)?(\d{5,12})(?:/(\d{1,4}))?/?(?:[?#]\S*)?",
        r"|\S*10\.\d{4,9}/[a-z0-9]*\.?figshare\.(\d{1,12})(?:\.v(\d{1,4}))?)$",
    ))
    .expect("Valid record regex")
});
static TAG_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"</?[a-zA-Z][^<>]*>").expect("Valid tag regex"));
static MD5_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[0-9a-fA-F]{32}$").expect("Valid MD5 regex"));

impl DatasetFinder {
    pub(super) async fn find_figshare(
        &self,
        text: &str,
        query: &DatasetQuery,
    ) -> Result<DatasetPage> {
        if let Some((id, version)) = record_id(text) {
            let dataset = self.figshare_record(&id, version, &query.kinds).await?;
            return Ok(DatasetPage::all(dataset.into_iter().collect()));
        }
        if let Some(doi) = find_doi(text) {
            return self.find_figshare_doi(doi, &query.kinds).await;
        }
        let terms = search_terms(text);
        if terms.is_empty() {
            return Ok(DatasetPage::default());
        }
        let first = query.page.max(1);
        let mut found = DatasetPage::default();
        for page in first..first.saturating_add(MAX_PAGES) {
            let search = json!({ "search_for": terms, "page": page, "page_size": PAGE });
            let hits = self.search_figshare(&search).await?;
            found.next = (hits.len() == PAGE).then_some(page + 1);
            let with_data = hits.iter().filter(|hit| {
                let data_type = hit["defined_type_name"].as_str().unwrap_or_default();
                DATA_TYPES.contains(&data_type)
            });
            found.datasets = self.figshare_files(with_data, &query.kinds).await?;
            if !found.datasets.is_empty() || found.next.is_none() {
                break;
            }
        }
        // Figshare does not say how many records match.
        found.total = found.datasets.len() as u64;
        Ok(found)
    }

    // The record with this DOI, or those with the data of the paper with it.
    async fn find_figshare_doi(&self, doi: &str, kinds: &[FileKind]) -> Result<DatasetPage> {
        let mut hits = self.search_figshare(&json!({ "doi": doi })).await?;
        if hits.is_empty() {
            let search = json!({
                "search_for": format!(r#":resource_doi: "{doi}""#),
                "page_size": PAGE,
            });
            hits = self.search_figshare(&search).await?;
        }
        let datasets = self.figshare_files(hits.iter(), kinds).await?;
        Ok(DatasetPage::all(datasets))
    }

    async fn search_figshare(&self, search: &Value) -> Result<Vec<Value>> {
        let url = Url::parse(&format!("{}/articles/search", self.endpoints.figshare_api))?;
        let (status, body) = self.client.post_json(&url, search, &self.cancel).await?;
        let answer = parse_answer(DatabaseSource::Figshare, status, &body)?;
        Ok(match answer {
            Some(Value::Array(hits)) => hits,
            _ => Vec::new(),
        })
    }

    async fn figshare_files(
        &self,
        hits: impl Iterator<Item = &Value>,
        kinds: &[FileKind],
    ) -> Result<Vec<Dataset>> {
        let mut datasets = Vec::new();
        for hit in hits {
            let Some(id) = hit["id"].as_u64() else {
                continue;
            };
            let Some(record) = self.read_figshare(&id.to_string(), None).await? else {
                continue;
            };
            datasets.extend(read_record(&record, kinds).filter(|d| !d.files.is_empty()));
        }
        Ok(datasets)
    }

    async fn figshare_record(
        &self,
        id: &str,
        version: Option<String>,
        kinds: &[FileKind],
    ) -> Result<Option<Dataset>> {
        let Some(json) = self.read_figshare(id, version.as_deref()).await? else {
            return Ok(None);
        };
        let has_files = json["files"].as_array().is_some_and(|files| {
            files
                .iter()
                .any(|file| file["is_link_only"].as_bool() != Some(true))
        });
        let is_closed = ["is_embargoed", "is_confidential", "download_disabled"]
            .iter()
            .any(|key| json[key].as_bool() == Some(true));
        if is_closed && !has_files {
            return Err(DownloadError(format!(
                "The files of Figshare record {id} are not public."
            ))
            .into());
        }
        Ok(read_record(&json, kinds))
    }

    async fn read_figshare(&self, id: &str, version: Option<&str>) -> Result<Option<Value>> {
        let base = &self.endpoints.figshare_api;
        let url = match version {
            Some(version) => format!("{base}/articles/{id}/versions/{version}"),
            None => format!("{base}/articles/{id}"),
        };
        self.read_json(DatabaseSource::Figshare, &Url::parse(&url)?)
            .await
    }
}

fn record_id(text: &str) -> Option<(String, Option<String>)> {
    let found = RECORD_RE.captures(text.trim_end_matches(['.', ',', ';', ')']))?;
    let group = |idx: usize| found.get(idx).map(|m| m.as_str().to_string());
    let id = group(1).or_else(|| group(2)).or_else(|| group(4))?;
    Some((id, group(3).or_else(|| group(5))))
}

// All words must match. Operators and quotes would change the search.
fn search_terms(text: &str) -> String {
    text.split(|c: char| c.is_whitespace() || matches!(c, '"' | '\\' | ':' | '(' | ')'))
        .filter(|word| word.chars().any(char::is_alphanumeric))
        .map(str::to_lowercase)
        .collect::<Vec<_>>()
        .join(" ")
}

fn read_record(record: &Value, kinds: &[FileKind]) -> Option<Dataset> {
    let id = record["id"].as_u64()?.to_string();
    let title = plain_text(&text(&record["title"]));
    let year = text(&record["published_date"])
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
    let authors = record["authors"].as_array().into_iter().flatten();
    let authors = authors.map(|author| text(&author["full_name"])).collect();
    Some(Dataset {
        source: DatabaseSource::Figshare,
        id,
        citation: Citation {
            reference: reference(authors, &title, year, "Figshare"),
            doi: text(&record["doi"]),
            license: text(&record["license"]["name"]),
        },
        title,
        year,
        files,
        other_files,
        checksum_urls: Vec::new(),
    })
}

fn read_file(file: &Value, kinds: &[FileKind]) -> Option<DatasetFile> {
    // Some records only link to files of other sites.
    if file["is_link_only"].as_bool() == Some(true) {
        return None;
    }
    let name = text(&file["name"]);
    let url = text(&file["download_url"]);
    let found = FileKind::wanted(&name, kinds)?;
    if url.is_empty() {
        return None;
    }
    Some(DatasetFile {
        id: name.clone(),
        name,
        label: String::new(),
        kinds: found,
        url,
        bytes: file["size"].as_u64(),
        md5: [&file["computed_md5"], &file["supplied_md5"]]
            .into_iter()
            .map(text)
            .find(|md5| MD5_RE.is_match(md5)),
    })
}

// Titles can have HTML tags.
fn plain_text(title: &str) -> String {
    let words = TAG_RE.replace_all(title, "");
    words.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_record_ids() {
        for (text, version) in [
            ("32449281", None),
            (
                "https://figshare.com/articles/dataset/12_birds/32449281/3",
                Some("3"),
            ),
            (
                "figshare.com/articles/dataset/Birds/32449281?file=70713858",
                None,
            ),
            ("https://uni.figshare.com/articles/32449281/", None),
            ("https://doi.org/10.6084/m9.figshare.32449281.v1", Some("1")),
            ("10.6084/m9.figshare.32449281", None),
            ("10.1184/figshare.32449281.v2.", Some("2")),
        ] {
            let expected = ("32449281".to_string(), version.map(str::to_string));
            assert_eq!(record_id(text), Some(expected), "{text}");
        }
        for text in [
            "12 genomes",
            "10.1111/evo.13657",
            "bird 2020",
            "10.26187/deakin.33140447",
            "10.6084/m9.figshare.c.7000123",
        ] {
            assert_eq!(record_id(text), None, "{text}");
        }
    }

    #[test]
    fn test_search_terms_have_no_syntax() {
        assert_eq!(
            search_terms(r#"UCE OR :title: (sh"rew) -"#),
            "uce or title sh rew"
        );
        assert!(search_terms("* -").is_empty());
    }

    #[test]
    fn test_titles_lose_tags() {
        let title = "<b>Bird <i>color</i></b>  at p < 0.05 > 0";
        assert_eq!(plain_text(title), "Bird color at p < 0.05 > 0");
    }
}
