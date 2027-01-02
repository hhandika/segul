//! Reports of edits saved from a viewer, and repeating the edits.

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};

use super::edit::Layout;
use super::{AlignmentView, PartitionTrack};
use crate::helper::types::{DataType, Header, InputFmt, OutputFmt, Partition, PartitionFmt};
use crate::report::edit::{SavedEdits, report_path_beside};
use crate::report::spec::{
    AlignEditParams, EditPartition, EditedSource, EditedTaxon, TaskKind, canonical,
};
use crate::report::stats::AlignEditStats;
use crate::report::{PendingReport, ReportContext, RunReportBuilder, WrittenReport};
use crate::writer::sequences::{RowSource, write_rows};

// Rows of a view, from the top.
struct ChosenRows<'a> {
    view: &'a AlignmentView,
    rows: &'a [usize],
}

impl RowSource for ChosenRows<'_> {
    fn row_count(&self) -> usize {
        self.rows.len()
    }

    fn row_id(&self, row: usize) -> &str {
        self.view.row_id(self.rows[row])
    }

    fn row_len(&self, row: usize) -> usize {
        RowSource::row_len(self.view, self.rows[row])
    }

    fn read_row(&self, row: usize, site: usize, out: &mut [u8]) {
        self.view.read_row(self.rows[row], site, out);
    }
}

// What a save writes, read before it starts.
struct Edits {
    params: AlignEditParams,
    stats: AlignEditStats,
    pending: anyhow::Result<PendingReport>,
}

impl Edits {
    fn finish(mut self, files: &[PathBuf], output: &Path) -> anyhow::Result<WrittenReport> {
        let pending = self.pending?;
        self.params.source = pending.source(self.params.source.is_replaced);
        let outputs: Vec<(&str, PathBuf)> = files
            .iter()
            .enumerate()
            .map(|(i, f)| (if i == 0 { "alignment" } else { "partition" }, f.clone()))
            .collect();
        let path = report_path_beside(output, self.params.source.is_replaced)?;
        pending.finish(&self.params, &self.stats, &outputs, &path)
    }
}

impl AlignmentView {
    /// Like [`Self::save`], with a report beside the file that repeats the
    /// edits on a copy of the original.
    pub fn save_with_report(
        &mut self,
        track: Option<&PartitionTrack>,
        context: &ReportContext,
    ) -> anyhow::Result<(Option<PartitionTrack>, SavedEdits)> {
        let path = self.path.clone();
        let part_fmt = track.and_then(|t| self.own_partition_format(t));
        let partitions = track.zip(part_fmt.as_ref());
        let output_fmt = self.own_format()?;
        let edits = self.edits_to(&path, &output_fmt, partitions, None, true, context);
        let mut files = vec![path.clone()];
        files.extend(
            partitions
                .filter(|(track, _)| !track.is_embedded)
                .map(|(track, _)| track.source.clone()),
        );
        let saved = self.save(track)?;
        let report = edits.finish(&files, &path);
        Ok((saved, SavedEdits { files, report }))
    }

    /// Like [`Self::save_as`], with a report beside the file that repeats
    /// the edits.
    pub fn save_as_with_report(
        &self,
        path: &Path,
        output_fmt: &OutputFmt,
        partitions: Option<(&PartitionTrack, &PartitionFmt)>,
        context: &ReportContext,
    ) -> anyhow::Result<SavedEdits> {
        let partitions = partitions.filter(|(track, _)| self.edited_partitions(track).is_some());
        let edits = self.edits_to(path, output_fmt, partitions, None, false, context);
        let files = self.write_copy(path, output_fmt, partitions)?;
        let report = edits.finish(&files, path);
        Ok(SavedEdits { files, report })
    }

