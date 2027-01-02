use crate::cli::align::convert::ConvertParser;
use crate::cli::align::distance::DistanceParser;
use crate::cli::align::filter::FilterParser;
use crate::cli::align::partition::PartParser;
use crate::cli::align::split::SplitParser;
use crate::cli::align::summarize::SummaryParser;
use crate::cli::read::summarize::ReadSummaryCliParser;
use crate::cli::sequence::extract::ExtractParser;
use crate::cli::sequence::id::IdParser;
use crate::cli::sequence::remove::RemoveParser;
use crate::cli::sequence::rename::RenameParser;
use crate::cli::sequence::translate::TranslateParser;
use crate::cli::sequence::transpose::TransposeParser;

use segul_core::report::ReportContext;

use super::align::concat::ConcatParser;
use super::align::trim::AlignTrimParser;
use super::align::unalign::UnalignParser;
use super::args::MainSubcommand;
use super::args::align::{AlignmentSubcommand, PartitionSubcommand};
use super::args::download::DownloadSubcommand;
use super::args::genomics::{ContigSubcommand, MafSubcommand, SeqReadSubcommand};
use super::args::sequence::SequenceSubcommand;
use super::args::tree::TreeSubcommand;
use super::args::view::ViewSubcommand;
use super::contig::summarize::ContigCliParser;
use super::download::{DatasetDownloadParser, DownloadParser, MafDownloadParser};
use super::maf::convert::MafConvertParser;
use super::maf::summary::MafSummaryParser;
use super::report::{ReportCliParser, RunCliParser};
use super::sequence::addition::AdditionParser;
use super::sequence::filter::SequenceFilterParser;
use super::tree::collapse::TreeCollapseParser;
use super::tree::convert::TreeConvertParser;
use super::tree::distance::TreeDistanceParser;
use super::tree::infer::TreeInferParser;
use super::tree::rename::TreeRenameParser;
use super::tree::summary::TreeSummaryParser;
use super::tree::timescale::TimescaleParser;
use super::view::align::AlignViewParser;
use super::view::maf::MafViewParser;
use super::view::summary::SummaryViewParser;
use super::view::tree::TreeViewParser;

pub(crate) fn match_cli_subcommand(subcommand: &MainSubcommand, ctx: &ReportContext) {
    match subcommand {
        MainSubcommand::RawRead(subcommand) => match_raw_read_subcommand(subcommand, ctx),
        MainSubcommand::Contig(subcommand) => match_contig_subcommand(subcommand, ctx),
        MainSubcommand::Maf(subcommand) => match_maf_subcommand(subcommand, ctx),
        MainSubcommand::Alignment(subcommand) => match_alignment_subcommand(subcommand, ctx),
        MainSubcommand::Partition(subcommand) => match_partition_subcommand(subcommand, ctx),
        MainSubcommand::Sequence(subcommand) => match_sequence_subcommand(subcommand, ctx),
        MainSubcommand::Tree(subcommand) => match_tree_subcommand(subcommand, ctx),
        MainSubcommand::Download(subcommand) => match_download_subcommand(subcommand, ctx),
        MainSubcommand::Run(args) => RunCliParser::new(args).run(ctx),
        MainSubcommand::Report(sub) => match sub {
            super::args::ReportSubcommand::Verify(args) => ReportCliParser::verify(args),
            super::args::ReportSubcommand::Methods(args) => ReportCliParser::methods(args),
            super::args::ReportSubcommand::Workflow(args) => ReportCliParser::workflow(args),
        },
        MainSubcommand::History(_) => {
            unreachable!("History subcommands are dispatched before CLI logger setup")
        }
        MainSubcommand::View(subcommand) => match_view_subcommand(subcommand, ctx),
        #[cfg(feature = "mcp")]
        MainSubcommand::Mcp(_) | MainSubcommand::McpWorker(_) => {
            unreachable!("MCP subcommands are dispatched before CLI logger setup")
        }
    }
}

fn match_contig_subcommand(subcommand: &ContigSubcommand, ctx: &ReportContext) {
    match subcommand {
        ContigSubcommand::ContigSummary(args) => ContigCliParser::new(args).summarize(ctx),
    };
}

fn match_raw_read_subcommand(subcommand: &SeqReadSubcommand, ctx: &ReportContext) {
    match subcommand {
        SeqReadSubcommand::RawSummary(raw_args) => {
            ReadSummaryCliParser::new(raw_args).summarize(ctx)
        }
    };
}

fn match_maf_subcommand(subcommand: &MafSubcommand, ctx: &ReportContext) {
    match subcommand {
        MafSubcommand::Convert(args) => MafConvertParser::new(args).convert(ctx),
        MafSubcommand::Summary(args) => MafSummaryParser::new(args).summarize(ctx),
    };
}

