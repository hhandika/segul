//! Turns UCSC gene tables into BED files, and its exon alignments into an
//! alignment per gene.

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{BufRead, BufWriter, Write};
use std::path::Path;

use anyhow::Result;
use indexmap::IndexMap;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, DateTime, ZipWriter};

use super::client::CancelSignal;
use super::fasta::open_maybe_gzip;
use super::types::{DownloadContent, DownloadError, DownloadRecord};

/// Lines to read between checks for a stop.
const CANCEL_INTERVAL: usize = 10_000;
const LINE_WIDTH: usize = 80;

/// Whether the files of `content` are converted once downloaded.
pub(super) fn is_converted(content: DownloadContent) -> bool {
    matches!(
        content,
        DownloadContent::Bed | DownloadContent::GeneAlignment
    )
}

/// Converts the downloaded `input` of `record` to `output`.
pub(super) fn convert(
    record: &DownloadRecord,
    input: &Path,
    output: &Path,
    cancel: &CancelSignal,
) -> Result<()> {
    if record.content == DownloadContent::Bed {
        return write_bed(input, output, cancel);
    }
    // Accessions start with the genome, as in `mm39/multiz35way/...`.
    let genome = record.accession.split('/').next().unwrap_or_default();
    GeneAlignmentWriter::new(genome, output)?.convert(input, cancel)
}

/// Coding exons of a transcript.
struct Transcript {
    name: String,
    gene: String,
    chrom: String,
    is_reverse: bool,
    /// Exon number, start, and end.
    exons: Vec<(usize, u64, u64)>,
}

impl Transcript {
    /// Reads a row of a UCSC gene table. Empty for genes that code for nothing.
    fn from_row(row: &str) -> Result<Option<Self>> {
        let mut fields: Vec<&str> = row.split('\t').collect();
        // Most tables start with an index column.
        if fields
            .get(3)
            .is_some_and(|strand| matches!(*strand, "+" | "-"))
        {
            fields.remove(0);
        }
        if fields.len() < 10 || !matches!(fields[2], "+" | "-") {
            return Err(unreadable());
        }
        let position = |text: &str| text.parse::<u64>().map_err(|_| unreadable());
        let positions = |text: &str| -> Result<Vec<u64>> {
            let values = text.split(',').filter(|value| !value.is_empty());
            values.map(position).collect()
        };
        let is_reverse = fields[2] == "-";
        let (coding_start, coding_end) = (position(fields[5])?, position(fields[6])?);
        let (starts, ends) = (positions(fields[8])?, positions(fields[9])?);
        if starts.len() != ends.len() {
            return Err(unreadable());
        }
        let count = starts.len();
        let exons: Vec<_> = starts
            .into_iter()
            .zip(ends)
            .enumerate()
            .map(|(idx, (start, end))| {
                let number = if is_reverse { count - idx } else { idx + 1 };
                (number, start.max(coding_start), end.min(coding_end))
            })
            .filter(|(_, start, end)| start < end)
            .collect();
        // Extended tables name the gene after the score.
        let gene = fields.get(11).filter(|_| fields.len() >= 15);
        let gene = gene.filter(|gene| !matches!(**gene, "" | "none" | "n/a"));
        Ok((!exons.is_empty()).then(|| Self {
            name: fields[0].to_string(),
            gene: gene.unwrap_or(&fields[0]).to_string(),
            chrom: fields[1].to_string(),
            is_reverse,
            exons,
        }))
    }

    fn coding_length(&self) -> u64 {
        self.exons.iter().map(|(_, start, end)| end - start).sum()
    }

    // Prefers whole chromosomes, then the longest coding sequence.
    fn rank(&self) -> (bool, Reverse<u64>, &str, &str) {
        (
            self.chrom.contains('_'),
            Reverse(self.coding_length()),
            &self.name,
            &self.chrom,
        )
    }
}

/// Writes the coding exons of one transcript per gene.
fn write_bed(input: &Path, output: &Path, cancel: &CancelSignal) -> Result<()> {
    let mut genes: HashMap<String, Transcript> = HashMap::new();
    for (idx, line) in open_maybe_gzip(input)?.lines().enumerate() {
        if idx % CANCEL_INTERVAL == 0 {
            cancel.throw_if_cancelled()?;
        }
        let line = line?;
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some(found) = Transcript::from_row(&line)? else {
            continue;
        };
        match genes.get(&found.gene) {
            Some(kept) if kept.rank() <= found.rank() => {}
            _ => {
                genes.insert(found.gene.clone(), found);
            }
        }
    }
    if genes.is_empty() {
        return Err(no_genes());
    }
    let mut genes: Vec<Transcript> = genes.into_values().collect();
    genes.sort_by(|a, b| {
        alphanumeric_sort::compare_str(&a.chrom, &b.chrom)
            .then_with(|| a.exons[0].1.cmp(&b.exons[0].1))
            .then_with(|| a.gene.cmp(&b.gene))
    });
    let mut writer = BufWriter::new(File::create(output)?);
    for gene in &genes {
        let name = gene.gene.replace(char::is_whitespace, "_");
        let strand = if gene.is_reverse { '-' } else { '+' };
        for (number, start, end) in &gene.exons {
            writeln!(
                writer,
                "{}\t{start}\t{end}\t{name}_exon{number}\t0\t{strand}",
                gene.chrom
            )?;
        }
    }
    writer.flush()?;
    Ok(())
}

