//! Searches GenBank and ENA by organism, gene, and other terms.

use std::sync::LazyLock;

use anyhow::Result;
use regex::Regex;
use reqwest::Url;
use serde_json::Value;

use super::{
    PageCursor, RecordFinder, RecordPage, RecordQuery, Row, assembly_copies, ena_records,
    ena_result, ena_rows, genbank_database, genbank_records, number, parse_json, search_result,
    split_requests, text,
};
use crate::core::download::types::{
    DatabaseSource, DownloadContent, DownloadError, DownloadRecord, accession_matches,
};

const GENBANK_PAGE: u64 = 50;
/// E-utilities list at most this many summaries of one search.
const GENBANK_MAX: u64 = 10_000;
/// The Portal has no offset, so more results mean a larger limit.
const ENA_PAGE: u64 = 100;
const ENA_MAX: u64 = 500;
const SUGGESTIONS: usize = 8;

/// Characters that have meaning in a search query.
static SYNTAX_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"["\[\]()*\\=<>\s]+"#).expect("Valid syntax regex"));

impl RecordFinder {
    /// Searches one page of records. Pass the `next` cursor of a page to
    /// continue. ENA sends earlier records again, and GenBank only new ones.
    pub async fn search(
        &self,
        source: DatabaseSource,
        query: &RecordQuery,
        after: Option<&PageCursor>,
    ) -> Result<RecordPage> {
        // Fails for content that the archive lacks.
        split_requests(source, query.content, &[])?;
        match source {
            DatabaseSource::GenBank => self.search_genbank(query, after).await,
            // `split_requests` rejects UCSC.
            DatabaseSource::Ena | DatabaseSource::Ucsc => self.search_ena(query, after).await,
        }
    }

    /// Scientific names that start like `name`.
    pub async fn suggest_organisms(
        &self,
        source: DatabaseSource,
        name: &str,
    ) -> Result<Vec<String>> {
        let name = clean_term(name);
        if name.is_empty() {
            return Ok(Vec::new());
        }
        let mut names = match source {
            DatabaseSource::GenBank => self.suggest_genbank(&name).await?,
            DatabaseSource::Ena => self.suggest_ena(&name).await?,
            DatabaseSource::Ucsc => Vec::new(),
        };
        let mut seen = std::collections::HashSet::new();
        names.retain(|name| !name.is_empty() && seen.insert(name.clone()));
        names.truncate(SUGGESTIONS);
        Ok(names)
    }

    async fn search_genbank(
        &self,
        query: &RecordQuery,
        after: Option<&PageCursor>,
    ) -> Result<RecordPage> {
        let database = genbank_database(query.content);
        let cursor = match after {
            Some(cursor) => cursor.clone(),
            None => {
                let term = genbank_term(query)?;
                let form = [
                    ("db", database.to_string()),
                    ("term", term),
                    ("usehistory", "y".to_string()),
                    ("retmax", "0".to_string()),
                ];
                let json = self
                    .genbank_json(&self.endpoints.genbank_esearch, &form)
                    .await?;
                let result = search_result(&json)?;
                PageCursor {
                    total: number(result, "count").unwrap_or(0),
                    web_env: Some(text(result, "webenv")),
                    query_key: Some(text(result, "querykey")),
                    ..Default::default()
                }
            }
        };
        if cursor.total == 0 {
            return Ok(RecordPage::default());
        }
        let form = [
            ("db", database.to_string()),
            ("WebEnv", cursor.web_env.clone().unwrap_or_default()),
            ("query_key", cursor.query_key.clone().unwrap_or_default()),
            ("retstart", cursor.offset.to_string()),
            ("retmax", GENBANK_PAGE.to_string()),
        ];
        let summaries = self.genbank_summaries(&form).await?;
        let records = if query.content == DownloadContent::Assembly {
            summaries.iter().filter_map(listed_assembly).collect()
        } else {
            genbank_records(&summaries, query.content)
        };
        let end = cursor.offset + GENBANK_PAGE;
        Ok(RecordPage {
            records,
            total: cursor.total,
            missing: Vec::new(),
            next: (end < GENBANK_MAX && end < cursor.total).then_some(PageCursor {
                offset: end,
                ..cursor
            }),
        })
    }

