use std::fs;

use serde_json::json;
use tempfile::TempDir;

use super::super::test_server::TestServer;
use super::super::types::DownloadProgress;
use super::*;

/// MD5 of `data`, the content of every test file.
const DATA_MD5: &str = "8d777f385d3dfec8815d20f7496026dc";

struct Silent;

impl DownloadProgressReporter for Silent {
    fn on_progress(&self, _: DownloadProgress) {}
}

fn record(id: u64, access: &str, files: &[&str], relation: &str, md5: &str) -> Value {
    let files: Vec<Value> = files
        .iter()
        .map(|name| {
            json!({
                "key": name, "size": 4, "checksum": format!("md5:{md5}"),
                "links": { "self": format!("BASE/files/{name}/content") },
            })
        })
        .collect();
    json!({
        "id": id, "doi": format!("10.5281/zenodo.{id}"), "files": files,
        "metadata": {
            "title": "Shrew data", "doi": format!("10.5281/zenodo.{id}"),
            "publication_date": "2020-01-02", "access_right": access,
            "license": { "id": "cc-zero" },
            "creators": [{ "name": "Doe, A" }, { "name": "Roe, B" }],
            "related_identifiers": [{ "identifier": "10.1111/abc.1", "relation": relation }],
        },
    })
}

const MIXED: [&str; 6] = [
    "loci.nex",
    "best.tre",
    "a/reads.fq.gz",
    "best.tree",
    "notes.docx",
    "data.rar",
];

async fn start(md5: &'static str) -> TestServer {
    TestServer::start(move |request| {
        let line = request.lines().next().unwrap_or_default().to_string();
        let host = request
            .lines()
            .find_map(|line| {
                line.to_lowercase()
                    .strip_prefix("host: ")
                    .map(str::to_string)
            })
            .unwrap_or_default();
        let (status, body) = answer(&line, request, md5);
        (status, body.replace("BASE", &format!("http://{host}")))
    })
    .await
}

fn answer(line: &str, request: &str, md5: &str) -> (u16, String) {
    let open = record(11, "open", &MIXED, "isSupplementTo", md5);
    if line.contains("/files/") || line.contains(".tre?") || line.contains(".nh ") {
        (200, "data".to_string())
    } else if line.contains("/zenodo/records/11 ") {
        (200, open.to_string())
    } else if line.contains("/zenodo/records/12 ") {
        (200, record(12, "restricted", &[], "cites", md5).to_string())
    } else if line.contains("/zenodo/records?") {
        let citing = record(13, "open", &["other.tre"], "cites", md5);
        let none = record(14, "open", &["paper.pdf"], "isCitedBy", md5);
        let hits = json!({ "hits": { "total": 60, "hits": [open, citing, none] } });
        (200, hits.to_string())
    } else if line.contains("/figshare/articles/search") {
        (200, search_figshare(request).to_string())
    } else if line.contains("/figshare/articles/2001 ")
        || line.contains("/figshare/articles/2001/versions/2 ")
    {
        (200, figshare_record(2001, false, &MIXED, md5).to_string())
    } else if line.contains("/figshare/articles/2002 ") {
        (200, figshare_record(2002, true, &[], md5).to_string())
    } else if line.contains("/figshare/articles/2003 ") {
        let record = figshare_record(2003, false, &["paper.docx"], md5);
        (200, record.to_string())
    } else if line.contains("/database/") {
        let row = "1\tNM_1\tchr1\t-\t5\t95\t10\t90\t2\t5,40,\t20,95,\t0\tCytb\tcmpl\tcmpl\t0,0,\n";
        (200, row.to_string())
    } else if line.contains("/alignments/known") {
        let text = ">NM_1_mm39_1_1 4 0 0 chr1:1-4+\nACGT\n>NM_1_rn6_1_1 4 0 0 chr1:1-4+\nACGA\n";
        (200, text.to_string())
    } else if line.contains("/opentree/studies/find_studies") {
        (
            200,
            json!({ "matched_studies": [{ "ot:studyId": "pg_1" }] }).to_string(),
        )
    } else if line.contains("/opentree/studies/find_trees") {
        if request.contains("Nope") {
            return (404, "{}".to_string());
        }
        let study = |id: &str, year: u32| {
            json!({
                "ot:studyId": id, "ot:studyYear": year,
                "ot:studyPublicationReference": "Doe A. 2012. Shrews.",
                "ot:studyPublication": "http://dx.doi.org/10.1234/x",
                "ot:focalCladeOTTTaxonName": "Crocidura",
                "matched_trees": [
                    { "ot:treeId": "tree1", "@label": "MCC", "ot:branchLengthMode": "ot:time" },
                    { "ot:treeId": "../tree2", "@label": null },
                ],
            })
        };
        (
            200,
            json!({ "matched_studies": [study("pg_1", 2005), study("ot_2", 2012)] }).to_string(),
        )
    } else if line.contains("/opentree/tnrs/") {
        let names = json!([
            { "unique_name": "Crocidura" },
            { "unique_name": "Crocidium (genus in Animalia)" },
        ]);
        (200, names.to_string())
    } else if line.contains("/list/files?genome=mm39") {
        let file = |name: &str| json!({ "url": format!("goldenPath/mm39/{name}"), "sizeBytes": 4 });
        let files = json!({ "urlList": [
            file("multiz35way/mm39.35way.nh"),
            file("multiz35way/mm39.35way.commonNames.nh"),
            file("multiz35way/md5sum.txt"),
            file("multiz35way/maf/chr1.maf.gz"),
            file("phyloP35way/other.nh.gz"),
            file("database/refGene.txt.gz"),
            file("database/ncbiRefSeqCurated.txt.gz"),
            file("database/refGeneOther.txt.gz"),
            file("multiz35way/alignments/knownGene.exonNuc.fa.gz"),
            file("multiz35way/alignments/knownCanonical.exonAA.fa.gz"),
            file("multiz35way/alignments/knownCanonical.exonNuc.fa.gz"),
            file("multiz4way/alignments/knownGene.exonNuc.fa.gz"),
        ] });
        (200, files.to_string())
    } else if line.contains("md5sum.txt") {
        (200, format!("{md5}  mm39.35way.nh\n"))
    } else {
        (404, "{}".to_string())
    }
}

