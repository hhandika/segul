use std::path::PathBuf;

use crate::core::align::distance::group::SampleGrouping;
use crate::core::align::distance::{AlignmentDistance, MatrixDiagonal, MatrixTriangle};
use crate::helper::finder::IDs;
use crate::helper::logger::AlignSeqLogger;
use crate::helper::types::{DataType, InputFmt};
use crate::stats::distance::DistanceModel;

use segul_core::compute::DevicePreference;
use segul_core::plot::distance::plot_distance;
use segul_core::report::ReportContext;
use segul_core::report::spec::DistanceGroupingSpec;

use crate::cli::args::align::AlignDistanceArgs;
use crate::cli::compute::resolve_compute_backend;
use crate::cli::plot::{PlotCli, append_plots_to_report};
use crate::cli::{AlignSeqInput, InputCli, OutputCli, collect_paths};

impl InputCli for DistanceParser<'_> {}
impl PlotCli for DistanceParser<'_> {}
impl OutputCli for DistanceParser<'_> {}
impl AlignSeqInput for DistanceParser<'_> {}

pub(in crate::cli) struct DistanceParser<'a> {
    args: &'a AlignDistanceArgs,
    input_dir: Option<PathBuf>,
}

impl<'a> DistanceParser<'a> {
    pub(in crate::cli) fn new(args: &'a AlignDistanceArgs) -> Self {
        Self {
            args,
            input_dir: None,
        }
    }

    pub(in crate::cli) fn compute(&mut self, ctx: &ReportContext, device: DevicePreference) {
        let input_fmt = self.parse_input_fmt(&self.args.in_fmt.input_fmt);
        let datatype = self.parse_datatype(&self.args.in_fmt.datatype);
        let model = self.parse_model(&self.args.model);
        let triangle = self.parse_triangle(&self.args.triangle);
        let diagonal = self
            .args
            .diagonal
            .as_deref()
            .map(|d| self.parse_diagonal(d));
        if diagonal.is_some_and(|d| d.requires_grouping()) && !self.has_grouping() {
            log::error!(
                "--diagonal mean and max require grouping. \
                Use --group-delimiter, --group-regex, --group-file, or --group-auto."
            );
            std::process::exit(1);
        }
        if !model.is_valid_for(&datatype) {
            log::error!(
                "The {} model is not valid for {} data. \
                Use p, jc69, k2p, or tn93 for DNA, and p, jc69, or poisson for amino acid.",
                model,
                datatype
            );
            std::process::exit(1);
        }
        let task = "Pairwise Genetic Distance";
        let dir = &self.args.io.dir;
        let files = collect_paths!(self, dir, input_fmt);
        AlignSeqLogger::new(
            self.input_dir.as_deref(),
            &input_fmt,
            &datatype,
            files.len(),
        )
        .log(task);
        let (grouping, requested_spec, resolved_spec) =
            self.parse_grouping(&files, &input_fmt, &datatype);
        self.check_output_dir_exist(&self.args.output, self.args.io.force);
        let compute = resolve_compute_backend(device);
        let mut handle = AlignmentDistance::new(&input_fmt, &datatype, &model, &self.args.output)
            .with_triangle(triangle)
            .with_long_format(self.args.long)
            .with_report_context(ctx.clone().with_input_dir(self.input_dir.clone()))
            .with_grouping_specs(requested_spec, resolved_spec)
            .with_compute(compute);
        if let Some(group_file) = &self.args.group_file {
            handle = handle.with_group_map_path(group_file.clone());
        }
        if let Some(diagonal) = diagonal {
            handle = handle.with_diagonal(diagonal);
        }
        if let Some(grouping) = grouping {
            handle = handle.with_grouping(grouping);
        }
        let prefix = self.args.prefix.as_deref();
        let outputs = handle.compute(&files, prefix);
        let plots = self.write_plots(&self.args.plot, &self.args.output, prefix, |writer| {
            plot_distance(&outputs, writer)
        });
        append_plots_to_report(&outputs.report, &self.args.output, &plots);
    }

    fn has_grouping(&self) -> bool {
        self.args.group_delimiter.is_some()
            || self.args.group_regex.is_some()
            || self.args.group_file.is_some()
            || self.args.group_auto
    }

    fn parse_grouping(
        &self,
        files: &[PathBuf],
        input_fmt: &InputFmt,
        datatype: &DataType,
    ) -> (
        Option<SampleGrouping>,
        Option<DistanceGroupingSpec>,
        Option<DistanceGroupingSpec>,
    ) {
        let (grouping, requested_spec, resolved_spec) = if let (Some(delimiter), Some(fields)) =
            (self.args.group_delimiter, self.args.group_fields)
        {
            let spec = DistanceGroupingSpec::Delimiter {
                delimiter: delimiter.to_string(),
                fields,
            };
            (
                SampleGrouping::from_delimiter(delimiter, fields),
                Some(spec.clone()),
                Some(spec),
            )
        } else if let Some(pattern) = &self.args.group_regex {
            let spec = DistanceGroupingSpec::Regex {
                pattern: pattern.clone(),
            };
            (
                SampleGrouping::from_regex(pattern),
                Some(spec.clone()),
                Some(spec),
            )
        } else if let Some(path) = &self.args.group_file {
            let spec = DistanceGroupingSpec::MapFile {
                path: segul_core::report::paths::to_posix_string(path),
            };
            (
                SampleGrouping::from_map_file(path),
                Some(spec.clone()),
                Some(spec),
            )
        } else if self.args.group_auto {
            let ids: Vec<String> = IDs::new(files, input_fmt, datatype)
                .id_unique()
                .into_iter()
                .collect();
            match SampleGrouping::detect(&ids) {
                Some(suggestion) => {
                    log::info!(
                        "Detected groups: split on '{}', keep {} field(s), {} groups\n",
                        suggestion.delimiter,
                        suggestion.fields,
                        suggestion.groups
                    );
                    (
                        Ok(suggestion.to_grouping()),
                        Some(DistanceGroupingSpec::Auto),
                        Some(DistanceGroupingSpec::Delimiter {
                            delimiter: suggestion.delimiter.to_string(),
                            fields: suggestion.fields,
                        }),
                    )
                }
                None => {
                    log::error!(
                        "Could not detect groups from sample IDs. \
                        Use --group-delimiter, --group-regex, or --group-file."
                    );
                    std::process::exit(1);
                }
            }
        } else {
            return (None, None, None);
        };
        match grouping {
            Ok(grouping) => (Some(grouping), requested_spec, resolved_spec),
            Err(e) => {
                log::error!("{:#}", e);
                std::process::exit(1);
            }
        }
    }

    fn parse_model(&self, model: &str) -> DistanceModel {
        model
            .parse::<DistanceModel>()
            .expect("Failed to parse distance model")
    }

    fn parse_triangle(&self, triangle: &str) -> MatrixTriangle {
        triangle
            .parse::<MatrixTriangle>()
            .expect("Failed to parse matrix triangle")
    }

    fn parse_diagonal(&self, diagonal: &str) -> MatrixDiagonal {
        diagonal
            .parse::<MatrixDiagonal>()
            .expect("Failed to parse matrix diagonal")
    }
}
