//! Edit an open alignment: delete, rename, and move sequences, and delete
//! sites. Edits only change which rows and sites are shown, so residues are
//! never copied and alignments of any size stay light. Every edit can be
//! undone, and the result can be saved over the file or to a new one.

use std::fs::{self, File};
use std::io::BufWriter;
use std::ops::Range;
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use rayon::prelude::*;

use super::{AlignmentView, PartitionTrack, Store};
use crate::core::align::trim::{SiteRecord, TrimOptions, TrimPlan};
use crate::helper::partition::{construct_partition_path, infer_partition_fmt};
use crate::helper::types::{DataType, Header, InputFmt, OutputFmt, PartitionFmt};
use crate::report::spec::EditTrimming;
use crate::writer::partition::PartWriter;
use crate::writer::sequences::{RowSource, write_rows};

// Edits kept for undo.
const MAX_UNDO: usize = 100;

/// Rows and sites of the file shown after edits.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Layout {
    // File row of each row, in order.
    rows: Vec<usize>,
    names: Vec<String>,
    // File sites kept, as sorted, disjoint, half-open runs.
    runs: Vec<(usize, usize)>,
    // First edited site of each run.
    starts: Vec<usize>,
    // Trimming that removed some of the sites.
    trimming: Vec<EditTrimming>,
}

impl Layout {
    /// Every row and site of a file with `names` and `length` sites.
    pub(super) fn new(names: Vec<String>, length: usize) -> Self {
        let runs = if length > 0 {
            vec![(0, length)]
        } else {
            Vec::new()
        };
        Self {
            rows: (0..names.len()).collect(),
            names,
            starts: starts_of(&runs),
            runs,
            trimming: Vec::new(),
        }
    }

    /// Copies residues of edited `row` from edited `site` into `out`,
    /// stopping at the row's end.
    pub(super) fn read(&self, store: &Store, row: usize, site: usize, out: &mut [u8]) {
        let source = self.rows[row];
        let Some(mut run) = self.run_at(site) else {
            return;
        };
        let mut site = site;
        let mut written = 0;
        while written < out.len() && run < self.runs.len() {
            let (start, end) = self.runs[run];
            let offset = site - self.starts[run];
            let take = (end - start - offset).min(out.len() - written);
            store.read(source, start + offset, &mut out[written..written + take]);
            written += take;
            site += take;
            run += 1;
        }
    }

    /// Residue at edited `site` of edited `row`, which must hold it.
    pub(super) fn residue(&self, store: &Store, row: usize, site: usize) -> u8 {
        let run = self.run_at(site).expect("Site past the alignment's end");
        store.residue(self.rows[row], self.runs[run].0 + site - self.starts[run])
    }

    // Kept sites of a file row with `source_len` residues.
    fn kept_below(&self, source_len: usize) -> usize {
        let run = self.runs.partition_point(|&(start, _)| start < source_len);
        if run == 0 {
            return 0;
        }
        let (start, end) = self.runs[run - 1];
        self.starts[run - 1] + end.min(source_len) - start
    }

    // Edited site of file `site`, or none when it was deleted.
    fn edited_site(&self, site: usize) -> Option<usize> {
        let run = self.runs.partition_point(|&(_, end)| end <= site);
        let &(start, _) = self.runs.get(run)?;
        (start <= site).then(|| self.starts[run] + site - start)
    }

    // Run holding edited `site`.
    fn run_at(&self, site: usize) -> Option<usize> {
        let run = self
            .starts
            .partition_point(|&start| start <= site)
            .checked_sub(1)?;
        let (start, end) = self.runs[run];
        (site < self.starts[run] + end - start).then_some(run)
    }

