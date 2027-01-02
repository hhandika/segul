//! Finds GenBank and ENA records by accession or by search terms.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock};

use anyhow::Result;
use regex::Regex;
use reqwest::Url;
use serde_json::{Map, Value};
use tokio::task::JoinSet;

use super::client::{ArchiveClient, CancelSignal};
use super::job::Endpoints;
use super::types::{
    DatabaseSource, DownloadConfig, DownloadContent, DownloadError, DownloadRecord, RemoteFile,
    accession_matches, base_accession,
};

mod search;

const GENBANK_BATCH: usize = 200;
const ENA_BATCH: usize = 50;
// A study or genome can list thousands of records.
const ENA_LIMIT: &str = "5000";

static RUN_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[DES]RR\d+$").expect("Valid run regex"));
// INSDC accessions have no underscore, unlike RefSeq.
static ENA_SEQUENCE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Z]{1,6}\d{5,}$").expect("Valid sequence regex"));
static ENA_ASSEMBLY_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^GCA_\d{9}$").expect("Valid assembly regex"));
static TOTAL_LENGTH_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"category="total_length" sequence_tag="all">(\d+)<"#).expect("Valid length regex")
});

static ACCESSION_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[A-Za-z0-9_]{3,30}(\.\d{1,4})?$").expect("Valid accession regex")
});

type Row = Map<String, Value>;

/// Terms of a record search. Empty terms are left out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordQuery {
    pub content: DownloadContent,
    /// Scientific name, or a taxon ID in ENA.
    pub organism: String,
    pub gene: String,
    pub keyword: String,
    pub min_length: Option<u64>,
    pub max_length: Option<u64>,
    /// Keeps only RefSeq records of GenBank.
    pub refseq_only: bool,
}

impl RecordQuery {
    /// A query for `content` without any terms.
    pub fn new(content: DownloadContent) -> Self {
        Self {
            content,
            organism: String::new(),
            gene: String::new(),
            keyword: String::new(),
            min_length: None,
            max_length: None,
            refseq_only: false,
        }
    }
}

/// Records found by a search or a lookup.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RecordPage {
    pub records: Vec<DownloadRecord>,
    /// Number of matches, which can exceed the number of records.
    pub total: u64,
    /// Accessions without a match, as they were requested.
    pub missing: Vec<String>,
    /// Where the next page starts, unless this is the last one.
    pub next: Option<PageCursor>,
}

/// Position of the next page of a search.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PageCursor {
    pub offset: u64,
    /// Number of matches of the search.
    pub total: u64,
    /// NCBI history session of the search.
    pub web_env: Option<String>,
    pub query_key: Option<String>,
    /// ENA taxon ID of the organism.
    pub tax_id: Option<u64>,
}

/// Finds records in GenBank and ENA to download with
/// [`DownloadJob`](super::job::DownloadJob).
#[derive(Clone)]
pub struct RecordFinder {
    client: Arc<ArchiveClient>,
    config: DownloadConfig,
    endpoints: Endpoints,
    cancel: CancelSignal,
}

impl RecordFinder {
    pub fn new(config: DownloadConfig) -> Result<Self> {
        let client = ArchiveClient::with_profile(config.ncbi_key().is_some(), config.concurrency)?;
        Ok(Self::with_client(
            Arc::new(client),
            config,
            Endpoints::default(),
        ))
    }

    pub(super) fn with_client(
        client: Arc<ArchiveClient>,
        config: DownloadConfig,
        endpoints: Endpoints,
    ) -> Self {
        Self {
            client,
            config,
            endpoints,
            cancel: CancelSignal::new(),
        }
    }

    /// Stop requests when `cancel` is set. Copies share the request limits of
    /// the archives, so make one finder and give each request its own signal.
    pub fn with_cancel(&self, cancel: CancelSignal) -> Self {
        Self {
            cancel,
            ..self.clone()
        }
    }

