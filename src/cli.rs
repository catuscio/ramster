use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::io::{self, Write};
use std::path::Path;
use std::process::ExitCode;
use std::thread;
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::act::{self, Decision, Outcome, Request};
use crate::config::{self, Config};
use crate::model::{
    Action, Bytes, Inventory, Item, ItemId, ItemKey, Kind, Pid, ProcKey, Protected, Sample,
    Snapshot,
};
use crate::rules::{self, Pin, Rules};
use crate::show::{self, dur, section, size};
use crate::{agents, held, history, inventory, sys};

/// The two snapshots `measure` compares, so CPU is a rate over this window.
const CPU_WINDOW: Duration = Duration::from_millis(250);
const SYSTEM_ROWS: usize = 8;
const TITLE_CHARS: usize = 100;
const DEFAULT_WAIT: Duration = Duration::from_secs(10);
pub const APPLY_USAGE: &str =
    "ramster apply [--dry-run] [--force] [--wait <secs>] [--json] <id>=<action> ...";
pub const RULE_USAGE: &str =
    "ramster rule keep|clean|forget <key> ...\n       ramster rule list [--json]";

/// Also records a sample in `history` when one is due there; a history it
/// cannot read or write changes nothing.
pub fn list(json: bool, rules: &Rules, history: &Path) -> ExitCode {
    let (snapshot, mut inventory) = measure();
    let _ = history::append_if_due(history, &held::sample(&snapshot, &inventory));
    rules::preselect(&mut inventory.items, rules);
    if json {
        print_json(&inventory)
    } else {
        emit(|out| out.write_all(render(&inventory).as_bytes()))
    }
}

/// A snapshot and its inventory, with CPU measured against a snapshot taken
/// `CPU_WINDOW` earlier. Nothing is preselected yet.
pub fn measure() -> (Snapshot, Inventory) {
    let started = Instant::now();
    let prev = sys::snapshot();
    let agents = agents::read(&prev);
    thread::sleep(CPU_WINDOW.saturating_sub(started.elapsed()));
    let now = sys::snapshot();
    let inventory = inventory::build(&now, Some(&prev), &agents);
    (now, inventory)
}

/// `ramster sample`: records the machine now in `history`, however recent its
/// newest sample, and prints the line and the file. Exits 1 when it cannot
/// write the file.
pub fn sample(history: &Path) -> ExitCode {
    let sample = sample_of(&sys::snapshot());
    if let Err(e) = history::append(history, &sample) {
        eprintln!("ramster: {}: {e}", history.display());
        return ExitCode::FAILURE;
    }
    let text = format!(
        "{}\nappended to {}\n",
        history::line(&sample),
        history.display()
    );
    emit(|out| out.write_all(text.as_bytes()))
}

/// What `snapshot` measured, as a history sample.
fn sample_of(snapshot: &Snapshot) -> Sample {
    held::sample(snapshot, &inventory::build(snapshot, None, &HashMap::new()))
}

/// Records in `history` the machine as a run left it, `after`, so the
/// history shows what the run released. A history it cannot write changes
/// nothing.
pub fn record_run(history: &Path, after: &Snapshot) {
    let _ = history::append(history, &sample_of(after));
}