    // The layout without edited sites in `ranges`.
    fn without_sites(&self, ranges: &[Range<usize>]) -> Self {
        let ranges = merge(ranges);
        let mut runs: Vec<(usize, usize)> = Vec::with_capacity(self.runs.len() + ranges.len());
        let mut keep = |start: usize, end: usize| match runs.last_mut() {
            Some(last) if last.1 == start => last.1 = end,
            _ => runs.push((start, end)),
        };
        let mut next = 0;
        for (run, &(start, end)) in self.runs.iter().enumerate() {
            let first = self.starts[run];
            let last = first + end - start;
            let mut from = first;
            while next < ranges.len() && ranges[next].start < last {
                let range = &ranges[next];
                if range.start > from {
                    keep(start + from - first, start + range.start - first);
                }
                from = from.max(range.end.min(last));
                if range.end > last {
                    break;
                }
                next += 1;
            }
            if from < last {
                keep(start + from - first, end);
            }
        }
        Self {
            rows: self.rows.clone(),
            names: self.names.clone(),
            starts: starts_of(&runs),
            runs,
            trimming: self.trimming.clone(),
        }
    }

    /// A layout with `runs` of sites sorted and apart.
    pub(super) fn from_parts(
        rows: Vec<usize>,
        names: Vec<String>,
        runs: Vec<(usize, usize)>,
        trimming: Vec<EditTrimming>,
    ) -> Self {
        Self {
            rows,
            names,
            starts: starts_of(&runs),
            runs,
            trimming,
        }
    }

    /// File row of edited `row`.
    pub(super) fn source_row(&self, row: usize) -> usize {
        self.rows[row]
    }

    /// First and last of each run of file sites kept, counted from 1.
    pub(super) fn kept_sites(&self) -> Vec<(usize, usize)> {
        self.runs.iter().map(|&(s, e)| (s + 1, e)).collect()
    }

    pub(super) fn trimming(&self) -> &[EditTrimming] {
        &self.trimming
    }

    fn is_every_site(&self, length: usize) -> bool {
        match self.runs.as_slice() {
            [] => length == 0,
            [(0, end)] => *end == length,
            _ => false,
        }
    }
}

/// Edits before and after the current one, and the layout last saved.
pub(super) struct History {
    past: Vec<Layout>,
    future: Vec<Layout>,
    saved: Layout,
}

impl History {
    pub(super) fn new(saved: Layout) -> Self {
        Self {
            past: Vec::new(),
            future: Vec::new(),
            saved,
        }
    }

    /// Names in the open file.
    pub(super) fn saved_names(&self) -> &[String] {
        &self.saved.names
    }
}

impl RowSource for AlignmentView {
    fn row_count(&self) -> usize {
        self.rows()
    }

    fn row_id(&self, row: usize) -> &str {
        self.name(row)
    }

    fn row_len(&self, row: usize) -> usize {
        self.lengths[row]
    }

    fn read_row(&self, row: usize, site: usize, out: &mut [u8]) {
        self.read(row, site, out);
    }
}

impl AlignmentView {
    /// Deletes `rows`. Returns how many were deleted; at least one row
    /// must stay.
    pub fn delete_rows(&mut self, rows: &[usize]) -> anyhow::Result<usize> {
        let mut doomed = vec![false; self.rows()];
        for &row in rows {
            if let Some(slot) = doomed.get_mut(row) {
                *slot = true;
            }
        }
        let count = doomed.iter().filter(|&&d| d).count();
        if count == 0 {
            return Ok(0);
        }
        if count == self.rows() {
            bail!("Failed to delete every sequence; keep at least one");
        }
        let mut layout = self.layout.clone();
        let keep = |row: &usize| !doomed[*row];
        layout.names = (0..self.rows())
            .filter(keep)
            .map(|row| self.names[row].clone())
            .collect();
        layout.rows = (0..self.rows())
            .filter(keep)
            .map(|row| self.layout.rows[row])
            .collect();
        self.edit(layout);
        Ok(count)
    }

    /// Renames `row`. Names must not be blank or already used.
    pub fn rename_row(&mut self, row: usize, name: &str) -> anyhow::Result<()> {
        let name = name.trim();
        if row >= self.rows() {
            bail!("Failed to rename row {}: no such row", row + 1);
        }
        if name.is_empty() {
            bail!("Failed to rename {}: the name is blank", self.names[row]);
        }
        if name == self.names[row] {
            return Ok(());
        }
        if self.names.iter().any(|other| other == name) {
            bail!(
                "Failed to rename {}: {} is already used",
                self.names[row],
                name
            );
        }
        let mut layout = self.layout.clone();
        layout.names[row] = name.to_string();
        self.edit(layout);
        Ok(())
    }

