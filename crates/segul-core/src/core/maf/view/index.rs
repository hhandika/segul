//! Indexes the blocks of a MAF file.

use std::collections::HashMap;
use std::fs::File;
use std::io::{BufRead, BufReader};

use anyhow::{Context, Result, bail};
use flate2::read::MultiGzDecoder;

use super::bgzf::BgzfReader;
use super::{BUF_SIZE, BlockEntry, Compression, MafView, is_a_line, is_tag, score_of, species_of};

impl MafView {
    pub(super) fn reset_index(&mut self) {
        self.blocks.clear();
        self.species.clear();
        self.references.clear();
        self.reference_sizes.clear();
        self.aligned_bases = 0;
        self.max_sequences = 0;
        self.is_disjoint_sorted = true;
        self.min_start = u64::MAX;
        self.max_end = 0;
    }

    pub(super) fn index_bgzf(&mut self) -> Result<()> {
        let mut reader = BgzfReader::open(&self.path)?;
        self.index_with(&mut reader)?;
        if let Ok(mut state) = self.state.lock() {
            state.bgzf = Some(reader);
        }
        Ok(())
    }

    pub(super) fn index_stream(&mut self) -> Result<()> {
        let file = File::open(&self.path)
            .with_context(|| format!("Failed opening {}", self.path.display()))?;
        let mut reader: Box<dyn BufRead> = match self.compression {
            Compression::Plain => Box::new(BufReader::with_capacity(BUF_SIZE, file)),
            Compression::Gzip | Compression::Bgzf => Box::new(BufReader::with_capacity(
                BUF_SIZE,
                MultiGzDecoder::new(BufReader::new(file)),
            )),
        };
        let mut offset = 0u64;
        let mut species_ids: HashMap<String, usize> = HashMap::new();
        let mut reference_ids: HashMap<String, usize> = HashMap::new();
        let mut last_end: Option<u64> = None;
        let mut line = Vec::new();
        let mut line_number = 0usize;
        let mut current: Option<BlockEntry> = None;
        let mut saw_header = false;
        loop {
            line.clear();
            let read = reader.read_until(b'\n', &mut line)?;
            if read == 0 {
                break;
            }
            let line_start = offset;
            offset += read as u64;
            line_number += 1;
            self.process_index_line(
                &line,
                line_start,
                line_number,
                &mut current,
                &mut saw_header,
                &mut species_ids,
                &mut reference_ids,
                &mut last_end,
            )?;
        }
        if let Some(block) = current.take() {
            self.push_block(block, &mut last_end);
        }
        self.finish_index(saw_header)
    }

