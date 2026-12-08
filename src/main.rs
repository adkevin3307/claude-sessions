mod app;
mod clean;
mod input;
mod matcher;
mod rewrite;
mod selection;
mod sessions;
mod signals;
mod terminal;
mod ui;

use std::io::{self, Write};
use std::os::unix::process::CommandExt;
use std::time::Duration;

use anyhow::Result;
use clap::builder::styling::{AnsiColor, Styles};
use clap::{Parser, Subcommand};
use ratatui::backend::Backend;
use ratatui::crossterm::event::{self, Event, KeyEventKind};

use signals::Signals;

#[derive(Parser)]
#[command(
    name = "claude-sessions",
    version,
    about = "A Claude Code session manager: sessions by folder with a preview; resume, fork, start, rename and delete them, and clean up what moved folders left.",
    long_about = None,
    styles = Styles::styled()
        .header(AnsiColor::Yellow.on_default())
        .usage(AnsiColor::Yellow.on_default())
        .literal(AnsiColor::Green.on_default()),
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
    /// Don't capture the mouse: drag uses the terminal's own selection, and the wheel
    /// scrolls only where the terminal supports alternate scroll mode.
    #[arg(long, global = true)]
    no_mouse: bool,
}

#[derive(Subcommand)]
enum Command {
    /// Start in clean mode: project entries and history folders that moved and deleted
    /// folders left behind.
    Clean,
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let paths = sessions::Paths::detect()?;
    let mut app = app::App::new(paths, matches!(cli.command, Some(Command::Clean)));
    // A panic anywhere restores the terminal; termination signals end through the
    // same cleanup as q.
    terminal::on_panic(|| {});
    let guard = terminal::enter(stdout, !cli.no_mouse)?;
    let signals = Signals::catch(|| {})?;
    let mut terminal = terminal::tui(io::stdout())?;
    let result = run(&mut terminal, &mut app, &signals);
    drop(terminal);
    drop(guard);
    if let Some(sig) = result? {
        std::process::exit(signals::exit_status(sig));
    }
    // claude takes this program's place, in the session's folder, as `cd <folder> &&
    // exec claude …` would: PWD says the folder too, as the shell's cd sets it
    if let Some(launch) = app.launch.take() {
        let err = std::process::Command::new(&launch.program)
            .args(&launch.args)
            .current_dir(&launch.dir)
            .env("PWD", &launch.dir)
            .exec();
        anyhow::bail!("can't run {}: {err}", launch.program.display());
    }
    Ok(())
}

fn stdout() -> Box<dyn Write> {
    Box::new(io::stdout())
}

/// Returns the signal that ended the program, if one did.
fn run(
    terminal: &mut terminal::Tui<io::Stdout>,
    app: &mut app::App,
    signals: &Signals,
) -> Result<Option<i32>> {
    while !app.quit {
        if let Some(sig) = signals.received() {
            return Ok(Some(sig));
        }
        if std::mem::take(&mut app.redraw) {
            refresh_screen(terminal)?;
        }
        let busy = app.work();
        terminal.draw(|f| ui::draw(f, app))?;
        // While sessions or a conversation are being read, take them in soon
        let wait = if busy { 20 } else { 250 };
        if !event::poll(Duration::from_millis(wait))? {
            continue;
        }
        // Handle every queued event before the next draw, like track, monitor and git-graph
        loop {
            match event::read()? {
                Event::Key(k) if k.kind != KeyEventKind::Release => app.on_key(k),
                Event::Mouse(m) => app.on_mouse(m),
                _ => {}
            }
            if app.quit || !event::poll(Duration::ZERO)? {
                break;
            }
        }
    }
    Ok(None)
}

/// Redraws the whole screen (r: refresh), the same in track, monitor, git-graph and
/// claude-sessions. Unlike `Terminal::clear`, this doesn't ask the terminal for the cursor
/// position (`\e[6n`), so a terminal that doesn't answer can't make it fail.
fn refresh_screen(terminal: &mut terminal::Tui<io::Stdout>) -> std::io::Result<()> {
    // Through the backend, so it also forgets what the screen showed
    Backend::clear(terminal.backend_mut())?;
    // An empty frame first, so the next frame repaints every cell.
    terminal.draw(|_| {})?;
    Ok(())
}