    /// Moves `rows` together by `delta` places, keeping their order. Returns
    /// where they end up.
    pub fn move_rows(&mut self, rows: &[usize], delta: isize) -> Range<usize> {
        let mut moving: Vec<usize> = rows.iter().copied().filter(|&r| r < self.rows()).collect();
        moving.sort_unstable();
        moving.dedup();
        let Some(&first) = moving.first() else {
            return 0..0;
        };
        let staying: Vec<usize> = (0..self.rows())
            .filter(|row| moving.binary_search(row).is_err())
            .collect();
        let at = first.saturating_add_signed(delta).min(staying.len());
        let order: Vec<usize> = staying[..at]
            .iter()
            .chain(&moving)
            .chain(&staying[at..])
            .copied()
            .collect();
        let placed = at..at + moving.len();
        if order.iter().copied().eq(0..self.rows()) {
            return placed;
        }
        let mut layout = self.layout.clone();
        layout.rows = order.iter().map(|&row| self.layout.rows[row]).collect();
        layout.names = order.iter().map(|&row| self.names[row].clone()).collect();
        self.edit(layout);
        placed
    }

    /// Deletes sites `start..end` of each pair in `ranges` from every row.
    /// Returns how many were deleted; at least one site must stay.
    pub fn delete_sites(&mut self, ranges: &[(usize, usize)]) -> anyhow::Result<usize> {
        let ranges: Vec<Range<usize>> = ranges
            .iter()
            .map(|&(start, end)| start.min(self.length)..end.min(self.length))
            .filter(|r| !r.is_empty())
            .collect();
        let count: usize = merge(&ranges).iter().map(|r| r.len()).sum();
        if count == 0 {
            return Ok(0);
        }
        if count >= self.length {
            bail!("Failed to delete every site; keep at least one");
        }
        let layout = self.layout.without_sites(&ranges);
        self.edit(layout);
        Ok(count)
    }

    /// Deletes sites that are gaps or missing data in every row. Returns how
    /// many were deleted.
    pub fn trim_gap_sites(&mut self) -> usize {
        if self.rows() == 0 || self.length == 0 {
            return 0;
        }
        let rows = self.rows() as u32;
        let blocks = self.site_blocks(0..self.length);
        let mut ranges: Vec<Range<usize>> = Vec::new();
        for (id, block) in blocks.iter().enumerate() {
            let first = id * super::STAT_BLOCK;
            for (i, &gaps) in block.gaps.iter().enumerate() {
                if gaps < rows {
                    continue;
                }
                let site = first + i;
                match ranges.last_mut() {
                    Some(last) if last.end == site => last.end += 1,
                    _ => ranges.push(site..site + 1),
                }
            }
        }
        let count: usize = ranges.iter().map(|r| r.len()).sum();
        if count == 0 || count >= self.length {
            return 0;
        }
        let layout = self.layout.without_sites(&ranges);
        self.edit(layout);
        count
    }

    /// Content of every site, to plan trimming with
    /// [`TrimOptions::plan`](crate::core::align::trim::TrimOptions::plan).
    pub fn site_records(&self) -> anyhow::Result<Vec<SiteRecord>> {
        if !self.is_aligned || self.length == 0 {
            bail!("Trimming needs an alignment; sequences differ in length");
        }
        let blocks: Vec<Vec<SiteRecord>> = (0..self.length.div_ceil(super::STAT_BLOCK))
            .into_par_iter()
            .map(|block| {
                let start = block * super::STAT_BLOCK;
                let width = (self.length - start).min(super::STAT_BLOCK);
                let mut cells = vec![0u8; self.rows() * width];
                for (row, cells) in cells.chunks_exact_mut(width).enumerate() {
                    self.read(row, start, cells);
                }
                let rows: Vec<&[u8]> = cells.chunks_exact(width).collect();
                SiteRecord::tally_block(&rows, self.is_dna, 0, width)
            })
            .collect();
        Ok(blocks.concat())
    }

    /// Deletes the sites that `plan` removes, as one edit. Returns how many
    /// were deleted.
    pub fn apply_trim(&mut self, plan: &TrimPlan) -> anyhow::Result<usize> {
        if plan.length != self.length {
            bail!("The alignment changed since this trimming was planned");
        }
        let ranges: Vec<(usize, usize)> = plan.removed.iter().map(|r| (r.start, r.end)).collect();
        self.delete_sites(&ranges)
    }

