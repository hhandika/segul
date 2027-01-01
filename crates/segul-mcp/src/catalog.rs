//! Complete catalog of all 27 SEGUL tasks, their categories, JSON parameter
//! schemas, and CLI command previews (for `strict` / workflow-planning mode).

use segul_core::report::TaskKind;
use serde::Serialize;
use serde_json::{Value, json};

/// Whether a task is a read-only analysis or a file-producing transform.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskCategory {
    Analyze,
    Transform,
}

/// Compact task entry returned by `segul_list_tasks`.
#[derive(Debug, Clone, Serialize)]
pub struct TaskCatalogEntry {
    pub kind: &'static str,
    pub category: TaskCategory,
    pub label: &'static str,
    pub summary: &'static str,
    pub auxiliary_roles: &'static [&'static str],
}

/// Detailed task specification returned by `segul_describe_task`.
#[derive(Debug, Clone, Serialize)]
pub struct TaskDescription {
    pub kind: &'static str,
    pub category: TaskCategory,
    pub label: &'static str,
    pub summary: &'static str,
    pub auxiliary_roles: &'static [&'static str],
    pub parameters_schema: Value,
    pub example_parameters: Value,
    pub cli_subcommand: &'static str,
}

/// The 27 SEGUL tasks assistants can start, in display order. Figures come
/// from the SEGUI composer, so they are only rerun from reports.
pub const ALL_TASKS: &[TaskKind] = &[
    TaskKind::AlignSummary,
    TaskKind::AlignDistance,
    TaskKind::AlignConcat,
    TaskKind::AlignConvert,
    TaskKind::AlignFilter,
    TaskKind::AlignSplit,
    TaskKind::AlignTrim,
    TaskKind::AlignUnalign,
    TaskKind::PartitionConvert,
    TaskKind::ContigSummary,
    TaskKind::ReadSummary,
    TaskKind::MafSummary,
    TaskKind::MafConvert,
    TaskKind::SequenceAdd,
    TaskKind::SequenceExtract,
    TaskKind::SequenceFilter,
    TaskKind::SequenceId,
    TaskKind::SequenceRemove,
    TaskKind::SequenceRename,
    TaskKind::SequenceTranslate,
    TaskKind::SequenceTranspose,
    TaskKind::TreeCollapse,
    TaskKind::TreeConvert,
    TaskKind::TreeDistance,
    TaskKind::TreeInfer,
    TaskKind::TreeRename,
    TaskKind::TreeSummary,
];

/// Return whether `kind` belongs to `segul_analyze` or `segul_transform`.
pub fn category_of(kind: TaskKind) -> TaskCategory {
    match kind {
        TaskKind::AlignSummary
        | TaskKind::AlignDistance
        | TaskKind::ContigSummary
        | TaskKind::ReadSummary
        | TaskKind::MafSummary
        | TaskKind::SequenceId
        | TaskKind::TreeDistance
        | TaskKind::TreeSummary => TaskCategory::Analyze,
        _ => TaskCategory::Transform,
    }
}

/// List all 27 tasks with concise descriptions.
pub fn list_tasks(filter: Option<TaskCategory>) -> Vec<TaskCatalogEntry> {
    ALL_TASKS
        .iter()
        .copied()
        .filter(|k| filter.is_none_or(|cat| category_of(*k) == cat))
        .map(|k| TaskCatalogEntry {
            kind: k.as_str(),
            category: category_of(k),
            label: k.label(),
            summary: summary_of(k),
            auxiliary_roles: auxiliary_roles_of(k),
        })
        .collect()
}

/// Return full parameter schema and example payload for one `TaskKind`.
pub fn describe_task(kind: TaskKind) -> TaskDescription {
    TaskDescription {
        kind: kind.as_str(),
        category: category_of(kind),
        label: kind.label(),
        summary: summary_of(kind),
        auxiliary_roles: auxiliary_roles_of(kind),
        parameters_schema: schema_of(kind),
        example_parameters: example_of(kind),
        cli_subcommand: cli_subcommand_of(kind),
    }
}

