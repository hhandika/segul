use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use colored::Colorize;
use segul_core::timescale::update::{self, UpdateOutcome};
use segul_core::timescale::{Chart, ChartMode, LoadedChart, resolve_chart, ttl};

use crate::cli::args::tree::TimescaleAction;

/// Folder for the downloaded timescale chart.
pub(in crate::cli) fn timescale_cache_dir() -> Option<PathBuf> {
    dirs::cache_dir().map(|dir| dir.join("segul").join("timescale"))
}

/// Load the chart for `mode` from the user cache or the bundled copy.
pub(in crate::cli) fn load_chart(mode: &ChartMode) -> Result<LoadedChart> {
    resolve_chart(mode, timescale_cache_dir().as_deref())
}

pub(in crate::cli) struct TimescaleParser<'a> {
    action: &'a TimescaleAction,
}

impl<'a> TimescaleParser<'a> {
    pub(in crate::cli) fn new(action: &'a TimescaleAction) -> Self {
        Self { action }
    }

    pub(in crate::cli) fn run(&self) {
        let result = match self.action {
            TimescaleAction::Info(args) => self.info(&args.mode),
            TimescaleAction::Cite(args) => self.cite(&args.mode),
            TimescaleAction::Update { force } => self.update(*force),
            TimescaleAction::Validate { input } => self.validate(input),
            TimescaleAction::Export { chart, output } => self.export(&chart.mode, output),
            TimescaleAction::Convert {
                input,
                release,
                output,
            } => self.convert(input, release, output),
        };
        if let Err(err) = result {
            log::error!("{:#}", err);
            std::process::exit(1);
        }
    }

    fn info(&self, mode: &ChartMode) -> Result<()> {
        let loaded = load_chart(mode)?;
        let chart = &loaded.chart;
        let source = &chart.source;
        log::info!("{}", "Geologic timescale".cyan());
        log::info!("{:18}: {}", "Chart", source.name);
        log::info!("{:18}: {}", "Publisher", source.publisher);
        log::info!("{:18}: {}", "Chart version", source.chart_version);
        log::info!("{:18}: {}", "Data release", source.release);
        log::info!("{:18}: {}", "Modified", source.modified);
        log::info!("{:18}: {}", "Retrieved", source.retrieved);
        log::info!("{:18}: {}", "Source", loaded.origin);
        log::info!("{:18}: {}", "Intervals", chart.intervals.len());
        log::info!(
            "{:18}: {} ({})",
            "License",
            source.license,
            source.license_url
        );
        log::info!("{:18}: {}", "Home page", source.url);
        log::info!("{:18}: {}\n", "Citation", chart.cite());
        Ok(())
    }

    fn cite(&self, mode: &ChartMode) -> Result<()> {
        // Plain stdout, so the citation can be piped or copied as is.
        println!("{}", load_chart(mode)?.chart.cite());
        Ok(())
    }

    fn update(&self, force: bool) -> Result<()> {
        let cache_dir = timescale_cache_dir().context("Failed finding a cache folder")?;
        log::info!("{:18}: {}", "Source", update::RELEASES_URL);
        log::info!("{:18}: {}", "Cache", cache_dir.display());
        match update::update_cache_blocking(&cache_dir, force)? {
            UpdateOutcome::Updated { release, path } => {
                log::info!("{:18}: {}", "Updated to", release);
                log::info!("{:18}: {}\n", "Saved", path.display());
            }
            UpdateOutcome::UpToDate { release } => {
                log::info!("{:18}: {} (up to date)\n", "Latest", release);
            }
        }
        Ok(())
    }

    fn validate(&self, input: &Path) -> Result<()> {
        let chart = Chart::from_path(input)?;
        log::info!("{:18}: {}", "File", input.display());
        log::info!("{:18}: {}", "Data release", chart.source.release);
        log::info!("{:18}: {}", "Intervals", chart.intervals.len());
        log::info!("{:18}: {}\n", "Status", "valid".green());
        Ok(())
    }

    fn export(&self, mode: &ChartMode, output: &Path) -> Result<()> {
        let loaded = load_chart(mode)?;
        write_chart(&loaded.chart, output)
    }

    fn convert(&self, input: &Path, release: &str, output: &Path) -> Result<()> {
        let ttl = fs::read_to_string(input)
            .with_context(|| format!("Failed reading {}", input.display()))?;
        let chart = ttl::chart_from_release_ttl(&ttl, release)?;
        write_chart(&chart, output)
    }
}

fn write_chart(chart: &Chart, output: &Path) -> Result<()> {
    fs::write(output, chart.to_json() + "\n")
        .with_context(|| format!("Failed writing {}", output.display()))?;
    log::info!("{:18}: {}", "Data release", chart.source.release);
    log::info!("{:18}: {}", "Intervals", chart.intervals.len());
    log::info!("{:18}: {}\n", "Output", output.display());
    Ok(())
}