/// Joins the exons of each transcript, and writes them to a ZIP.
struct GeneAlignmentWriter<'a> {
    /// Ending of the names of the reference sequences.
    reference: String,
    output: &'a Path,
    archive: ZipWriter<BufWriter<File>>,
    names: HashSet<String>,
    transcript: String,
    /// Number of the last exon.
    exon: usize,
    /// Sequence of each genome, with the reference first.
    sequences: IndexMap<String, Vec<u8>>,
    /// Sites before the current exon.
    joined: usize,
}

impl<'a> GeneAlignmentWriter<'a> {
    fn new(genome: &str, output: &'a Path) -> Result<Self> {
        Ok(Self {
            reference: format!("_{genome}"),
            output,
            archive: ZipWriter::new(BufWriter::new(File::create(output)?)),
            names: HashSet::new(),
            transcript: String::new(),
            exon: 0,
            sequences: IndexMap::new(),
            joined: 0,
        })
    }

    fn convert(mut self, input: &Path, cancel: &CancelSignal) -> Result<()> {
        let mut genome: Option<String> = None;
        for (idx, line) in open_maybe_gzip(input)?.lines().enumerate() {
            if idx % CANCEL_INTERVAL == 0 {
                cancel.throw_if_cancelled()?;
            }
            let line = line?;
            let line = line.trim_end();
            if let Some(header) = line.strip_prefix('>') {
                genome = Some(self.read_header(header)?);
            } else if !line.is_empty() {
                let genome = genome.as_ref().ok_or_else(unreadable)?;
                let sequence = self.sequences.get_mut(genome).ok_or_else(unreadable)?;
                // UCSC writes stop codons as Z.
                sequence.extend(line.bytes().map(|site| match site {
                    b'Z' => b'*',
                    site => site,
                }));
            }
        }
        self.write_gene()?;
        if self.names.is_empty() {
            return Err(no_genes());
        }
        self.archive.finish()?.flush()?;
        log::debug!("Wrote {} genes to {:?}", self.names.len(), self.output);
        Ok(())
    }

    // Returns the genome in a header such as `NM_1.2_mm39_1_7 43 0 1 chr1:1-43+`.
    // Names of transcripts and genomes can both have underscores.
    fn read_header(&mut self, header: &str) -> Result<String> {
        let id = header.split_whitespace().next().unwrap_or_default();
        let mut parts = id.rsplitn(3, '_');
        let (_, exon, name) = (parts.next(), parts.next(), parts.next());
        let (Some(exon), Some(name)) = (exon.and_then(|n| n.parse::<usize>().ok()), name) else {
            return Err(unreadable());
        };
        if let Some(transcript) = name.strip_suffix(&self.reference) {
            // A transcript can map to several places.
            if transcript != self.transcript || exon <= self.exon {
                self.write_gene()?;
                self.transcript = transcript.to_string();
            }
            self.exon = exon;
            self.joined = self.end_exon();
        } else if self.transcript.is_empty() {
            return Err(unreadable());
        }
        let genome = name
            .strip_prefix(&self.transcript)
            .and_then(|genome| genome.strip_prefix('_'))
            .ok_or_else(unreadable)?;
        let joined = self.joined;
        let sequence = self.sequences.entry(genome.to_string()).or_default();
        sequence.resize(joined, b'-');
        Ok(genome.to_string())
    }

    // Number of sites so far, with gaps for genomes without the last exon.
    fn end_exon(&mut self) -> usize {
        let length = self.sequences.values().map(Vec::len).max().unwrap_or(0);
        for sequence in self.sequences.values_mut() {
            sequence.resize(length, b'-');
        }
        length
    }

    fn write_gene(&mut self) -> Result<()> {
        self.end_exon();
        self.exon = 0;
        let sequences = std::mem::take(&mut self.sequences);
        let has_sites = |sequence: &[u8]| sequence.iter().any(|site| *site != b'-');
        if !sequences.values().any(|sequence| has_sites(sequence)) {
            return Ok(());
        }
        let base = self.transcript.replace(['/', '\\', ':'], "_");
        let mut name = base.clone();
        for copy in 2.. {
            if self.names.insert(name.to_lowercase()) {
                break;
            }
            name = format!("{base}-{copy}");
        }
        // The same data must give the same file.
        let options = SimpleFileOptions::default()
            .compression_method(CompressionMethod::Deflated)
            .last_modified_time(DateTime::default());
        self.archive.start_file(format!("{name}.fas"), options)?;
        let mut fasta = Vec::new();
        for (genome, sequence) in &sequences {
            if !has_sites(sequence) {
                continue;
            }
            writeln!(fasta, ">{genome}")?;
            for line in sequence.chunks(LINE_WIDTH) {
                fasta.extend_from_slice(line);
                fasta.push(b'\n');
            }
        }
        self.archive.write_all(&fasta)?;
        Ok(())
    }
}

