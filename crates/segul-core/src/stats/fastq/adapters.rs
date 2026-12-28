//! Adapter and contaminant sequences searched in reads.
//!
//! Adapters are searched in every read by their first bases. Contaminants only
//! name overrepresented sequences, so they allow slower, inexact matching.
use std::collections::HashSet;
use std::fmt;
use std::fs;
use std::path::Path;
use std::sync::LazyLock;

use anyhow::{Context, Result, bail, ensure};
use memchr::memmem::Finder;
use serde::{Deserialize, Serialize};

use crate::helper::alphabet;

/// Leading adapter bases searched in reads.
const PROBE_LEN: usize = 12;
/// Adapters allowed in one file, because each is searched in every read.
const MAX_CUSTOM_ADAPTERS: usize = 50;
/// Total contaminant bases allowed in one file.
const MAX_CONTAMINANT_BASES: usize = 1_000_000;
/// Shortest partial match that names a sequence.
const MIN_OVERLAP: usize = 20;
const MAX_MISMATCHES: usize = 1;

/// Adapters and artifacts searched by default, as (name, sequence, kind).
const DEFAULT_ADAPTERS: [(&str, &str, AdapterKind); 5] = [
    ("Illumina Universal", "AGATCGGAAGAG", AdapterKind::Library),
    ("Nextera", "CTGTCTCTTATA", AdapterKind::Library),
    ("Illumina Small RNA", "TGGAATTCTCGG", AdapterKind::Library),
    ("PolyA", "AAAAAAAAAAAA", AdapterKind::PolyA),
    ("PolyG", "GGGGGGGGGGGG", AdapterKind::PolyG),
];

/// Trimming sequences published by Illumina, as (name, sequence).
const DEFAULT_CONTAMINANTS: [(&str, &str); 4] = [
    (
        "Illumina TruSeq Read 1",
        "AGATCGGAAGAGCACACGTCTGAACTCCAGTCA",
    ),
    (
        "Illumina TruSeq Read 2",
        "AGATCGGAAGAGCGTCGTGTAGGGAAAGAGTGT",
    ),
    ("Nextera", "CTGTCTCTTATACACATCT"),
    ("Illumina Small RNA", "TGGAATTCTCGGGTGCCAAGG"),
];

static DEFAULT_REFERENCES: LazyLock<ReadReferences> = LazyLock::new(ReadReferences::default);

/// Adapters and contaminants used to summarize reads.
#[derive(Debug, Clone)]
pub struct ReadReferences {
    pub(crate) adapters: AdapterSet,
    pub(crate) contaminants: ContaminantSet,
}

impl Default for ReadReferences {
    fn default() -> Self {
        Self::from_records(Vec::new(), Vec::new())
    }
}

impl ReadReferences {
    /// Add sequences from FASTA files to the default lists.
    pub fn from_paths(adapters: Option<&Path>, contaminants: Option<&Path>) -> Result<Self> {
        let adapters = match adapters {
            Some(path) => parse_adapters(path)
                .with_context(|| format!("Failed reading adapters from {}", path.display()))?,
            None => Vec::new(),
        };
        let contaminants = match contaminants {
            Some(path) => parse_contaminants(path)
                .with_context(|| format!("Failed reading contaminants from {}", path.display()))?,
            None => Vec::new(),
        };
        Ok(Self::from_records(adapters, contaminants))
    }

    /// Adapters left out of adapter content, each with the adapter that
    /// starts with the same bases.
    pub fn shared_adapters(&self) -> &[(String, String)] {
        &self.adapters.shared
    }