fn match_partition_subcommand(subcommand: &PartitionSubcommand, ctx: &ReportContext) {
    match subcommand {
        PartitionSubcommand::Convert(part_args) => PartParser::new(part_args).convert(ctx),
    };
}

fn match_alignment_subcommand(subcommand: &AlignmentSubcommand, ctx: &ReportContext) {
    match subcommand {
        AlignmentSubcommand::Concat(concat_args) => ConcatParser::new(concat_args).concat(ctx),
        AlignmentSubcommand::Convert(convert_args) => ConvertParser::new(convert_args).convert(ctx),
        AlignmentSubcommand::Distance(distance_args) => {
            DistanceParser::new(distance_args).compute(ctx)
        }
        AlignmentSubcommand::Filter(filter_args) => FilterParser::new(filter_args).filter(ctx),
        AlignmentSubcommand::Split(split_args) => SplitParser::new(split_args).split(ctx),
        AlignmentSubcommand::Summary(summary_args) => {
            SummaryParser::new(summary_args).summarize(ctx)
        }
        AlignmentSubcommand::Trim(trim_args) => AlignTrimParser::new(trim_args).trim(ctx),
        AlignmentSubcommand::Unalign(unalign_args) => UnalignParser::new(unalign_args).unalign(ctx),
    };
}

fn match_sequence_subcommand(subcommand: &SequenceSubcommand, ctx: &ReportContext) {
    match subcommand {
        SequenceSubcommand::Extract(extract_args) => ExtractParser::new(extract_args).extract(ctx),
        SequenceSubcommand::Filter(filter_args) => {
            SequenceFilterParser::new(filter_args).filter(ctx)
        }
        SequenceSubcommand::Id(id_args) => IdParser::new(id_args).extract(ctx),
        SequenceSubcommand::Remove(remove_args) => RemoveParser::new(remove_args).remove(ctx),
        SequenceSubcommand::Rename(rename_args) => RenameParser::new(rename_args).rename(ctx),
        SequenceSubcommand::Translate(trans_args) => {
            TranslateParser::new(trans_args).translate(ctx)
        }
        SequenceSubcommand::Transpose(transpose_args) => {
            TransposeParser::new(transpose_args).transpose(ctx)
        }
        SequenceSubcommand::Add(add_args) => AdditionParser::new(add_args).add(ctx),
    };
}

pub(crate) fn match_view_subcommand(subcommand: &ViewSubcommand, ctx: &ReportContext) {
    match subcommand {
        ViewSubcommand::Align(args) => AlignViewParser::new(args).view(ctx),
        ViewSubcommand::Maf(args) => MafViewParser::new(args).view(),
        ViewSubcommand::Summary(args) => SummaryViewParser::new(args).view(),
        ViewSubcommand::Tree(args) => TreeViewParser::new(args).view(),
    };
}

fn match_download_subcommand(subcommand: &DownloadSubcommand, ctx: &ReportContext) {
    match subcommand {
        DownloadSubcommand::Reads(args) => DownloadParser::reads(args).download(ctx),
        DownloadSubcommand::Assembly(args) => DownloadParser::assembly(args).download(ctx),
        DownloadSubcommand::Sequence(args) => DownloadParser::sequence(args).download(ctx),
        DownloadSubcommand::Maf(args) => MafDownloadParser::new(args).download(ctx),
        DownloadSubcommand::Tree(args) => DatasetDownloadParser::tree(args).download(ctx),
        DownloadSubcommand::Zenodo(args) => DatasetDownloadParser::zenodo(args).download(ctx),
        DownloadSubcommand::Figshare(args) => DatasetDownloadParser::figshare(args).download(ctx),
        DownloadSubcommand::Bed(args) => DatasetDownloadParser::bed(args).download(ctx),
        DownloadSubcommand::Alignment(args) => DatasetDownloadParser::alignment(args).download(ctx),
    };
}

fn match_tree_subcommand(subcommand: &TreeSubcommand, ctx: &ReportContext) {
    match subcommand {
        TreeSubcommand::Convert(args) => TreeConvertParser::new(args).convert(ctx),
        TreeSubcommand::Distance(args) => TreeDistanceParser::new(args).compute(ctx),
        TreeSubcommand::Infer(args) => TreeInferParser::new(args).infer(ctx),
        TreeSubcommand::Summary(args) => TreeSummaryParser::new(args).summarize(ctx),
        TreeSubcommand::Rename(args) => TreeRenameParser::new(args).rename(ctx),
        TreeSubcommand::Collapse(args) => TreeCollapseParser::new(args).collapse(ctx),
        TreeSubcommand::Timescale { action } => TimescaleParser::new(action).run(),
    };
}
