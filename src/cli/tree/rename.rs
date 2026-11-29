use std::path::{Path, PathBuf};

use colored::Colorize;
use segul_core::core::tree::rename::{TipRename, TreeRenameParameters, TreeRenaming};
use segul_core::parser::delimited;
use segul_core::parser::tree::{ParseOptions, TreeFileFinder, TreeFmt};
use segul_core::report::ReportContext;
use segul_core::writer::tree::TreeWriteOptions;

use crate::cli::args::tree::TreeRenameArgs;
use crate::cli::{InputCli, OutputCli, collect_paths};
use crate::helper::utils;

pub(in crate::cli) struct TreeRenameParser<'a> {
    args: &'a TreeRenameArgs,
    input_dir: Option<PathBuf>,
}

impl InputCli for TreeRenameParser<'_> {}
impl OutputCli for TreeRenameParser<'_> {}

impl<'a> TreeRenameParser<'a> {
    pub(in crate::cli) fn new(args: &'a TreeRenameArgs) -> Self {
        Self {
            args,
            input_dir: None,
        }
    }

    pub(in crate::cli) fn rename(&mut self, ctx: &ReportContext) {
        let dir = &self.args.io.dir;
        let input_fmt = self.args.input_fmt;
        let files = collect_paths!(self, dir, input_fmt);

        match &self.input_dir {
            Some(input_dir) => log::info!("{:18}: {}", "Input dir", input_dir.display()),
            None => log::info!("{:18}: {}", "Input path", "STDIN"),
        }
        log::info!("{:18}: {}", "File counts", utils::fmt_num(&files.len()));
        log::info!("{:18}: {}", "Input format", input_fmt);
        log::info!("{:18}: {}\n", "Task", "Tree tip renaming");

        let opts = self.parse_rename_opts();
        let parse_opts = ParseOptions {
            parse_annotations: !self.args.strip_annotations,
            ..Default::default()
        };
        let write_opts = TreeWriteOptions {
            use_translate: !self.args.no_translate,
            write_annotations: !self.args.strip_annotations,
            gzip: self.args.gzip,
            ..Default::default()
        };
        let renaming =
            TreeRenaming::new(&input_fmt, &self.args.output_fmt, &self.args.output, &opts)
                .with_parse_options(parse_opts)
                .with_write_options(write_opts)
                .with_report_context(ctx.clone().with_input_dir(self.input_dir.clone()));

        let result = if self.args.dry_run {
            renaming.dry_run(&files).map(|_| ())
        } else {
            self.check_output_dir_exist(&self.args.output, self.args.io.force);
            let auxiliary: Vec<(String, PathBuf)> = self
                .args
                .replace_id
                .as_ref()
                .map(|p| vec![(String::from("rename_map"), p.clone())])
                .unwrap_or_default();
            renaming
                .rename_with_report(&files, false, &auxiliary)
                .map(|_| ())
        };
        if let Err(err) = result {
            log::error!("{:#}", err);
            std::process::exit(1);
        }
    }

    // Clap requires exactly one rename option, and `--replace-to` with the
    // replace options.
    fn parse_rename_opts(&self) -> TreeRenameParameters {
        log::info!("{}", "Renaming Parameters".yellow());
        let args = self.args;
        let to = args.replace_to.clone().unwrap_or_default();
        if let Some(path) = &args.replace_id {
            let names = delimited::try_parse_delimited_text(path).unwrap_or_else(|err| {
                log::error!("{:#}", err);
                std::process::exit(1);
            });
            self.print_rename_id_info(path, names.len());
            TreeRenameParameters::Map(names)
        } else if let Some(text) = &args.remove {
            self.print_remove_str_info(text);
            TreeRenameParameters::Rule(TipRename::Remove(text.clone()))
        } else if let Some(re) = &args.remove_re {
            self.print_remove_re_info(re, "--remove-re");
            TreeRenameParameters::Rule(TipRename::RemoveRegex(re.clone(), false))
        } else if let Some(re) = &args.remove_re_all {
            self.print_remove_re_info(re, "--remove-re-all");
            TreeRenameParameters::Rule(TipRename::RemoveRegex(re.clone(), true))
        } else if let Some(from) = &args.replace_from {
            self.print_replace_info(from, &to, "--replace-from");
            TreeRenameParameters::Rule(TipRename::Replace(from.clone(), to))
        } else if let Some(re) = &args.replace_from_re {
            self.print_replace_info(re, &to, "--replace-from-re");
            TreeRenameParameters::Rule(TipRename::ReplaceRegex(re.clone(), to, false))
        } else if let Some(re) = &args.replace_from_re_all {
            self.print_replace_info(re, &to, "--replace-from-re-all");
            TreeRenameParameters::Rule(TipRename::ReplaceRegex(re.clone(), to, true))
        } else {
            unreachable!("Missing rename options")
        }
    }

    fn print_rename_id_info(&self, id_path: &Path, id_count: usize) {
        log::info!("{:18}: --replace-id", "Options");
        log::info!(
            "{:18}: {}",
            "File",
            id_path
                .file_name()
                .expect("Failed parsing name path")
                .to_string_lossy()
        );
        log::info!("{:18}: {}\n", "New ID counts", utils::fmt_num(&id_count));
    }

    fn print_remove_str_info(&self, input_str: &str) {
        log::info!("{:18}: --remove", "Options");
        log::info!("{:18}: {}\n", "Input string", input_str);
    }

    fn print_remove_re_info(&self, input_re: &str, options: &str) {
        log::info!("{:18}: {}", "Options", options);
        log::info!("{:18}: {}\n", "Input regex", input_re);
    }

    fn print_replace_info(&self, from: &str, to: &str, options: &str) {
        log::info!("{:18}: {}", "Options", options);
        log::info!("{:18}: {}", "Replace from", from);
        log::info!("{:18}: {}\n", "Replace to", to);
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