    pub(crate) fn builtin() -> &'static Self {
        &DEFAULT_REFERENCES
    }

    /// Name the likely source of an overrepresented sequence.
    pub(crate) fn identify(&self, sequence: &[u8]) -> (String, Option<SequenceMatch>) {
        if let Some(found) = self.contaminants.best_match(sequence) {
            return (found.name.clone(), Some(found));
        }
        let name = self
            .adapters
            .library_adapter_in(sequence)
            .unwrap_or("No hit");
        (name.to_string(), None)
    }

    fn from_records(adapters: Vec<Record>, contaminants: Vec<Record>) -> Self {
        // Listed first, so names given by the user win ties.
        let named =
            adapters
                .iter()
                .cloned()
                .chain(contaminants)
                .chain(DEFAULT_CONTAMINANTS.iter().map(|(name, seq)| Record {
                    name: name.to_string(),
                    sequence: seq.as_bytes().to_vec(),
                }));
        let contaminants = ContaminantSet::new(named);
        Self {
            adapters: AdapterSet::new(adapters),
            contaminants,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AdapterKind {
    /// Added during library preparation.
    Library,
    PolyA,
    PolyG,
}

#[derive(Debug, Clone)]
pub(crate) struct Adapter {
    pub(crate) name: String,
    pub(crate) sequence: String,
    pub(crate) kind: AdapterKind,
    probe: Finder<'static>,
}

impl Adapter {
    fn new(name: String, sequence: String, kind: AdapterKind) -> Self {
        let probe = Finder::new(&sequence.as_bytes()[..PROBE_LEN]).into_owned();
        Self {
            name,
            sequence,
            kind,
            probe,
        }
    }

    /// First position of the adapter in a read.
    #[inline]
    pub(crate) fn find(&self, sequence: &[u8]) -> Option<usize> {
        self.probe.find(sequence)
    }
}

/// Adapters with distinct probes, default ones first.
#[derive(Debug, Clone)]
pub(crate) struct AdapterSet {
    adapters: Vec<Adapter>,
    shared: Vec<(String, String)>,
}

impl AdapterSet {
    fn new(custom: Vec<Record>) -> Self {
        let mut adapters: Vec<Adapter> = DEFAULT_ADAPTERS
            .iter()
            .map(|(name, seq, kind)| Adapter::new(name.to_string(), seq.to_string(), *kind))
            .collect();
        let mut shared = Vec::new();
        for record in custom {
            let sequence = String::from_utf8_lossy(&record.sequence).into_owned();
            let adapter = Adapter::new(record.name, sequence, AdapterKind::Library);
            match adapters
                .iter()
                .find(|a| a.probe.needle() == adapter.probe.needle())
            {
                Some(first) => shared.push((adapter.name, first.name.clone())),
                None => adapters.push(adapter),
            }
        }
        Self { adapters, shared }
    }

    pub(crate) fn len(&self) -> usize {
        self.adapters.len()
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = &Adapter> {
        self.adapters.iter()
    }

    fn library_adapter_in(&self, sequence: &[u8]) -> Option<&str> {
        self.iter()
            .find(|a| a.kind == AdapterKind::Library && a.find(sequence).is_some())
            .map(|a| a.name.as_str())
    }
}

/// Strand of a reference sequence that matches a read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MatchStrand {
    Forward,
    Reverse,
}

impl fmt::Display for MatchStrand {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Forward => write!(f, "forward"),
            Self::Reverse => write!(f, "reverse"),
        }
    }
}

/// Best match of an overrepresented sequence to a known sequence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SequenceMatch {
    pub name: String,
    pub strand: MatchStrand,
    /// Aligned bases, including mismatches.
    pub overlap: u64,
    pub mismatches: u64,
}

#[derive(Debug, Clone)]
struct Contaminant {
    name: String,
    forward: Vec<u8>,
    reverse: Vec<u8>,
}

#[derive(Debug, Clone)]
pub(crate) struct ContaminantSet {
    contaminants: Vec<Contaminant>,
}

impl ContaminantSet {
    fn new(records: impl Iterator<Item = Record>) -> Self {
        let contaminants = records
            .map(|record| Contaminant {
                reverse: alphabet::reverse_complement_dna(&record.sequence),
                name: record.name,
                forward: record.sequence,
            })
            .collect();
        Self { contaminants }
    }

    /// The match with the most identical bases, then the fewest mismatches.
    /// Ties go to the first contaminant and its forward strand.
    fn best_match(&self, sequence: &[u8]) -> Option<SequenceMatch> {
        let sequence = sequence.to_ascii_uppercase();
        let mut best: Option<(Overlap, &Contaminant, MatchStrand)> = None;
        for contaminant in &self.contaminants {
            for (reference, strand) in [
                (&contaminant.forward, MatchStrand::Forward),
                (&contaminant.reverse, MatchStrand::Reverse),
            ] {
                if let Some(found) = best_overlap(&sequence, reference)
                    && best.as_ref().is_none_or(|(b, _, _)| found.is_better(b))
                {
                    best = Some((found, contaminant, strand));
                }
            }
        }
        best.map(|(overlap, contaminant, strand)| SequenceMatch {
            name: contaminant.name.clone(),
            strand,
            overlap: overlap.len as u64,
            mismatches: overlap.mismatches as u64,
        })
    }
}