fn figshare_record(id: u64, is_embargoed: bool, files: &[&str], md5: &str) -> Value {
    let mut files: Vec<Value> = files
        .iter()
        .map(|name| {
            json!({
                "name": name, "size": 4, "is_link_only": false,
                "computed_md5": md5, "supplied_md5": "",
                "download_url": format!("BASE/files/{name}"),
            })
        })
        .collect();
    files.push(json!({
        "name": "linked.tre", "size": 0, "is_link_only": true,
        "download_url": "https://example.com/linked.tre",
    }));
    json!({
        "id": id, "title": "<b>Shrew data</b>", "files": files,
        "doi": format!("10.6084/m9.figshare.{id}.v1"),
        "published_date": "2021-03-04T01:02:03Z", "license": { "name": "CC BY 4.0" },
        "is_embargoed": is_embargoed,
        "authors": [{ "full_name": "A Doe" }, { "full_name": "B Roe" }],
    })
}

fn search_figshare(request: &str) -> Value {
    let hit = |id: u64, kind: &str| json!({ "id": id, "defined_type_name": kind });
    let data = hit(2001, "dataset");
    if request.contains(r#"{"doi":"#) {
        return json!([]);
    } else if request.contains("resource_doi") {
        return json!([data]);
    }
    // The first page is full, but without files to read.
    if request.contains(r#""page":1,"#) {
        let mut hits = vec![hit(2999, "figure"); 9];
        hits.push(hit(2003, "dataset"));
        return Value::Array(hits);
    }
    json!([data])
}

fn finder(server: &TestServer) -> DatasetFinder {
    DatasetFinder::with_client(server.client(), server.endpoints())
}

async fn find(server: &TestServer, source: DatabaseSource, text: &str) -> Result<Vec<Dataset>> {
    let query = DatasetQuery::new(source, text);
    Ok(finder(server).find(&query).await?.datasets)
}

fn names(dataset: &Dataset) -> Vec<&str> {
    dataset.files.iter().map(|f| &*f.name).collect()
}

#[tokio::test]
async fn test_zenodo_record() {
    let server = start(DATA_MD5).await;
    let found = find(&server, DatabaseSource::Zenodo, "zenodo.org/records/11").await;
    let found = found.unwrap().remove(0);
    assert_eq!(
        names(&found),
        ["a/reads.fq.gz", "best.tre", "best.tree", "loci.nex"]
    );
    assert_eq!((found.other_files, found.year), (2, Some(2020)));
    assert_eq!(
        found.citation,
        Citation {
            reference: "Doe, A; Roe, B (2020). Shrew data. Zenodo.".to_string(),
            doi: "10.5281/zenodo.11".to_string(),
            license: "cc-zero".to_string(),
        }
    );

    let query = DatasetQuery::new(DatabaseSource::Zenodo, "11").with_kinds(vec![FileKind::Tree]);
    let page = finder(&server).find(&query).await.unwrap();
    assert_eq!(
        names(&page.datasets[0]),
        ["best.tre", "best.tree", "loci.nex"]
    );
    assert_eq!(page.datasets[0].other_files, 3);
}

