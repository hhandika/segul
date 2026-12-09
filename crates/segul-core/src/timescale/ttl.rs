//! Convert the ICS chart from Turtle (RDF) to the segul timescale format.
//!
//! The ICS publishes the chart as a SKOS vocabulary (`chart.ttl`). Each unit
//! is a `skos:Concept` with a `gts:rank`, English and translated
//! `skos:prefLabel`s, `time:hasBeginning` and `time:hasEnd` ages in Ma,
//! a `schema:color`, and a `skos:broader` parent.
use std::collections::HashMap;

use anyhow::{Context, Result, bail};
use oxrdf::{NamedOrBlankNode, Term};
use oxttl::TurtleParser;
use sha2::{Digest, Sha256};

use super::{Chart, ChartSource, Citation, Interval, Rank, SCHEMA_VERSION};

const GTSD: &str = "https://data.stratigraphy.org/data/gts/";
const CHART_SCHEME: &str = "https://data.stratigraphy.org/def/chart";
const RANK: &str = "http://resource.geosciml.org/ontology/timescale/rank/";
const GTS_RANK: &str = "http://resource.geosciml.org/ontology/timescale/gts#rank";
const PREF_LABEL: &str = "http://www.w3.org/2004/02/skos/core#prefLabel";
const BROADER: &str = "http://www.w3.org/2004/02/skos/core#broader";
const NOTATION: &str = "http://www.w3.org/2004/02/skos/core#notation";
const BEGINNING: &str = "http://www.w3.org/2006/time#hasBeginning";
const END: &str = "http://www.w3.org/2006/time#hasEnd";
const IN_MYA: &str = "https://data.stratigraphy.org/data/gts/inMYA";
const ERROR: &str = "https://schema.org/marginOfError";
const COLOR: &str = "https://schema.org/color";
const LICENSE: &str = "https://schema.org/license";
const VERSION_INFO: &str = "http://www.w3.org/2002/07/owl#versionInfo";
const MODIFIED: &str = "http://purl.org/dc/terms/modified";
const CITATION: &str = "http://purl.org/dc/terms/bibliographicCitation";

const CC_BY_4: &str = "https://creativecommons.org/licenses/by/4.0/";

// Subject -> predicate -> objects.
type Graph = HashMap<String, HashMap<String, Vec<Term>>>;

/// Convert the ICS `chart.ttl` to a validated [`Chart`].
///
/// `release` is the data release tag (such as `v2026-06.9`), `data_url` the
/// address the file was downloaded from, and `retrieved` the download date.
pub fn chart_from_ttl(ttl: &str, release: &str, data_url: &str, retrieved: &str) -> Result<Chart> {
    let graph = read_graph(ttl)?;
    let mut intervals = Vec::new();
    for (subject, properties) in &graph {
        let Some(id) = subject.strip_prefix(GTSD) else {
            continue;
        };
        let Some(rank) = first_iri(properties, GTS_RANK).and_then(parse_rank) else {
            continue;
        };
        intervals.push(read_interval(&graph, id, rank, properties)?);
    }
    if intervals.is_empty() {
        bail!("No timescale units found in the chart file");
    }
    intervals.sort_by(|a, b| a.rank.cmp(&b.rank).then(b.start_ma.total_cmp(&a.start_ma)));

    let scheme = graph
        .get(CHART_SCHEME)
        .context("Chart file has no chart description")?;
    let chart_version = first_literal(scheme, VERSION_INFO).unwrap_or_default();
    let license_url = first_iri(scheme, LICENSE).unwrap_or(CC_BY_4).to_string();
    let citation = graph
        .get(CITATION)
        .and_then(english_label)
        .map(|text| parse_citation(&text))
        .context("Chart file has no citation")?;

    let chart = Chart {
        schema_version: SCHEMA_VERSION,
        source: ChartSource {
            name: "International Chronostratigraphic Chart".to_string(),
            publisher: "International Commission on Stratigraphy".to_string(),
            chart_version,
            release: release.to_string(),
            modified: first_literal(scheme, MODIFIED).unwrap_or_default(),
            url: "https://stratigraphy.org/chart".to_string(),
            data_url: data_url.to_string(),
            license: license_name(&license_url),
            license_url,
            retrieved: retrieved.to_string(),
            sha256: crate::report::checksum::hex_lower(&Sha256::digest(ttl.as_bytes())),
        },
        citation,
        intervals,
    };
    chart.validate()?;
    Ok(chart)
}

/// Convert `chart.ttl` from an ICS data release, recording today as the
/// retrieval date and the release file on GitHub as the source.
pub fn chart_from_release_ttl(ttl: &str, release: &str) -> Result<Chart> {
    let data_url = release_url(release);
    let retrieved = chrono::Local::now().format("%Y-%m-%d").to_string();
    chart_from_ttl(ttl, release, &data_url, &retrieved)
}

/// Address of `chart.ttl` for a data release.
pub fn release_url(release: &str) -> String {
    format!(
        "https://raw.githubusercontent.com/i-c-stratigraphy/chart/{}/chart.ttl",
        release
    )
}

fn read_graph(ttl: &str) -> Result<Graph> {
    let mut graph: Graph = HashMap::new();
    // Lenient: some translated labels carry malformed language tags (such
    // as `@es-a`). The converted chart is validated afterward.
    for triple in TurtleParser::new().lenient().for_slice(ttl) {
        let triple = triple.context("Failed parsing the chart file")?;
        let subject = match triple.subject {
            NamedOrBlankNode::NamedNode(node) => node.into_string(),
            NamedOrBlankNode::BlankNode(node) => format!("_:{}", node.as_str()),
        };
        graph
            .entry(subject)
            .or_default()
            .entry(triple.predicate.into_string())
            .or_default()
            .push(triple.object);
    }
    Ok(graph)
}