#[derive(Debug, Clone, Copy)]
struct Overlap {
    len: usize,
    mismatches: usize,
}

impl Overlap {
    fn is_better(&self, other: &Self) -> bool {
        let identical = |o: &Self| o.len - o.mismatches;
        identical(self) > identical(other)
            || (identical(self) == identical(other) && self.mismatches < other.mismatches)
    }
}

/// Best ungapped overlap between a sequence and a reference. References
/// shorter than [`MIN_OVERLAP`] must be found whole and without mismatches.
fn best_overlap(sequence: &[u8], reference: &[u8]) -> Option<Overlap> {
    let (min_overlap, max_mismatches) = if reference.len() < MIN_OVERLAP {
        (reference.len(), 0)
    } else {
        (MIN_OVERLAP, MAX_MISMATCHES)
    };
    if sequence.len() < min_overlap {
        return None;
    }
    let mut best: Option<Overlap> = None;
    // `shift` counts the reference bases before the sequence start plus
    // the sequence bases before the reference start.
    let last = sequence.len() + reference.len() - 2 * min_overlap;
    for shift in 0..=last {
        let start = shift + min_overlap;
        let seq_start = sequence.len().saturating_sub(start);
        let ref_start = start.saturating_sub(sequence.len());
        let len = (sequence.len() - seq_start).min(reference.len() - ref_start);
        if len < min_overlap || best.is_some_and(|b| len < b.len - b.mismatches) {
            continue;
        }
        let mismatches = sequence[seq_start..seq_start + len]
            .iter()
            .zip(&reference[ref_start..ref_start + len])
            .filter(|(a, b)| a != b || !is_acgt(**a))
            .take(max_mismatches + 1)
            .count();
        let found = Overlap { len, mismatches };
        if mismatches <= max_mismatches && best.is_none_or(|b| found.is_better(&b)) {
            best = Some(found);
        }
    }
    best
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Record {
    name: String,
    sequence: Vec<u8>,
}

fn parse_adapters(path: &Path) -> Result<Vec<Record>> {
    let records = parse_records(path, DEFAULT_ADAPTERS.iter().map(|(name, _, _)| *name))?;
    ensure!(
        records.len() <= MAX_CUSTOM_ADAPTERS,
        "Found {} adapters. The limit is {}",
        records.len(),
        MAX_CUSTOM_ADAPTERS
    );
    for record in &records {
        let probe = &record.sequence[..PROBE_LEN];
        ensure!(
            probe.iter().all(|b| is_acgt(*b)),
            "The first {} bases of '{}' must be A, C, G, or T",
            PROBE_LEN,
            record.name
        );
        ensure!(
            probe.iter().any(|b| *b != probe[0]),
            "The first {} bases of '{}' are all the same",
            PROBE_LEN,
            record.name
        );
    }
    Ok(records)
}

fn parse_contaminants(path: &Path) -> Result<Vec<Record>> {
    let records = parse_records(path, DEFAULT_CONTAMINANTS.iter().map(|(name, _)| *name))?;
    let bases: usize = records.iter().map(|r| r.sequence.len()).sum();
    ensure!(
        bases <= MAX_CONTAMINANT_BASES,
        "Found {} bases. The limit is {}",
        bases,
        MAX_CONTAMINANT_BASES
    );
    Ok(records)
}

/// Parse DNA records of a FASTA file. Names must be unique and not `reserved`.
fn parse_records<'a>(path: &Path, reserved: impl Iterator<Item = &'a str>) -> Result<Vec<Record>> {
    let text = fs::read_to_string(path).context("Failed reading the file as text")?;
    let mut records: Vec<Record> = Vec::new();
    for (i, line) in text.trim_start_matches('\u{feff}').lines().enumerate() {
        let line = line.trim();
        if let Some(name) = line.strip_prefix('>') {
            let name = name.trim();
            ensure!(!name.is_empty(), "Missing name on line {}", i + 1);
            records.push(Record {
                name: name.to_string(),
                sequence: Vec::new(),
            });
        } else if !line.is_empty() {
            let Some(record) = records.last_mut() else {
                bail!("Not a FASTA file: line {} is before the first '>'", i + 1);
            };
            for base in line.bytes() {
                let Some(base) = normalize_base(base) else {
                    bail!("Invalid DNA in '{}' on line {}", record.name, i + 1);
                };
                record.sequence.push(base);
            }
        }
    }
    ensure!(!records.is_empty(), "No sequences found");
    let reserved: HashSet<&str> = reserved.collect();
    let mut names = HashSet::new();
    for record in &records {
        ensure!(
            !reserved.contains(record.name.as_str()),
            "'{}' is the name of a built-in sequence",
            record.name
        );
        ensure!(
            names.insert(record.name.as_str()),
            "Duplicate name '{}'",
            record.name
        );
        ensure!(
            record.sequence.len() >= PROBE_LEN,
            "'{}' has {} bases. At least {} are needed",
            record.name,
            record.sequence.len(),
            PROBE_LEN
        );
    }
    Ok(records)
}