    /// Finds `accessions`, keeping their order and leaving out repeats.
    ///
    /// Studies, samples, and experiments give all their runs. A version is
    /// optional, but must match when given.
    pub async fn look_up(
        &self,
        source: DatabaseSource,
        content: DownloadContent,
        accessions: &[String],
    ) -> Result<RecordPage> {
        // Checking here also keeps query syntax out of the requests.
        let mut seen = HashSet::new();
        let valid: Vec<String> = accessions
            .iter()
            .filter(|accession| is_accession(accession))
            .map(|accession| accession.to_uppercase())
            .filter(|accession| seen.insert(accession.clone()))
            .collect();
        let requests = split_requests(source, content, &valid)?;
        let mut tasks = JoinSet::new();
        for (idx, request) in requests.into_iter().enumerate() {
            let finder = self.clone();
            tasks.spawn(async move { (idx, finder.fetch(content, request).await) });
        }
        let mut results = Vec::with_capacity(tasks.len());
        while let Some(joined) = tasks.join_next().await {
            let (idx, matches) = joined?;
            results.push((idx, matches?));
        }
        results.sort_by_key(|(idx, _)| *idx);
        Ok(collect_matches(
            accessions,
            results.into_iter().flat_map(|(_, matches)| matches),
        ))
    }

    async fn fetch(&self, content: DownloadContent, request: Request) -> Result<Vec<Match>> {
        match request {
            Request::GenBankSequences(batch) => self.genbank_sequences(content, &batch).await,
            Request::GenBankAssemblies(batch) => self.genbank_assemblies(&batch).await,
            Request::EnaRuns(batch) => {
                let rows = self.ena_accessions(content, &batch).await?;
                Ok(match_accessions(&batch, ena_records(&rows, content)))
            }
            Request::EnaStudy(accession) => {
                let rows = self.ena_study_runs(&accession).await?;
                Ok(ena_records(&rows, content)
                    .into_iter()
                    .map(|record| (accession.clone(), record))
                    .collect())
            }
            Request::EnaRecords(batch) => {
                let rows = self.ena_accessions(content, &batch).await?;
                Ok(match_accessions(&batch, ena_records(&rows, content)))
            }
            Request::EnaCoding(batch) => self.ena_coding(&batch).await,
        }
    }

    async fn genbank_sequences(
        &self,
        content: DownloadContent,
        batch: &[String],
    ) -> Result<Vec<Match>> {
        let form = [
            ("db", genbank_database(content).to_string()),
            ("id", batch.join(",")),
        ];
        let summaries = self.genbank_summaries(&form).await?;
        Ok(match_accessions(
            batch,
            genbank_records(&summaries, content),
        ))
    }

    async fn genbank_assemblies(&self, batch: &[String]) -> Result<Vec<Match>> {
        let term = batch
            .iter()
            .map(|accession| format!("{accession}[Assembly Accession]"))
            .collect::<Vec<_>>()
            .join(" OR ");
        let form = [
            ("db", "assembly".to_string()),
            ("term", term),
            ("retmax", (batch.len() * 5).max(50).to_string()),
        ];
        let json = self
            .genbank_json(&self.endpoints.genbank_esearch, &form)
            .await?;
        let Some(ids) = search_result(&json)?
            .get("idlist")
            .and_then(Value::as_array)
        else {
            return Ok(Vec::new());
        };
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let ids = ids.iter().filter_map(Value::as_str).collect::<Vec<_>>();
        let form = [("db", "assembly".to_string()), ("id", ids.join(","))];
        let summaries = self.genbank_summaries(&form).await?;
        let records = summaries.iter().flat_map(assembly_copies).collect();
        Ok(match_accessions(batch, records))
    }

    async fn genbank_summaries(&self, form: &[(&str, String)]) -> Result<Vec<Row>> {
        let json = self
            .genbank_json(&self.endpoints.genbank_esummary, form)
            .await?;
        parse_summaries(&json)
    }

    async fn genbank_json(&self, url: &str, form: &[(&str, String)]) -> Result<Value> {
        let mut form: Vec<(String, String)> = form
            .iter()
            .map(|(name, value)| (name.to_string(), value.clone()))
            .collect();
        form.push(("retmode".to_string(), "json".to_string()));
        form.extend(self.config.ncbi_identity());
        let (status, body) = self.read(&Url::parse(url)?, Some(&form)).await?;
        if status != 200 {
            return Err(unavailable(DatabaseSource::GenBank, status));
        }
        parse_json(&body)
    }