#[tokio::test]
async fn test_zenodo_private_and_missing_records() {
    let server = start(DATA_MD5).await;
    let err = find(&server, DatabaseSource::Zenodo, "12")
        .await
        .unwrap_err();
    assert!(err.to_string().contains("not public"), "{err}");
    let missing = find(&server, DatabaseSource::Zenodo, "99").await.unwrap();
    assert!(missing.is_empty());
}

#[tokio::test]
async fn test_zenodo_search() {
    let server = start(DATA_MD5).await;
    let query = DatasetQuery::new(DatabaseSource::Zenodo, "shrew uce");
    let page = finder(&server).find(&query).await.unwrap();
    let ids: Vec<_> = page.datasets.iter().map(|d| &*d.id).collect();
    assert_eq!(ids, ["11", "13"]);
    assert_eq!((page.total, page.next), (60, Some(2)));

    // Records that only cite the paper hold other data.
    let doi = "https://doi.org/10.1111/abc.1";
    let found = find(&server, DatabaseSource::Zenodo, doi).await.unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].id, "11");
}

#[tokio::test]
async fn test_figshare_record() {
    let server = start(DATA_MD5).await;
    let doi = "https://doi.org/10.6084/m9.figshare.2001.v2";
    let found = find(&server, DatabaseSource::Figshare, doi).await;
    let found = found.unwrap().remove(0);
    assert_eq!(
        names(&found),
        ["a/reads.fq.gz", "best.tre", "best.tree", "loci.nex"]
    );
    assert_eq!((found.other_files, found.year), (3, Some(2021)));
    assert_eq!(found.files[0].md5.as_deref(), Some(DATA_MD5));
    assert_eq!(
        found.citation,
        Citation {
            reference: "A Doe; B Roe (2021). Shrew data. Figshare.".to_string(),
            doi: "10.6084/m9.figshare.2001.v1".to_string(),
            license: "CC BY 4.0".to_string(),
        }
    );
    let requests = server.requests.lock().unwrap();
    assert!(requests.last().unwrap().contains("/2001/versions/2 "));
}

#[tokio::test]
async fn test_figshare_private_and_missing_records() {
    let server = start(DATA_MD5).await;
    let err = find(&server, DatabaseSource::Figshare, "2002").await;
    assert!(err.unwrap_err().to_string().contains("not public"));
    let missing = find(&server, DatabaseSource::Figshare, "99").await;
    assert!(missing.unwrap().is_empty());
}

#[tokio::test]
async fn test_figshare_search() {
    let server = start(DATA_MD5).await;
    let query = DatasetQuery::new(DatabaseSource::Figshare, "shrew uce");
    let page = finder(&server).find(&query).await.unwrap();
    assert_eq!(page.datasets.len(), 1);
    assert_eq!((page.total, page.next), (1, None));
    // Two searches, and the files of two datasets but of no figures.
    assert_eq!(server.requests.lock().unwrap().len(), 4);

    let paper = "https://doi.org/10.1111/abc.1";
    let found = find(&server, DatabaseSource::Figshare, paper).await;
    assert_eq!(found.unwrap()[0].id, "2001");
}