/// Uppercase a DNA or RNA base, or `None` if it is not an IUPAC code.
fn normalize_base(base: u8) -> Option<u8> {
    match base.to_ascii_uppercase() {
        b'U' => Some(b'T'),
        base if b"ACGTRYSWKMBDHVN".contains(&base) => Some(base),
        _ => None,
    }
}

fn is_acgt(base: u8) -> bool {
    matches!(base, b'A' | b'C' | b'G' | b'T')
}

#[cfg(test)]
mod test {
    use super::*;

    use std::io::Write;

    use tempfile::NamedTempFile;

    const TRUSEQ_R2: &str = "AGATCGGAAGAGCGTCGTGTAGGGAAAGAGTGT";
    const CUSTOM: &str = "ACGTTGCAAGCTTGACCATGCAGTCCATTG";

    fn fasta(text: &str) -> NamedTempFile {
        let mut file = NamedTempFile::new().unwrap();
        file.write_all(text.as_bytes()).unwrap();
        file
    }

    fn adapters(text: &str) -> Result<ReadReferences> {
        ReadReferences::from_paths(Some(fasta(text).path()), None)
    }

    fn contaminants(text: &str) -> Result<ReadReferences> {
        ReadReferences::from_paths(None, Some(fasta(text).path()))
    }

    fn matched(refs: &ReadReferences, sequence: &str) -> Option<SequenceMatch> {
        refs.identify(sequence.as_bytes()).1
    }

    #[test]
    fn test_parse_multiline_crlf_rna() {
        let file =
            fasta("\u{feff}>Kit A, read 1\r\nacguug\r\nCAAGCT\r\n\r\n>B\r\nTTTTTTTTTTTTACG\r\n");
        let records = parse_records(file.path(), std::iter::empty()).unwrap();
        assert_eq!(records[0].name, "Kit A, read 1");
        assert_eq!(records[0].sequence, b"ACGTTGCAAGCT");
        assert_eq!(records.len(), 2);
    }

    #[test]
    fn test_invalid_lists() {
        for (text, message) in [
            ("", "No sequences"),
            ("ACGTTGCAAGCT\n", "Not a FASTA file"),
            (">\nACGTTGCAAGCT\n", "Missing name"),
            (">a\n>b\nACGTTGCAAGCT\n", "'a' has 0 bases"),
            (">a\nACGTTGCAAGC\n", "'a' has 11 bases"),
            (">a\nACGTTGCA-GCT\n", "Invalid DNA in 'a' on line 2"),
            (">a\nACGTTGCAAGCT\n>a\nCCGTTGCAAGCT\n", "Duplicate name"),
            (">Nextera\nACGTTGCAAGCT\n", "built-in"),
        ] {
            for result in [adapters(text), contaminants(text)] {
                let error = format!("{:#}", result.unwrap_err());
                assert!(error.contains(message), "{error}");
            }
        }
        for (text, message) in [
            (">a\nACGTNGCAAGCTACGT\n", "must be A, C, G, or T"),
            (">a\nTTTTTTTTTTTTACGT\n", "all the same"),
        ] {
            assert!(format!("{:#}", adapters(text).unwrap_err()).contains(message));
            assert!(contaminants(text).is_ok());
        }
    }

    #[test]
    fn test_list_limits() {
        let list: String = (0..=MAX_CUSTOM_ADAPTERS)
            .map(|i| format!(">a{i}\n{CUSTOM}\n"))
            .collect();
        assert!(format!("{:#}", adapters(&list).unwrap_err()).contains("limit is 50"));
        assert!(contaminants(&list).is_ok());
        let long = format!(">a\n{}\n", "ACGT".repeat(MAX_CONTAMINANT_BASES / 4 + 1));
        assert!(contaminants(&long).is_err());
    }