    pub(super) fn index_with(&mut self, reader: &mut BgzfReader) -> Result<()> {
        let mut species_ids: HashMap<String, usize> = HashMap::new();
        let mut reference_ids: HashMap<String, usize> = HashMap::new();
        let mut last_end: Option<u64> = None;
        let mut line = Vec::new();
        let mut line_number = 0usize;
        let mut current: Option<BlockEntry> = None;
        let mut saw_header = false;
        loop {
            let line_start = reader.virtual_offset();
            line.clear();
            let read = reader.read_until(b'\n', &mut line)?;
            if read == 0 {
                break;
            }
            line_number += 1;
            self.process_index_line(
                &line,
                line_start,
                line_number,
                &mut current,
                &mut saw_header,
                &mut species_ids,
                &mut reference_ids,
                &mut last_end,
            )?;
        }
        if let Some(block) = current.take() {
            self.push_block(block, &mut last_end);
        }
        self.finish_index(saw_header)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn process_index_line(
        &mut self,
        line: &[u8],
        line_start: u64,
        line_number: usize,
        current: &mut Option<BlockEntry>,
        saw_header: &mut bool,
        species_ids: &mut HashMap<String, usize>,
        reference_ids: &mut HashMap<String, usize>,
        last_end: &mut Option<u64>,
    ) -> Result<()> {
        let text = line.trim_ascii();
        if text.is_empty() {
            if let Some(block) = current.take() {
                self.push_block(block, last_end);
            }
            return Ok(());
        }
        if text.starts_with(b"##maf") {
            *saw_header = true;
            return Ok(());
        }
        if is_a_line(text) {
            if let Some(block) = current.take() {
                self.push_block(block, last_end);
            }
            *current = Some(BlockEntry {
                offset: line_start,
                score: score_of(text),
                reference: usize::MAX,
                start: 0,
                size: 0,
                is_reverse: false,
                has_reverse_row: false,
                sequence_count: 0,
                columns: 0,
                species_mask: 0,
                extra_species: None,
            });
            return Ok(());
        }
        if is_tag(text, b's') {
            let Some(block) = current.as_mut() else {
                bail!("Sequence line {line_number} is outside a block");
            };
            let parsed = parse_s_summary(text)
                .with_context(|| format!("Invalid MAF sequence line {line_number}"))?;
            let source = std::str::from_utf8(parsed.source)
                .map(std::borrow::Cow::Borrowed)
                .unwrap_or_else(|_| String::from_utf8_lossy(parsed.source));
            let species = species_of(&source);
            let species_id = if let Some(&id) = species_ids.get(species) {
                id
            } else {
                let id = self.species.len();
                species_ids.insert(species.to_string(), id);
                self.species.push(species.to_string());
                id
            };
            block.add_species(species_id);
            if parsed.is_reverse {
                block.has_reverse_row = true;
            }
            if block.sequence_count == 0 {
                let ref_id = if let Some(&id) = reference_ids.get(source.as_ref()) {
                    id
                } else {
                    let id = self.references.len();
                    let owned = source.into_owned();
                    reference_ids.insert(owned.clone(), id);
                    self.references.push(owned);
                    self.reference_sizes.push(parsed.src_size);
                    id
                };
                block.reference = ref_id;
                block.start = parsed.start;
                block.size = parsed.size;
                block.is_reverse = parsed.is_reverse;
                block.columns = parsed.columns;
            }
            block.sequence_count += 1;
        }
        Ok(())
    }

    pub(super) fn finish_index(&self, saw_header: bool) -> Result<()> {
        if self.blocks.is_empty() {
            if saw_header {
                bail!("No alignment blocks found");
            }
            bail!("Not a MAF file: no alignment blocks found");
        }
        Ok(())
    }

    // Keeps blocks that hold at least one sequence.
    pub(super) fn push_block(&mut self, block: BlockEntry, last_end: &mut Option<u64>) {
        if block.sequence_count == 0 {
            return;
        }
        self.aligned_bases += block.size;
        self.max_sequences = self.max_sequences.max(block.sequence_count);
        self.min_start = self.min_start.min(block.start);
        self.max_end = self.max_end.max(block.start + block.size);
        if let Some(prev_end) = *last_end
            && block.start < prev_end
        {
            self.is_disjoint_sorted = false;
        }
        *last_end = Some(block.start + block.size);
        self.blocks.push(block);
    }
}

pub(super) struct SequenceSummary<'a> {
    pub(super) source: &'a [u8],
    pub(super) start: u64,
    pub(super) size: u64,
    pub(super) is_reverse: bool,
    pub(super) src_size: u64,
    pub(super) columns: usize,
}

pub(super) fn parse_s_summary(line: &[u8]) -> Result<SequenceSummary<'_>> {
    let mut parts = line
        .split(|b| b.is_ascii_whitespace())
        .filter(|b| !b.is_empty());
    let _tag = parts.next();
    let source = parts.next().context("Missing MAF sequence source")?;
    let start = parse_u64_bytes(parts.next().context("Missing MAF start")?, "start")?;
    let size = parse_u64_bytes(parts.next().context("Missing MAF size")?, "size")?;
    let strand = parts.next().context("Missing MAF strand")?;
    let is_reverse = match strand {
        b"+" => false,
        b"-" => true,
        other => bail!("invalid strand '{}'", String::from_utf8_lossy(other)),
    };
    let src_size = parse_u64_bytes(parts.next().context("Missing MAF srcSize")?, "srcSize")?;
    let text = parts.next().context("Missing MAF sequence text")?;
    if parts.next().is_some() {
        bail!("expected 7 fields in a sequence line (s src start size strand srcSize text)");
    }
    Ok(SequenceSummary {
        source,
        start,
        size,
        is_reverse,
        src_size,
        columns: text.len(),
    })
}

pub(super) fn parse_u64_bytes(bytes: &[u8], name: &str) -> Result<u64> {
    let text = std::str::from_utf8(bytes)
        .with_context(|| format!("invalid {name} '{}'", String::from_utf8_lossy(bytes)))?;
    text.parse::<u64>()
        .with_context(|| format!("invalid {name} '{text}'"))
}