    /// Like [`Self::apply_trim`] for a plan made with `options`, which are
    /// named in the report of the saved file.
    pub fn apply_trim_with(
        &mut self,
        plan: &TrimPlan,
        options: &TrimOptions,
    ) -> anyhow::Result<usize> {
        if plan.length != self.length {
            bail!("The alignment changed since this trimming was planned");
        }
        let ranges: Vec<(usize, usize)> = plan.removed.iter().map(|r| (r.start, r.end)).collect();
        self.delete_trimmed_sites(&ranges, options)
    }

    /// Like [`Self::delete_sites`] for sites that trimming with `options`
    /// removes.
    pub fn delete_trimmed_sites(
        &mut self,
        ranges: &[(usize, usize)],
        options: &TrimOptions,
    ) -> anyhow::Result<usize> {
        let count = self.delete_sites(ranges)?;
        if count > 0 {
            self.layout.trimming.push(EditTrimming {
                criteria: options.criteria.clone(),
                codon: options.codon,
                ends_only: options.ends_only,
                min_block: options.min_block,
            });
        }
        Ok(count)
    }

    /// Undoes the last edit. Returns whether there was one.
    pub fn undo(&mut self) -> bool {
        let Some(layout) = self.edits.past.pop() else {
            return false;
        };
        let current = std::mem::replace(&mut self.layout, layout);
        self.edits.future.push(current);
        self.refresh();
        true
    }

    /// Redoes the last undone edit. Returns whether there was one.
    pub fn redo(&mut self) -> bool {
        let Some(layout) = self.edits.future.pop() else {
            return false;
        };
        let current = std::mem::replace(&mut self.layout, layout);
        self.edits.past.push(current);
        self.refresh();
        true
    }

    /// Whether an edit can be undone.
    pub fn can_undo(&self) -> bool {
        !self.edits.past.is_empty()
    }

    /// Whether an undone edit can be redone.
    pub fn can_redo(&self) -> bool {
        !self.edits.future.is_empty()
    }

    /// Whether the alignment differs from the file.
    pub fn is_edited(&self) -> bool {
        self.layout != self.edits.saved
    }

    /// `track`, read for the file, moved onto the sites left after edits.
    /// Partitions without sites left are dropped.
    pub fn edited_partitions(&self, track: &PartitionTrack) -> Option<PartitionTrack> {
        if self.layout.is_every_site(self.source_length()) {
            return Some(track.clone());
        }
        track.remap(self.length, |site| self.layout.edited_site(site))
    }

    /// Writes the edited alignment to `path`, a new file, in `output_fmt`,
    /// with `partitions` (read for the file) when given: in the alignment
    /// for `PartitionFmt::Charset`, which needs NEXUS output, or in a
    /// `<name>_partition` file next to it otherwise.
    pub fn save_as(
        &self,
        path: &Path,
        output_fmt: &OutputFmt,
        partitions: Option<(&PartitionTrack, &PartitionFmt)>,
    ) -> anyhow::Result<()> {
        self.write_copy(path, output_fmt, partitions).map(|_| ())
    }

    // Saves as [`Self::save_as`] does. Returns the files written.
    pub(super) fn write_copy(
        &self,
        path: &Path,
        output_fmt: &OutputFmt,
        partitions: Option<(&PartitionTrack, &PartitionFmt)>,
    ) -> anyhow::Result<Vec<PathBuf>> {
        if is_same_file(path, &self.path) {
            bail!("Failed to save to {}: it is the open file", path.display());
        }
        let is_charset = matches!(
            partitions,
            Some((_, PartitionFmt::Charset | PartitionFmt::CharsetCodon))
        );
        if is_charset && !matches!(output_fmt, OutputFmt::Nexus | OutputFmt::NexusInt) {
            bail!("Failed to save partitions in the alignment: use NEXUS output");
        }
        let temp = temp_path(path);
        self.write_to(&temp, output_fmt)?;
        let mut renames = vec![(temp, path.to_path_buf())];
        if let Some((track, part_fmt)) = partitions
            && let Some(track) = self.edited_partitions(track)
        {
            if is_charset {
                self.write_partitions(&renames[0].0, &track, part_fmt)?;
            } else {
                let part_path = construct_partition_path(path, part_fmt);
                let part_temp = temp_path(&part_path);
                self.write_partitions(&part_temp, &track, part_fmt)?;
                renames.push((part_temp, part_path));
            }
        }
        let mut files = Vec::with_capacity(renames.len());
        for (from, to) in renames {
            fs::rename(&from, &to).with_context(|| format!("Failed to save {}", to.display()))?;
            files.push(to);
        }
        Ok(files)
    }