    #[test]
    fn test_shared_probe_keeps_first() {
        let refs = adapters(&format!(
            ">My TruSeq\n{TRUSEQ_R2}\n>A\n{CUSTOM}\n>B\n{}TTTTTTTTTTTTTTT\n",
            &CUSTOM[..PROBE_LEN]
        ))
        .unwrap();
        assert_eq!(refs.adapters.len(), DEFAULT_ADAPTERS.len() + 1);
        assert_eq!(
            refs.shared_adapters(),
            [
                ("My TruSeq".to_string(), "Illumina Universal".to_string()),
                ("B".to_string(), "A".to_string()),
            ]
        );
        // The full sequence still names reads, before the built-in one.
        assert_eq!(matched(&refs, TRUSEQ_R2).unwrap().name, "My TruSeq");
    }

    #[test]
    fn test_match_strands_and_mismatches() {
        let refs = contaminants(&format!(">Primer\n{CUSTOM}\n")).unwrap();
        let hit = matched(&refs, &format!("GGCC{CUSTOM}GG")).unwrap();
        assert_eq!(hit.name, "Primer");
        assert_eq!(hit.strand, MatchStrand::Forward);
        assert_eq!((hit.overlap, hit.mismatches), (30, 0));

        let reverse = alphabet::reverse_complement_dna(CUSTOM.as_bytes());
        let hit = matched(&refs, std::str::from_utf8(&reverse).unwrap()).unwrap();
        assert_eq!(hit.strand, MatchStrand::Reverse);

        let mut one = CUSTOM.as_bytes().to_vec();
        one[15] = b'N';
        let hit = matched(&refs, std::str::from_utf8(&one).unwrap()).unwrap();
        assert_eq!((hit.overlap, hit.mismatches), (30, 1));
        let mut two = one.clone();
        two[10] = b'N';
        // No 20 bp stretch is left with a single mismatch on either side.
        two[20] = b'N';
        assert!(matched(&refs, std::str::from_utf8(&two).unwrap()).is_none());
    }

    #[test]
    fn test_partial_overlap_at_both_ends() {
        let refs = contaminants(&format!(">Primer\n{CUSTOM}\n")).unwrap();
        let end = format!("GGCCGGCC{}", &CUSTOM[..20]);
        assert_eq!(matched(&refs, &end).unwrap().overlap, 20);
        let start = format!("{}GGCCGGCC", &CUSTOM[10..]);
        assert_eq!(matched(&refs, &start).unwrap().overlap, 20);
        assert!(matched(&refs, &format!("GGCCGGCC{}", &CUSTOM[..19])).is_none());
        // Reads inside a longer reference.
        assert_eq!(matched(&refs, &CUSTOM[4..26]).unwrap().overlap, 22);
    }

    #[test]
    fn test_short_reference_is_exact() {
        let refs = contaminants(">Short\nACGTTGCAAGCTTGA\n").unwrap();
        assert_eq!(matched(&refs, "GGACGTTGCAAGCTTGAGG").unwrap().overlap, 15);
        assert!(matched(&refs, "GGACGTTGCAAGCTTGCGG").is_none());
        assert!(matched(&refs, "GGACGTTGCAAGCTTG").is_none());
    }

    #[test]
    fn test_best_match_ranking() {
        let mut close = CUSTOM.as_bytes().to_vec();
        close[29] = b'A';
        let close = String::from_utf8(close).unwrap();
        let refs = contaminants(&format!(
            ">Close\n{close}\n>Exact\n{CUSTOM}\n>Same\n{CUSTOM}\n"
        ));
        assert_eq!(matched(&refs.unwrap(), CUSTOM).unwrap().name, "Exact");
    }

    #[test]
    fn test_builtin_sources() {
        let refs = ReadReferences::builtin();
        assert_eq!(
            matched(refs, TRUSEQ_R2).unwrap().name,
            "Illumina TruSeq Read 2"
        );
        // Too short for a full match, but it has the adapter start.
        let (name, hit) = refs.identify(b"TTTTCCAGATCGGAAGAGCACACG");
        assert_eq!(name, "Illumina Universal");
        assert!(hit.is_none());
        assert_eq!(refs.identify(b"ACGTACGTACGTACGTACGTACGT").0, "No hit");
        assert_eq!(refs.identify(b"").0, "No hit");
    }
}