    async fn search_ena(
        &self,
        query: &RecordQuery,
        after: Option<&PageCursor>,
    ) -> Result<RecordPage> {
        if query.organism.trim().is_empty() {
            return Err(DownloadError("Enter an organism to search ENA.".to_string()).into());
        }
        let tax_id = match after.and_then(|cursor| cursor.tax_id) {
            Some(tax_id) => tax_id,
            None => self.ena_tax_id(&query.organism).await?,
        };
        let limit = after.map_or(ENA_PAGE, |cursor| cursor.offset).min(ENA_MAX);
        let terms = ena_terms(query, tax_id);
        let form = [("query", terms.clone()), ("limit", limit.to_string())];
        let (rows, count) = tokio::join!(
            self.ena_search(query.content, &form),
            self.ena_count(query.content, terms),
        );
        let Some(rows) = rows? else {
            return Err(DownloadError(
                "ENA could not run the search. Try fewer terms.".to_string(),
            )
            .into());
        };
        let records: Vec<DownloadRecord> = if query.content == DownloadContent::Coding {
            let records = self.coding_records(&rows).await?;
            records.into_iter().map(|(_, record)| record).collect()
        } else {
            ena_records(&rows, query.content)
        };
        let found = rows.len() as u64;
        let has_all = found < limit;
        Ok(RecordPage {
            total: if has_all {
                records.len() as u64
            } else {
                count.max(found)
            },
            records,
            missing: Vec::new(),
            next: (!has_all && limit < ENA_MAX).then(|| PageCursor {
                offset: (limit + ENA_PAGE).min(ENA_MAX),
                tax_id: Some(tax_id),
                ..Default::default()
            }),
        })
    }

    /// The number of matches, or zero when ENA does not answer. A failed count
    /// must not fail the search.
    async fn ena_count(&self, content: DownloadContent, terms: String) -> u64 {
        let form = [
            ("result".to_string(), ena_result(content).to_string()),
            ("query".to_string(), terms),
            ("format".to_string(), "json".to_string()),
        ];
        let Ok(url) = Url::parse(&format!("{}/count", self.endpoints.ena_portal)) else {
            return 0;
        };
        match self.read(&url, Some(&form)).await {
            Ok((200, body)) => parse_json(&body)
                .ok()
                .and_then(|json| number(json.as_object()?, "count"))
                .unwrap_or(0),
            _ => 0,
        }
    }

    async fn ena_tax_id(&self, organism: &str) -> Result<u64> {
        if let Ok(tax_id) = organism.trim().parse() {
            return Ok(tax_id);
        }
        let name = clean_term(organism);
        let taxa = self.ena_taxa("any-name", &name, None).await?;
        taxa.first()
            .and_then(|taxon| number(taxon, "taxId"))
            .ok_or_else(|| DownloadError(format!("No organism is named \"{name}\".")).into())
    }

    async fn ena_taxa(&self, endpoint: &str, name: &str, limit: Option<usize>) -> Result<Vec<Row>> {
        let mut url = Url::parse(&self.endpoints.ena_taxonomy)?;
        url.path_segments_mut()
            .map_err(|()| anyhow::anyhow!("Invalid taxonomy address"))?
            // A slash would start another path segment.
            .extend([endpoint, name.replace('/', " ").trim()]);
        if let Some(limit) = limit {
            url.query_pairs_mut()
                .append_pair("limit", &limit.to_string());
        }
        let (status, body) = self.read(&url, None).await?;
        Ok(ena_rows(status, &body)?.unwrap_or_default())
    }

    async fn suggest_ena(&self, name: &str) -> Result<Vec<String>> {
        // The suggestions can leave out the exact match, such as a species under
        // its viruses, so that is looked up too.
        let (exact, similar) = tokio::join!(
            self.ena_taxa("any-name", name, None),
            self.ena_taxa("suggest-for-search", name, Some(SUGGESTIONS)),
        );
        Ok(exact?
            .iter()
            .chain(&similar?)
            .map(|taxon| text(taxon, "scientificName"))
            .collect())
    }