/// How many targets of a run are no longer running, and their footprint
/// before the run. A quit whose request was not sent ended nothing.
pub fn ended(before: &Snapshot, decisions: &[Decision], outcomes: &[Outcome]) -> (usize, Bytes) {
    let mut gone: HashSet<ProcKey> = HashSet::new();
    for (decision, outcome) in decisions.iter().zip(outcomes) {
        let Ok(targets) = decision.targets() else {
            continue;
        };
        let alive: &[Pid] = match outcome {
            Outcome::Survived { pids } => pids,
            Outcome::Done { .. } => &[],
            Outcome::WouldRun { .. } | Outcome::Kept | Outcome::Refused { .. } => continue,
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

/// `ramster rule`: puts keys on the keep or clean list, takes them off both,
/// or prints the rules in effect. Exits 2 without writing on a bad argument
/// or a rules file it cannot read, and 1 when it cannot write the file.
pub fn rule(args: &[&str], path: &Path) -> ExitCode {
    let command = match RuleArgs::parse(args) {
        Ok(command) => command,
        Err(why) => {
            eprintln!("ramster rule: {why}\n{}", rule_help(path));
            return ExitCode::from(2);
        }
    };
    let mut rules = match config::load(path) {
        Ok(rules) => rules,
        Err(e) => {
            eprintln!("ramster: {e}");
            return ExitCode::from(2);
        }
    };
    let (pin, keys) = match command {
        RuleArgs::List { json: true } => return print_json(&Config::from(&rules)),
        RuleArgs::List { json: false } => {
            let state = if path.exists() {
                ""
            } else {
                ", not written yet"
            };
            let text = format!("# {}{state}\n{}", path.display(), config::render(&rules));
            return emit(|out| out.write_all(text.as_bytes()));
        }
        RuleArgs::Pin { pin, keys } => (pin, keys),
    };
    let before = rules.clone();
    let lines: Vec<String> = keys
        .into_iter()
        .map(|key| {
            let was = rules.pin(&key);
            let line = format!("{key}  {}", pinned(pin, was));
            rules.set_pin(key, pin);
            line
        })
        .collect();
    // Unchanged rules leave the file, and any comments in it, as they are.
    if rules != before
        && let Err(e) = config::save(path, &rules)
    {
        eprintln!("ramster: {e}");
        return ExitCode::FAILURE;
    }
    emit(|out| lines.iter().try_for_each(|line| writeln!(out, "{line}")))
}

/// What `rule` did to a key that was on `was` and is now on `now`.
fn pinned(now: Option<Pin>, was: Option<Pin>) -> &'static str {
    match (now, was) {
        (Some(Pin::Keep), _) => "keep always",
        (Some(Pin::Clean), _) => "clean always",
        (None, Some(_)) => "forgotten",
        (None, None) => "was on neither list",
    }
}

fn rule_help(path: &Path) -> String {
    format!(
        "usage: {RULE_USAGE}\n\
         keep and clean put each key on that list and off the other, whatever the\n\
         thresholds say; forget takes it off both. A key is an item's \"key\" in\n\
         `ramster list --json`: app:<name>, session:<id> or dev:<folder>::<command>.\n\
         Changing the rules rewrites {} whole, and comments in it are lost.",
        path.display()
    )
}

#[derive(Debug, PartialEq)]
enum RuleArgs {
    List {
        json: bool,
    },
    Pin {
        pin: Option<Pin>,
        keys: Vec<ItemKey>,
    },
}

impl RuleArgs {
    fn parse(args: &[&str]) -> Result<Self, String> {
        let pin = match args {
            ["list"] => return Ok(RuleArgs::List { json: false }),
            ["list", "--json"] => return Ok(RuleArgs::List { json: true }),
            ["keep", _, ..] => Some(Pin::Keep),
            ["clean", _, ..] => Some(Pin::Clean),
            ["forget", _, ..] => None,
            _ => return Err("expected keep, clean or forget with keys, or list".into()),
        };
        let keys = args[1..]
            .iter()
            .map(|key| key.parse().map_err(|e| format!("{e}")));
        Ok(RuleArgs::Pin {
            pin,
            keys: keys.collect::<Result<_, _>>()?,
        })
    }
}

/// Exits 0 when every outcome succeeded (`Outcome::succeeded`), 1 otherwise,
/// and 2 without acting when any argument is wrong. `--dry-run` signals
/// nothing. A run that ended a process records a sample in `history`.
pub fn apply(args: &[&str], history: &Path) -> ExitCode {
    let args = match ApplyArgs::parse(args) {
        Ok(args) => args,
        Err(why) => {
            eprintln!("ramster apply: {why}\nusage: {APPLY_USAGE}");
            return ExitCode::from(2);
        }
    };
    let snapshot = sys::snapshot();
    let inventory = inventory::build(&snapshot, None, &HashMap::new());
    let decisions = act::plan(&inventory, &snapshot, &args.requests);
    let outcomes = if args.dry_run {
        act::preview(&decisions)
    } else {
        act::execute(&decisions, args.wait, args.force)
    };
    if !args.dry_run && ended(&snapshot, &decisions, &outcomes).0 > 0 {
        record_run(history, &sys::snapshot());
    }
    let reports: Vec<Report> = args
        .requests
        .iter()
        .zip(outcomes)
        .map(|(req, outcome)| Report {
            id: &req.id,
            action: req.action,
            outcome,
        })
        .collect();
    let printed = if args.json {
        print_json(&reports)
    } else {
        emit(|out| {
            reports.iter().try_for_each(|r| {
                let line = show::outcome(r.id, r.action, &r.outcome, args.force);
                writeln!(out, "{line}")
            })
        })
    };
    if printed != ExitCode::SUCCESS {
        printed
    } else if reports.iter().all(|r| r.outcome.succeeded()) {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

#[derive(Debug, PartialEq)]
struct ApplyArgs {
    requests: Vec<Request>,
    wait: Duration,
    force: bool,
    json: bool,
    dry_run: bool,
}

impl ApplyArgs {
    fn parse(args: &[&str]) -> Result<Self, String> {
        let mut parsed = ApplyArgs {
            requests: Vec::new(),
            wait: DEFAULT_WAIT,
            force: false,
            json: false,
            dry_run: false,
        };
        let mut args = args.iter();
        while let Some(&arg) = args.next() {
            match arg {
                "--force" => parsed.force = true,
                "--json" => parsed.json = true,
                "--dry-run" => parsed.dry_run = true,
                "--wait" => {
                    let secs = args.next().ok_or("--wait needs a number of seconds")?;
                    let secs = secs
                        .parse()
                        .map_err(|_| format!("--wait takes whole seconds, not {secs:?}"))?;
                    parsed.wait = Duration::from_secs(secs);
                }
                _ if arg.starts_with('-') => return Err(format!("unknown option {arg:?}")),
                _ => parsed.requests.push(arg.parse()?),
            }
        }
        if parsed.requests.is_empty() {
            return Err("no requests".into());
        }
        let mut seen = HashSet::new();
        if let Some(twice) = parsed.requests.iter().find(|r| !seen.insert(&r.id)) {
            return Err(format!("{} is named more than once", twice.id));
        }
        Ok(parsed)
    }
}

#[derive(Serialize)]
struct Report<'a> {
    id: &'a ItemId,
    action: Action,
    #[serde(flatten)]
    outcome: Outcome,
}

pub fn print_json(value: &impl serde::Serialize) -> ExitCode {
    emit(|out| {
        serde_json::to_writer(&mut *out, value)?;
        writeln!(out)
    })
}

fn emit(write: impl FnOnce(&mut io::StdoutLock) -> io::Result<()>) -> ExitCode {
    let mut out = io::stdout().lock();
    match write(&mut out).and_then(|()| out.flush()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("ramster: {e}");
            ExitCode::FAILURE
        }
    }
}

fn render(inv: &Inventory) -> String {
    let mut out = show::header(inv);
    out.push('\n');
    for items in inv.items.chunk_by(|a, b| a.kind == b.kind) {
        let kind = items[0].kind;
        let _ = writeln!(
            out,
            "\n{} ({})  {}",
            section(kind),
            items.len(),
            size(total(items))
        );
        let shown = if kind == Kind::System {
            SYSTEM_ROWS
        } else {
            items.len()
        };
        for item in &items[..shown.min(items.len())] {
            let _ = writeln!(out, "  {}", row(item));
        }
        if let Some(rest) = items.get(shown..).filter(|rest| !rest.is_empty()) {
            let _ = writeln!(out, "  ... {} more, {}", rest.len(), size(total(rest)));
        }
    }
    if inv.other_users_procs > 0 {
        let _ = writeln!(
            out,
            "\n{} processes of other users are not measured",
            inv.other_users_procs
        );
    }
    out
}

/// One line per item: footprint, the action the rules preselect when it is
/// not keep, id, what matters for its kind, title (app and system ids
/// already carry it), and a marker on what runs this command.
fn row(item: &Item) -> String {
    let title = fit(&item.title, TITLE_CHARS);
    let detail = match item.kind {
        Kind::AgentSession => format!("{:<8}  {title}", show::session(item)),
        Kind::DevServer | Kind::Daemon | Kind::Other => {
            let ports: Vec<String> = item.ports.iter().map(|p| format!(":{p}")).collect();
            format!(
                "{:<9} {:<8} age {:>4}  cpu {:>5}  {:<6}  {title}",
                item.host.as_deref().unwrap_or("?"),
                item.tty.as_deref().unwrap_or("-"),
                dur(item.age_secs),
                item.cpu_pct
                    .map_or_else(|| "?".to_owned(), |cpu| format!("{cpu:.1}")),
                ports.join(","),
            )
        }
        Kind::App | Kind::System => format!("{:>13}", show::processes(item.members.len())),
    };
    let preselected = match item.preselected {
        Action::Keep => String::new(),
        action => format!("[{action}]"),
    };
    let current = match item.protected {
        Some(Protected::CurrentSession) => "  <- current session",
        _ => "",
    };
    format!(
        "{:>6}  {preselected:<9}  {:<22}  {detail}{current}",
        size(item.footprint),
        item.id.to_string(),
    )
}

fn total(items: &[Item]) -> Bytes {
    Bytes(items.iter().map(|i| i.footprint.0).sum())
}

fn fit(text: &str, max: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= max {
        return text.to_owned();
    }
    let head = max * 2 / 5;
    let tail = max - head - 3;
    let head: String = chars[..head].iter().collect();
    let tail: String = chars[chars.len() - tail..].iter().collect();
    format!("{head} … {tail}")
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use crate::model::ItemKey;
    use crate::rules::Pin;

    use super::{ApplyArgs, RuleArgs};

    #[test]
    fn rule_takes_a_verb_and_keys_or_list() {
        let dev = ItemKey::Dev {
            folder: "~/web".into(),
            command: "next dev --port 3000".into(),
        };
        assert_eq!(
            RuleArgs::parse(&["keep", "app:Slack", "dev:~/web::next dev --port 3000"]),
            Ok(RuleArgs::Pin {
                pin: Some(Pin::Keep),
                keys: vec![ItemKey::App("Slack".into()), dev.clone()],
            })
        );
        assert_eq!(
            RuleArgs::parse(&["clean", "session:abc"]),
            Ok(RuleArgs::Pin {
                pin: Some(Pin::Clean),
                keys: vec![ItemKey::Session("abc".into())],
            })
        );
        assert_eq!(
            RuleArgs::parse(&["forget", "dev:~/web::next dev --port 3000"]),
            Ok(RuleArgs::Pin {
                pin: None,
                keys: vec![dev],
            })
        );
        assert_eq!(
            RuleArgs::parse(&["list", "--json"]),
            Ok(RuleArgs::List { json: true })
        );
        assert_eq!(
            RuleArgs::parse(&["list"]),
            Ok(RuleArgs::List { json: false })
        );
        for bad in [
            &[][..],
            &["keep"],
            &["keep", "nonsense"],
            &["clean", "app:Slack", "tree:12@345"],
            &["forget", "--json"],
            &["list", "app:Slack"],
            &["pin", "app:Slack"],
        ] {
            assert!(RuleArgs::parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn reads_flags_anywhere_and_every_request() {
        let args = ApplyArgs::parse(&[
            "--json",
            "tree:12@345=kill",
            "--wait",
            "3",
            "app:Slack=keep",
            "--force",
            "--dry-run",
        ])
        .unwrap();
        let requests: Vec<String> = args
            .requests
            .iter()
            .map(|r| format!("{}={}", r.id, r.action))
            .collect();
        assert_eq!(requests, ["tree:12@345=kill", "app:Slack=keep"]);
        assert_eq!(args.wait, Duration::from_secs(3));
        assert!(args.force && args.json && args.dry_run);

        let plain = ApplyArgs::parse(&["group:zsh=keep"]).unwrap();
        assert_eq!(plain.wait, Duration::from_secs(10));
        assert!(!plain.force && !plain.json && !plain.dry_run);
    }

    #[test]
    fn rejects_the_whole_call_on_any_bad_argument() {
        for bad in [
            &[][..],
            &["--json"],
            &["nonsense"],
            &["tree:12@345=kill", "nonsense"],
            &["tree:12@345=kill", "--wait"],
            &["tree:12@345=kill", "--wait", "-1"],
            &["tree:12@345=kill", "--wait", "2.5"],
            &["tree:12@345=kill", "--dry"],
            &["--dry-run"],
            &["tree:12@345=kill", "tree:12@345=keep"],
        ] {
            assert!(ApplyArgs::parse(bad).is_err(), "{bad:?}");
        }
    }
}