    /// Format [`Self::save`] writes, that of the open file.
    pub(super) fn own_format(&self) -> anyhow::Result<OutputFmt> {
        Ok(match self.input_fmt {
            InputFmt::Fasta => OutputFmt::Fasta,
            InputFmt::Nexus => OutputFmt::Nexus,
            InputFmt::Phylip => OutputFmt::Phylip,
            _ => bail!("Failed to save {}: unknown format", self.path.display()),
        })
    }

    /// Format [`Self::save`] writes `track` in, or none when it leaves the
    /// partitions as they are.
    pub(super) fn own_partition_format(&self, track: &PartitionTrack) -> Option<PartitionFmt> {
        self.edited_partitions(track)?;
        if track.is_embedded {
            Some(PartitionFmt::Charset)
        } else if self.layout.is_every_site(self.source_length()) {
            None
        } else {
            infer_partition_fmt(&track.source).ok()
        }
    }

    /// Saves the edits over the open file, in its format, then reopens it.
    /// Partitions in `track`, read for the file, are written back where
    /// they came from. Returns the partitions of the saved file. Undo
    /// history starts again.
    pub fn save(
        &mut self,
        track: Option<&PartitionTrack>,
    ) -> anyhow::Result<Option<PartitionTrack>> {
        let path = self.path.clone();
        let output_fmt = self.own_format()?;
        let temp = temp_path(&path);
        self.write_to(&temp, &output_fmt)?;
        let mut renames = vec![(temp, path.clone())];
        if let Some(track) = track
            && let Some(edited) = self.edited_partitions(track)
        {
            if track.is_embedded {
                self.write_partitions(&renames[0].0, &edited, &PartitionFmt::Charset)?;
            } else if !self.layout.is_every_site(self.source_length()) {
                // Sites moved, so the partition file is rewritten too.
                let part_fmt = infer_partition_fmt(&track.source)?;
                let part_temp = temp_path(&track.source);
                self.write_partitions(&part_temp, &edited, &part_fmt)?;
                renames.push((part_temp, track.source.clone()));
            }
        }
        // Unmap the file first: a mapped file cannot be replaced on Windows.
        let datatype = if self.is_dna {
            DataType::Dna
        } else {
            DataType::Aa
        };
        self.store = Store::Memory(Vec::new());
        let mut renamed = Ok(());
        for (from, to) in &renames {
            if let Err(error) = fs::rename(from, to) {
                renamed = Err(error).with_context(|| format!("Failed to save {}", to.display()));
                break;
            }
        }
        let reopened = AlignmentView::open(&path, &self.input_fmt, &datatype);
        match (renamed, reopened) {
            (Ok(()), Ok(view)) => {
                *self = view;
                PartitionTrack::detect(&path, self.length)
                    .map(|detected| detected.or_else(|| self.reread_partitions(track)))
            }
            (Err(error), Ok(view)) => {
                // The file is unchanged, so the edits stay on it.
                self.store = view.store;
                renames.iter().for_each(|(from, _)| {
                    let _ = fs::remove_file(from);
                });
                Err(error)
            }
            (_, Err(error)) => {
                *self =
                    AlignmentView::new(Vec::new(), Store::Memory(Vec::new()), path, self.input_fmt);
                Err(error)
            }
        }
    }

    // Applies an edit, keeping the one before it for undo.
    pub(super) fn edit(&mut self, layout: Layout) {
        let previous = std::mem::replace(&mut self.layout, layout);
        self.edits.past.push(previous);
        if self.edits.past.len() > MAX_UNDO {
            self.edits.past.remove(0);
        }
        self.edits.future.clear();
        self.refresh();
    }

