use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::io::{self, Write};
use std::process::ExitCode;
use std::thread;
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::act::{self, Outcome, Request};
use crate::model::{Action, Bytes, Inventory, Item, ItemId, Kind, Pid, Protected};
use crate::{agents, inventory, sys};

/// The two snapshots `list` compares, so CPU is a rate over this window.
const CPU_WINDOW: Duration = Duration::from_millis(250);
const SYSTEM_ROWS: usize = 8;
const TITLE_CHARS: usize = 100;
const DEFAULT_WAIT: Duration = Duration::from_secs(10);
pub const APPLY_USAGE: &str =
    "ramster apply [--dry-run] [--force] [--wait <secs>] [--json] <id>=<action> ...";

pub fn list(json: bool) -> ExitCode {
    let started = Instant::now();
    let prev = sys::snapshot();
    let agents = agents::read(&prev);
    thread::sleep(CPU_WINDOW.saturating_sub(started.elapsed()));
    let now = sys::snapshot();
    let inventory = inventory::build(&now, Some(&prev), &agents);
    if json {
        print_json(&inventory)
    } else {
        emit(|out| out.write_all(render(&inventory).as_bytes()))
    }
}

/// Exits 0 when every outcome succeeded (`Outcome::succeeded`), 1 otherwise,
/// and 2 without acting when any argument is wrong. `--dry-run` signals nothing.
pub fn apply(args: &[&str]) -> ExitCode {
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
            reports
                .iter()
                .try_for_each(|r| writeln!(out, "{}", r.line(args.force)))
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

impl Report<'_> {
    fn line(&self, forced: bool) -> String {
        let head = format!("{} {}", self.id, self.action);
        match &self.outcome {
            Outcome::Done { pids: ended } => format!("{head}: done, signalled {}", pids(ended)),
            Outcome::Survived { pids: alive } if forced => {
                format!("{head}: survived, still running {}", pids(alive))
            }
            Outcome::Survived { pids: alive } => format!(
                "{head}: survived, still running {} (--force sends SIGKILL)",
                pids(alive)
            ),
            Outcome::WouldRun { pids: targets } => {
                format!("{head}: would run, signalling {}", pids(targets))
            }
            Outcome::Kept => format!("{head}: kept"),
            Outcome::Refused { reason } => format!("{head}: refused, {reason}"),
        }
    }
}

fn pids(pids: &[Pid]) -> String {
    if pids.is_empty() {
        return "none".to_owned();
    }
    let pids: Vec<String> = pids.iter().map(|p| p.0.to_string()).collect();
    pids.join(",")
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
    let host = &inv.host;
    let mut out = format!(
        "RAM {:.1}/{:.0}GB  wired {:.1}",
        gib(host.ram.0.saturating_sub(host.free.0)),
        gib(host.ram.0),
        gib(host.wired.0),
    );
    if let Some(leak) = &inv.leak {
        let _ = write!(
            out,
            "  leak {:.1}GB (+{:.0}MB/day)",
            gib(leak.bytes.0),
            leak.bytes_per_day.0 as f64 / (1u64 << 20) as f64,
        );
    }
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

fn section(kind: Kind) -> &'static str {
    match kind {
        Kind::AgentSession => "Agent sessions",
        Kind::DevServer => "Dev servers",
        Kind::Daemon => "Daemons",
        Kind::Other => "Other dev processes",
        Kind::App => "Apps",
        Kind::System => "System (info only)",
    }
}

/// One line per item: footprint, id, what matters for its kind, title (app
/// and system ids already carry it), and a marker on what runs this command.
pub fn row(item: &Item) -> String {
    let title = fit(&item.title, TITLE_CHARS);
    let detail = match item.kind {
        Kind::AgentSession => format!(
            "{:<5} idle {:>4}  {title}",
            item.agent
                .as_ref()
                .and_then(|a| a.status.as_deref())
                .unwrap_or("?"),
            item.idle_secs.map_or_else(|| "?".to_owned(), dur),
        ),
        Kind::DevServer | Kind::Daemon | Kind::Other => {
            let ports: Vec<String> = item.ports.iter().map(|p| format!(":{p}")).collect();
            format!(
                "{:<9} {:<8} age {:>4}  cpu {:>5.1}  {:<6}  {title}",
                item.host.as_deref().unwrap_or("?"),
                item.tty.as_deref().unwrap_or("-"),
                dur(item.age_secs),
                item.cpu_pct,
                ports.join(","),
            )
        }
        Kind::App | Kind::System => format!("{:>3} procs", item.members.len()),
    };
    let current = match item.protected {
        Some(Protected::CurrentSession) => "  <- current session",
        _ => "",
    };
    format!(
        "{:>6}  {:<22}  {detail}{current}",
        size(item.footprint),
        item.id.to_string(),
    )
}

fn total(items: &[Item]) -> Bytes {
    Bytes(items.iter().map(|i| i.footprint.0).sum())
}

fn gib(bytes: u64) -> f64 {
    bytes as f64 / (1u64 << 30) as f64
}

fn size(bytes: Bytes) -> String {
    if bytes.0 >= 1 << 30 {
        format!("{:.1}G", gib(bytes.0))
    } else {
        format!("{:.0}M", bytes.0 as f64 / (1u64 << 20) as f64)
    }
}

/// ram.py's `dur`.
fn dur(secs: u64) -> String {
    match secs {
        0..60 => "<1m".to_owned(),
        60..3600 => format!("{}m", secs / 60),
        3600..86_400 => format!("{}h", secs / 3600),
        _ => format!("{}d", secs / 86_400),
    }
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

    use super::ApplyArgs;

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
