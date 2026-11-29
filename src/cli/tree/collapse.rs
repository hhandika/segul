use std::path::{Path, PathBuf};

use segul_core::core::tree::collapse::{CollapseRule, TreeCollapse};
use segul_core::parser::tree::{TreeFileFinder, TreeFmt};
use segul_core::report::ReportContext;
use segul_core::writer::tree::TreeWriteOptions;

use crate::cli::args::tree::TreeCollapseArgs;
use crate::cli::{InputCli, OutputCli, collect_paths};
use crate::helper::utils;

pub(in crate::cli) struct TreeCollapseParser<'a> {
    args: &'a TreeCollapseArgs,
    input_dir: Option<PathBuf>,
}

impl InputCli for TreeCollapseParser<'_> {}
impl OutputCli for TreeCollapseParser<'_> {}

impl<'a> TreeCollapseParser<'a> {
    pub(in crate::cli) fn new(args: &'a TreeCollapseArgs) -> Self {
        Self {
            args,
            input_dir: None,
        }
    }

    pub(in crate::cli) fn collapse(&mut self, ctx: &ReportContext) {
        let dir = &self.args.io.dir;
        let input_fmt = self.args.input_fmt;
        let files = collect_paths!(self, dir, input_fmt);

        match &self.input_dir {
            Some(input_dir) => log::info!("{:18}: {}", "Input dir", input_dir.display()),
            None => log::info!("{:18}: {}", "Input path", "STDIN"),
        }
        log::info!("{:18}: {}", "File counts", utils::fmt_num(&files.len()));
        log::info!("{:18}: {}", "Input format", input_fmt);
        log::info!("{:18}: {}\n", "Task", "Tree branch collapsing");

        let mut rule = CollapseRule::new(self.args.cutoff);
        if let Some(name) = &self.args.support_value {
            rule = rule.with_part_name(name);
        }
        let write_opts = TreeWriteOptions {
            use_translate: !self.args.no_translate,
            write_annotations: !self.args.strip_annotations,
            gzip: self.args.gzip,
            ..Default::default()
        };
        self.check_output_dir_exist(&self.args.output, self.args.io.force);
        let result = TreeCollapse::new(&input_fmt, &self.args.output_fmt, &self.args.output, &rule)
            .with_write_options(write_opts)
            .with_report_context(ctx.clone().with_input_dir(self.input_dir.clone()))
            .collapse_with_report(&files);
        if let Err(err) = result {
            log::error!("{:#}", err);
            std::process::exit(1);
        }
    }

    fn glob_paths(&self, dir: &str, input_fmt: &TreeFmt) -> Vec<PathBuf> {
        TreeFileFinder::new(Path::new(dir))
            .find(input_fmt)
            .unwrap_or_else(|err| {
                log::error!("{:#}", err);
                std::process::exit(1);
            })
    }
}