    // Names, lengths, and counts of the current layout, with counts kept
    // for the old one dropped.
    fn refresh(&mut self) {
        self.names = self.layout.names.clone();
        self.lengths = self
            .layout
            .rows
            .iter()
            .map(|&row| self.layout.kept_below(self.source_lengths[row]))
            .collect();
        self.length = self.lengths.iter().copied().max().unwrap_or(0);
        self.is_aligned = self.lengths.iter().all(|&l| l == self.length);
        if let Ok(mut cache) = self.site_blocks.write() {
            cache.clear();
        }
        if let Ok(mut cache) = self.ungapped.lock() {
            cache.clear();
        }
        if let Ok(mut cache) = self.occupancy.lock() {
            *cache = None;
        }
        if let Ok(mut cache) = self.stops.lock() {
            *cache = None;
        }
    }

    pub(super) fn source_length(&self) -> usize {
        self.source_lengths.iter().copied().max().unwrap_or(0)
    }

    // Edited alignment in `output_fmt` at `path`, replacing any file there.
    fn write_to(&self, path: &Path, output_fmt: &OutputFmt) -> anyhow::Result<()> {
        let header = Header {
            ntax: self.rows(),
            nchar: self.length,
            datatype: String::from(if self.is_dna { "dna" } else { "protein" }),
            aligned: self.is_aligned,
            ..Header::new()
        };
        let file =
            File::create(path).with_context(|| format!("Failed to write {}", path.display()))?;
        let mut writer = BufWriter::with_capacity(1 << 16, file);
        write_rows(&mut writer, self, &header, output_fmt)
            .with_context(|| format!("Failed to write {}", path.display()))
    }

    // `track`'s partitions in `part_fmt` at `path`: appended for a charset
    // block, otherwise replacing any file there.
    fn write_partitions(
        &self,
        path: &Path,
        track: &PartitionTrack,
        part_fmt: &PartitionFmt,
    ) -> anyhow::Result<()> {
        let is_charset = matches!(part_fmt, PartitionFmt::Charset | PartitionFmt::CharsetCodon);
        if !is_charset && path.exists() {
            fs::remove_file(path)?;
        }
        let datatype = if self.is_dna {
            DataType::Dna
        } else {
            DataType::Aa
        };
        PartWriter::new(path, &track.partitions, part_fmt, &datatype)
            .try_write_partition()
            .with_context(|| format!("Failed to write partitions to {}", path.display()))
    }

    // Partitions of a saved file whose partition file is not found by its
    // name, such as one the user loaded.
    fn reread_partitions(&self, track: Option<&PartitionTrack>) -> Option<PartitionTrack> {
        let track = track?;
        if track.is_embedded {
            return None;
        }
        let fmt = infer_partition_fmt(&track.source).ok()?;
        let partitions = crate::parser::partition::PartitionParser::new(&track.source, &fmt, true)
            .try_parse()
            .ok()?;
        PartitionTrack::new(track.source.clone(), false, partitions, self.length)
    }
}

// First edited site of each run.
fn starts_of(runs: &[(usize, usize)]) -> Vec<usize> {
    let mut start = 0;
    runs.iter()
        .map(|&(from, to)| {
            let first = start;
            start += to - from;
            first
        })
        .collect()
}

// `ranges` sorted, without empty ranges, and with overlapping ones joined.
fn merge(ranges: &[Range<usize>]) -> Vec<Range<usize>> {
    let mut sorted: Vec<Range<usize>> = ranges.iter().filter(|r| !r.is_empty()).cloned().collect();
    sorted.sort_unstable_by_key(|r| r.start);
    let mut merged: Vec<Range<usize>> = Vec::with_capacity(sorted.len());
    for range in sorted {
        match merged.last_mut() {
            Some(last) if range.start <= last.end => last.end = last.end.max(range.end),
            _ => merged.push(range),
        }
    }
    merged
}

// Hidden file next to `path` that a save writes before replacing it.
fn temp_path(path: &Path) -> PathBuf {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    path.with_file_name(format!(".{}.segul-save", name))
}

