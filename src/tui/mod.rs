//! `ramster` on a terminal: pick what to clean, then run it as `apply` does.

mod columns;
#[cfg(test)]
pub mod fixture;
mod panel;
mod state;
mod theme;
mod view;

use std::fmt::Write as _;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use ratatui::DefaultTerminal;
use ratatui::crossterm::event::{self, Event as Input, KeyEventKind};
use ratatui::layout::Size;

use crate::act::Request;
use crate::agents::{self, Transcripts};
use crate::inventory::{self, Tree};
use crate::model::{Bytes, Host, Snapshot};
use crate::rules::Rules;
use crate::run::{self, Options};
use crate::show;
use crate::{config, held, history, sys};

pub use state::Reboot;
use state::{Effect, Event, State, update};
use theme::Theme;

const REFRESH: Duration = Duration::from_secs(2);
/// Saves the window and icon titles on the terminal's title stack.
const PUSH_TITLE: &str = "\x1b[22;0t";
/// Sets both titles.
const SET_TITLE: &str = "\x1b]0;\u{1F439} RAMster\x07";
/// Brings back the titles `PUSH_TITLE` saved.
const POP_TITLE: &str = "\x1b[23;0t";

/// `rules` are what `path` holds now; `K` and `C` write changes to them back
/// there. The chart shows the samples in `history`, which records one more
/// when one is due, and one after a run that ends a process. The colors are
/// what `NO_COLOR` and `COLORTERM` ask for.
pub fn run(rules: Rules, path: PathBuf, history: &Path) -> ExitCode {
    match choose(rules, &path, history, None) {
        Ok(None) => ExitCode::SUCCESS,
        Ok(Some(requests)) => apply(&requests, history),
        Err(e) => {
            eprintln!("ramster: {e}");
            ExitCode::FAILURE
        }
    }
}

/// Shows the list on the terminal until the person quits (`None`) or
/// confirms, and returns what they confirmed without running it. With
/// `reboot`, the screen says what follows, a restart or a dry run, and
/// confirms even when nothing is chosen, as `ramster reboot` asks.
pub fn choose(
    rules: Rules,
    path: &Path,
    history: &Path,
    reboot: Option<Reboot>,
) -> io::Result<Option<Vec<Request>>> {
    let theme = Theme::detect(
        std::env::var_os("NO_COLOR").as_deref(),
        std::env::var_os("COLORTERM").as_deref(),
    );
    let mut screen = Screen::open()?;
    pick(&mut screen.0, theme, rules, path, history, reboot)
}

/// The terminal in raw mode on the alternate screen, titled `🐹 RAMster`
/// over the title it had, which waits on the terminal's title stack.
/// Dropping it restores the terminal, except while panicking: the hook
/// `ratatui::try_init` installs has restored it already, and leaving the
/// alternate screen twice moves the cursor back over the panic message. The
/// old title comes back either way.
struct Screen(DefaultTerminal);

impl Screen {
    fn open() -> io::Result<Self> {
        let terminal = ratatui::try_init().inspect_err(|_| ratatui::restore())?;
        let screen = Screen(terminal);
        title(&[PUSH_TITLE, SET_TITLE]);
        Ok(screen)
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            ratatui::restore();
        }
        title(&[POP_TITLE]);
    }
}

/// Writes title escapes; a terminal that takes none keeps its title.
fn title(escapes: &[&str]) {
    let mut out = io::stdout().lock();
    let _ = out
        .write_all(escapes.concat().as_bytes())
        .and_then(|()| out.flush());
}

/// Shows the list until the person quits (`None`) or confirms requests. A
/// history it cannot read or write leaves the chart without samples.
fn pick(
    terminal: &mut DefaultTerminal,
    theme: Theme,
    rules: Rules,
    path: &Path,
    history: &Path,
    reboot: Option<Reboot>,
) -> io::Result<Option<Vec<Request>>> {
    let mut transcripts = Transcripts::default();
    let (snapshot, inventory) = run::measure(&mut transcripts);
    let _ = history::append_if_due(history, &held::sample(&snapshot, &inventory));
    let samples = history::read(history).unwrap_or_default();
    let mut state = State::new(snapshot, inventory, rules, terminal.size()?);
    state.reboot = reboot;
    let _ = update(&mut state, Event::Samples(samples));
    let mut due = Instant::now() + REFRESH;
    loop {
        terminal.draw(|frame| view::view(&state, theme, frame))?;
        let event = if event::poll(due.saturating_duration_since(Instant::now()))? {
            match event::read()? {
                Input::Key(key) if key.kind == KeyEventKind::Press => Event::Key(key),
                Input::Resize(cols, rows) => Event::Resize(Size::new(cols, rows)),
                _ => continue,
            }
        } else {
            due = Instant::now() + REFRESH;
            refresh(&state.snapshot, &mut transcripts)
        };
        match update(&mut state, event) {
            Effect::None => {}
            Effect::Refresh => {
                due = Instant::now() + REFRESH;
                let event = refresh(&state.snapshot, &mut transcripts);
                let _ = update(&mut state, event);
            }
            Effect::Pin(key, pin) => {
                let saved = config::load(path).and_then(|mut rules| {
                    rules.set_pin(key, pin);
                    config::save(path, &rules)
                });
                if let Err(e) = saved {
                    let _ = update(&mut state, Event::Failed(e.to_string()));
                }
            }
            Effect::Quit => return Ok(None),
            Effect::Run(requests) => return Ok(Some(requests)),
        }
    }
}

/// A new listing, with CPU measured since `prev` and the sessions' files
/// read through `transcripts`.
fn refresh(prev: &Snapshot, transcripts: &mut Transcripts) -> Event {
    let snapshot = sys::snapshot();
    let tree = Tree::new(&snapshot);
    let agents = agents::read(&tree, transcripts);
    let inventory = inventory::build(&tree, Some(prev), &agents);
    Event::Refresh(Box::new(snapshot), inventory)
}

/// Runs `requests` as `apply` does with its defaults, then prints one line
/// per request and what changed. Exits as `apply` does.
fn apply(requests: &[Request], history: &Path) -> ExitCode {
    let run = run::run(requests, Options::default(), history);
    let mut out = String::new();
    for (req, outcome) in requests.iter().zip(&run.outcomes) {
        let _ = writeln!(
            out,
            "{}",
            show::outcome(&req.id, req.action, outcome, false)
        );
    }
    if let Some(after) = &run.after {
        out += &summary(&run.before.host, &after.host, run.ended());
    }
    let printed = io::stdout().lock().write_all(out.as_bytes());
    if printed.is_ok() && run.succeeded() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

fn summary(before: &Host, after: &Host, (count, bytes): (usize, Bytes)) -> String {
    let line = |label: &str, host: &Host| {
        format!(
            "{label:<7} RAM used {:>6}  free {:>6}  swap used {:>6}\n",
            host.ram.saturating_sub(host.free),
            host.free,
            host.swap_used,
        )
    };
    format!(
        "{}{}ended   {}, {bytes} footprint\n",
        line("before", before),
        line("after", after),
        show::processes(count),
    )
}
