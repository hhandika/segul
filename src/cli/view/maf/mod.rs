//! Interactive MAF block browser in the terminal.
mod app;
mod ui;

use std::io::{self, stdout};

use crossterm::event::{self, DisableMouseCapture, EnableMouseCapture, Event, KeyEventKind};
use crossterm::execute;
use segul_core::color::residue::ResidueScheme;
use segul_core::core::maf::view::MafView;

use crate::cli::args::view::ViewMafArgs;
use crate::cli::view::align::palette::{self, Palette, Theme};

use self::app::App;

pub(in crate::cli) struct MafViewParser<'a> {
    args: &'a ViewMafArgs,
}

impl<'a> MafViewParser<'a> {
    pub(in crate::cli) fn new(args: &'a ViewMafArgs) -> Self {
        Self { args }
    }

    pub(in crate::cli) fn view(&self) {
        let app = MafView::open(&self.args.input).and_then(App::new);
        let mut app = match app {
            Ok(app) => app,
            Err(e) => {
                eprintln!("{e:#}");
                std::process::exit(1);
            }
        };
        let theme = self.args.theme.parse::<Theme>().unwrap_or(Theme::Dark);
        let scheme = self
            .args
            .residue_colors
            .parse::<ResidueScheme>()
            .unwrap_or_default();
        run(&mut app, theme, scheme).expect("Failed running the MAF viewer");
    }
}

fn run(app: &mut App, theme: Theme, scheme: ResidueScheme) -> io::Result<()> {
    let palette = Palette::new(scheme, theme, true, palette::is_truecolor());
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
            terminal.draw(|frame| ui::render(frame, app, &palette))?;
            match event::read()? {
                Event::Key(key) if key.kind != KeyEventKind::Release => app.handle_key(key),
                Event::Mouse(mouse) => app.handle_mouse(mouse),
                _ => (),
            }
        }
        Ok(())
    })();
    execute!(stdout(), DisableMouseCapture)?;
    ratatui::restore();
    result
}