    /// Writes only `rows` to `path` as FASTA, with a report beside it that
    /// writes them again. Fails when the file exists.
    pub fn save_rows_with_report(
        &self,
        rows: &[usize],
        path: &Path,
        context: &ReportContext,
    ) -> anyhow::Result<SavedEdits> {
        if rows.is_empty() || rows.iter().any(|&row| row >= self.rows()) {
            bail!("Failed to save: no such sequences");
        }
        let output_fmt = OutputFmt::Fasta;
        let edits = self.edits_to(path, &output_fmt, None, Some(rows), false, context);
        let file = File::create_new(path)
            .with_context(|| format!("Failed to write {}", path.display()))?;
        let mut writer = BufWriter::new(file);
        let chosen = ChosenRows { view: self, rows };
        write_rows(&mut writer, &chosen, &Header::new(), &output_fmt)
            .and_then(|()| Ok(writer.flush()?))
            .with_context(|| format!("Failed to write {}", path.display()))?;
        let files = vec![path.to_path_buf()];
        let report = edits.finish(&files, path);
        Ok(SavedEdits { files, report })
    }

    /// Edits a freshly opened file as recorded in `params`. Fails when its
    /// taxa or sites differ from the file the edits were made to.
    pub fn apply_edits(&mut self, params: &AlignEditParams) -> anyhow::Result<()> {
        if self.is_edited() {
            bail!("Failed to repeat the edits: the alignment has other edits");
        }
        if self.rows() != params.source_taxa || self.source_length() != params.source_sites {
            bail!(
                "Failed to repeat the edits: they need {} taxa and {} sites",
                params.source_taxa,
                params.source_sites
            );
        }
        let layout = Layout::recorded(params, &self.names)?;
        if layout != self.layout {
            self.edit(layout);
        }
        Ok(())
    }

    /// Makes the edits in `params` to `file` again, in `output_dir`. Fails
    /// with [`OriginalFileNeeded`](crate::report::edit::OriginalFileNeeded)
    /// when `file` is not the original.
    pub fn repeat_edits(
        params: &AlignEditParams,
        file: &Path,
        output_dir: &Path,
        context: &ReportContext,
    ) -> anyhow::Result<WrittenReport> {
        params.source.check(file)?;
        let parse = anyhow::Error::msg::<String>;
        let input_fmt: InputFmt = params.input_format.parse().map_err(parse)?;
        let datatype: DataType = params.datatype.parse().map_err(parse)?;
        let output_fmt: OutputFmt = params.output_format.parse().map_err(parse)?;
        let part_fmt: Option<PartitionFmt> = params
            .partition_format
            .as_ref()
            .map(|f| f.parse().map_err(parse))
            .transpose()?;
        // The name may come from a report someone else wrote.
        let name = Path::new(&params.file_name)
            .file_name()
            .context("Failed reading the alignment file name")?;
        let output = output_dir.join(name);
        if output.exists() {
            bail!("{} already exists. Use another folder", output.display());
        }
        let mut view = Self::open(file, &input_fmt, &datatype)?;
        view.apply_edits(params)?;
        // The partition file may have changed, so the recorded ones are used.
        let partitions = params.partitions.iter().map(to_partition).collect();
        let track = PartitionTrack::new(file.to_path_buf(), true, partitions, params.source_sites);
        fs::create_dir_all(output_dir)
            .with_context(|| format!("Failed creating {}", output_dir.display()))?;
        view.save_as_with_report(
            &output,
            &output_fmt,
            track.as_ref().zip(part_fmt.as_ref()),
            context,
        )?
        .report
    }