    /// Rows of `accessions`. ENA rejects a whole request for one bad
    /// accession, so rejected batches are split to find it.
    async fn ena_accessions(
        &self,
        content: DownloadContent,
        accessions: &[String],
    ) -> Result<Vec<Row>> {
        let mut queue = vec![accessions.to_vec()];
        let mut rows = Vec::new();
        while let Some(batch) = queue.pop() {
            let ids: Vec<String> = batch.iter().map(|a| base_accession(a)).collect();
            let form = [
                ("includeAccessions", ids.join(",")),
                ("limit", ENA_LIMIT.to_string()),
            ];
            match self.ena_search(content, &form).await? {
                Some(found) => rows.extend(found),
                None if batch.len() > 1 => {
                    let (left, right) = batch.split_at(batch.len() / 2);
                    queue.push(right.to_vec());
                    queue.push(left.to_vec());
                }
                None => {}
            }
        }
        Ok(rows)
    }

    /// Runs of a study, sample, or experiment.
    async fn ena_study_runs(&self, accession: &str) -> Result<Vec<Row>> {
        let mut url = Url::parse(&format!("{}/filereport", self.endpoints.ena_portal))?;
        url.query_pairs_mut()
            .append_pair("accession", accession)
            .append_pair("result", "read_run")
            .append_pair("fields", ena_fields(DownloadContent::Reads))
            .append_pair("format", "json")
            .append_pair("limit", "0");
        let (status, body) = self.read(&url, None).await?;
        Ok(ena_rows(status, &body)?.unwrap_or_default())
    }