/// Render an equivalent `segul` CLI command preview for dry-run / `strict` mode.
pub fn cli_preview(kind: TaskKind, input_hint: &str, output_hint: &str, params: &Value) -> String {
    let base = cli_subcommand_of(kind);
    let mut parts = vec![
        format!("segul {}", base),
        format!("--dir {}", input_hint),
        format!("--output {}", output_hint),
    ];
    if let Some(obj) = params.as_object() {
        for (k, v) in obj {
            match v {
                Value::Null => {}
                Value::Bool(true) => parts.push(format!("--{}", k.replace('_', "-"))),
                Value::Bool(false) => {}
                Value::String(s) if !s.is_empty() => {
                    parts.push(format!("--{} {}", k.replace('_', "-"), s));
                }
                Value::Number(n) => {
                    parts.push(format!("--{} {}", k.replace('_', "-"), n));
                }
                _ => {}
            }
        }
    }
    parts.join(" ")
}

fn summary_of(kind: TaskKind) -> &'static str {
    match kind {
        TaskKind::AlignSummary => "Compute locus, taxon, and dataset alignment summary statistics",
        TaskKind::AlignDistance => "Compute pairwise genetic distances across alignments",
        TaskKind::AlignConcat => "Concatenate multiple alignments and write a partition file",
        TaskKind::AlignConvert => "Convert alignments between FASTA, NEXUS, and PHYLIP formats",
        TaskKind::AlignFilter => {
            "Filter alignments by taxon completeness, length, PIS, or missingness"
        }
        TaskKind::AlignSplit => "Split a concatenated alignment into loci using a partition file",
        TaskKind::AlignTrim => "Trim alignment sites by gaps, informative sites, or entropy",
        TaskKind::AlignUnalign => {
            "Strip gap characters to convert alignments into unaligned sequences"
        }
        TaskKind::PartitionConvert => {
            "Convert partition files between NEXUS, charset, and RAxML formats"
        }
        TaskKind::ContigSummary => {
            "Compute contig assembly statistics (N50, L50, auN, GC, length bins)"
        }
        TaskKind::ReadSummary => {
            "Compute FASTQ read QC statistics, length/GC/Q-score distributions"
        }
        TaskKind::AlignEdit => "Repeat the edits of an alignment from its report",
        TaskKind::TreeEdit => "Repeat the edits of a tree from its report",
        TaskKind::FigureCompose => "Draw a composed figure again from its report",
        TaskKind::Download => "Download records again from a report, outside this server",
        TaskKind::MafSummary => "Summarize whole-genome MAF alignments across files and species",
        TaskKind::MafConvert => "Extract and filter MAF blocks or BED loci into alignments",
        TaskKind::SequenceAdd => "Add sequences from source files into destination files",
        TaskKind::SequenceExtract => "Extract sequences matching IDs, regex, or a file list",
        TaskKind::SequenceFilter => "Filter individual sequences by length or gap proportion",
        TaskKind::SequenceId => "Extract unique sequence IDs and optional sample distribution map",
        TaskKind::SequenceRemove => "Remove sequences matching IDs, regex, or a file list",
        TaskKind::SequenceRename => "Rename sequence IDs via CSV map, string replacement, or regex",
        TaskKind::SequenceTranslate => {
            "Translate DNA sequences to amino acids using NCBI genetic codes"
        }
        TaskKind::SequenceTranspose => "Transpose per-locus sequence files into per-taxon files",
        TaskKind::TreeCollapse => "Collapse low-support internal tree branches below a cutoff",
        TaskKind::TreeConvert => {
            "Convert phylogenetic trees between Newick, NEXUS, PhyloXML, NeXML"
        }
        TaskKind::TreeDistance => "Compute RF, weighted RF, or KF distances between trees",
        TaskKind::TreeInfer => "Infer NJ, BioNJ, or maximum-parsimony trees from alignments",
        TaskKind::TreeRename => "Rename phylogenetic tree tip labels via map, string, or regex",
        TaskKind::TreeSummary => "Summarize posterior/bootstrap tree sets (majority-rule or MCC)",
    }
}

