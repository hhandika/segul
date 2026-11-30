use std::path::{Path, PathBuf};

use segul_core::compute::DevicePreference;
use segul_core::core::tree::distance::{TreeDistance, TreeDistanceOptions, parse_metric_selection};
use segul_core::core::tree::summary::{RootedMode, TreeSubsample};
use segul_core::parser::tree::{TreeFileFinder, TreeFmt};
use segul_core::plot::tree::plot_tree_distance;
use segul_core::report::ReportContext;

use crate::cli::args::tree::TreeDistanceArgs;
use crate::cli::compute::resolve_compute_backend;
use crate::cli::plot::{PlotCli, append_plots_to_report};
use crate::cli::{InputCli, OutputCli, collect_paths};
use crate::helper::utils;

pub(in crate::cli) struct TreeDistanceParser<'a> {
    args: &'a TreeDistanceArgs,
    input_dir: Option<PathBuf>,
}

impl InputCli for TreeDistanceParser<'_> {}
impl OutputCli for TreeDistanceParser<'_> {}
impl PlotCli for TreeDistanceParser<'_> {}

impl<'a> TreeDistanceParser<'a> {
    pub(in crate::cli) fn new(args: &'a TreeDistanceArgs) -> Self {
        Self {
            args,
            input_dir: None,
        }
    }

    pub(in crate::cli) fn compute(&mut self, ctx: &ReportContext, device: DevicePreference) {
        let dir = &self.args.io.dir;
        let input_fmt = self.args.input_fmt;
        let files = collect_paths!(self, dir, input_fmt);

        let against_paths = match &self.args.against {
            Some(path) if path.is_dir() => TreeFileFinder::new(path)
                .find(&input_fmt)
                .unwrap_or_else(|err| {
                    log::error!("{:#}", err);
                    std::process::exit(1);
                }),
            Some(path) if path.is_file() => vec![path.clone()],
            Some(path) => {
                log::error!("Comparison path not found: {}", path.display());
                std::process::exit(1);
            }
            None => Vec::new(),
        };

        let metrics = parse_metric_selection(&self.args.metric).unwrap_or_else(|err| {
            log::error!("{:#}", err);
            std::process::exit(1);
        });

        match &self.input_dir {
            Some(input_dir) => log::info!("{:18}: {}", "Input dir", input_dir.display()),
            None => log::info!("{:18}: {}", "Input path", "STDIN"),
        }
        log::info!("{:18}: {}", "File counts", utils::fmt_num(&files.len()));
        log::info!("{:18}: {}", "Input format", input_fmt);
        let metric_labels: Vec<&str> = metrics.iter().map(|m| m.label()).collect();
        log::info!("{:18}: {}", "Metrics", metric_labels.join(", "));
        let subsample = match (self.args.thin, self.args.sample) {
            (Some(n), _) => TreeSubsample::Every(n),
            (None, Some(n)) => TreeSubsample::Count(n),
            (None, None) => TreeSubsample::None,
        };
        if subsample != TreeSubsample::None {
            log::info!("{:18}: {}", "Subsample", subsample);
        }
        log::info!("{:18}: {}\n", "Task", "Phylogenetic tree distance");

        self.check_output_dir_exist(&self.args.output, self.args.io.force);

        let rooted_mode = if self.args.rooted {
            RootedMode::Rooted
        } else if self.args.unrooted {
            RootedMode::Unrooted
        } else {
            RootedMode::Auto
        };

        let options = TreeDistanceOptions {
            metrics,
            target_tree: self.args.target.clone(),
            against_paths,
            burnin: self.args.burnin,
            subsample,
            rooted_mode,
            allow_partial_taxa: self.args.allow_partial_taxa,
            triangle: self.args.triangle,
            diagonal: self.args.diagonal,
            long_format: self.args.long,
        };

        let compute = resolve_compute_backend(device);
        let prefix = self.args.prefix.as_deref();
        let task = TreeDistance::new(&input_fmt, options)
            .with_compute(compute)
            .with_report_context(ctx.clone().with_input_dir(self.input_dir.clone()));

        let (outputs, _) = match task.compute_with_report(&files, &self.args.output, prefix) {
            Ok(res) => res,
            Err(err) => {
                log::error!("{:#}", err);
                std::process::exit(1);
            }
        };

        let plots = self.write_plots(&self.args.plot, &self.args.output, prefix, |writer| {
            plot_tree_distance(&outputs, writer)
        });
        if let Some(ref report_path) = outputs.report {
            append_plots_to_report(report_path, &self.args.output, &plots);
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