    /// A protein ID names one coding sequence, and a nucleotide accession names
    /// all the coding sequences in it.
    async fn ena_coding(&self, batch: &[String]) -> Result<Vec<Match>> {
        let content = DownloadContent::Coding;
        let query = batch
            .iter()
            .map(|accession| base_accession(accession))
            .map(|id| format!(r#"accession="{id}" OR parent_accession="{id}""#))
            .collect::<Vec<_>>()
            .join(" OR ");
        let rows = self
            .ena_search(
                content,
                &[("query", query), ("limit", ENA_LIMIT.to_string())],
            )
            .await?
            .unwrap_or_default();
        let mut matches = Vec::new();
        for (parent, record) in self.coding_records(&rows).await? {
            for accession in batch {
                if accession_matches(accession, &record.accession)
                    || base_accession(accession) == parent
                {
                    matches.push((accession.clone(), record.clone()));
                }
            }
        }
        Ok(matches)
    }

    /// Coding sequences with the accession of their parent record, which has
    /// the organism when they lack it.
    async fn coding_records(&self, rows: &[Row]) -> Result<Vec<Match>> {
        let organisms = self.parent_organisms(rows).await?;
        Ok(rows
            .iter()
            .flat_map(|row| {
                let parent = base_accession(&text(row, "parent_accession"));
                ena_records(std::slice::from_ref(row), DownloadContent::Coding)
                    .into_iter()
                    .map(move |record| (parent.clone(), record))
            })
            .map(|(parent, mut record)| {
                if record.organism.is_empty() {
                    record.organism = organisms.get(&parent).cloned().unwrap_or_default();
                }
                (parent, record)
            })
            .collect())
    }

    /// Organisms of the parent records of coding sequences that lack one.
    async fn parent_organisms(&self, rows: &[Row]) -> Result<HashMap<String, String>> {
        let parents: HashSet<String> = rows
            .iter()
            .filter(|row| text(row, "scientific_name").is_empty())
            .map(|row| base_accession(&text(row, "parent_accession")))
            .filter(|parent| ENA_SEQUENCE_RE.is_match(parent))
            .collect();
        let parents: Vec<String> = parents.into_iter().collect();
        let mut organisms = HashMap::new();
        for batch in parents.chunks(ENA_BATCH) {
            for row in self
                .ena_accessions(DownloadContent::Nucleotide, batch)
                .await?
            {
                organisms.insert(
                    base_accession(&text(&row, "accession")),
                    text(&row, "scientific_name"),
                );
            }
        }
        Ok(organisms)
    }

    /// Rows of a Portal search, or `None` when ENA rejects the request.
    async fn ena_search(
        &self,
        content: DownloadContent,
        terms: &[(&str, String)],
    ) -> Result<Option<Vec<Row>>> {
        let url = Url::parse(&format!("{}/search", self.endpoints.ena_portal))?;
        let form: Vec<(String, String)> = [
            ("result", ena_result(content).to_string()),
            ("fields", ena_fields(content).to_string()),
            ("format", "json".to_string()),
        ]
        .iter()
        .chain(terms)
        .map(|(name, value)| (name.to_string(), value.clone()))
        .collect();
        let (status, body) = self.read(&url, Some(&form)).await?;
        ena_rows(status, &body)
    }

    async fn read(&self, url: &Url, form: Option<&[(String, String)]>) -> Result<(u16, String)> {
        self.client
            .read_text(url, form, &self.cancel, &|_, _| {})
            .await
    }
}

/// A requested accession and a record it stands for.
type Match = (String, DownloadRecord);

/// Accessions that one request can look up.
#[derive(Debug, PartialEq, Eq)]
enum Request {
    GenBankSequences(Vec<String>),
    GenBankAssemblies(Vec<String>),
    EnaRuns(Vec<String>),
    EnaStudy(String),
    EnaRecords(Vec<String>),
    EnaCoding(Vec<String>),
}

fn split_requests(
    source: DatabaseSource,
    content: DownloadContent,
    accessions: &[String],
) -> Result<Vec<Request>> {
    let batches = |accessions: &[String], size: usize, request: fn(Vec<String>) -> Request| {
        accessions
            .chunks(size)
            .map(|chunk| request(chunk.to_vec()))
            .collect::<Vec<_>>()
    };
    let requests = match (source, content) {
        (
            DatabaseSource::Ucsc
            | DatabaseSource::Zenodo
            | DatabaseSource::Figshare
            | DatabaseSource::OpenTree,
            _,
        )
        | (
            _,
            DownloadContent::Maf
            | DownloadContent::GeneAlignment
            | DownloadContent::Bed
            | DownloadContent::Tree
            | DownloadContent::Dataset,
        ) => {
            return Err(DownloadError(format!("{} has no accessions.", source.label())).into());
        }
        (DatabaseSource::GenBank, DownloadContent::Reads) => {
            return Err(DownloadError("GenBank has no FASTQ files. Use ENA.".to_string()).into());
        }
        (DatabaseSource::Ena, DownloadContent::Protein) => {
            return Err(DownloadError("ENA has no proteins. Use GenBank.".to_string()).into());
        }
        (DatabaseSource::GenBank, DownloadContent::Assembly) => {
            batches(accessions, GENBANK_BATCH, Request::GenBankAssemblies)
        }
        (DatabaseSource::GenBank, _) => {
            batches(accessions, GENBANK_BATCH, Request::GenBankSequences)
        }
        (DatabaseSource::Ena, DownloadContent::Reads) => {
            let (runs, studies): (Vec<String>, Vec<String>) = accessions
                .iter()
                .cloned()
                .partition(|accession| RUN_RE.is_match(accession));
            let mut requests = batches(&runs, ENA_BATCH, Request::EnaRuns);
            requests.extend(studies.into_iter().map(Request::EnaStudy));
            requests
        }
        (DatabaseSource::Ena, DownloadContent::Coding) => {
            batches(accessions, ENA_BATCH, Request::EnaCoding)
        }
        (DatabaseSource::Ena, _) => {
            // ENA rejects accessions of another kind, so they count as missing.
            let kind = if content == DownloadContent::Assembly {
                &ENA_ASSEMBLY_RE
            } else {
                &ENA_SEQUENCE_RE
            };
            let valid: Vec<String> = accessions
                .iter()
                .filter(|accession| kind.is_match(&base_accession(accession)))
                .cloned()
                .collect();
            batches(&valid, ENA_BATCH, Request::EnaRecords)
        }
    };
    Ok(requests)
}

fn match_accessions(batch: &[String], records: Vec<DownloadRecord>) -> Vec<Match> {
    records
        .into_iter()
        .flat_map(|record| {
            batch
                .iter()
                .filter(|accession| accession_matches(accession, &record.accession))
                .map(|accession| (accession.clone(), record.clone()))
                .collect::<Vec<_>>()
        })
        .collect()
}

/// Orders matches as requested. Versions of one record count as repeats.
fn collect_matches(accessions: &[String], matches: impl Iterator<Item = Match>) -> RecordPage {
    let mut found: HashMap<String, Vec<DownloadRecord>> = HashMap::new();
    for (accession, record) in matches {
        found
            .entry(accession.to_uppercase())
            .or_default()
            .push(record);
    }
    let mut result = RecordPage::default();
    let mut keys = HashSet::new();
    let mut seen = HashSet::new();
    for accession in accessions {
        if !seen.insert(accession.to_uppercase()) {
            continue;
        }
        match found.remove(&accession.to_uppercase()) {
            Some(records) => result
                .records
                .extend(records.into_iter().filter(|r| keys.insert(r.key()))),
            None => result.missing.push(accession.clone()),
        }
    }
    result.total = result.records.len() as u64;
    result
}

fn is_accession(accession: &str) -> bool {
    ACCESSION_RE.is_match(accession) && accession.bytes().any(|b| b.is_ascii_digit())
}

fn genbank_database(content: DownloadContent) -> &'static str {
    match content {
        DownloadContent::Protein => "protein",
        DownloadContent::Assembly => "assembly",
        _ => "nuccore",
    }
}

fn genbank_records(summaries: &[Row], content: DownloadContent) -> Vec<DownloadRecord> {
    summaries
        .iter()
        .filter(|summary| !text(summary, "accessionversion").is_empty())
        .map(|summary| DownloadRecord {
            source: DatabaseSource::GenBank,
            content,
            accession: text(summary, "accessionversion"),
            organism: text(summary, "organism"),
            title: text(summary, "title"),
            length: number(summary, "slen"),
            codon_start: 1,
            citation: Default::default(),
            gene: String::new(),
            files: Vec::new(),
        })
        .collect()
}

/// Reads an ESearch answer.
fn search_result(json: &Value) -> Result<&Row> {
    json["esearchresult"]
        .as_object()
        .filter(|result| !result.contains_key("ERROR"))
        .ok_or_else(|| {
            DownloadError("GenBank could not run the search. Try again.".to_string()).into()
        })
}

/// Reads the summaries of an ESummary answer. Accessions that NCBI lacks have
/// no summary.
fn parse_summaries(json: &Value) -> Result<Vec<Row>> {
    let Some(result) = json["result"].as_object() else {
        return Err(
            DownloadError("GenBank did not return the records. Search again.".to_string()).into(),
        );
    };
    let ids = result.get("uids").and_then(Value::as_array);
    Ok(ids
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter_map(|id| result.get(id).and_then(Value::as_object))
        .cloned()
        .collect())
}

/// The GenBank and RefSeq copies of an assembly.
fn assembly_copies(summary: &Row) -> Vec<DownloadRecord> {
    let mut accessions = vec![text(summary, "assemblyaccession")];
    if let Some(synonym) = summary.get("synonym").and_then(Value::as_object) {
        accessions.push(text(synonym, "genbank"));
        accessions.push(text(synonym, "refseq"));
    }
    accessions.retain(|accession| !accession.is_empty());
    accessions.sort();
    accessions.dedup();
    accessions
        .into_iter()
        .map(|accession| DownloadRecord {
            source: DatabaseSource::GenBank,
            content: DownloadContent::Assembly,
            organism: text(summary, "speciesname"),
            title: join_text(summary, &["assemblyname", "assemblystatus"]),
            length: TOTAL_LENGTH_RE
                .captures(&text(summary, "meta"))
                .and_then(|found| found[1].parse().ok()),
            codon_start: 1,
            citation: Default::default(),
            gene: String::new(),
            files: assembly_file(summary, &accession).into_iter().collect(),
            accession,
        })
        .collect()
}

fn assembly_file(summary: &Row, accession: &str) -> Option<RemoteFile> {
    let folder = text(
        summary,
        if accession.starts_with("GCF_") {
            "ftppath_refseq"
        } else {
            "ftppath_genbank"
        },
    );
    if !folder.contains(accession) {
        return None;
    }
    let folder = https_url(&folder);
    let folder = folder.trim_end_matches('/');
    let name = folder.rsplit('/').next()?;
    Some(RemoteFile {
        name: None,
        url: format!("{folder}/{name}_genomic.fna.gz"),
        bytes: None,
        md5: None,
    })
}

fn ena_result(content: DownloadContent) -> &'static str {
    match content {
        DownloadContent::Reads => "read_run",
        DownloadContent::Assembly => "assembly",
        DownloadContent::Coding => "coding",
        _ => "sequence",
    }
}