#[tokio::test]
async fn test_open_tree_studies() {
    let server = start(DATA_MD5).await;
    let found = find(&server, DatabaseSource::OpenTree, "crocidura")
        .await
        .unwrap();
    assert_eq!(found[0].id, "ot_2");
    assert_eq!(names(&found[0]), ["ot_2_tree1.tre"]);
    assert_eq!(found[0].files[0].label, "MCC, time");
    assert_eq!(found[0].citation.doi, "10.1234/x");
    assert!(server.requests.lock().unwrap()[0].contains(r#""value":"Crocidura""#));

    let none = find(&server, DatabaseSource::OpenTree, "Nope")
        .await
        .unwrap();
    assert!(none.is_empty());
    let doi = find(&server, DatabaseSource::OpenTree, "10.1186/1471-2148-12-88").await;
    assert_eq!(doi.unwrap().len(), 2);
    let taxa = finder(&server).suggest_taxa("croci").await.unwrap();
    assert_eq!(taxa, ["Crocidura"]);
}

#[tokio::test]
async fn test_ucsc_trees_and_alignments() {
    let server = start(DATA_MD5).await;
    let query = DatasetQuery::new(DatabaseSource::Ucsc, "mm39");
    let maf = finder(&server).find(&query).await.unwrap().datasets;
    assert_eq!(names(&maf[0]), ["chr1.maf.gz"]);

    let query = query.with_kinds(vec![FileKind::Tree]);
    let trees = finder(&server).find(&query).await.unwrap().datasets;
    assert_eq!(
        names(&trees[0]),
        ["mm39.35way.nh", "mm39.35way.commonNames.nh"]
    );
    let records = finder(&server).records(&trees[0]).await.unwrap();
    assert_eq!(records[0].files[0].md5.as_deref(), Some(DATA_MD5));
    assert_eq!(records[1].files[0].md5, None);
}

async fn find_ucsc(server: &TestServer, kind: FileKind) -> Vec<Dataset> {
    let query = DatasetQuery::new(DatabaseSource::Ucsc, "mm39").with_kinds(vec![kind]);
    finder(server).find(&query).await.unwrap().datasets
}

#[tokio::test]
async fn test_ucsc_gene_positions() {
    let dir = TempDir::new().unwrap();
    let output = dir.path().join("output");
    let server = start(DATA_MD5).await;
    let mut found = find_ucsc(&server, FileKind::Bed).await;
    assert_eq!(
        names(&found[0]),
        ["mm39.ncbiRefSeqCurated.bed", "mm39.refGene.bed"]
    );
    found[0].files.truncate(1);
    // The test server states the same size for all files.
    found[0].files[0].bytes = None;
    let outcome = download(&server, found.remove(0), &output).await;
    assert_eq!((outcome.completed, outcome.failures.len()), (1, 0));
    let bed = fs::read_to_string(output.join("mm39.ncbiRefSeqCurated.bed")).unwrap();
    assert_eq!(
        bed,
        "chr1\t10\t20\tCytb_exon2\t0\t-\nchr1\t40\t90\tCytb_exon1\t0\t-\n"
    );
}

#[tokio::test]
async fn test_ucsc_gene_alignments() {
    let dir = TempDir::new().unwrap();
    let output = dir.path().join("output");
    let server = start(DATA_MD5).await;
    let mut found = find_ucsc(&server, FileKind::Sequence).await;
    assert_eq!(found.len(), 2);
    let ids: Vec<_> = found[0].files.iter().map(|f| &*f.id).collect();
    assert_eq!(
        ids,
        [
            "knownCanonical.exonNuc",
            "knownCanonical.exonAA",
            "knownGene.exonNuc"
        ]
    );
    found[0].files.truncate(1);
    // The test server states the same size for all files.
    found[0].files[0].bytes = None;
    let outcome = download(&server, found.remove(0), &output).await;
    assert_eq!((outcome.completed, outcome.failures.len()), (1, 0));
    let zip = output.join("mm39.multiz35way.knownCanonical.exonNuc.zip");
    let mut zip = zip::ZipArchive::new(fs::File::open(zip).unwrap()).unwrap();
    let gene = std::io::read_to_string(zip.by_name("NM_1.fas").unwrap()).unwrap();
    assert_eq!(gene, ">mm39\nACGT\n>rn6\nACGA\n");
    assert_eq!(fs::read_dir(&output).unwrap().count(), 3);
}

async fn download(server: &TestServer, dataset: Dataset, output: &Path) -> DownloadOutcome {
    DatasetDownload::new(&[dataset], output, DownloadConfig::default())
        .run_with_client(server.client(), server.endpoints(), Arc::new(Silent))
        .await
        .unwrap()
}

#[tokio::test]
async fn test_download_keeps_names() {
    let dir = TempDir::new().unwrap();
    let output = dir.path().join("output");
    let server = start(DATA_MD5).await;
    let found = find(&server, DatabaseSource::Zenodo, "11").await.unwrap();
    let outcome = download(&server, found[0].clone(), &output).await;
    assert_eq!((outcome.completed, outcome.failures.len()), (4, 0));
    for name in ["a_reads.fq.gz", "best.tre", "best.tree", "loci.nex"] {
        assert_eq!(fs::read_to_string(output.join(name)).unwrap(), "data");
    }
    let sources = fs::read_to_string(output.join("sources.tsv")).unwrap();
    assert!(
        sources.contains("Zenodo\t11/best.tre\tbest.tre"),
        "{sources}"
    );
    assert!(sources.contains("10.5281/zenodo.11\tcc-zero"), "{sources}");
}

#[tokio::test]
async fn test_download_rejects_wrong_checksums() {
    let dir = TempDir::new().unwrap();
    let output = dir.path().join("output");
    let server = start("0cc175b9c0f1b6a831c399e269772661").await;
    let found = find(&server, DatabaseSource::Zenodo, "11").await.unwrap();
    let outcome = download(&server, found[0].clone(), &output).await;
    assert_eq!((outcome.completed, outcome.failures.len()), (0, 4));
    assert!(!output.exists());
}

#[test]
fn test_find_doi() {
    for text in [
        "https://doi.org/10.1111/evo.13657",
        "doi:10.1111/evo.13657.",
    ] {
        assert_eq!(find_doi(text), Some("10.1111/evo.13657"));
    }
    assert_eq!(find_doi("shrews 10.5"), None);
}
