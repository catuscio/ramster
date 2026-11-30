//! `ramster` on a terminal: pick what to clean, then run it as `apply` does.

#[cfg(test)]
mod fixture;
mod state;
mod tab;
mod title;
mod view;

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::io::{self, Write};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use ratatui::DefaultTerminal;
use ratatui::crossterm::event::{self, Event as Input, KeyEventKind};

use crate::act::{self, Decision, Outcome, Request};
use crate::model::{Bytes, Host, Inventory, Pid, ProcKey, Snapshot};
use crate::show::{self, size};
use crate::{agents, inventory, sys};

use state::{Effect, Event, State, update};

const REFRESH: Duration = Duration::from_secs(2);
/// How long a run waits for SIGTERM to end its targets: `apply`'s default.
const WAIT: Duration = Duration::from_secs(10);

pub fn run() -> ExitCode {
    let picked = match Screen::open() {
        Ok(mut screen) => pick(&mut screen.0),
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

/// The terminal in raw mode on the alternate screen. Dropping it restores the
/// terminal, except while panicking: the hook `ratatui::try_init` installs has
/// restored it already, and leaving the alternate screen twice moves the
/// cursor back over the panic message.
struct Screen(DefaultTerminal);

impl Screen {
    fn open() -> io::Result<Self> {
        ratatui::try_init()
            .map(Screen)
            .inspect_err(|_| ratatui::restore())
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            ratatui::restore();
        }
    }
}

/// Shows the list until the person quits (`None`) or confirms requests.
fn pick(terminal: &mut DefaultTerminal) -> io::Result<Option<Vec<Request>>> {
    let (snapshot, inventory) = listing();
    let mut state = State::new(snapshot, inventory, terminal.size()?.height);
    let mut due = Instant::now() + REFRESH;
    loop {
        terminal.draw(|frame| view::view(&state, frame))?;
        let event = if event::poll(due.saturating_duration_since(Instant::now()))? {
            match event::read()? {
                Input::Key(key) if key.kind == KeyEventKind::Press => Event::Key(key),
                Input::Resize(_, rows) => Event::Resize { rows },
                _ => continue,
            }
        } else {
            due = Instant::now() + REFRESH;
            refresh()
        };
        match update(&mut state, event) {
            Effect::None => {}
            Effect::Refresh => {
                due = Instant::now() + REFRESH;
                update(&mut state, refresh());
            }
            Effect::Quit => return Ok(None),
            Effect::Run(requests) => return Ok(Some(requests)),
        }
    }
}

fn listing() -> (Snapshot, Inventory) {
    let snapshot = sys::snapshot();
    let inventory = inventory::build(&snapshot, None, &agents::read(&snapshot));
    (snapshot, inventory)
}

fn refresh() -> Event {
    let (snapshot, inventory) = listing();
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
