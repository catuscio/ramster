//! `ramster` on a terminal: pick what to clean, then run it as `apply` does.

mod columns;
#[cfg(test)]
mod fixture;
mod held;
mod panel;
mod state;
mod tab;
mod theme;
mod view;

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use ratatui::DefaultTerminal;
use ratatui::crossterm::event::{self, Event as Input, KeyEventKind};
use ratatui::layout::Size;

use crate::act::{self, Decision, Outcome, Request};
use crate::model::{Bytes, Host, Pid, ProcKey, Snapshot};
use crate::rules::Rules;
use crate::show::{self, size};
use crate::{agents, cli, config, inventory, sys};

use state::{Effect, Event, State, update};
use theme::Theme;

const REFRESH: Duration = Duration::from_secs(2);
/// Saves the window and icon titles on the terminal's title stack.
const PUSH_TITLE: &str = "\x1b[22;0t";
/// Sets both titles.
const SET_TITLE: &str = "\x1b]0;\u{1F439} RAMster\x07";
/// Brings back the titles `PUSH_TITLE` saved.
const POP_TITLE: &str = "\x1b[23;0t";
/// How long a run waits for SIGTERM to end its targets: `apply`'s default.
const WAIT: Duration = Duration::from_secs(10);

/// `rules` are what `path` holds now; `K` and `C` write changes to them back
/// there. The colors are what `NO_COLOR` and `COLORTERM` ask for.
pub fn run(rules: Rules, path: PathBuf) -> ExitCode {
    let theme = Theme::detect(
        std::env::var_os("NO_COLOR").as_deref(),
        std::env::var_os("COLORTERM").as_deref(),
    );
    let picked = match Screen::open() {
        Ok(mut screen) => pick(&mut screen.0, theme, rules, &path),
        Err(e) => Err(e),
    };
    match picked {
        Ok(None) => ExitCode::SUCCESS,
        Ok(Some(requests)) => apply(&requests),
        Err(e) => {
            eprintln!("ramster: {e}");
            ExitCode::FAILURE
        }
    }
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

/// Shows the list until the person quits (`None`) or confirms requests.
fn pick(
    terminal: &mut DefaultTerminal,
    theme: Theme,
    rules: Rules,
    path: &Path,
) -> io::Result<Option<Vec<Request>>> {
    let (snapshot, inventory) = cli::measure();
    let mut state = State::new(snapshot, inventory, rules, terminal.size()?);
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
            refresh(&state.snapshot)
        };
        match update(&mut state, event) {
            Effect::None => {}
            Effect::Refresh => {
                due = Instant::now() + REFRESH;
                let event = refresh(&state.snapshot);
                update(&mut state, event);
            }
            Effect::Pin(key, pin) => {
                let saved = config::load(path).and_then(|mut rules| {
                    rules.set_pin(key, pin);
                    config::save(path, &rules)
                });
                if let Err(e) = saved {
                    update(&mut state, Event::Failed(e.to_string()));
                }
            }
            Effect::Quit => return Ok(None),
            Effect::Run(requests) => return Ok(Some(requests)),
        }
    }
}

/// A new listing, with CPU measured since `prev`.
fn refresh(prev: &Snapshot) -> Event {
    let snapshot = sys::snapshot();
    let inventory = inventory::build(&snapshot, Some(prev), &agents::read(&snapshot));
    Event::Refresh(snapshot, inventory)
}

/// Runs `requests` through the same `plan` and `execute` as `apply`, on a
/// fresh inventory, then prints one line per request and what changed.
/// Exits as `apply` does.
fn apply(requests: &[Request]) -> ExitCode {
    let before = sys::snapshot();
    let inventory = inventory::build(&before, None, &HashMap::new());
    let decisions = act::plan(&inventory, &before, requests);
    let outcomes = act::execute(&decisions, WAIT, false);
    let after = sys::snapshot();

    let mut out = String::new();
    for (req, outcome) in requests.iter().zip(&outcomes) {
        let _ = writeln!(
            out,
            "{}",
            show::outcome(&req.id, req.action, outcome, false)
        );
    }
    out += &summary(
        &before.host,
        &after.host,
        ended(&before, &decisions, &outcomes),
    );
    let printed = io::stdout().lock().write_all(out.as_bytes());
    if printed.is_ok() && outcomes.iter().all(Outcome::succeeded) {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

/// How many targets are no longer running, and their footprint before the run.
fn ended(before: &Snapshot, decisions: &[Decision], outcomes: &[Outcome]) -> (usize, Bytes) {
    let mut gone: HashSet<ProcKey> = HashSet::new();
    for (decision, outcome) in decisions.iter().zip(outcomes) {
        let Decision::Run { targets, .. } = decision else {
            continue;
        };
        let alive: &[Pid] = match outcome {
            Outcome::Survived { pids } => pids,
            _ => &[],
        };
        gone.extend(targets.iter().filter(|t| !alive.contains(&t.pid)));
    }
    let bytes = gone
        .iter()
        .filter_map(|t| before.procs.get(&t.pid)?.own.as_ref())
        .map(|own| own.footprint.0)
        .sum();
    (gone.len(), Bytes(bytes))
}

fn summary(before: &Host, after: &Host, (count, bytes): (usize, Bytes)) -> String {
    let line = |label: &str, host: &Host| {
        format!(
            "{label:<7} RAM used {:>6}  free {:>6}  swap used {:>6}\n",
            size(Bytes(host.ram.0.saturating_sub(host.free.0))),
            size(host.free),
            size(host.swap_used),
        )
    };
    format!(
        "{}{}ended   {}, {} footprint\n",
        line("before", before),
        line("after", after),
        view::processes(count),
        size(bytes),
    )
}