    // The edits a save to `output` writes, and its report with the inputs
    // read. `rows` leaves out the others.
    fn edits_to(
        &self,
        output: &Path,
        output_fmt: &OutputFmt,
        partitions: Option<(&PartitionTrack, &PartitionFmt)>,
        rows: Option<&[usize]>,
        is_replaced: bool,
        context: &ReportContext,
    ) -> Edits {
        let source_names = &self.edits.saved_names();
        let every_row: Vec<usize> = (0..self.rows()).collect();
        let taxa: Vec<EditedTaxon> = rows
            .unwrap_or(&every_row)
            .iter()
            .map(|&row| {
                let source = self.layout.source_row(row);
                let name = source_names[source].clone();
                EditedTaxon {
                    row: source + 1,
                    new_name: (self.names[row] != name).then(|| self.names[row].clone()),
                    name,
                }
            })
            .collect();
        let source_sites = self.source_length();
        let kept_sites = self.layout.kept_sites();
        let sites: usize = kept_sites
            .iter()
            .map(|(first, last)| last + 1 - first)
            .sum();
        let taxa_renamed = taxa.iter().filter(|t| t.new_name.is_some()).count();
        let is_reordered = !taxa.is_sorted_by_key(|t| t.row);
        let stats = AlignEditStats {
            taxa: taxa.len(),
            sites,
            taxa_removed: source_names.len() - taxa.len(),
            taxa_renamed,
            is_reordered,
            sites_removed: source_sites - sites,
        };
        let has_row_edits = stats.taxa_removed > 0 || taxa_renamed > 0 || is_reordered;
        let datatype = if self.is_dna {
            DataType::Dna
        } else {
            DataType::Aa
        };
        let params = AlignEditParams {
            source: EditedSource {
                is_replaced,
                ..EditedSource::default()
            },
            input_format: canonical::input_fmt(&self.input_fmt).to_string(),
            datatype: canonical::datatype(&datatype).to_string(),
            output_format: canonical::output_fmt(output_fmt).to_string(),
            file_name: output
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
            partition_format: partitions.map(|(_, f)| canonical::partition_fmt(f).to_string()),
            partitions: partitions
                .map(|(track, _)| track.partitions.iter().map(to_recorded).collect())
                .unwrap_or_default(),
            source_taxa: source_names.len(),
            source_sites,
            taxa: has_row_edits.then_some(taxa),
            kept_sites,
            trimming: self.layout.trimming().to_vec(),
        };
        let dir = output
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let part_file = partitions
            .filter(|(track, _)| !track.is_embedded)
            .map(|(track, _)| ("partition", track.source.clone()));
        let pending = RunReportBuilder::new(TaskKind::AlignEdit, context)
            .primary_inputs(std::slice::from_ref(&self.path))
            .auxiliary_inputs(part_file)
            .link_same_folder()
            .read_inputs(dir);
        Edits {
            params,
            stats,
            pending,
        }
    }
}

impl Layout {
    // The layout of a file with `names` after the edits in `params`.
    fn recorded(params: &AlignEditParams, names: &[String]) -> anyhow::Result<Self> {
        let invalid = || anyhow::anyhow!("Failed to repeat the edits: the report is damaged");
        let (rows, new_names) = match &params.taxa {
            None => ((0..names.len()).collect(), names.to_vec()),
            Some(taxa) => {
                let mut seen = HashSet::new();
                let mut rows = Vec::with_capacity(taxa.len());
                let mut new_names = Vec::with_capacity(taxa.len());
                for taxon in taxa {
                    let row = taxon.row.checked_sub(1).ok_or_else(invalid)?;
                    if !seen.insert(row) {
                        return Err(invalid());
                    }
                    if names.get(row) != Some(&taxon.name) {
                        bail!(
                            "Failed to repeat the edits: taxon {} has another name",
                            taxon.row
                        );
                    }
                    rows.push(row);
                    new_names.push(taxon.new_name.clone().unwrap_or(taxon.name.clone()));
                }
                (rows, new_names)
            }
        };
        let mut next = 1;
        let mut runs = Vec::with_capacity(params.kept_sites.len());
        for &(first, last) in &params.kept_sites {
            if first < next || last < first || last > params.source_sites {
                return Err(invalid());
            }
            runs.push((first - 1, last));
            next = last + 1;
        }
        if rows.is_empty() || (runs.is_empty() && params.source_sites > 0) {
            return Err(invalid());
        }
        Ok(Self::from_parts(
            rows,
            new_names,
            runs,
            params.trimming.clone(),
        ))
    }
}