fn cli_subcommand_of(kind: TaskKind) -> &'static str {
    match kind {
        TaskKind::AlignSummary => "align summary",
        TaskKind::AlignDistance => "align distance",
        TaskKind::AlignConcat => "align concat",
        TaskKind::AlignConvert => "align convert",
        TaskKind::AlignFilter => "align filter",
        TaskKind::AlignSplit => "align split",
        TaskKind::AlignTrim => "align trim",
        TaskKind::AlignUnalign => "align unalign",
        TaskKind::PartitionConvert => "partition convert",
        TaskKind::ContigSummary => "contig summary",
        TaskKind::ReadSummary => "read summary",
        TaskKind::AlignEdit | TaskKind::TreeEdit | TaskKind::FigureCompose | TaskKind::Download => {
            "run"
        }
        TaskKind::MafSummary => "maf summary",
        TaskKind::MafConvert => "maf convert",
        TaskKind::SequenceAdd => "sequence add",
        TaskKind::SequenceExtract => "sequence extract",
        TaskKind::SequenceFilter => "sequence filter",
        TaskKind::SequenceId => "sequence id",
        TaskKind::SequenceRemove => "sequence remove",
        TaskKind::SequenceRename => "sequence rename",
        TaskKind::SequenceTranslate => "sequence translate",
        TaskKind::SequenceTranspose => "sequence transpose",
        TaskKind::TreeCollapse => "tree collapse",
        TaskKind::TreeConvert => "tree convert",
        TaskKind::TreeDistance => "tree distance",
        TaskKind::TreeInfer => "tree infer",
        TaskKind::TreeRename => "tree rename",
        TaskKind::TreeSummary => "tree summary",
    }
}

fn auxiliary_roles_of(kind: TaskKind) -> &'static [&'static str] {
    match kind {
        TaskKind::AlignDistance => &["group_map"],
        TaskKind::AlignSplit | TaskKind::AlignTrim => &["partition"],
        TaskKind::MafConvert => &["bed"],
        TaskKind::ReadSummary => &["adapters", "contaminants"],
        TaskKind::SequenceAdd => &["destination"],
        TaskKind::SequenceExtract | TaskKind::SequenceRemove => &["id_file"],
        TaskKind::SequenceRename | TaskKind::TreeRename => &["rename_map"],
        TaskKind::TreeDistance => &["target", "against"],
        _ => &[],
    }
}

fn enum_str(values: &[&str]) -> Value {
    json!({ "type": "string", "enum": values })
}

fn opt_str() -> Value {
    json!({ "type": ["string", "null"] })
}

fn input_fmt_schema() -> Value {
    enum_str(&["auto", "fasta", "nexus", "phylip"])
}

fn output_fmt_schema() -> Value {
    enum_str(&[
        "fasta",
        "nexus",
        "phylip",
        "fasta-int",
        "nexus-int",
        "phylip-int",
    ])
}

fn datatype_schema() -> Value {
    enum_str(&["dna", "aa", "ignore"])
}

fn part_fmt_schema() -> Value {
    enum_str(&[
        "charset",
        "charset-codon",
        "nexus",
        "nexus-codon",
        "raxml",
        "raxml-codon",
    ])
}

fn tree_fmt_schema() -> Value {
    enum_str(&["auto", "newick", "nexus", "phyloxml", "nexml"])
}

fn tree_out_fmt_schema() -> Value {
    enum_str(&["newick", "nexus", "phyloxml", "nexml"])
}