    async fn suggest_genbank(&self, name: &str) -> Result<Vec<String>> {
        let form = [
            ("db", "taxonomy".to_string()),
            ("term", format!("{name}*[All Names]")),
            ("retmax", SUGGESTIONS.to_string()),
        ];
        let json = self
            .genbank_json(&self.endpoints.genbank_esearch, &form)
            .await?;
        let ids: Vec<&str> = search_result(&json)?
            .get("idlist")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let form = [("db", "taxonomy".to_string()), ("id", ids.join(","))];
        let taxa = self.genbank_summaries(&form).await?;
        Ok(taxa
            .iter()
            .map(|taxon| text(taxon, "scientificname"))
            .collect())
    }
}

/// The copy of an assembly that NCBI lists.
fn listed_assembly(summary: &Row) -> Option<DownloadRecord> {
    let listed = text(summary, "assemblyaccession");
    assembly_copies(summary)
        .into_iter()
        .find(|record| accession_matches(&listed, &record.accession))
}

/// The E-utilities search term of `query`.
fn genbank_term(query: &RecordQuery) -> Result<String> {
    let organism = clean_term(&query.organism);
    let gene = clean_term(&query.gene);
    let keyword = clean_term(&query.keyword);
    if organism.is_empty() && gene.is_empty() && keyword.is_empty() {
        return Err(DownloadError("Enter an organism, gene, or keyword.".to_string()).into());
    }
    let is_assembly = query.content == DownloadContent::Assembly;
    let mut terms = Vec::new();
    if !organism.is_empty() {
        terms.push(format!("\"{organism}\"[Organism]"));
    }
    if !gene.is_empty() && !is_assembly {
        terms.push(format!("\"{gene}\"[Gene]"));
    }
    if !keyword.is_empty() {
        let field = if is_assembly { "All Fields" } else { "Title" };
        terms.push(format!("\"{keyword}\"[{field}]"));
    }
    if query.content == DownloadContent::Coding {
        terms.push("cds[Feature key]".to_string());
    }
    if !is_assembly && (query.min_length.is_some() || query.max_length.is_some()) {
        terms.push(format!(
            "{}:{}[SLEN]",
            query.min_length.unwrap_or(1),
            query.max_length.unwrap_or(999_999_999)
        ));
    }
    match (query.content, query.refseq_only) {
        (DownloadContent::Assembly, true) => terms.push("latest_refseq[filter]".to_string()),
        (DownloadContent::Assembly, false) => terms.push("latest[filter]".to_string()),
        (DownloadContent::Protein, true) => terms.push("refseq[filter]".to_string()),
        (_, true) => terms.push("srcdb_refseq[PROP]".to_string()),
        (_, false) => {}
    }
    Ok(terms.join(" AND "))
}

/// The Portal query of `query` for the taxon `tax_id` and those below it.
fn ena_terms(query: &RecordQuery, tax_id: u64) -> String {
    let gene = clean_term(&query.gene);
    let keyword = clean_term(&query.keyword);
    let mut terms = vec![format!("tax_tree({tax_id})")];
    if !gene.is_empty() {
        match query.content {
            DownloadContent::Coding => terms.push(format!("gene=\"{gene}\"")),
            // Sequence records have no gene field.
            DownloadContent::Nucleotide => terms.push(format!("description=\"{gene}\"")),
            _ => {}
        }
    }
    if !keyword.is_empty() {
        let field = match query.content {
            DownloadContent::Reads => "experiment_title",
            DownloadContent::Assembly => "assembly_title",
            _ => "description",
        };
        // A plain phrase is a text search. With wildcards ENA is many times
        // slower and finds nothing for phrases.
        terms.push(format!("{field}=\"{keyword}\""));
    }
    if query.content != DownloadContent::Reads {
        if let Some(length) = query.min_length {
            terms.push(format!("base_count>={length}"));
        }
        if let Some(length) = query.max_length {
            terms.push(format!("base_count<={length}"));
        }
    }
    terms.join(" AND ")
}

