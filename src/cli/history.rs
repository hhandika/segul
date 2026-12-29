//! CLI handlers for `segul history`.

use std::env;
use std::fmt::Write as _;
use std::io::{self, Write as _};
use std::path::PathBuf;

use anyhow::{Context, Result};
use colored::Colorize;
use dialoguer::{Confirm, theme::ColorfulTheme};
use segul_core::report::HistoryStore;
use segul_core::report::history::{HISTORY_FILE_NAME, HistoryRecord};

use crate::cli::args::{HistoryClearArgs, HistoryListArgs, HistorySubcommand};
use crate::cli::format_runtime;

/// Environment variable that turns the history off.
const ENV_HISTORY: &str = "SEGUL_HISTORY";
/// Environment variable for the folder of the history file.
const ENV_HISTORY_DIR: &str = "SEGUL_HISTORY_DIR";

/// History that records runs, unless the user turned it off.
pub(in crate::cli) fn active_store(no_history: bool) -> Option<HistoryStore> {
    let is_off = env::var(ENV_HISTORY).is_ok_and(|value| {
        ["off", "false", "none", "0"].contains(&value.trim().to_ascii_lowercase().as_str())
    });
    if no_history || is_off {
        return None;
    }
    history_store()
}

fn history_store() -> Option<HistoryStore> {
    let dir = match env::var_os(ENV_HISTORY_DIR).filter(|dir| !dir.is_empty()) {
        Some(dir) => PathBuf::from(dir),
        None => dirs::data_local_dir()?.join("segul"),
    };
    Some(HistoryStore::new(dir.join(HISTORY_FILE_NAME)))
}

pub(in crate::cli) struct HistoryCliParser;

impl HistoryCliParser {
    pub(in crate::cli) fn run(subcommand: &HistorySubcommand) {
        let result = history_store()
            .context("Failed finding the history folder. Set SEGUL_HISTORY_DIR")
            .and_then(|store| match subcommand {
                HistorySubcommand::List(args) => Self::list(&store, args),
                HistorySubcommand::Clear(args) => Self::clear(&store, args),
            });
        if let Err(err) = result {
            eprintln!("{err:#}");
            std::process::exit(1);
        }
    }

    fn list(store: &HistoryStore, args: &HistoryListArgs) -> Result<()> {
        let mut records = store.list()?;
        records.truncate(args.limit);
        let text = if args.json {
            format!("{}\n", serde_json::to_string_pretty(&records)?)
        } else if records.is_empty() {
            String::from("No past runs\n")
        } else {
            Self::format_table(&records)?
        };
        // The reader may close early, such as `segul history list | head`.
        match io::stdout().write_all(text.as_bytes()) {
            Err(err) if err.kind() != io::ErrorKind::BrokenPipe => Err(err.into()),
            _ => Ok(()),
        }
    }

    fn format_table(records: &[HistoryRecord]) -> Result<String> {
        let mut text = String::new();
        let header = format!("{:16}  {:18}  {:>12}  Report", "Finished", "Task", "Time");
        writeln!(text, "{}", header.yellow())?;
        for record in records {
            write!(
                text,
                "{:16}  {:18}  {:>12}  {}",
                record.local_time(),
                record.kind.as_str(),
                format_runtime(record.total_ms),
                record.report_path.display()
            )?;
            if !record.report_path.is_file() {
                write!(text, " {}", "(missing)".red())?;
            }
            text.push('\n');
        }
        Ok(text)
    }

    fn clear(store: &HistoryStore, args: &HistoryClearArgs) -> Result<()> {
        if !args.yes && !Self::confirm_clear(args)? {
            println!("{}", "Aborted!".red());
            return Ok(());
        }
        let count = match args.older_than {
            Some(days) => store.clear_older_than(days)?,
            None => store.clear()?,
        };
        println!("Cleared {count} runs");
        Ok(())
    }

    fn confirm_clear(args: &HistoryClearArgs) -> Result<bool> {
        let prompt = match args.older_than {
            Some(days) => format!("Clear runs older than {days} days?"),
            None => String::from("Clear all past runs?"),
        };
        Confirm::with_theme(&ColorfulTheme::default())
            .with_prompt(prompt)
            .interact()
            .context("Failed asking to clear. Use --yes to clear without asking")
    }
}
