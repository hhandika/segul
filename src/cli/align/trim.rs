use std::path::PathBuf;

use segul_core::report::ReportContext;
use segul_core::report::spec::AlignTrimCriterion;

use crate::{
    cli::{AlignSeqInput, InputCli, OutputCli, args::align::AlignTrimArgs, collect_paths},
    core::align::trim::{AlignmentTrimming, TrimOptions, TrimmingParameters},
    helper::logger::AlignSeqLogger,
};

pub(in crate::cli) struct AlignTrimParser<'a> {
    pub args: &'a AlignTrimArgs,
    pub input_dir: Option<PathBuf>,
}

impl InputCli for AlignTrimParser<'_> {}
impl OutputCli for AlignTrimParser<'_> {}
impl AlignSeqInput for AlignTrimParser<'_> {}

impl<'a> AlignTrimParser<'a> {
    pub(in crate::cli) fn new(args: &'a AlignTrimArgs) -> Self {
        Self {
            args,
            input_dir: None,
        }
    }

    pub(in crate::cli) fn trim(&mut self, ctx: &ReportContext) {
        // Stop before asking to replace the output folder.
        let options = self.parse_options();
        exit_on_error(options.validate());
        let input_fmt = self.parse_input_fmt(&self.args.in_fmt.input_fmt);
        let datatype = self.parse_datatype(&self.args.in_fmt.datatype);
        let output_fmt = self.parse_output_fmt(&self.args.out_fmt.output_fmt);
        let task = "Trim alignment";
        let dir = &self.args.io.dir;
        let files = collect_paths!(self, dir, input_fmt);
        AlignSeqLogger::new(
            self.input_dir.as_deref(),
            &input_fmt,
            &datatype,
            files.len(),
        )
        .log(task);
        self.check_output_dir_exist(&self.args.output, self.args.io.force);
        let trim = AlignmentTrimming::new(
            &files,
            &input_fmt,
            &datatype,
            &self.args.output,
            &output_fmt,
            &TrimmingParameters::None,
        )
        .with_options(options)
        .with_partition(self.args.partition.clone())
        .with_report_context(ctx.clone().with_input_dir(self.input_dir.clone()));
        exit_on_error(trim.trim_with_report());
    }

    // Criteria in a fixed order, which decides the reason recorded for sites
    // that fail several.
    fn parse_options(&self) -> TrimOptions {
        let args = self.args;
        let criteria = [
            args.missing
                .map(|max_missing| AlignTrimCriterion::MissingData { max_missing }),
            args.auto_gap.then_some(AlignTrimCriterion::AutoGap),
            args.pars_inf
                .map(|min_pars_inf| AlignTrimCriterion::ParsInf { min_pars_inf }),
            args.singletons.then_some(AlignTrimCriterion::Singletons),
            args.entropy.map(|max_entropy| AlignTrimCriterion::Entropy {
                max_entropy,
                window: args.entropy_window,
            }),
        ];
        TrimOptions {
            criteria: criteria.into_iter().flatten().collect(),
            codon: args.codon,
            ends_only: args.ends_only,
            min_block: args.min_block,
            save_removed: args.save_removed,
        }
    }
}

fn exit_on_error<T>(result: anyhow::Result<T>) -> T {
    result.unwrap_or_else(|err| {
        eprintln!("{err:#}");
        std::process::exit(1);
    })
}