/// `value` without the characters that have meaning in a search query.
fn clean_term(value: &str) -> String {
    SYNTAX_RE.replace_all(value, " ").trim().to_string()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::core::download::test_server::{Requests, TestServer};
    use crate::core::download::types::DownloadConfig;

    /// A finder whose archives answer with `reply`, given each request.
    async fn finder(
        reply: impl Fn(&str) -> (u16, String) + Send + Sync + 'static,
    ) -> (RecordFinder, Requests) {
        let server = TestServer::start(reply).await;
        let config = DownloadConfig {
            ncbi_api_key: Some("secret".to_string()),
            ..Default::default()
        };
        let finder = RecordFinder::with_client(server.client(), config, server.endpoints());
        (finder, server.requests)
    }

    fn query(content: DownloadContent, organism: &str) -> RecordQuery {
        RecordQuery {
            organism: organism.to_string(),
            ..RecordQuery::new(content)
        }
    }

    fn strings(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    #[test]
    fn test_genbank_terms() {
        let coding = RecordQuery {
            gene: "CYTB\"] OR all[filter".to_string(),
            min_length: Some(1000),
            refseq_only: true,
            ..query(DownloadContent::Coding, "Rattus")
        };
        assert_eq!(
            genbank_term(&coding).unwrap(),
            "\"Rattus\"[Organism] AND \"CYTB OR all filter\"[Gene] AND cds[Feature key] AND \
             1000:999999999[SLEN] AND srcdb_refseq[PROP]"
        );
        let assembly = RecordQuery {
            refseq_only: true,
            ..query(DownloadContent::Assembly, "Mus")
        };
        assert_eq!(
            genbank_term(&assembly).unwrap(),
            "\"Mus\"[Organism] AND latest_refseq[filter]"
        );
        assert!(genbank_term(&query(DownloadContent::Coding, " ")).is_err());
    }

    #[test]
    fn test_ena_terms_have_no_wildcards() {
        let coding = RecordQuery {
            gene: "cytb*".to_string(),
            keyword: "mitochondrion".to_string(),
            max_length: Some(2000),
            ..query(DownloadContent::Coding, "Mus")
        };
        assert_eq!(
            ena_terms(&coding, 10088),
            "tax_tree(10088) AND gene=\"cytb\" AND description=\"mitochondrion\" AND \
             base_count<=2000"
        );
    }

    #[tokio::test]
    async fn test_genbank_pages_keep_the_total() {
        let (finder, requests) = finder(|request| {
            let body = if request.starts_with("POST /esearch") {
                json!({"esearchresult": {"count": "120", "webenv": "W", "querykey": "1"}})
            } else {
                let start = request.split("retstart=").nth(1).unwrap();
                let start = start.split('&').next().unwrap();
                json!({"result": {"uids": ["1"], "1": {
                    "accessionversion": format!("U{start}.1"), "organism": "Mus", "slen": 5028
                }}})
            };
            (200, body.to_string())
        })
        .await;
        let query = query(DownloadContent::Nucleotide, "Mus");
        let source = DatabaseSource::GenBank;
        let first = finder.search(source, &query, None).await.unwrap();
        let second = finder.search(source, &query, first.next.as_ref()).await;
        let second = second.unwrap();
        let third = finder.search(source, &query, second.next.as_ref()).await;
        let third = third.unwrap();
        assert_eq!([first.total, second.total, third.total], [120; 3]);
        assert_eq!(second.records[0].accession, "U50.1");
        assert!(third.next.is_none());
        let requests = requests.lock().unwrap();
        assert_eq!(requests.len(), 4);
        assert!(requests.iter().all(|r| r.contains("api_key=secret")));
    }

    #[tokio::test]
    async fn test_ena_raises_the_limit_and_keeps_the_taxon() {
        let (finder, requests) = finder(|request| {
            if request.starts_with("GET /taxonomy") {
                return (200, r#"[{"taxId": "10088"}]"#.to_string());
            }
            if request.starts_with("POST /portal/count") {
                return (200, r#"{"count": "9000"}"#.to_string());
            }
            let rows: Vec<Value> = (0..100)
                .map(|i| json!({"accession": format!("AB{i:06}"), "sequence_version": "1"}))
                .collect();
            (200, Value::Array(rows).to_string())
        })
        .await;
        let query = query(DownloadContent::Nucleotide, "Mus");
        let source = DatabaseSource::Ena;
        let first = finder.search(source, &query, None).await.unwrap();
        assert_eq!(first.total, 9000);
        assert_eq!(first.next.as_ref().unwrap().offset, 200);
        // Fewer rows than the limit means that this is the last page.
        let last = finder.search(source, &query, first.next.as_ref()).await;
        let last = last.unwrap();
        assert_eq!((last.total, last.next), (100, None));
        let requests = requests.lock().unwrap();
        let taxa = requests.iter().filter(|r| r.contains("/taxonomy/"));
        assert_eq!(taxa.count(), 1);
    }

    #[tokio::test]
    async fn test_ena_search_needs_a_known_organism() {
        let (finder, _) = finder(|_| (404, String::new())).await;
        for organism in ["", "Nonexistens"] {
            let query = query(DownloadContent::Reads, organism);
            let page = finder.search(DatabaseSource::Ena, &query, None).await;
            assert!(page.is_err());
        }
    }

    #[tokio::test]
    async fn test_one_rejected_accession_does_not_hide_the_others() {
        let (finder, _) = finder(|request| {
            if request.contains("XX000000") {
                return (400, String::new());
            }
            let rows: Vec<Value> = ["AB000001", "AB000002", "AB000003"]
                .iter()
                .filter(|id| request.contains(**id))
                .map(|id| json!({"accession": id, "sequence_version": "1"}))
                .collect();
            (200, Value::Array(rows).to_string())
        })
        .await;
        let accessions = strings(&["AB000001", "XX000000", "AB000002", "AB000003", "bad id"]);
        let content = DownloadContent::Nucleotide;
        let page = finder
            .look_up(DatabaseSource::Ena, content, &accessions)
            .await
            .unwrap();
        assert_eq!(page.records.len(), 3);
        assert_eq!(page.missing, ["XX000000", "bad id"]);
    }

    #[tokio::test]
    async fn test_coding_records_take_the_organism_of_their_parent() {
        let (finder, _) = finder(|request| {
            let body = if request.contains("result=coding") {
                json!([{"accession": "AAA98665", "sequence_version": "1",
                    "parent_accession": "U49845", "scientific_name": "", "codon_start": "3"}])
            } else {
                json!([{"accession": "U49845", "scientific_name": "Saccharomyces cerevisiae"}])
            };
            (200, body.to_string())
        })
        .await;
        let content = DownloadContent::Coding;
        let page = finder
            .look_up(DatabaseSource::Ena, content, &strings(&["u49845.1"]))
            .await
            .unwrap();
        assert!(page.missing.is_empty());
        let record = &page.records[0];
        assert_eq!(record.accession, "AAA98665.1");
        assert_eq!(record.organism, "Saccharomyces cerevisiae");
        assert_eq!(record.codon_start, 3);
    }

    #[tokio::test]
    async fn test_suggestions_start_with_the_exact_name() {
        let (finder, _) = finder(|request| {
            let body = if request.contains("/any-name/Mus%20musculus") {
                json!([{"scientificName": "Mus musculus"}])
            } else {
                json!([{"scientificName": "Mus musculus virus"}, {"scientificName": "Mus musculus"}])
            };
            (200, body.to_string())
        })
        .await;
        let names = finder
            .suggest_organisms(DatabaseSource::Ena, "Mus musculus")
            .await
            .unwrap();
        assert_eq!(names, ["Mus musculus", "Mus musculus virus"]);
    }
}
