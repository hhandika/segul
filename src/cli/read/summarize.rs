use std::path::PathBuf;

use crate::{core::read::summarize::GenomicReadSummary, helper::logger::ReadLogger};

use segul_core::plot::read::plot_read_summary;
use segul_core::report::ReportContext;

use crate::cli::plot::{PlotCli, append_plots_to_report};
use crate::cli::{
    InputCli, OutputCli, RawInputCli, args::genomics::SeqReadSummaryArgs, collect_paths,
};

impl InputCli for ReadSummaryCliParser<'_> {}
impl OutputCli for ReadSummaryCliParser<'_> {}
impl RawInputCli for ReadSummaryCliParser<'_> {}
impl PlotCli for ReadSummaryCliParser<'_> {}

pub(in crate::cli) struct ReadSummaryCliParser<'a> {
    args: &'a SeqReadSummaryArgs,
    input_dir: Option<PathBuf>,
}

impl<'a> ReadSummaryCliParser<'a> {
    pub(in crate::cli) fn new(args: &'a SeqReadSummaryArgs) -> Self {
        Self {
            args,
            input_dir: None,
        }
    }

    pub(in crate::cli) fn summarize(&mut self, ctx: &ReportContext) {
        let input_fmt = &self.args.input_format;
        let dir = &self.args.io.dir;
        let mut files = collect_paths!(self, dir, input_fmt);
        let fcounts = files.len();
        let task = "Summarize raw read sequences";
        ReadLogger::new(self.input_dir.as_deref(), input_fmt, fcounts).log(task);
        self.check_output_dir_exist(&self.args.output, self.args.io.force);
        let prefix = self.args.prefix.as_deref();
        let outputs = GenomicReadSummary::new(
            &mut files,
            &self.args.input_format,
            &self.args.mode,
            &self.args.output,
            prefix,
        )
        .with_phred(self.args.phred)
        .with_dup_sketch_size(self.args.dup_size)
        .with_adapters(self.args.adapters.clone())
        .with_contaminants(self.args.contaminants.clone())
        .with_qc_profile(self.args.qc_profile)
        .with_report_context(ctx.clone().with_input_dir(self.input_dir.clone()))
        .try_summarize()
        .unwrap_or_else(|error| {
            log::error!("Failed summarizing reads: {error:#}");
            std::process::exit(1);
        });
        let plots = self.write_plots(&self.args.plot, &self.args.output, prefix, |writer| {
            plot_read_summary(&outputs, writer)
        });
        if let Some(report_path) = &outputs.report {
            append_plots_to_report(report_path, &self.args.output, &plots);
        }
    }
}