fn to_recorded(partition: &Partition) -> EditPartition {
    EditPartition {
        name: partition.gene.clone(),
        ranges: partition
            .effective_ranges()
            .iter()
            .map(|r| (r.start, r.end, r.step))
            .collect(),
        model: partition.model.clone(),
    }
}

fn to_partition(partition: &EditPartition) -> Partition {
    let ranges = partition
        .ranges
        .iter()
        .map(|&(start, end, step)| crate::helper::types::SiteRange::with_step(start, end, step))
        .collect();
    Partition::from_ranges(&partition.name, ranges, partition.model.clone())
}

#[cfg(test)]
mod test {
    use tempfile::TempDir;

    use super::*;
    use crate::core::align::trim::TrimOptions;
    use crate::report::RunReport;
    use crate::report::checksum::ChecksumMode;
    use crate::report::edit::OriginalFileNeeded;
    use crate::report::rerun::{RerunOptions, rerun_report};
    use crate::report::spec::AlignTrimCriterion;
    use crate::report::verify::{VerifyScope, verify_report};

    const NEXUS: &str = "#NEXUS\nbegin data;\ndimensions ntax=4 nchar=12;\n\
        format datatype=dna missing=? gap=-;\nmatrix\n\
        A ACGTACGTACGT\nB ACG-ACGTAC-T\nC ACGTTCGTACGA\nD ACG-ACCTACGT\n;\nend;\n\
        begin sets;\ncharset one = 1-6;\ncharset two = 7-12;\nend;\n";

    fn input(dir: &TempDir) -> PathBuf {
        let path = dir.path().join("loci.nex");
        fs::write(&path, NEXUS).unwrap();
        path
    }

    fn open(path: &Path) -> (AlignmentView, Option<PartitionTrack>) {
        let view = AlignmentView::open(path, &InputFmt::Auto, &DataType::Ignore).unwrap();
        let track = PartitionTrack::detect(path, view.length()).unwrap();
        (view, track)
    }

    // Row B deleted, D first and renamed, and sites 4 and 7 to 8 removed.
    fn edit(view: &mut AlignmentView) {
        view.delete_rows(&[1]).unwrap();
        view.move_rows(&[2], -2);
        view.rename_row(0, "Delta").unwrap();
        let options = TrimOptions {
            criteria: vec![AlignTrimCriterion::MissingData { max_missing: 0.2 }],
            ..TrimOptions::default()
        };
        view.delete_trimmed_sites(&[(3, 4)], &options).unwrap();
        view.delete_sites(&[(5, 7)]).unwrap();
    }

    fn rerun(report: &Path, output: &Path, input: Option<&Path>) -> anyhow::Result<RunReport> {
        let options = RerunOptions {
            output_dir: Some(output.to_path_buf()),
            input_file: input.map(Path::to_path_buf),
            ..RerunOptions::default()
        };
        rerun_report(report, &options)
    }

    fn assert_same(a: &Path, b: &Path) {
        assert_eq!(
            fs::read_to_string(a).unwrap(),
            fs::read_to_string(b).unwrap(),
            "{}",
            a.display()
        );
    }

    #[test]
    fn test_rerun_writes_the_same_copy() {
        for (name, fmt, part_fmt, part_name) in [
            (
                "out.nex",
                OutputFmt::Nexus,
                Some(PartitionFmt::Charset),
                None,
            ),
            (
                "out.phy",
                OutputFmt::Phylip,
                Some(PartitionFmt::Raxml),
                Some("out_partition.txt"),
            ),
            ("out.fas", OutputFmt::Fasta, None, None),
        ] {
            let dir = TempDir::new().unwrap();
            let path = input(&dir);
            let (mut view, track) = open(&path);
            edit(&mut view);
            let output = dir.path().join(name);
            let partitions = track.as_ref().zip(part_fmt.as_ref());
            let saved = view
                .save_as_with_report(&output, &fmt, partitions, &ReportContext::default())
                .unwrap();
            let report = saved.report.unwrap();
            assert_eq!(saved.files.len(), 1 + usize::from(part_name.is_some()));
            let stats = report.report.statistics.as_ref().unwrap();
            assert_eq!(stats["taxa_removed"], 1);
            assert_eq!(stats["taxa_renamed"], 1);
            assert_eq!(stats["is_reordered"], true);
            assert_eq!(stats["sites_removed"], 3);
            assert_eq!(
                report.report.parameters["trimming"]
                    .as_array()
                    .unwrap()
                    .len(),
                1
            );
            let again = dir.path().join("again");
            rerun(&report.path, &again, None).unwrap();
            assert_same(&output, &again.join(name));
            if let Some(part) = part_name {
                assert_same(&dir.path().join(part), &again.join(part));
            }
        }
    }