fn ena_fields(content: DownloadContent) -> &'static str {
    match content {
        DownloadContent::Reads => {
            "run_accession,scientific_name,experiment_title,library_layout,library_strategy,\
             fastq_ftp,fastq_bytes,fastq_md5"
        }
        DownloadContent::Assembly => {
            "accession,version,assembly_name,assembly_level,scientific_name,base_count"
        }
        DownloadContent::Coding => {
            "accession,parent_accession,sequence_version,description,scientific_name,base_count,\
             gene,codon_start"
        }
        _ => "accession,sequence_version,description,scientific_name,base_count",
    }
}

fn ena_records(rows: &[Row], content: DownloadContent) -> Vec<DownloadRecord> {
    let (id_field, version_field, title_fields): (_, _, &[&str]) = match content {
        DownloadContent::Reads => (
            "run_accession",
            "",
            &["library_layout", "library_strategy", "experiment_title"],
        ),
        DownloadContent::Assembly => ("accession", "version", &["assembly_name", "assembly_level"]),
        _ => ("accession", "sequence_version", &["description"]),
    };
    let is_run = content == DownloadContent::Reads;
    // ENA lists each version of an assembly, but serves only the latest.
    let mut latest: HashMap<String, u64> = HashMap::new();
    if content == DownloadContent::Assembly {
        for row in rows {
            let version = number(row, version_field).unwrap_or(0);
            let known = latest.entry(text(row, id_field)).or_default();
            *known = version.max(*known);
        }
    }
    rows.iter()
        .filter(|row| {
            latest
                .get(&text(row, id_field))
                .is_none_or(|version| number(row, version_field).unwrap_or(0) == *version)
        })
        .filter(|row| !text(row, id_field).is_empty())
        .map(|row| {
            let id = text(row, id_field);
            let version = text(row, version_field);
            DownloadRecord {
                source: DatabaseSource::Ena,
                content,
                accession: if version.is_empty() || id.contains('.') {
                    id
                } else {
                    format!("{id}.{version}")
                },
                organism: text(row, "scientific_name"),
                title: join_text(row, title_fields),
                length: if is_run {
                    None
                } else {
                    number(row, "base_count")
                },
                codon_start: number(row, "codon_start").map_or(1, |start| start as u32),
                citation: Default::default(),
                gene: text(row, "gene"),
                files: if is_run { run_files(row) } else { Vec::new() },
            }
        })
        .collect()
}

