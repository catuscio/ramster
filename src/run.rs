//! Looking at the machine and running chosen actions on a fresh look at it:
//! the one sequence `list`, `apply`, `apply --dry-run` and the TUI share.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use crate::act::{self, Decision, Outcome, Request};
use crate::agents::{self, Transcripts};
use crate::inventory::{self, Tree};
use crate::model::{Bytes, Inventory, Pid, ProcKey, Sample, Snapshot};
use crate::{held, history, sys};

/// The two snapshots `measure` compares, so CPU is a rate over this window.
const CPU_WINDOW: Duration = Duration::from_millis(250);
/// How long a run gives SIGTERM, or an app asked to quit, to end its
/// targets unless told otherwise.
pub const WAIT: Duration = Duration::from_secs(10);

/// How a run ends what `plan` approved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Options {
    pub wait: Duration,
    /// SIGKILL what SIGTERM left running once `wait` is up.
    pub force: bool,
    /// Plan only: end nothing and record nothing.
    pub dry_run: bool,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            wait: WAIT,
            force: false,
            dry_run: false,
        }
    }
}

/// What a run looked at and what it did, one decision and one outcome per
/// request, in request order.
pub struct Run {
    pub before: Snapshot,
    pub decisions: Vec<Decision>,
    pub outcomes: Vec<Outcome>,
    /// The machine as the run left it; `None` for a dry run, which changes
    /// nothing.
    pub after: Option<Snapshot>,
}

impl Run {
    /// Whether every outcome succeeded (`Outcome::succeeded`): what the exit
    /// code says.
    pub fn succeeded(&self) -> bool {
        self.outcomes.iter().all(Outcome::succeeded)
    }

    /// How many targets are no longer running, and their footprint before
    /// the run. A quit whose request was not sent ended nothing.
    pub fn ended(&self) -> (usize, Bytes) {
        let mut gone: HashSet<ProcKey> = HashSet::new();
        for (decision, outcome) in self.decisions.iter().zip(&self.outcomes) {
            let Ok(targets) = decision.targets() else {
                continue;
            };
            let alive: &[Pid] = match outcome {
                Outcome::Survived { pids } => pids,
                Outcome::Done { .. } => &[],
                Outcome::WouldRun { .. }
                | Outcome::Kept
                | Outcome::Refused { .. }
                | Outcome::Declined { .. } => continue,
            };
            gone.extend(targets.iter().filter(|t| !alive.contains(&t.pid)));
        }
        let bytes = gone
            .iter()
            .filter_map(|t| self.before.procs.get(&t.pid)?.own.as_ref())
            .map(|own| own.footprint.0)
            .sum();
        (gone.len(), Bytes(bytes))
    }
}

/// Runs `requests` on a fresh snapshot and its inventory: `plan` decides,
/// then `execute` ends the targets, or `preview` names them on a dry run. A
/// run that ended a process records in `history` the machine as it left it,
/// so the history shows what the run released; a history it cannot write
/// changes nothing.
pub fn run(requests: &[Request], options: Options, history: &Path) -> Run {
    let before = sys::snapshot();
    let inventory = inventory::build(&Tree::new(&before), None, &HashMap::new());
    let decisions = act::plan(&inventory, &before, requests);
    if options.dry_run {
        return Run {
            outcomes: act::preview(&decisions),
            before,
            decisions,
            after: None,
        };
    }
    let mut run = Run {
        outcomes: act::execute(&decisions, options.wait, options.force),
        before,
        decisions,
        after: None,
    };
    let after = sys::snapshot();
    if run.ended().0 > 0 {
        let _ = history::append(history, &sample_of(&after));
    }
    run.after = Some(after);
    run
}

/// A snapshot and its inventory, with CPU measured against a snapshot taken
/// `CPU_WINDOW` earlier, during which the sessions' files are read through
/// `transcripts`. Nothing is preselected yet.
pub fn measure(transcripts: &mut Transcripts) -> (Snapshot, Inventory) {
    let started = Instant::now();
    let prev = sys::snapshot();
    let agents = agents::read(&Tree::new(&prev), transcripts);
    thread::sleep(CPU_WINDOW.saturating_sub(started.elapsed()));
    let now = sys::snapshot();
    let inventory = inventory::build(&Tree::new(&now), Some(&prev), &agents);
    (now, inventory)
}

/// What `snapshot` measured, as a history sample.
pub fn sample_of(snapshot: &Snapshot) -> Sample {
    let inventory = inventory::build(&Tree::new(snapshot), None, &HashMap::new());
    held::sample(snapshot, &inventory)
}