fn unreadable() -> anyhow::Error {
    DownloadError("UCSC sent a file that SEGUL cannot read.".to_string()).into()
}

fn no_genes() -> anyhow::Error {
    DownloadError("The file has no coding genes.".to_string()).into()
}

#[cfg(test)]
mod tests {
    use std::io::Read;

    use tempfile::TempDir;

    use super::*;

    fn run(
        text: &str,
        convert: impl FnOnce(&Path, &Path, &CancelSignal) -> Result<()>,
    ) -> Result<Vec<u8>> {
        let dir = TempDir::new()?;
        let (input, output) = (dir.path().join("input"), dir.path().join("output"));
        std::fs::write(&input, text)?;
        convert(&input, &output, &CancelSignal::new())?;
        Ok(std::fs::read(output)?)
    }

    fn bed(table: &str) -> Result<String> {
        let bytes = run(table, write_bed)?;
        Ok(String::from_utf8(bytes)?)
    }

    fn align(text: &str) -> Result<Vec<(String, String)>> {
        let bytes = run(text, |input, output, cancel| {
            GeneAlignmentWriter::new("mm39", output)?.convert(input, cancel)
        })?;
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes))?;
        let mut genes = Vec::new();
        for idx in 0..archive.len() {
            let mut file = archive.by_index(idx)?;
            let mut text = String::new();
            file.read_to_string(&mut text)?;
            genes.push((file.name()?.to_string(), text));
        }
        Ok(genes)
    }

    fn row(name: &str, chrom: &str, strand: char, coding: (u64, u64), gene: &str) -> String {
        format!(
            "585\t{name}\t{chrom}\t{strand}\t5\t95\t{}\t{}\t3\t5,40,80,\t20,60,95,\t0\t{gene}\tcmpl\tcmpl\t0,0,0,\n",
            coding.0, coding.1
        )
    }

    #[test]
    fn test_bed_keeps_longest_coding_transcript() {
        let table = [
            row("NM_9", "chr10", '+', (10, 90), "B c"),
            row("NM_1", "chr2", '-', (45, 90), "A"),
            row("NM_2", "chr2", '-', (10, 90), "A"),
            row("NM_0", "chr2_alt", '-', (5, 95), "A"),
            row("NR_3", "chr2", '+', (95, 95), "C"),
        ]
        .concat();
        assert_eq!(
            bed(&table).unwrap(),
            "chr2\t10\t20\tA_exon3\t0\t-\n\
             chr2\t40\t60\tA_exon2\t0\t-\n\
             chr2\t80\t90\tA_exon1\t0\t-\n\
             chr10\t10\t20\tB_c_exon1\t0\t+\n\
             chr10\t40\t60\tB_c_exon2\t0\t+\n\
             chr10\t80\t90\tB_c_exon3\t0\t+\n"
        );
    }

    #[test]
    fn test_bed_from_tables_without_gene_names() {
        let table = "585\tYAL069W\tchrI\t+\t334\t649\t334\t649\t1\t334,\t649,\tn/a\n";
        let expected = "chrI\t334\t649\tYAL069W_exon1\t0\t+\n";
        assert_eq!(bed(table).unwrap(), expected);
        // Without the index column.
        assert_eq!(bed(&table[4..]).unwrap(), expected);
    }

    #[test]
    fn test_unreadable_tables_fail() {
        assert!(bed("<html>\n").is_err());
        assert!(bed(&row("NR_3", "chr2", '+', (95, 95), "C")).is_err());
    }

    #[test]
    fn test_exons_are_joined() {
        let genes = align(
            ">NM_1.2_mm39_1_2 4 0 1 chr1:1-4+\nACGT\n>NM_1.2_rn6_1_2 4 0 1 chr2:1-4+\nACGA\n\
             >NM_1.2_hg38_1_2 4 0 1 \n----\n\n\
             >NM_1.2_mm39_2_2 3 1 0 chr1:9-11+\nTTZ\n>NM_1.2_GCF_0036.3_2_2 3 1 0 x:1-3+\nTTA\n\
             >NM_1.2_hg38_2_2 3 1 0 \n---\n\n\
             >NM_1.2_mm39_1_1 2 0 0 chr5:1-2+\nAC\n\n\
             >NM_7_mm39_1_1 2 0 0 chr5:5-6+\nGG\n",
        )
        .unwrap();
        let expected = [
            (
                "NM_1.2.fas",
                ">mm39\nACGTTT*\n>rn6\nACGA---\n>GCF_0036.3\n----TTA\n",
            ),
            ("NM_1.2-2.fas", ">mm39\nAC\n"),
            ("NM_7.fas", ">mm39\nGG\n"),
        ];
        let expected = expected.map(|(name, text)| (name.to_string(), text.to_string()));
        assert_eq!(genes, expected);
    }

    #[test]
    fn test_unreadable_alignments_fail() {
        for text in ["", "ACGT\n", ">NM_1_rn6_1_2\nACGT\n", ">seq\nACGT\n"] {
            assert!(align(text).is_err(), "{text}");
        }
    }
}
