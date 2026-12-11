//! Interactive tree viewer in the terminal.
mod app;
mod compare;
mod layers;
mod lines;
mod symbols;
mod timescale;
mod ui;
mod units;

use std::io::{self, stdout};
use std::path::{Path, PathBuf};
use std::time::Duration;

use crossterm::clipboard::CopyToClipboard;
use crossterm::event::{self, DisableMouseCapture, EnableMouseCapture, Event, KeyEventKind};
use crossterm::execute;
use segul_core::color::Theme;
use segul_core::core::tree::compare::TipAssociation;
use segul_core::core::tree::support::{SupportScheme, SupportSource, support_sources};
use segul_core::core::tree::view::{TreeView, read_tree_at};
use segul_core::parser::tree::{TreeFileFinder, TreeFmt};

use segul_core::timescale::band::AgeScale;
use segul_core::timescale::{ChartMode, resolve_chart};

use crate::cli::tree::timescale::timescale_cache_dir;
use crate::cli::{InputCli, args::view::ViewTreeArgs, collect_paths};

use self::app::App;
use self::compare::{CompareState, CompareView, TreeSlot};
use self::symbols::NodeShape;
use self::timescale::TimescaleState;
use self::ui::TreePalette;
use self::units::{BarValues, UnitChoice};

// How often to check for the tree count while it is being counted.
const COUNT_POLL: Duration = Duration::from_millis(200);

pub(in crate::cli) struct TreeViewParser<'a> {
    args: &'a ViewTreeArgs,
    input_dir: Option<PathBuf>,
}

impl InputCli for TreeViewParser<'_> {}

impl<'a> TreeViewParser<'a> {
    pub(in crate::cli) fn new(args: &'a ViewTreeArgs) -> Self {
        Self {
            args,
            input_dir: None,
        }
    }

    pub(in crate::cli) fn view(&mut self) {
        let input_fmt = self.args.input_fmt;
        let dir = &self.args.io.dir;
        let files = collect_paths!(self, dir, input_fmt);
        if files.is_empty() {
            eprintln!("Failed finding tree files to view");
            std::process::exit(1);
        }
        let view = match read_tree_at(&files[0], input_fmt, 0) {
            Ok(tree) if !tree.is_empty() => TreeView::new(tree),
            Ok(_) => {
                eprintln!("Failed finding a tree in {}", files[0].display());
                std::process::exit(1);
            }
            Err(e) => {
                eprintln!("{e:#}");
                std::process::exit(1);
            }
        };
        let theme = self.args.theme.parse::<Theme>().unwrap_or(Theme::Dark);
        let palette = TreePalette::new(theme, self.args.colormap);
        let compare_files: Vec<PathBuf> = self.args.compare.iter().cloned().collect();
        let mut app = App::new(&files, input_fmt, view);
        app.timescale = self.load_timescale(app.view.has_heights());
        app.scale_bar_unit = UnitChoice::parse(&self.args.scale_bar_unit);
        app.axis_unit = UnitChoice::parse(&self.args.axis_unit);
        app.scale_bar_values = BarValues::parse(&self.args.scale_bar_values).unwrap_or_default();
        self.set_symbols(&mut app);
        if !compare_files.is_empty() {
            self.set_compare(&mut app, &compare_files);
        }
        run(&mut app, &palette).expect("Failed running the tree viewer");
    }