    #[test]
    fn test_replaced_file_needs_the_original() {
        let dir = TempDir::new().unwrap();
        let path = input(&dir);
        let original = dir.path().join("original.nex");
        fs::copy(&path, &original).unwrap();
        // The report of the task that wrote the file stays.
        let context = ReportContext::default();
        let made = dir.path().join("loci_report.json");
        RunReportBuilder::new(TaskKind::AlignConcat, &context)
            .outputs(dir.path(), [("alignment", path.clone())])
            .write_report(&made)
            .unwrap();
        let (mut view, track) = open(&path);
        edit(&mut view);
        let (track, saved) = view.save_with_report(track.as_ref(), &context).unwrap();
        let first = saved.report.unwrap();
        assert_eq!(first.path, dir.path().join("loci-2_report.json"));
        assert_eq!(
            RunReport::from_path(&made).unwrap().kind,
            TaskKind::AlignConcat
        );
        assert_eq!(first.report.run.parent_reports.len(), 1);
        let edited = dir.path().join("edited.nex");
        fs::copy(&path, &edited).unwrap();
        let check = verify_report(&first.path, None, None, VerifyScope::All).unwrap();
        assert!(check.passed);

        let again = dir.path().join("again");
        for wrong in [None, Some(edited.as_path())] {
            let err = rerun(&first.path, &again, wrong).unwrap_err();
            assert!(err.downcast_ref::<OriginalFileNeeded>().is_some(), "{err}");
        }
        rerun(&first.path, &again, Some(&original)).unwrap();
        assert_same(&edited, &again.join("loci.nex"));
        // A rerun never replaces a file.
        assert!(rerun(&first.path, &again, Some(&original)).is_err());

        // A second save keeps the first report and links to it.
        view.delete_rows(&[0]).unwrap();
        let (_, saved) = view.save_with_report(track.as_ref(), &context).unwrap();
        let second = saved.report.unwrap();
        assert!(first.path.is_file());
        assert_ne!(first.path, second.path);
        assert_eq!(second.report.run.parent_reports.len(), 1);
        let last = dir.path().join("last");
        rerun(&second.path, &last, Some(&edited)).unwrap();
        assert_same(&path, &last.join("loci.nex"));
    }

    #[test]
    fn test_chosen_rows_and_no_checksums() {
        let dir = TempDir::new().unwrap();
        let path = input(&dir);
        let (view, _) = open(&path);
        let output = dir.path().join("loci-selected.fas");
        let context = ReportContext {
            checksum_mode: ChecksumMode::None,
            ..ReportContext::default()
        };
        let saved = view
            .save_rows_with_report(&[2, 0], &output, &context)
            .unwrap();
        let report = saved.report.unwrap();
        assert!(report.report.inputs.primary[0].checksum().is_none());
        let again = dir.path().join("again");
        rerun(&report.path, &again, None).unwrap();
        assert_same(&output, &again.join("loci-selected.fas"));
        assert!(view.save_rows_with_report(&[0], &output, &context).is_err());

        // Without a checksum, the size and taxa still have to match.
        fs::write(&path, NEXUS.replace("\nC ", "\nZ ")).unwrap();
        let err = rerun(&report.path, &dir.path().join("other"), None).unwrap_err();
        assert!(err.to_string().contains("taxon 3"), "{err}");
    }
}