fn read_interval(
    graph: &Graph,
    id: &str,
    rank: Rank,
    properties: &HashMap<String, Vec<Term>>,
) -> Result<Interval> {
    let boundary = |predicate: &str| -> Result<(f64, Option<f64>)> {
        let node = properties
            .get(predicate)
            .and_then(|terms| terms.first())
            .and_then(blank_key)
            .and_then(|key| graph.get(&key))
            .with_context(|| format!("{} has no boundary ages", id))?;
        let age = first_number(node, IN_MYA).with_context(|| format!("{} has no age", id))?;
        Ok((age, first_number(node, ERROR)))
    };
    let (start_ma, start_error) = boundary(BEGINNING)?;
    let (end_ma, end_error) = boundary(END)?;
    let parent = properties
        .get(BROADER)
        .into_iter()
        .flatten()
        .find_map(|term| match term {
            Term::NamedNode(node) => node.as_str().strip_prefix(GTSD).map(str::to_string),
            _ => None,
        });
    Ok(Interval {
        id: id.to_string(),
        name: english_label(properties).unwrap_or_else(|| id.to_string()),
        rank,
        start_ma,
        end_ma,
        start_error,
        end_error,
        color: first_literal(properties, COLOR)
            .map(|c| c.to_uppercase())
            .with_context(|| format!("{} has no color", id))?,
        parent,
        code: first_literal(properties, NOTATION).unwrap_or_default(),
    })
}

fn parse_rank(iri: &str) -> Option<Rank> {
    iri.strip_prefix(RANK)?.parse().ok()
}

fn first_iri<'a>(properties: &'a HashMap<String, Vec<Term>>, predicate: &str) -> Option<&'a str> {
    properties
        .get(predicate)?
        .iter()
        .find_map(|term| match term {
            Term::NamedNode(node) => Some(node.as_str()),
            _ => None,
        })
}

fn first_literal(properties: &HashMap<String, Vec<Term>>, predicate: &str) -> Option<String> {
    properties
        .get(predicate)?
        .iter()
        .find_map(|term| match term {
            Term::Literal(literal) => Some(literal.value().to_string()),
            _ => None,
        })
}

fn first_number(properties: &HashMap<String, Vec<Term>>, predicate: &str) -> Option<f64> {
    first_literal(properties, predicate)?.parse().ok()
}

fn english_label(properties: &HashMap<String, Vec<Term>>) -> Option<String> {
    properties
        .get(PREF_LABEL)?
        .iter()
        .find_map(|term| match term {
            Term::Literal(literal) if literal.language() == Some("en") => {
                Some(literal.value().to_string())
            }
            _ => None,
        })
}

fn blank_key(term: &Term) -> Option<String> {
    match term {
        Term::BlankNode(node) => Some(format!("_:{}", node.as_str())),
        _ => None,
    }
}

fn license_name(url: &str) -> String {
    if url.trim_end_matches('/') == CC_BY_4.trim_end_matches('/') {
        "CC BY 4.0".to_string()
    } else {
        url.to_string()
    }
}

// The English citation reads like
// "Cite: Cohen K, ... Episodes 2025;48:105-115. https://doi.org/10.x/y. Modified 2024-12."
// Keep the reference, and move the DOI to its own field.
fn parse_citation(text: &str) -> Citation {
    let text = text.trim();
    let text = text
        .strip_prefix("Cite:")
        .or_else(|| text.strip_prefix("Citation:"))
        .unwrap_or(text)
        .trim();
    let (reference, doi) = match text.find("https://doi.org/") {
        Some(start) => {
            let rest = &text[start + "https://doi.org/".len()..];
            let doi = rest
                .split_whitespace()
                .next()
                .unwrap_or_default()
                .trim_end_matches('.');
            (text[..start].trim(), doi.to_string())
        }
        None => (
            text.split(" Modified ").next().unwrap_or(text).trim(),
            String::new(),
        ),
    };
    Citation {
        text: reference.to_string(),
        doi,
    }
}

#[cfg(test)]
mod test {
    use std::fs;

    use super::*;

    #[test]
    fn test_chart_from_ttl_sample() {
        let ttl = fs::read_to_string("../../tests/files/timescale/chart_sample.ttl").unwrap();
        let chart = chart_from_ttl(&ttl, "v2026-06.9", "chart_sample.ttl", "2026-11-28").unwrap();
        assert_eq!(chart.source.chart_version, "2026-06");
        assert_eq!(chart.source.license, "CC BY 4.0");
        assert_eq!(chart.citation.doi, "10.18814/epiiugs/2025/025001");
        assert!(chart.citation.text.starts_with("Cohen K"));
        let holocene = chart.interval("Holocene").unwrap();
        assert_eq!(holocene.rank, Rank::Epoch);
        assert_eq!(holocene.start_ma, 0.0117);
        assert_eq!(holocene.color, "#FEEBD2");
        assert_eq!(holocene.parent.as_deref(), Some("Quaternary"));
        assert_eq!(holocene.code, "Q2");
    }

    #[test]
    fn test_parse_citation() {
        let citation = parse_citation(
            "Cite: Cohen K, Harper D. The chart. Episodes 2025;48:105-115. https://doi.org/10.18814/epiiugs/2025/025001. Modified 2024-12.",
        );
        assert_eq!(
            citation.text,
            "Cohen K, Harper D. The chart. Episodes 2025;48:105-115."
        );
        assert_eq!(citation.doi, "10.18814/epiiugs/2025/025001");
    }
}
