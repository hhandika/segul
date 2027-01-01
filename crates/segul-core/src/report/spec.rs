//! Canonical task kinds and strongly typed parameter specifications shared
//! across SEGUL CLI, SEGUI, and PySEGUL.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use anyhow::{Context, Result};
use segul_plot::typst::recipe::FigureRecipe;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Canonical identifier for every SEGUL operation that emits `report.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum TaskKind {
    #[serde(rename = "align.summary")]
    AlignSummary,
    #[serde(rename = "align.distance")]
    AlignDistance,
    #[serde(rename = "align.concat")]
    AlignConcat,
    #[serde(rename = "align.convert")]
    AlignConvert,
    #[serde(rename = "align.filter")]
    AlignFilter,
    #[serde(rename = "align.split")]
    AlignSplit,
    #[serde(rename = "align.trim")]
    AlignTrim,
    #[serde(rename = "align.edit")]
    AlignEdit,
    #[serde(rename = "align.unalign")]
    AlignUnalign,
    #[serde(rename = "partition.convert")]
    PartitionConvert,
    #[serde(rename = "contig.summary")]
    ContigSummary,
    #[serde(rename = "read.summary")]
    ReadSummary,
    #[serde(rename = "figure.compose")]
    FigureCompose,
    #[serde(rename = "download")]
    Download,
    #[serde(rename = "maf.summary")]
    MafSummary,
    #[serde(rename = "maf.convert")]
    MafConvert,
    #[serde(rename = "sequence.add")]
    SequenceAdd,
    #[serde(rename = "sequence.extract")]
    SequenceExtract,
    #[serde(rename = "sequence.filter")]
    SequenceFilter,
    #[serde(rename = "sequence.id")]
    SequenceId,
    #[serde(rename = "sequence.remove")]
    SequenceRemove,
    #[serde(rename = "sequence.rename")]
    SequenceRename,
    #[serde(rename = "sequence.translate")]
    SequenceTranslate,
    #[serde(rename = "sequence.transpose")]
    SequenceTranspose,
    #[serde(rename = "tree.collapse")]
    TreeCollapse,
    #[serde(rename = "tree.convert")]
    TreeConvert,
    #[serde(rename = "tree.distance")]
    TreeDistance,
    #[serde(rename = "tree.edit")]
    TreeEdit,
    #[serde(rename = "tree.infer")]
    TreeInfer,
    #[serde(rename = "tree.rename")]
    TreeRename,
    #[serde(rename = "tree.summary")]
    TreeSummary,
}

impl TaskKind {
    /// Dotted canonical string name (e.g., `"align.summary"`).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::AlignSummary => "align.summary",
            Self::AlignDistance => "align.distance",
            Self::AlignConcat => "align.concat",
            Self::AlignConvert => "align.convert",
            Self::AlignFilter => "align.filter",
            Self::AlignSplit => "align.split",
            Self::AlignTrim => "align.trim",
            Self::AlignEdit => "align.edit",
            Self::AlignUnalign => "align.unalign",
            Self::PartitionConvert => "partition.convert",
            Self::ContigSummary => "contig.summary",
            Self::ReadSummary => "read.summary",
            Self::FigureCompose => "figure.compose",
            Self::Download => "download",
            Self::MafSummary => "maf.summary",
            Self::MafConvert => "maf.convert",
            Self::SequenceAdd => "sequence.add",
            Self::SequenceExtract => "sequence.extract",
            Self::SequenceFilter => "sequence.filter",
            Self::SequenceId => "sequence.id",
            Self::SequenceRemove => "sequence.remove",
            Self::SequenceRename => "sequence.rename",
            Self::SequenceTranslate => "sequence.translate",
            Self::SequenceTranspose => "sequence.transpose",
            Self::TreeCollapse => "tree.collapse",
            Self::TreeConvert => "tree.convert",
            Self::TreeDistance => "tree.distance",
            Self::TreeEdit => "tree.edit",
            Self::TreeInfer => "tree.infer",
            Self::TreeRename => "tree.rename",
            Self::TreeSummary => "tree.summary",
        }
    }

    /// Concise human-readable title for UI and Methods text.
    pub fn label(self) -> &'static str {
        match self {
            Self::AlignSummary => "Alignment summary",
            Self::AlignDistance => "Pairwise genetic distance",
            Self::AlignConcat => "Alignment concatenation",
            Self::AlignConvert => "Alignment format conversion",
            Self::AlignFilter => "Alignment filtering",
            Self::AlignSplit => "Alignment splitting",
            Self::AlignTrim => "Alignment trimming",
            Self::AlignEdit => "Alignment editing",
            Self::AlignUnalign => "Alignment unalignment",
            Self::PartitionConvert => "Partition conversion",
            Self::ContigSummary => "Contig summary",
            Self::ReadSummary => "Read summary",
            Self::FigureCompose => "Figure composition",
            Self::Download => "Download",
            Self::MafSummary => "MAF summary",
            Self::MafConvert => "MAF conversion",
            Self::SequenceAdd => "Sequence addition",
            Self::SequenceExtract => "Sequence extraction",
            Self::SequenceFilter => "Sequence filtering",
            Self::SequenceId => "Sequence ID extraction",
            Self::SequenceRemove => "Sequence removal",
            Self::SequenceRename => "Sequence ID renaming",
            Self::SequenceTranslate => "Sequence translation",
            Self::SequenceTranspose => "Sequence transposition",
            Self::TreeCollapse => "Tree branch collapsing",
            Self::TreeConvert => "Tree format conversion",
            Self::TreeDistance => "Tree distance",
            Self::TreeEdit => "Tree editing",
            Self::TreeInfer => "Tree inference",
            Self::TreeRename => "Tree tip renaming",
            Self::TreeSummary => "Tree summary",
        }
    }

    /// Whether this task repeats edits made in a viewer, which fit one file.
    pub fn is_edit(self) -> bool {
        matches!(self, Self::AlignEdit | Self::TreeEdit)
    }

    /// Whether this task has an interactive chart/table viewer in CLI/SEGUI.
    pub fn has_interactive_viewer(self) -> bool {
        matches!(
            self,
            Self::AlignSummary | Self::AlignDistance | Self::ContigSummary | Self::ReadSummary
        )
    }
}

impl std::fmt::Display for TaskKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for TaskKind {
    type Err = String;

    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        match s.trim() {
            "align.summary" => Ok(Self::AlignSummary),
            "align.distance" => Ok(Self::AlignDistance),
            "align.concat" => Ok(Self::AlignConcat),
            "align.convert" => Ok(Self::AlignConvert),
            "align.filter" => Ok(Self::AlignFilter),
            "align.split" => Ok(Self::AlignSplit),
            "align.trim" => Ok(Self::AlignTrim),
            "align.edit" => Ok(Self::AlignEdit),
            "align.unalign" => Ok(Self::AlignUnalign),
            "partition.convert" => Ok(Self::PartitionConvert),
            "contig.summary" => Ok(Self::ContigSummary),
            "read.summary" => Ok(Self::ReadSummary),
            "figure.compose" => Ok(Self::FigureCompose),
            "download" => Ok(Self::Download),
            "maf.summary" => Ok(Self::MafSummary),
            "maf.convert" => Ok(Self::MafConvert),
            "sequence.add" => Ok(Self::SequenceAdd),
            "sequence.extract" => Ok(Self::SequenceExtract),
            "sequence.filter" => Ok(Self::SequenceFilter),
            "sequence.id" => Ok(Self::SequenceId),
            "sequence.remove" => Ok(Self::SequenceRemove),
            "sequence.rename" => Ok(Self::SequenceRename),
            "sequence.translate" => Ok(Self::SequenceTranslate),
            "sequence.transpose" => Ok(Self::SequenceTranspose),
            "tree.collapse" => Ok(Self::TreeCollapse),
            "tree.convert" => Ok(Self::TreeConvert),
            "tree.distance" => Ok(Self::TreeDistance),
            "tree.edit" => Ok(Self::TreeEdit),
            "tree.infer" => Ok(Self::TreeInfer),
            "tree.rename" => Ok(Self::TreeRename),
            "tree.summary" => Ok(Self::TreeSummary),
            _ => Err(format!("Unknown SEGUL task kind '{}'", s)),
        }
    }
}

/// Typed parameters for all SEGUL tasks, dispatched explicitly by [`TaskKind`].
#[derive(Debug, Clone, PartialEq)]
pub enum TaskParameters {
    AlignSummary(AlignSummaryParams),
    AlignDistance(AlignDistanceParams),
    AlignConcat(AlignConcatParams),
    AlignConvert(AlignConvertParams),
    AlignFilter(AlignFilterParams),
    AlignSplit(AlignSplitParams),
    AlignTrim(AlignTrimParams),
    AlignEdit(AlignEditParams),
    AlignUnalign(AlignUnalignParams),
    PartitionConvert(PartitionConvertParams),
    ContigSummary(ContigSummaryParams),
    ReadSummary(ReadSummaryParams),
    FigureCompose(Box<FigureComposeParams>),
    Download(DownloadParams),
    MafSummary(MafSummaryParams),
    MafConvert(MafConvertParams),
    SequenceAdd(SequenceAddParams),
    SequenceExtract(SequenceExtractParams),
    SequenceFilter(SequenceFilterParams),
    SequenceId(SequenceIdParams),
    SequenceRemove(SequenceRemoveParams),
    SequenceRename(SequenceRenameParams),
    SequenceTranslate(SequenceTranslateParams),
    SequenceTranspose(SequenceTransposeParams),
    TreeCollapse(TreeCollapseParams),
    TreeConvert(TreeConvertParams),
    TreeDistance(TreeDistanceParams),
    TreeEdit(Box<TreeEditParams>),
    TreeInfer(TreeInferParams),
    TreeRename(TreeRenameParams),
    TreeSummary(TreeSummaryParams),
}

impl TaskParameters {
    /// Parse raw JSON parameters according to `kind`.
    pub fn from_json_value(kind: TaskKind, value: &Value) -> Result<Self> {
        let v = value.clone();
        let parsed = match kind {
            TaskKind::AlignSummary => Self::AlignSummary(serde_json::from_value(v)?),
            TaskKind::AlignDistance => Self::AlignDistance(serde_json::from_value(v)?),
            TaskKind::AlignConcat => Self::AlignConcat(serde_json::from_value(v)?),
            TaskKind::AlignConvert => Self::AlignConvert(serde_json::from_value(v)?),
            TaskKind::AlignFilter => Self::AlignFilter(serde_json::from_value(v)?),
            TaskKind::AlignSplit => Self::AlignSplit(serde_json::from_value(v)?),
            TaskKind::AlignTrim => Self::AlignTrim(serde_json::from_value(v)?),
            TaskKind::AlignEdit => Self::AlignEdit(serde_json::from_value(v)?),
            TaskKind::AlignUnalign => Self::AlignUnalign(serde_json::from_value(v)?),
            TaskKind::PartitionConvert => Self::PartitionConvert(serde_json::from_value(v)?),
            TaskKind::ContigSummary => Self::ContigSummary(serde_json::from_value(v)?),
            TaskKind::ReadSummary => Self::ReadSummary(serde_json::from_value(v)?),
            TaskKind::FigureCompose => Self::FigureCompose(serde_json::from_value(v)?),
            TaskKind::Download => Self::Download(serde_json::from_value(v)?),
            TaskKind::MafSummary => Self::MafSummary(serde_json::from_value(v)?),
            TaskKind::MafConvert => Self::MafConvert(serde_json::from_value(v)?),
            TaskKind::SequenceAdd => Self::SequenceAdd(serde_json::from_value(v)?),
            TaskKind::SequenceExtract => Self::SequenceExtract(serde_json::from_value(v)?),
            TaskKind::SequenceFilter => Self::SequenceFilter(serde_json::from_value(v)?),
            TaskKind::SequenceId => Self::SequenceId(serde_json::from_value(v)?),
            TaskKind::SequenceRemove => Self::SequenceRemove(serde_json::from_value(v)?),
            TaskKind::SequenceRename => Self::SequenceRename(serde_json::from_value(v)?),
            TaskKind::SequenceTranslate => Self::SequenceTranslate(serde_json::from_value(v)?),
            TaskKind::SequenceTranspose => Self::SequenceTranspose(serde_json::from_value(v)?),
            TaskKind::TreeCollapse => Self::TreeCollapse(serde_json::from_value(v)?),
            TaskKind::TreeConvert => Self::TreeConvert(serde_json::from_value(v)?),
            TaskKind::TreeDistance => Self::TreeDistance(serde_json::from_value(v)?),
            TaskKind::TreeEdit => Self::TreeEdit(serde_json::from_value(v)?),
            TaskKind::TreeInfer => Self::TreeInfer(serde_json::from_value(v)?),
            TaskKind::TreeRename => Self::TreeRename(serde_json::from_value(v)?),
            TaskKind::TreeSummary => Self::TreeSummary(serde_json::from_value(v)?),
        };
        Ok(parsed)
    }

    /// Serialize parameters to a JSON object.
    pub fn to_json_value(&self) -> Result<Value> {
        let v = match self {
            Self::AlignSummary(p) => serde_json::to_value(p),
            Self::AlignDistance(p) => serde_json::to_value(p),
            Self::AlignConcat(p) => serde_json::to_value(p),
            Self::AlignConvert(p) => serde_json::to_value(p),
            Self::AlignFilter(p) => serde_json::to_value(p),
            Self::AlignSplit(p) => serde_json::to_value(p),
            Self::AlignTrim(p) => serde_json::to_value(p),
            Self::AlignEdit(p) => serde_json::to_value(p),
            Self::AlignUnalign(p) => serde_json::to_value(p),
            Self::PartitionConvert(p) => serde_json::to_value(p),
            Self::ContigSummary(p) => serde_json::to_value(p),
            Self::ReadSummary(p) => serde_json::to_value(p),
            Self::FigureCompose(p) => serde_json::to_value(p),
            Self::Download(p) => serde_json::to_value(p),
            Self::MafSummary(p) => serde_json::to_value(p),
            Self::MafConvert(p) => serde_json::to_value(p),
            Self::SequenceAdd(p) => serde_json::to_value(p),
            Self::SequenceExtract(p) => serde_json::to_value(p),
            Self::SequenceFilter(p) => serde_json::to_value(p),
            Self::SequenceId(p) => serde_json::to_value(p),
            Self::SequenceRemove(p) => serde_json::to_value(p),
            Self::SequenceRename(p) => serde_json::to_value(p),
            Self::SequenceTranslate(p) => serde_json::to_value(p),
            Self::SequenceTranspose(p) => serde_json::to_value(p),
            Self::TreeCollapse(p) => serde_json::to_value(p),
            Self::TreeConvert(p) => serde_json::to_value(p),
            Self::TreeDistance(p) => serde_json::to_value(p),
            Self::TreeEdit(p) => serde_json::to_value(p),
            Self::TreeInfer(p) => serde_json::to_value(p),
            Self::TreeRename(p) => serde_json::to_value(p),
            Self::TreeSummary(p) => serde_json::to_value(p),
        };
        v.context("Failed serializing task parameters")
    }
}

/// Records saved from public databases, and how they were written.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DownloadParams {
    pub records: Vec<DownloadRecordSpec>,
    /// How sequences are split across files, when not the default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grouping: Option<String>,
    /// How sequences are named, when not the default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub naming: Option<String>,
    /// Gene the coding sequences were filtered by.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub gene: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub file_name: String,
    /// Whether coding sequences start at their first complete codon.
    #[serde(default)]
    pub trim_to_frame: bool,
}

/// One saved record.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DownloadRecordSpec {
    pub database: String,
    pub content: String,
    pub accession: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub organism: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub length: Option<u64>,
    #[serde(default)]
    pub codon_start: u32,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub gene: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reference: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub doi: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub license: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<DownloadFileSpec>,
}

/// A remote file of a record.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DownloadFileSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size_bytes: Option<u64>,
    /// MD5 from the database.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub md5: Option<String>,
}

/// A composed figure and everything that draws it again.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FigureComposeParams {
    /// Name of the figure file. Pages of SVG and PNG add a number to it.
    pub file_name: String,
    /// Font the text was drawn with.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font_family: Option<String>,
    /// Primary inputs each source reads, by source id.
    #[serde(default)]
    pub sources: BTreeMap<String, FigureSourceInputs>,
    /// Set for a tree or chart exported alone, without a page around it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub standalone: Option<StandaloneFigure>,
    pub figure: FigureRecipe,
}

/// A figure of the first source alone. The recipe holds its theme,
/// background, and format.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct StandaloneFigure {
    /// Width in millimeters; none sizes it to the content.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width_mm: Option<f64>,
}

/// Primary inputs of one figure source, by index.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct FigureSourceInputs {
    pub file: usize,
    /// The right tree of a tanglegram.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub right: Option<usize>,
}

impl FigureComposeParams {
    /// The figure with its sources read from `inputs`, in report order.
    pub fn recipe(&self, inputs: &[PathBuf]) -> Result<FigureRecipe> {
        let input = |index: usize| -> Result<&Path> {
            inputs
                .get(index)
                .map(PathBuf::as_path)
                .with_context(|| format!("The figure needs input file {}", index + 1))
        };
        let mut recipe = self.figure.clone();
        for (id, source) in &mut recipe.sources {
            let Some(files) = self.sources.get(id) else {
                continue;
            };
            source.path = input(files.file)?.to_path_buf();
            if let (Some(right), Some(settings)) = (files.right, source.settings.as_object_mut()) {
                settings.insert(
                    "right_path".to_string(),
                    serde_json::to_value(input(right)?)?,
                );
            }
        }
        Ok(recipe)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlignSummaryParams {
    pub input_format: String,
    pub datatype: String,
    /// Completeness step in percent. Defaults to 5 when missing.
    #[serde(default = "default_align_summary_interval")]
    pub interval: usize,
    #[serde(default)]
    pub per_locus: bool,
    pub prefix: Option<String>,
}

// Matches `stats::sequence::DEFAULT_INTERVAL`, which needs the `align` feature.
fn default_align_summary_interval() -> usize {
    5
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "method", rename_all = "snake_case")]
pub enum DistanceGroupingSpec {
    Delimiter { delimiter: String, fields: usize },
    Regex { pattern: String },
    MapFile { path: String },
    Auto,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlignDistanceParams {
    pub input_format: String,
    pub datatype: String,
    pub model: String,
    pub triangle: String,
    pub diagonal: Option<String>,
    pub long_format: bool,
    pub grouping: Option<DistanceGroupingSpec>,
    pub resolved_grouping: Option<DistanceGroupingSpec>,
    pub prefix: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlignConcatParams {
    pub input_format: String,
    pub datatype: String,
    pub output_format: String,
    pub partition_format: String,
    #[serde(default)]
    pub sort: bool,
    pub prefix: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlignConvertParams {
    pub input_format: String,
    pub datatype: String,
    pub output_format: String,
    pub sort: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AlignFilterCriterion {
    MinTaxPercent {
        percent: f64,
        resolved_min_taxa: Option<usize>,
    },
    MinTaxCount {
        min_taxa: usize,
    },
    MinLen {
        min_len: usize,
    },
    MaxLen {
        max_len: usize,
    },
    MinParsInf {
        min_pars_inf: usize,
    },
    MaxParsInf {
        max_pars_inf: usize,
    },
    PercentInf {
        percent_inf: f64,
        resolved_min_pinf: Option<usize>,
    },
    MissingData {
        max_missing: f64,
    },
    TaxonAll {
        taxa: Vec<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AlignFilterParams {
    pub input_format: String,
    pub datatype: String,
    pub criterion: AlignFilterCriterion,
    pub concat: bool,
    pub output_format: Option<String>,
    pub partition_format: Option<String>,
    pub prefix: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlignSplitParams {
    pub input_format: String,
    pub datatype: String,
    pub output_format: String,
    pub partition_format: String,
    pub skip_checking: bool,
    pub prefix: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AlignTrimCriterion {
    /// Keep sites with at most this share of gaps and missing data.
    MissingData { max_missing: f64 },
    /// Keep parsimony informative sites with at least this many shared states.
    ParsInf { min_pars_inf: usize },
    /// Keep sites under a gap cutoff found for each alignment.
    AutoGap,
    /// Keep parsimony informative and constant sites.
    Singletons,
    /// Keep sites with at most this entropy, from 0 to 1, averaged over
    /// `window` sites on each side.
    Entropy {
        max_entropy: f64,
        #[serde(default)]
        window: usize,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AlignTrimParams {
    pub input_format: String,
    pub datatype: String,
    pub output_format: String,
    /// Sites are kept when they meet every criterion. Older reports have one,
    /// under `criterion`.
    #[serde(alias = "criterion", deserialize_with = "one_or_many")]
    pub criteria: Vec<AlignTrimCriterion>,
    #[serde(default)]
    pub codon: bool,
    #[serde(default)]
    pub ends_only: bool,
    #[serde(default)]
    pub min_block: Option<usize>,
    #[serde(default)]
    pub save_removed: bool,
}

fn one_or_many<'de, D>(deserializer: D) -> std::result::Result<Vec<AlignTrimCriterion>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum OneOrMany {
        One(AlignTrimCriterion),
        Many(Vec<AlignTrimCriterion>),
    }
    Ok(match OneOrMany::deserialize(deserializer)? {
        OneOrMany::One(criterion) => vec![criterion],
        OneOrMany::Many(criteria) => criteria,
    })
}

/// The file edits were made to. They only fit that file.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EditedSource {
    /// None when checksums were off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blake3: Option<String>,
    pub size_bytes: u64,
    /// Whether the edited file took its place.
    pub is_replaced: bool,
}

/// An alignment after edits, as the rows and sites kept from its file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AlignEditParams {
    pub source: EditedSource,
    pub input_format: String,
    pub datatype: String,
    pub output_format: String,
    pub file_name: String,
    /// Format of the partitions written, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub partition_format: Option<String>,
    /// Partitions of the file before the edits.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub partitions: Vec<EditPartition>,
    pub source_taxa: usize,
    pub source_sites: usize,
    /// Rows kept, from the top. None when every row stayed as it was.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub taxa: Option<Vec<EditedTaxon>>,
    /// First and last of each run of sites kept, counted from 1.
    pub kept_sites: Vec<(usize, usize)>,
    /// Trimming used for some of the edits.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub trimming: Vec<EditTrimming>,
}

/// A row kept from the file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EditedTaxon {
    /// Place in the file, counted from 1.
    pub row: usize,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EditPartition {
    pub name: String,
    /// First site, last site, and step of each range, counted from 1.
    pub ranges: Vec<(usize, usize, usize)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

/// Settings of a trimming applied while editing.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EditTrimming {
    pub criteria: Vec<AlignTrimCriterion>,
    #[serde(default)]
    pub codon: bool,
    #[serde(default)]
    pub ends_only: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_block: Option<usize>,
}

/// A tree after edits.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TreeEditParams {
    pub source: EditedSource,
    pub output_format: String,
    pub file_name: String,
    #[serde(default)]
    pub gzip: bool,
    /// Place of the edited tree in the file, counted from 0.
    pub tree_index: usize,
    /// Writes the other trees of the file too.
    pub all_trees: bool,
    /// Root, clade order, and collapsed branches, as a tree view records
    /// them.
    pub view: Value,
    /// New tip names by the name in the file.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub tip_names: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlignUnalignParams {
    pub input_format: String,
    pub datatype: String,
    pub output_format: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartitionConvertParams {
    pub datatype: String,
    pub input_partition_format: String,
    pub output_partition_format: String,
    pub skip_checking: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContigSummaryParams {
    pub input_format: String,
    pub prefix: Option<String>,
    /// Shortest contig included, in bp.
    #[serde(default)]
    pub min_length: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadSummaryParams {
    pub input_format: String,
    pub mode: String,
    pub phred: String,
    pub dup_sketch_size: usize,
    pub qc_profile: String,
    pub prefix: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MafSummaryParams {
    pub naming: String,
    pub ref_species: Option<String>,
    pub resolved_ref_species: Option<String>,
    pub species: Option<Vec<String>>,
    pub prefix: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MafConvertParams {
    pub output_format: String,
    pub group_by: String,
    pub clip: bool,
    pub strand_aware: bool,
    pub naming: String,
    pub ref_species: Option<String>,
    pub resolved_ref_species: Option<String>,
    pub species: Option<Vec<String>>,
    pub min_block_len: Option<usize>,
    pub min_species: Option<usize>,
    pub min_score: Option<f64>,
    pub write_unmatched: bool,
    pub prefix: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SequenceAddParams {
    pub input_format: String,
    pub dest_format: String,
    pub datatype: String,
    pub output_format: String,
    pub added_only: bool,
    pub single_file: bool,
    pub include_filename: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SequenceExtractParams {
    pub input_format: String,
    pub datatype: String,
    pub output_format: String,
    pub mode: String,
    pub ids: Option<Vec<String>>,
    pub regex: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SequenceFilterCriterion {
    MinLength { min_length: usize },
    MaxLength { max_length: usize },
    MaxGap { max_gap: f64 },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SequenceFilterParams {
    pub input_format: String,
    pub datatype: String,
    pub output_format: String,
    pub criterion: SequenceFilterCriterion,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SequenceIdParams {
    pub input_format: String,
    pub datatype: String,
    pub map_id: bool,
    pub prefix: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SequenceRemoveParams {
    pub input_format: String,
    pub datatype: String,
    pub output_format: String,
    pub mode: String,
    pub ids: Option<Vec<String>>,
    pub regex: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SequenceRenameParams {
    pub input_format: String,
    pub datatype: String,
    pub output_format: String,
    pub dry_run: bool,
    pub mode: String,
    pub from: Option<String>,
    pub to: Option<String>,
    pub all_matches: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SequenceTranslateParams {
    pub input_format: String,
    pub datatype: String,
    pub output_format: String,
    pub table: String,
    pub reading_frame: usize,
    pub auto_frame: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SequenceTransposeParams {
    pub input_format: String,
    pub datatype: String,
    pub output_format: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TreeConvertParams {
    pub input_format: String,
    pub output_format: String,
    pub translate: bool,
    pub strip_annotations: bool,
    pub gzip: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TreeCollapseParams {
    pub input_format: String,
    pub output_format: String,
    pub cutoff: f64,
    pub support_value: Option<String>,
    pub translate: bool,
    pub strip_annotations: bool,
    pub gzip: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TreeRenameParams {
    pub input_format: String,
    pub output_format: String,
    pub dry_run: bool,
    pub mode: String,
    pub from: Option<String>,
    pub to: Option<String>,
    pub all_matches: bool,
    pub translate: bool,
    pub strip_annotations: bool,
    pub gzip: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TreeInferParams {
    pub input_format: String,
    pub datatype: String,
    pub method: String,
    pub model: Option<String>,
    pub parsimony_search: Option<String>,
    pub swap: Option<String>,
    pub replicates: Option<usize>,
    pub gap_mode: Option<String>,
    pub mp_branch_lengths: Option<String>,
    pub bootstrap: usize,
    pub seed: u64,
    pub rooting: String,
    pub outgroup: Option<Vec<String>>,
    pub output_format: String,
    pub single_file: bool,
    pub translate: bool,
    pub gzip: bool,
    pub prefix: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TreeSummaryParams {
    pub input_format: String,
    pub method: String,
    pub burnin: String,
    pub min_clade_prob: f64,
    pub rooted_mode: String,
    pub mcc_scoring: String,
    pub branch_lengths: String,
    pub support_format: String,
    pub support_placement: String,
    pub hpd_level: f64,
    pub summarize_annotations: bool,
    pub allow_partial_taxa: bool,
    pub rooting: String,
    pub outgroup: Option<Vec<String>>,
    pub output_format: String,
    pub translate: bool,
    pub strip_annotations: bool,
    pub gzip: bool,
    pub prefix: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TreeDistanceParams {
    pub input_format: String,
    pub mode: String,
    pub metrics: Vec<String>,
    pub burnin: String,
    #[serde(default)]
    pub subsample: String,
    pub rooted_mode: String,
    pub allow_partial_taxa: bool,
    pub triangle: String,
    pub diagonal: String,
    pub long_format: bool,
    pub prefix: Option<String>,
}

/// Canonical string helpers for `segul-core` enums so `report.json`
/// parameters always match `FromStr` across CLI, SEGUI, and PySEGUL.
pub mod canonical {
    use crate::helper::types::{
        ContigFmt, DataType, GeneticCodes, InputFmt, OutputFmt, PartitionFmt, PhredOffset,
        SeqReadFmt, SummaryMode,
    };

    pub fn input_fmt(fmt: &InputFmt) -> &'static str {
        match fmt {
            InputFmt::Auto => "auto",
            InputFmt::Fasta => "fasta",
            InputFmt::Nexus => "nexus",
            InputFmt::Phylip => "phylip",
        }
    }

    pub fn output_fmt(fmt: &OutputFmt) -> &'static str {
        match fmt {
            OutputFmt::Fasta => "fasta",
            OutputFmt::Nexus => "nexus",
            OutputFmt::Phylip => "phylip",
            OutputFmt::FastaInt => "fasta-int",
            OutputFmt::NexusInt => "nexus-int",
            OutputFmt::PhylipInt => "phylip-int",
        }
    }

    pub fn partition_fmt(fmt: &PartitionFmt) -> &'static str {
        match fmt {
            PartitionFmt::Charset => "charset",
            PartitionFmt::CharsetCodon => "charset-codon",
            PartitionFmt::Nexus => "nexus",
            PartitionFmt::NexusCodon => "nexus-codon",
            PartitionFmt::Raxml => "raxml",
            PartitionFmt::RaxmlCodon => "raxml-codon",
        }
    }

    pub fn datatype(dt: &DataType) -> &'static str {
        match dt {
            DataType::Dna => "dna",
            DataType::Aa => "aa",
            DataType::Ignore => "ignore",
        }
    }

    pub fn contig_fmt(fmt: &ContigFmt) -> &'static str {
        match fmt {
            ContigFmt::Auto => "auto",
            ContigFmt::Fasta => "fasta",
            ContigFmt::Gzip => "gzip",
        }
    }

    pub fn read_fmt(fmt: &SeqReadFmt) -> &'static str {
        match fmt {
            SeqReadFmt::Auto => "auto",
            SeqReadFmt::Fastq => "fastq",
            SeqReadFmt::Gzip => "gzip",
        }
    }

    pub fn phred(phred: PhredOffset) -> &'static str {
        match phred {
            PhredOffset::Auto => "auto",
            PhredOffset::Phred33 => "33",
            PhredOffset::Phred64 => "64",
        }
    }

    pub fn summary_mode(mode: &SummaryMode) -> &'static str {
        match mode {
            SummaryMode::Minimal => "minimal",
            SummaryMode::Basic => "basic",
            SummaryMode::Complete => "complete",
        }
    }

    pub fn genetic_code(code: &GeneticCodes) -> &'static str {
        match code {
            GeneticCodes::StandardCode => "1",
            GeneticCodes::VertMtDna => "2",
            GeneticCodes::YeastMtDna => "3",
            GeneticCodes::MoldProtCoelMtDna => "4",
            GeneticCodes::InvertMtDna => "5",
            GeneticCodes::CilDasHexNu => "6",
            GeneticCodes::EchiFlatwormMtDna => "9",
            GeneticCodes::EuplotidNu => "10",
            GeneticCodes::BacArchPlantPlast => "11",
            GeneticCodes::AltYeastNu => "12",
            GeneticCodes::AsciMtDna => "13",
            GeneticCodes::AltFlatwormMtDna => "14",
            GeneticCodes::ChlorMtDna => "16",
            GeneticCodes::TrematodeMtDna => "21",
            GeneticCodes::ScenedesmusMtDna => "22",
            GeneticCodes::ThrausMtDna => "23",
            GeneticCodes::RhabdopMtDna => "24",
            GeneticCodes::CaDivSR1GraciBac => "25",
            GeneticCodes::PachyNu => "26",
            GeneticCodes::MesodiniumNu => "29",
            GeneticCodes::PeritrichNu => "30",
            GeneticCodes::CephalodiscidaeMtDna => "33",
        }
    }

    #[cfg(any(feature = "align", feature = "tree"))]
    pub fn distance_model(model: &crate::stats::distance::DistanceModel) -> &'static str {
        use crate::stats::distance::DistanceModel;
        match model {
            DistanceModel::Uncorrected => "p",
            DistanceModel::JukesCantor => "jc69",
            DistanceModel::Kimura2P => "k2p",
            DistanceModel::TamuraNei => "tn93",
            DistanceModel::Poisson => "poisson",
        }
    }

    #[cfg(any(feature = "align", feature = "tree"))]
    pub fn matrix_triangle(t: crate::stats::distance::MatrixTriangle) -> &'static str {
        use crate::stats::distance::MatrixTriangle;
        match t {
            MatrixTriangle::Full => "full",
            MatrixTriangle::Lower => "lower",
            MatrixTriangle::Upper => "upper",
        }
    }

    #[cfg(feature = "align")]
    pub fn matrix_diagonal(d: crate::core::align::distance::MatrixDiagonal) -> &'static str {
        use crate::core::align::distance::MatrixDiagonal;
        match d {
            MatrixDiagonal::Zero => "zero",
            MatrixDiagonal::Blank => "blank",
            MatrixDiagonal::Na => "na",
            MatrixDiagonal::GroupMean => "mean",
            MatrixDiagonal::GroupMax => "max",
        }
    }

    #[cfg(feature = "maf")]
    pub fn sample_naming(n: crate::core::maf::SampleNaming) -> &'static str {
        use crate::core::maf::SampleNaming;
        match n {
            SampleNaming::AssemblyPrefix => "assembly_prefix",
            SampleNaming::FullSource => "full_source",
        }
    }

    #[cfg(feature = "tree")]
    pub fn tree_fmt(fmt: &crate::parser::tree::TreeFmt) -> &'static str {
        use crate::parser::tree::TreeFmt;
        match fmt {
            TreeFmt::Auto => "auto",
            TreeFmt::Newick => "newick",
            TreeFmt::ExtendedNewick => "enewick",
            TreeFmt::Nexus => "nexus",
            TreeFmt::PhyloXml => "phyloxml",
            TreeFmt::NeXml => "nexml",
        }
    }

    #[cfg(feature = "tree")]
    pub fn tree_output_fmt(fmt: &crate::parser::tree::TreeOutputFmt) -> &'static str {
        use crate::parser::tree::TreeOutputFmt;
        match fmt {
            TreeOutputFmt::Newick => "newick",
            TreeOutputFmt::ExtendedNewick => "enewick",
            TreeOutputFmt::Nexus => "nexus",
            TreeOutputFmt::PhyloXml => "phyloxml",
            TreeOutputFmt::NeXml => "nexml",
        }
    }
}