fn schema_of(kind: TaskKind) -> Value {
    match kind {
        TaskKind::AlignSummary => json!({
            "type": "object",
            "required": ["input_format", "datatype"],
            "properties": {
                "input_format": input_fmt_schema(),
                "datatype": datatype_schema(),
                "interval": { "type": "integer", "enum": [1, 2, 5, 10], "default": 5 },
                "per_locus": { "type": "boolean", "default": false },
                "prefix": opt_str()
            }
        }),
        TaskKind::AlignDistance => json!({
            "type": "object",
            "required": ["input_format", "datatype", "model", "triangle", "long_format"],
            "properties": {
                "input_format": input_fmt_schema(),
                "datatype": datatype_schema(),
                "model": enum_str(&["p", "jc69", "k2p", "tn93", "poisson"]),
                "triangle": enum_str(&["full", "lower", "upper"]),
                "diagonal": { "type": ["string", "null"], "enum": ["zero", "blank", "na", "mean", "max", null] },
                "long_format": { "type": "boolean", "default": false },
                "grouping": { "type": ["object", "null"] },
                "resolved_grouping": { "type": ["object", "null"] },
                "prefix": opt_str()
            }
        }),
        TaskKind::AlignConcat => json!({
            "type": "object",
            "required": ["input_format", "datatype", "output_format", "partition_format"],
            "properties": {
                "input_format": input_fmt_schema(),
                "datatype": datatype_schema(),
                "output_format": output_fmt_schema(),
                "partition_format": part_fmt_schema(),
                "sort": { "type": "boolean", "default": false },
                "prefix": opt_str()
            }
        }),
        TaskKind::AlignConvert => json!({
            "type": "object",
            "required": ["input_format", "datatype", "output_format", "sort"],
            "properties": {
                "input_format": input_fmt_schema(),
                "datatype": datatype_schema(),
                "output_format": output_fmt_schema(),
                "sort": { "type": "boolean", "default": false }
            }
        }),
        TaskKind::AlignFilter => json!({
            "type": "object",
            "required": ["input_format", "datatype", "criterion", "concat"],
            "properties": {
                "input_format": input_fmt_schema(),
                "datatype": datatype_schema(),
                "criterion": {
                    "type": "object",
                    "description": "Tagged by `kind`: min_tax_percent, min_tax_count, min_len, max_len, min_pars_inf, max_pars_inf, percent_inf, missing_data, or taxon_all"
                },
                "concat": { "type": "boolean", "default": false },
                "output_format": opt_str(),
                "partition_format": opt_str(),
                "prefix": opt_str()
            }
        }),
        TaskKind::AlignSplit => json!({
            "type": "object",
            "required": ["input_format", "datatype", "output_format", "partition_format", "skip_checking"],
            "properties": {
                "input_format": input_fmt_schema(),
                "datatype": datatype_schema(),
                "output_format": output_fmt_schema(),
                "partition_format": part_fmt_schema(),
                "skip_checking": { "type": "boolean", "default": false },
                "prefix": opt_str()
            }
        }),
        TaskKind::AlignTrim => json!({
            "type": "object",
            "required": ["input_format", "datatype", "output_format", "criteria"],
            "properties": {
                "input_format": input_fmt_schema(),
                "datatype": datatype_schema(),
                "output_format": output_fmt_schema(),
                "criteria": {
                    "type": "array",
                    "minItems": 1,
                    "items": { "type": "object" },
                    "description": "Sites must meet all of: {\"kind\":\"missing_data\",\"max_missing\":0.5}, {\"kind\":\"pars_inf\",\"min_pars_inf\":2}, {\"kind\":\"auto_gap\"}, {\"kind\":\"singletons\"}, {\"kind\":\"entropy\",\"max_entropy\":0.5,\"window\":0}"
                },
                "codon": { "type": "boolean", "default": false, "description": "Remove whole codons" },
                "ends_only": { "type": "boolean", "default": false, "description": "Trim only the alignment ends" },
                "min_block": { "type": ["integer", "null"], "description": "Shortest block of sites to keep" },
                "save_removed": { "type": "boolean", "default": false, "description": "Also write the removed sites" }
            }
        }),
        TaskKind::AlignUnalign => json!({
            "type": "object",
            "required": ["input_format", "datatype", "output_format"],
            "properties": {
                "input_format": input_fmt_schema(),
                "datatype": datatype_schema(),
                "output_format": output_fmt_schema()
            }
        }),
        TaskKind::PartitionConvert => json!({
            "type": "object",
            "required": ["datatype", "input_partition_format", "output_partition_format", "skip_checking"],
            "properties": {
                "datatype": datatype_schema(),
                "input_partition_format": part_fmt_schema(),
                "output_partition_format": part_fmt_schema(),
                "skip_checking": { "type": "boolean", "default": false }
            }
        }),
        TaskKind::ContigSummary => json!({
            "type": "object",
            "required": ["input_format"],
            "properties": {
                "input_format": enum_str(&["auto", "fasta", "gzip"]),
                "min_length": { "type": "integer", "minimum": 0, "default": 0 },
                "prefix": opt_str()
            }
        }),
        TaskKind::ReadSummary => json!({
            "type": "object",
            "required": ["input_format", "mode", "phred", "dup_sketch_size", "qc_profile"],
            "properties": {
                "input_format": enum_str(&["auto", "fastq", "gzip"]),
                "mode": enum_str(&["minimal", "basic", "complete"]),
                "phred": enum_str(&["auto", "33", "64"]),
                "dup_sketch_size": { "type": "integer", "default": 100000 },
                "qc_profile": enum_str(&["auto", "short-wgs", "amplicon", "long-ont", "long-hifi"]),
                "prefix": opt_str()
            }
        }),
        TaskKind::AlignEdit | TaskKind::TreeEdit | TaskKind::FigureCompose | TaskKind::Download => {
            json!({ "type": "object" })
        }
        TaskKind::MafSummary => json!({
            "type": "object",
            "required": ["naming"],
            "properties": {
                "naming": enum_str(&["assembly_prefix", "full_source"]),
                "ref_species": opt_str(),
                "resolved_ref_species": opt_str(),
                "species": { "type": ["array", "null"], "items": { "type": "string" } },
                "prefix": opt_str()
            }
        }),
        TaskKind::MafConvert => json!({
            "type": "object",
            "required": ["output_format", "group_by", "clip", "strand_aware", "naming", "write_unmatched"],
            "properties": {
                "output_format": output_fmt_schema(),
                "group_by": enum_str(&["block", "bed"]),
                "clip": { "type": "boolean", "default": true },
                "strand_aware": { "type": "boolean", "default": true },
                "naming": enum_str(&["assembly_prefix", "full_source"]),
                "ref_species": opt_str(),
                "resolved_ref_species": opt_str(),
                "species": { "type": ["array", "null"], "items": { "type": "string" } },
                "min_block_len": { "type": ["integer", "null"] },
                "min_species": { "type": ["integer", "null"] },
                "min_score": { "type": ["number", "null"] },
                "write_unmatched": { "type": "boolean", "default": false },
                "prefix": opt_str()
            }
        }),
        TaskKind::SequenceAdd => json!({
            "type": "object",
            "required": ["input_format", "dest_format", "datatype", "output_format", "added_only", "single_file", "include_filename"],
            "properties": {
                "input_format": input_fmt_schema(),
                "dest_format": input_fmt_schema(),
                "datatype": datatype_schema(),
                "output_format": output_fmt_schema(),
                "added_only": { "type": "boolean", "default": false },
                "single_file": { "type": "boolean", "default": false },
                "include_filename": { "type": "boolean", "default": false }
            }
        }),
        TaskKind::SequenceExtract => json!({
            "type": "object",
            "required": ["input_format", "datatype", "output_format", "mode"],
            "properties": {
                "input_format": input_fmt_schema(),
                "datatype": datatype_schema(),
                "output_format": output_fmt_schema(),
                "mode": enum_str(&["id", "file", "regex"]),
                "ids": { "type": ["array", "null"], "items": { "type": "string" } },
                "regex": opt_str()
            }
        }),
        TaskKind::SequenceFilter => json!({
            "type": "object",
            "required": ["input_format", "datatype", "output_format", "criterion"],
            "properties": {
                "input_format": input_fmt_schema(),
                "datatype": datatype_schema(),
                "output_format": output_fmt_schema(),
                "criterion": {
                    "type": "object",
                    "description": "min_length, max_length, or max_gap"
                }
            }
        }),
        TaskKind::SequenceId => json!({
            "type": "object",
            "required": ["input_format", "datatype", "map_id"],
            "properties": {
                "input_format": input_fmt_schema(),
                "datatype": datatype_schema(),
                "map_id": { "type": "boolean", "default": false },
                "prefix": opt_str()
            }
        }),
        TaskKind::SequenceRemove => json!({
            "type": "object",
            "required": ["input_format", "datatype", "output_format", "mode"],
            "properties": {
                "input_format": input_fmt_schema(),
                "datatype": datatype_schema(),
                "output_format": output_fmt_schema(),
                "mode": enum_str(&["id", "file", "regex"]),
                "ids": { "type": ["array", "null"], "items": { "type": "string" } },
                "regex": opt_str()
            }
        }),
        TaskKind::SequenceRename => json!({
            "type": "object",
            "required": ["input_format", "datatype", "output_format", "dry_run", "mode", "all_matches"],
            "properties": {
                "input_format": input_fmt_schema(),
                "datatype": datatype_schema(),
                "output_format": output_fmt_schema(),
                "dry_run": { "type": "boolean", "default": false },
                "mode": enum_str(&["file", "remove_str", "replace_str", "remove_regex", "replace_regex"]),
                "from": opt_str(),
                "to": opt_str(),
                "all_matches": { "type": "boolean", "default": false }
            }
        }),
        TaskKind::SequenceTranslate => json!({
            "type": "object",
            "required": ["input_format", "datatype", "output_format", "table", "reading_frame", "auto_frame"],
            "properties": {
                "input_format": input_fmt_schema(),
                "datatype": datatype_schema(),
                "output_format": output_fmt_schema(),
                "table": { "type": "string", "default": "1" },
                "reading_frame": { "type": "integer", "enum": [1, 2, 3], "default": 1 },
                "auto_frame": { "type": "boolean", "default": false }
            }
        }),
        TaskKind::SequenceTranspose => json!({
            "type": "object",
            "required": ["input_format", "datatype", "output_format"],
            "properties": {
                "input_format": input_fmt_schema(),
                "datatype": datatype_schema(),
                "output_format": output_fmt_schema()
            }
        }),
        TaskKind::TreeCollapse => json!({
            "type": "object",
            "required": ["input_format", "output_format", "cutoff", "translate", "strip_annotations", "gzip"],
            "properties": {
                "input_format": tree_fmt_schema(),
                "output_format": tree_out_fmt_schema(),
                "cutoff": { "type": "number" },
                "support_value": opt_str(),
                "translate": { "type": "boolean", "default": false },
                "strip_annotations": { "type": "boolean", "default": false },
                "gzip": { "type": "boolean", "default": false }
            }
        }),
        TaskKind::TreeConvert => json!({
            "type": "object",
            "required": ["input_format", "output_format", "translate", "strip_annotations", "gzip"],
            "properties": {
                "input_format": tree_fmt_schema(),
                "output_format": tree_out_fmt_schema(),
                "translate": { "type": "boolean", "default": false },
                "strip_annotations": { "type": "boolean", "default": false },
                "gzip": { "type": "boolean", "default": false }
            }
        }),
        TaskKind::TreeDistance => json!({
            "type": "object",
            "required": ["input_format", "mode", "metrics", "burnin", "rooted_mode", "allow_partial_taxa", "triangle", "diagonal", "long_format"],
            "properties": {
                "input_format": tree_fmt_schema(),
                "mode": enum_str(&["pairwise", "target", "between", "paired"]),
                "metrics": { "type": "array", "items": enum_str(&["rf", "nrf", "wrf", "kf"]) },
                "burnin": { "type": "string", "default": "0" },
                "subsample": { "type": "string", "default": "" },
                "rooted_mode": enum_str(&["auto", "rooted", "unrooted"]),
                "allow_partial_taxa": { "type": "boolean", "default": false },
                "triangle": enum_str(&["full", "lower", "upper"]),
                "diagonal": enum_str(&["zero", "blank", "na"]),
                "long_format": { "type": "boolean", "default": false },
                "prefix": opt_str()
            }
        }),
        TaskKind::TreeInfer => json!({
            "type": "object",
            "required": ["input_format", "datatype", "method", "bootstrap", "seed", "rooting", "output_format", "single_file", "translate", "gzip"],
            "properties": {
                "input_format": input_fmt_schema(),
                "datatype": datatype_schema(),
                "method": enum_str(&["nj", "bionj", "mp"]),
                "model": opt_str(),
                "parsimony_search": opt_str(),
                "swap": opt_str(),
                "replicates": { "type": ["integer", "null"] },
                "gap_mode": opt_str(),
                "mp_branch_lengths": opt_str(),
                "bootstrap": { "type": "integer", "default": 0 },
                "seed": { "type": "integer", "default": 42 },
                "rooting": enum_str(&["unrooted", "midpoint", "outgroup"]),
                "outgroup": { "type": ["array", "null"], "items": { "type": "string" } },
                "output_format": tree_out_fmt_schema(),
                "single_file": { "type": "boolean", "default": false },
                "translate": { "type": "boolean", "default": false },
                "gzip": { "type": "boolean", "default": false },
                "prefix": opt_str()
            }
        }),
        TaskKind::TreeRename => json!({
            "type": "object",
            "required": ["input_format", "output_format", "dry_run", "mode", "all_matches", "translate", "strip_annotations", "gzip"],
            "properties": {
                "input_format": tree_fmt_schema(),
                "output_format": tree_out_fmt_schema(),
                "dry_run": { "type": "boolean", "default": false },
                "mode": enum_str(&["file", "remove_str", "replace_str", "remove_regex", "replace_regex"]),
                "from": opt_str(),
                "to": opt_str(),
                "all_matches": { "type": "boolean", "default": false },
                "translate": { "type": "boolean", "default": false },
                "strip_annotations": { "type": "boolean", "default": false },
                "gzip": { "type": "boolean", "default": false }
            }
        }),
        TaskKind::TreeSummary => json!({
            "type": "object",
            "required": [
                "input_format", "method", "burnin", "min_clade_prob", "rooted_mode",
                "mcc_scoring", "branch_lengths", "support_format", "support_placement",
                "hpd_level", "summarize_annotations", "allow_partial_taxa", "rooting",
                "output_format", "translate", "strip_annotations", "gzip"
            ],
            "properties": {
                "input_format": tree_fmt_schema(),
                "method": enum_str(&["majority", "mcc", "strict"]),
                "burnin": { "type": "string", "default": "0" },
                "min_clade_prob": { "type": "number", "default": 0.5 },
                "rooted_mode": enum_str(&["auto", "rooted", "unrooted"]),
                "mcc_scoring": enum_str(&["product", "sum"]),
                "branch_lengths": enum_str(&["mean", "median", "ca"]),
                "support_format": enum_str(&["proportion", "percent"]),
                "support_placement": enum_str(&["label", "comment"]),
                "hpd_level": { "type": "number", "default": 0.95 },
                "summarize_annotations": { "type": "boolean", "default": true },
                "allow_partial_taxa": { "type": "boolean", "default": false },
                "rooting": enum_str(&["keep", "midpoint", "outgroup"]),
                "outgroup": { "type": ["array", "null"], "items": { "type": "string" } },
                "output_format": tree_out_fmt_schema(),
                "translate": { "type": "boolean", "default": false },
                "strip_annotations": { "type": "boolean", "default": false },
                "gzip": { "type": "boolean", "default": false },
                "prefix": opt_str()
            }
        }),
    }
}