    // Opens the tree to compare with, and the tip links when given.
    fn set_compare<'b>(&self, app: &mut App<'b>, files: &'b [PathBuf]) {
        let args = self.args;
        let view = match read_tree_at(&files[0], args.input_fmt, 0) {
            Ok(tree) if !tree.is_empty() => TreeView::new(tree),
            Ok(_) => {
                eprintln!("Failed finding a tree in {}", files[0].display());
                std::process::exit(1);
            }
            Err(e) => {
                eprintln!("{e:#}");
                std::process::exit(1);
            }
        };
        let assoc = args.associations.as_deref().map(|path| {
            TipAssociation::from_file(path).unwrap_or_else(|e| {
                eprintln!("{e:#}");
                std::process::exit(1);
            })
        });
        let slot = TreeSlot::new(files, args.input_fmt, view, &app.tip_format, app.row_lines);
        let view = CompareView::parse(&args.compare_view);
        app.set_compare(CompareState::new(slot, assoc, view, !args.keep_order));
    }

    fn set_symbols(&self, app: &mut App) {
        let args = self.args;
        self.set_support_source(app);
        if !args.support_labels.is_empty() {
            app.set_support_names(args.support_labels.clone());
        }
        let symbols = &mut app.symbols;
        if let Ok(scheme) = args.node_symbols.parse::<SupportScheme>() {
            symbols.set_scheme(scheme, app.view.tree());
            symbols.show = true;
        }
        symbols.shape = NodeShape::parse(&args.node_shape);
        symbols.show_legend = args.legend;
        if let Some(cutoff) = args.collapse {
            symbols.set_collapse_cutoff(cutoff);
            app.apply_collapse();
        }
    }

    // Reads support from the chosen source, or stops when the tree has none
    // there.
    fn set_support_source(&self, app: &mut App) {
        let source = self
            .args
            .support_from
            .parse::<SupportSource>()
            .unwrap_or_default();
        if source == SupportSource::Auto {
            return;
        }
        let sources = support_sources(app.view.source_tree());
        if !sources.contains(&source) {
            let choices: Vec<String> = std::iter::once(String::from("auto"))
                .chain(sources.iter().map(ToString::to_string))
                .collect();
            eprintln!(
                "No support values in {source}. Choose one of: {}",
                choices.join(", ")
            );
            std::process::exit(1);
        }
        app.set_support_source(source);
    }

    // The timescale is only loaded for dated trees. Auto mode also checks
    // ICS for a newer chart in the background.
    fn load_timescale(&self, has_heights: bool) -> TimescaleState {
        let args = self.args;
        let age = AgeScale::new(args.age_unit, args.tip_age);
        if args.timescale == "off" || !has_heights {
            // Units on the scale bar and axis still follow the age unit.
            let mut state = TimescaleState::off();
            state.age = age;
            return state;
        }
        let mode = args.timescale.parse::<ChartMode>().unwrap_or_default();
        let cache_dir = timescale_cache_dir();
        let chart = match resolve_chart(&mode, cache_dir.as_deref()) {
            Ok(chart) => chart,
            Err(e) => {
                eprintln!("{e:#}");
                std::process::exit(1);
            }
        };
        let mut state = TimescaleState::new(
            chart,
            args.timescale_theme,
            args.timescale_ranks.clone(),
            age,
            cache_dir,
        );
        if mode == ChartMode::Auto {
            state.start_update();
        }
        state
    }

    fn glob_paths(&self, dir: &str, input_fmt: &TreeFmt) -> Vec<PathBuf> {
        TreeFileFinder::new(Path::new(dir))
            .find(input_fmt)
            .unwrap_or_else(|err| {
                eprintln!("{err:#}");
                std::process::exit(1);
            })
    }
}

fn run(app: &mut App, palette: &TreePalette) -> io::Result<()> {
    // `ratatui::init` restores the screen on panic; also release the mouse.
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = execute!(stdout(), DisableMouseCapture);
        hook(info);
    }));
    let mut terminal = ratatui::init();
    execute!(stdout(), EnableMouseCapture)?;
    let result = (|| -> io::Result<()> {
        while !app.should_quit {
            app.poll_count();
            terminal.draw(|frame| ui::render(frame, app, palette))?;
            // Wake up now and then while trees are counted, to show the count.
            if app.is_busy() && !event::poll(COUNT_POLL)? {
                continue;
            }
            match event::read()? {
                Event::Key(key) if key.kind != KeyEventKind::Release => app.handle_key(key),
                Event::Mouse(mouse) => app.handle_mouse(mouse),
                _ => (),
            }
            if let Some(text) = app.clipboard.take() {
                execute!(stdout(), CopyToClipboard::to_clipboard_from(text))?;
            }
        }
        Ok(())
    })();
    execute!(stdout(), DisableMouseCapture)?;
    ratatui::restore();
    result
}