/// The FASTQ files of a run. ENA separates files with semicolons, and lists none
/// for some runs.
fn run_files(row: &Row) -> Vec<RemoteFile> {
    let urls = text(row, "fastq_ftp");
    let sizes = text(row, "fastq_bytes");
    let sums = text(row, "fastq_md5");
    let urls: Vec<&str> = urls.split(';').collect();
    let sizes: Vec<&str> = sizes.split(';').collect();
    let sums: Vec<&str> = sums.split(';').collect();
    urls.iter()
        .enumerate()
        .filter(|(_, url)| !url.is_empty())
        .map(|(i, url)| RemoteFile {
            name: None,
            url: https_url(url),
            bytes: (sizes.len() == urls.len())
                .then(|| sizes[i].parse().ok())
                .flatten(),
            md5: (sums.len() == urls.len() && !sums[i].is_empty()).then(|| sums[i].to_string()),
        })
        .collect()
}

/// Rows of a Portal answer, or `None` when ENA rejected the request.
fn ena_rows(status: u16, body: &str) -> Result<Option<Vec<Row>>> {
    match status {
        200 if body.trim().is_empty() => Ok(Some(Vec::new())),
        200 => match parse_json(body)? {
            Value::Array(rows) => Ok(Some(
                rows.into_iter()
                    .filter_map(|row| match row {
                        Value::Object(row) => Some(row),
                        _ => None,
                    })
                    .collect(),
            )),
            _ => Err(DownloadError("ENA sent an unexpected answer.".to_string()).into()),
        },
        204 => Ok(Some(Vec::new())),
        400 | 404 => Ok(None),
        _ => Err(unavailable(DatabaseSource::Ena, status)),
    }
}