/// Valid canonical example JSON for every `TaskKind` (verified by unit tests).
pub fn example_of(kind: TaskKind) -> Value {
    match kind {
        TaskKind::AlignSummary => json!({
            "input_format": "auto",
            "datatype": "dna",
            "interval": 5,
            "per_locus": false,
            "prefix": null
        }),
        TaskKind::AlignDistance => json!({
            "input_format": "auto",
            "datatype": "dna",
            "model": "k2p",
            "triangle": "lower",
            "diagonal": "zero",
            "long_format": false,
            "grouping": null,
            "resolved_grouping": null,
            "prefix": null
        }),
        TaskKind::AlignConcat => json!({
            "input_format": "auto",
            "datatype": "dna",
            "output_format": "nexus",
            "partition_format": "nexus",
            "sort": false,
            "prefix": null
        }),
        TaskKind::AlignConvert => json!({
            "input_format": "auto",
            "datatype": "dna",
            "output_format": "fasta",
            "sort": false
        }),
        TaskKind::AlignFilter => json!({
            "input_format": "auto",
            "datatype": "dna",
            "criterion": { "kind": "min_tax_percent", "percent": 0.8, "resolved_min_taxa": null },
            "concat": false,
            "output_format": null,
            "partition_format": null,
            "prefix": null
        }),
        TaskKind::AlignSplit => json!({
            "input_format": "auto",
            "datatype": "dna",
            "output_format": "fasta",
            "partition_format": "nexus",
            "skip_checking": false,
            "prefix": null
        }),
        TaskKind::AlignTrim => json!({
            "input_format": "auto",
            "datatype": "dna",
            "output_format": "fasta",
            "criteria": [{ "kind": "missing_data", "max_missing": 0.5 }]
        }),
        TaskKind::AlignUnalign => json!({
            "input_format": "auto",
            "datatype": "dna",
            "output_format": "fasta"
        }),
        TaskKind::PartitionConvert => json!({
            "datatype": "dna",
            "input_partition_format": "nexus",
            "output_partition_format": "raxml",
            "skip_checking": false
        }),
        TaskKind::ContigSummary => json!({
            "input_format": "auto",
            "min_length": 0,
            "prefix": null
        }),
        TaskKind::ReadSummary => json!({
            "input_format": "auto",
            "mode": "basic",
            "phred": "auto",
            "dup_sketch_size": 100000,
            "qc_profile": "auto",
            "prefix": null
        }),
        TaskKind::AlignEdit | TaskKind::TreeEdit | TaskKind::FigureCompose | TaskKind::Download => {
            json!({})
        }
        TaskKind::MafSummary => json!({
            "naming": "assembly_prefix",
            "ref_species": null,
            "resolved_ref_species": null,
            "species": null,
            "prefix": null
        }),
        TaskKind::MafConvert => json!({
            "output_format": "fasta",
            "group_by": "block",
            "clip": true,
            "strand_aware": true,
            "naming": "assembly_prefix",
            "ref_species": null,
            "resolved_ref_species": null,
            "species": null,
            "min_block_len": null,
            "min_species": null,
            "min_score": null,
            "write_unmatched": false,
            "prefix": null
        }),
        TaskKind::SequenceAdd => json!({
            "input_format": "auto",
            "dest_format": "auto",
            "datatype": "dna",
            "output_format": "fasta",
            "added_only": false,
            "single_file": false,
            "include_filename": false
        }),
        TaskKind::SequenceExtract => json!({
            "input_format": "auto",
            "datatype": "dna",
            "output_format": "fasta",
            "mode": "id",
            "ids": ["taxon_001"],
            "regex": null
        }),
        TaskKind::SequenceFilter => json!({
            "input_format": "auto",
            "datatype": "dna",
            "output_format": "fasta",
            "criterion": { "kind": "min_length", "min_length": 100 }
        }),
        TaskKind::SequenceId => json!({
            "input_format": "auto",
            "datatype": "dna",
            "map_id": false,
            "prefix": null
        }),
        TaskKind::SequenceRemove => json!({
            "input_format": "auto",
            "datatype": "dna",
            "output_format": "fasta",
            "mode": "id",
            "ids": ["taxon_001"],
            "regex": null
        }),
        TaskKind::SequenceRename => json!({
            "input_format": "auto",
            "datatype": "dna",
            "output_format": "fasta",
            "dry_run": true,
            "mode": "replace_str",
            "from": "old",
            "to": "new",
            "all_matches": false
        }),
        TaskKind::SequenceTranslate => json!({
            "input_format": "auto",
            "datatype": "dna",
            "output_format": "fasta",
            "table": "1",
            "reading_frame": 1,
            "auto_frame": false
        }),
        TaskKind::SequenceTranspose => json!({
            "input_format": "auto",
            "datatype": "dna",
            "output_format": "fasta"
        }),
        TaskKind::TreeCollapse => json!({
            "input_format": "auto",
            "output_format": "newick",
            "cutoff": 50.0,
            "support_value": null,
            "translate": false,
            "strip_annotations": false,
            "gzip": false
        }),
        TaskKind::TreeConvert => json!({
            "input_format": "auto",
            "output_format": "nexus",
            "translate": false,
            "strip_annotations": false,
            "gzip": false
        }),
        TaskKind::TreeDistance => json!({
            "input_format": "auto",
            "mode": "pairwise",
            "metrics": ["rf", "nrf"],
            "burnin": "0",
            "subsample": "",
            "rooted_mode": "auto",
            "allow_partial_taxa": false,
            "triangle": "lower",
            "diagonal": "zero",
            "long_format": false,
            "prefix": null
        }),
        TaskKind::TreeInfer => json!({
            "input_format": "auto",
            "datatype": "dna",
            "method": "nj",
            "model": "k2p",
            "parsimony_search": null,
            "swap": null,
            "replicates": null,
            "gap_mode": null,
            "mp_branch_lengths": null,
            "bootstrap": 0,
            "seed": 42,
            "rooting": "unrooted",
            "outgroup": null,
            "output_format": "newick",
            "single_file": false,
            "translate": false,
            "gzip": false,
            "prefix": null
        }),
        TaskKind::TreeRename => json!({
            "input_format": "auto",
            "output_format": "newick",
            "dry_run": true,
            "mode": "replace_str",
            "from": "old",
            "to": "new",
            "all_matches": false,
            "translate": false,
            "strip_annotations": false,
            "gzip": false
        }),
        TaskKind::TreeSummary => json!({
            "input_format": "auto",
            "method": "majority",
            "burnin": "0",
            "min_clade_prob": 0.5,
            "rooted_mode": "auto",
            "mcc_scoring": "product",
            "branch_lengths": "mean",
            "support_format": "proportion",
            "support_placement": "label",
            "hpd_level": 0.95,
            "summarize_annotations": true,
            "allow_partial_taxa": false,
            "rooting": "keep",
            "outgroup": null,
            "output_format": "nexus",
            "translate": false,
            "strip_annotations": false,
            "gzip": false,
            "prefix": null
        }),
    }
}

#[cfg(test)]
mod test {
    use segul_core::report::TaskParameters;

    use super::*;

    #[test]
    fn test_all_27_task_examples_parse_as_typed_parameters() {
        assert_eq!(ALL_TASKS.len(), 27);
        for &kind in ALL_TASKS {
            let ex = example_of(kind);
            let parsed = TaskParameters::from_json_value(kind, &ex);
            assert!(
                parsed.is_ok(),
                "Example JSON for {} failed parsing: {:?}",
                kind,
                parsed.err()
            );
        }
    }
}