fn is_same_file(a: &Path, b: &Path) -> bool {
    match (fs::canonicalize(a), fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

#[cfg(test)]
mod test {
    use super::*;
    use crate::helper::types::SiteRange;

    use tempfile::TempDir;

    // The fixture and its partition file, copied so saving leaves them alone.
    fn fixture() -> (AlignmentView, TempDir) {
        let dir = TempDir::with_prefix("edit").expect("Failed creating a temp dir");
        let files = Path::new("../../tests/files");
        for name in ["edit.fas", "edit_partition.txt"] {
            fs::copy(files.join(name), dir.path().join(name)).expect("Failed copying a fixture");
        }
        let view = AlignmentView::open(
            &dir.path().join("edit.fas"),
            &InputFmt::Auto,
            &DataType::Ignore,
        )
        .expect("Failed opening the fixture");
        (view, dir)
    }

    fn row(view: &AlignmentView, row: usize) -> String {
        String::from_utf8(view.tile(row, 1, 0, view.row_len(row))).unwrap()
    }

    fn track(view: &AlignmentView, dir: &TempDir) -> PartitionTrack {
        PartitionTrack::detect(&dir.path().join("edit.fas"), view.length())
            .unwrap()
            .expect("Failed finding partitions")
    }

    fn spans(track: &PartitionTrack) -> Vec<(String, usize, usize)> {
        track
            .partitions
            .iter()
            .map(|p| (p.gene.clone(), p.start, p.end))
            .collect()
    }

    #[test]
    fn test_rows() {
        let (mut view, _dir) = fixture();
        assert_eq!(view.delete_rows(&[1]).unwrap(), 1);
        assert_eq!(view.names(), ["a", "c", "d"]);
        assert_eq!(row(&view, 1), "ATGA--CCC---");
        assert!(view.is_edited());

        view.rename_row(0, " alpha ").unwrap();
        assert_eq!(view.name(0), "alpha");
        assert!(view.rename_row(0, "c").is_err());
        assert!(view.rename_row(0, "  ").is_err());

        assert_eq!(view.move_rows(&[1, 2], -1), 0..2);
        assert_eq!(view.names(), ["c", "d", "alpha"]);
        assert_eq!(row(&view, 2), "ATG---CCCAAA");
        assert!(view.delete_rows(&[0, 1, 2]).is_err());

        assert!(view.undo());
        assert_eq!(view.names(), ["alpha", "c", "d"]);
        assert!(view.undo() && view.undo());
        assert_eq!(view.names(), ["a", "b", "c", "d"]);
        assert!(!view.is_edited() && !view.can_undo());
        assert!(view.redo());
        assert_eq!(view.names(), ["a", "c", "d"]);
    }

    #[test]
    fn test_sites() {
        let (mut view, _dir) = fixture();
        assert_eq!(view.delete_sites(&[(3, 6)]).unwrap(), 3);
        assert_eq!(view.length(), 9);
        assert_eq!(row(&view, 1), "ATGCCCAAG");
        // Reads across the deleted run, and single residues.
        assert_eq!(view.tile(1, 1, 2, 3), b"GCC");
        assert_eq!(view.residue(1, 3), Some(b'C'));
        assert_eq!(view.ungapped_position(1, 8), Some(9));
        assert_eq!(view.window_stats(9, 0, 1)[0].end, 9);

        assert_eq!(view.delete_sites(&[(0, 1), (8, 20)]).unwrap(), 2);
        assert_eq!(row(&view, 0), "TGCCCAA");
        assert!(view.delete_sites(&[(0, 7)]).is_err());
        assert!(view.undo() && view.undo());
        assert_eq!(view.length(), 12);
    }

    #[test]
    fn test_trim_gap_sites() {
        let (mut view, _dir) = fixture();
        assert_eq!(view.trim_gap_sites(), 2);
        assert_eq!(row(&view, 0), "ATG-CCCAAA");
        assert_eq!(row(&view, 2), "ATGACCC---");
        assert_eq!(view.trim_gap_sites(), 0);
    }

    #[test]
    fn test_partitions_follow_sites() {
        let (mut view, dir) = fixture();
        let track = track(&view, &dir);
        view.trim_gap_sites();
        let edited = view.edited_partitions(&track).unwrap();
        assert_eq!(
            spans(&edited),
            vec![("gene1".into(), 1, 4), ("gene2".into(), 5, 10)]
        );
        view.delete_sites(&[(0, 4)]).unwrap();
        let edited = view.edited_partitions(&track).unwrap();
        assert_eq!(spans(&edited), vec![("gene2".into(), 1, 6)]);
    }

    #[test]
    fn test_codon_ranges_keep_step() {
        let (mut view, _dir) = fixture();
        view.delete_sites(&[(1, 2)]).unwrap();
        // Sites 1, 4, 7, and 10 become 1, 3, 6, and 9.
        let ranges = PartitionTrack::remap_range(&SiteRange::with_step(1, 12, 3), |site| {
            view.layout.edited_site(site)
        });
        assert_eq!(
            ranges,
            vec![SiteRange::with_step(1, 1, 3), SiteRange::with_step(3, 9, 3)]
        );
    }

    #[test]
    fn test_save_as_formats() {
        let (mut view, dir) = fixture();
        view.delete_rows(&[2]).unwrap();
        view.trim_gap_sites();
        let formats = [
            ("out.fas", OutputFmt::Fasta),
            ("out_int.fas", OutputFmt::FastaInt),
            ("out.nex", OutputFmt::Nexus),
            ("out_int.nex", OutputFmt::NexusInt),
            ("out.phy", OutputFmt::Phylip),
            ("out_int.phy", OutputFmt::PhylipInt),
        ];
        for (name, fmt) in formats {
            let path = dir.path().join(name);
            view.save_as(&path, &fmt, None).unwrap();
            let saved = AlignmentView::open(&path, &InputFmt::Auto, &DataType::Dna).unwrap();
            assert_eq!(saved.names(), view.names(), "{}", name);
            for r in 0..view.rows() {
                assert_eq!(row(&saved, r), row(&view, r), "{}", name);
            }
        }
        let open = dir.path().join("edit.fas");
        assert!(view.save_as(&open, &OutputFmt::Fasta, None).is_err());
    }

    #[test]
    fn test_save_as_partitions() {
        let (mut view, dir) = fixture();
        let track = track(&view, &dir);
        view.trim_gap_sites();

        let nexus = dir.path().join("embedded.nex");
        view.save_as(
            &nexus,
            &OutputFmt::Nexus,
            Some((&track, &PartitionFmt::Charset)),
        )
        .unwrap();
        let found = PartitionTrack::detect(&nexus, 10).unwrap().unwrap();
        assert!(found.is_embedded);
        assert_eq!(
            spans(&found),
            spans(&view.edited_partitions(&track).unwrap())
        );

        let fasta = dir.path().join("sidecar.fas");
        view.save_as(
            &fasta,
            &OutputFmt::Fasta,
            Some((&track, &PartitionFmt::Raxml)),
        )
        .unwrap();
        let found = PartitionTrack::detect(&fasta, 10).unwrap().unwrap();
        assert!(!found.is_embedded);
        assert_eq!(found.partitions.len(), 2);

        let phylip = dir.path().join("bad.phy");
        assert!(
            view.save_as(
                &phylip,
                &OutputFmt::Phylip,
                Some((&track, &PartitionFmt::Charset))
            )
            .is_err()
        );
    }

    #[test]
    fn test_save_over_mapped_file() {
        let (mut view, dir) = fixture();
        let track = track(&view, &dir);
        view.delete_rows(&[3]).unwrap();
        view.trim_gap_sites();
        let saved = view.save(Some(&track)).unwrap().unwrap();
        assert_eq!(view.names(), ["a", "b", "c"]);
        assert_eq!(view.length(), 10);
        assert!(!view.is_edited() && !view.can_undo());
        assert_eq!(
            spans(&saved),
            vec![("gene1".into(), 1, 4), ("gene2".into(), 5, 10)]
        );
        let text = fs::read_to_string(dir.path().join("edit.fas")).unwrap();
        assert_eq!(text, ">a\nATG-CCCAAA\n>b\nATGCCCCAAG\n>c\nATGACCC---\n");
        assert!(!dir.path().join(".edit.fas.segul-save").exists());
    }
}