fn parse_json(body: &str) -> Result<Value> {
    // NCBI puts raw line breaks in some error messages.
    let clean = body.replace(['\r', '\n', '\t'], " ");
    serde_json::from_str(&clean).map_err(|_| {
        DownloadError("The database sent an unreadable answer. Try again later.".to_string()).into()
    })
}

fn unavailable(source: DatabaseSource, status: u16) -> anyhow::Error {
    DownloadError(format!(
        "{} is unavailable ({status}). Try again later.",
        source.label()
    ))
    .into()
}

/// Archives list FTP addresses, but serve the same paths over HTTPS.
fn https_url(address: &str) -> String {
    let address = address.trim();
    let path = address.split_once("://").map_or(address, |(_, path)| path);
    format!("https://{path}")
}

fn text(row: &Row, field: &str) -> String {
    match row.get(field) {
        Some(Value::String(value)) => value.trim().to_string(),
        Some(Value::Number(value)) => value.to_string(),
        _ => String::new(),
    }
}

fn join_text(row: &Row, fields: &[&str]) -> String {
    fields
        .iter()
        .map(|field| text(row, field))
        .filter(|value| !value.is_empty())
        .collect::<Vec<_>>()
        .join(" · ")
}

fn number(row: &Row, field: &str) -> Option<u64> {
    text(row, field).parse().ok()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn rows(value: Value) -> Vec<Row> {
        ena_rows(200, &value.to_string()).unwrap().unwrap()
    }

    fn strings(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    #[test]
    fn test_run_files() {
        let rows = rows(json!([
            {
                "run_accession": "SRR1", "scientific_name": "Mus musculus",
                "fastq_ftp": "ftp.sra.ebi.ac.uk/a_1.fastq.gz;ftp.sra.ebi.ac.uk/a_2.fastq.gz",
                "fastq_bytes": "10;20", "fastq_md5": "aa;bb"
            },
            {"run_accession": "SRR2", "fastq_ftp": "", "fastq_bytes": "", "fastq_md5": ""}
        ]));
        let records = ena_records(&rows, DownloadContent::Reads);
        assert_eq!(records.len(), 2);
        assert_eq!(
            records[0].files[1],
            RemoteFile {
                name: None,
                url: "https://ftp.sra.ebi.ac.uk/a_2.fastq.gz".to_string(),
                bytes: Some(20),
                md5: Some("bb".to_string()),
            }
        );
        assert!(records[1].files.is_empty());
    }

    #[test]
    fn test_ena_latest_assembly_version() {
        let rows = rows(json!([
            {"accession": "GCA_000146045", "version": "1", "base_count": "5"},
            {"accession": "GCA_000146045", "version": "2", "base_count": "12157105"}
        ]));
        let records = ena_records(&rows, DownloadContent::Assembly);
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].accession, "GCA_000146045.2");
        assert_eq!(records[0].length, Some(12_157_105));
    }

    #[test]
    fn test_genbank_summaries_skip_unknown_accessions() {
        let json = json!({
            "error": "Invalid uid ZZ999999 at position= 7",
            "result": {
                "uids": ["1293613"],
                "1293613": {"accessionversion": "U49845.1", "slen": 5028}
            }
        });
        let summaries = parse_summaries(&json).unwrap();
        assert_eq!(summaries.len(), 1);
        assert_eq!(number(&summaries[0], "slen"), Some(5028));
        assert!(parse_summaries(&json!({"error": "down"})).is_err());
    }

    #[test]
    fn test_assembly_copies_and_files() {
        let summary = json!({
            "assemblyaccession": "GCF_000146045.2",
            "synonym": {"genbank": "GCA_000146045.2", "refseq": "GCF_000146045.2"},
            "speciesname": "Saccharomyces cerevisiae",
            "ftppath_refseq": "ftp://ftp.ncbi.nlm.nih.gov/g/GCF_000146045.2_R64",
            "ftppath_genbank": "",
            "meta": r#"<Stat category="total_length" sequence_tag="all">12157105</Stat>"#
        });
        let records = assembly_copies(summary.as_object().unwrap());
        let matches = match_accessions(&strings(&["GCF_000146045"]), records);
        assert_eq!(matches.len(), 1);
        let record = &matches[0].1;
        assert_eq!(record.length, Some(12_157_105));
        assert_eq!(
            record.files[0].url,
            "https://ftp.ncbi.nlm.nih.gov/g/GCF_000146045.2_R64/GCF_000146045.2_R64_genomic.fna.gz"
        );
    }

    #[test]
    fn test_matches_keep_order_and_report_missing() {
        let record = |accession: &str| DownloadRecord {
            source: DatabaseSource::GenBank,
            content: DownloadContent::Nucleotide,
            accession: accession.to_string(),
            organism: String::new(),
            title: String::new(),
            length: None,
            codon_start: 1,
            citation: Default::default(),
            gene: String::new(),
            files: Vec::new(),
        };
        let requested = strings(&["B1", "a1", "C1", "A1", "A1.1"]);
        let matches = match_accessions(&requested, vec![record("A1.1"), record("B1.2")]);
        let found = collect_matches(&requested, matches.into_iter());
        let accessions: Vec<&str> = found.records.iter().map(|r| r.accession.as_str()).collect();
        assert_eq!(accessions, ["B1.2", "A1.1"]);
        assert_eq!(found.missing, ["C1"]);
    }

    #[test]
    fn test_split_requests() {
        let requests = split_requests(
            DatabaseSource::Ena,
            DownloadContent::Reads,
            &strings(&["SRR1", "PRJNA1", "ERR2"]),
        )
        .unwrap();
        assert_eq!(
            requests,
            [
                Request::EnaRuns(strings(&["SRR1", "ERR2"])),
                Request::EnaStudy("PRJNA1".to_string()),
            ]
        );
        // RefSeq records are not in ENA.
        let content = DownloadContent::Nucleotide;
        let requests =
            split_requests(DatabaseSource::Ena, content, &strings(&["NC_012920.1"])).unwrap();
        assert!(requests.is_empty());
        for (source, content) in [
            (DatabaseSource::GenBank, DownloadContent::Reads),
            (DatabaseSource::Ena, DownloadContent::Protein),
        ] {
            assert!(split_requests(source, content, &strings(&["A1"])).is_err());
        }
    }

    #[test]
    fn test_only_accessions_are_requested() {
        for valid in ["U49845.1", "NC_005089", "gca_000146045.2", "PRJNA1"] {
            assert!(is_accession(valid), "{valid}");
        }
        for invalid in ["nope", "A1", "U49845\" OR 1", "U49845,U1", "../U49845"] {
            assert!(!is_accession(invalid), "{invalid}");
        }
    }

    #[test]
    fn test_ena_status() {
        assert!(ena_rows(204, "").unwrap().unwrap().is_empty());
        assert!(ena_rows(400, "{}").unwrap().is_none());
        assert!(ena_rows(503, "").is_err());
        assert!(ena_rows(200, "<html>").is_err());
    }
}
