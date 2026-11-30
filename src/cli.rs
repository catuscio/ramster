use std::collections::HashSet;
use std::fmt::Write as _;
use std::io::{self, Write};
use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;

use serde::Serialize;

use crate::act::{Outcome, Request};
use crate::agents::Transcripts;
use crate::config::{self, Config};
use crate::help::{self, Command};
use crate::model::{Action, Inventory, Item, ItemId, ItemKey, Kind, Protected, What, total};
use crate::rules::{self, Pin, Rules};
use crate::run::{self, Options};
use crate::show::{self, dur, section};
use crate::title::fit;
use crate::{held, history, sys};

const SYSTEM_ROWS: usize = 8;
/// A title keeps this many chars from its start and its end around ` … `,
/// 100 in all.
const TITLE: (usize, usize) = (40, 57);
pub const APPLY_USAGE: &str =
    "ramster apply [--dry-run] [--force] [--wait <secs>] [--json] <id>=<action> ...";
pub const RULE_USAGE: &str =
    "ramster rule keep|clean|forget <key> ...\n       ramster rule list [--json]";

/// Also records a sample in `history` when one is due there; a history it
/// cannot read or write changes nothing.
pub fn list(json: bool, rules: &Rules, history: &Path) -> ExitCode {
    let (snapshot, mut inventory) = run::measure(&mut Transcripts::default());
    let _ = history::append_if_due(history, &held::sample(&snapshot, &inventory));
    rules::preselect(&mut inventory.items, rules);
    if json {
        print_json(&inventory)
    } else {
        emit(|out| out.write_all(render(&inventory).as_bytes()))
    }
}

/// `ramster sample`: records the machine now in `history`, however recent its
/// newest sample, and prints the line and the file. Exits 1 when it cannot
/// write the file.
pub fn sample(history: &Path) -> ExitCode {
    let sample = run::sample_of(&sys::snapshot());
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

/// `ramster rule`: puts keys on the keep or clean list, takes them off both,
/// or prints the rules in effect. Exits 2 without writing on a bad argument
/// or a rules file it cannot read, and 1 when it cannot write the file.
pub fn rule(args: &[&str], path: &Path) -> ExitCode {
    let command = match RuleArgs::parse(args) {
        Ok(command) => command,
        Err(why) => return help::bad(Command::Rule, &why),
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
        Err(why) => return help::bad(Command::Apply, &why),
    };
    let run = run::run(&args.requests, args.options, history);
    let reports: Vec<Report> = args
        .requests
        .iter()
        .zip(&run.outcomes)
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
                let line = show::outcome(r.id, r.action, r.outcome, args.options.force);
                writeln!(out, "{line}")
            })
        })
    };
    if printed != ExitCode::SUCCESS {
        printed
    } else if run.succeeded() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

#[derive(Debug, PartialEq)]
struct ApplyArgs {
    requests: Vec<Request>,
    options: Options,
    json: bool,
}

impl ApplyArgs {
    fn parse(args: &[&str]) -> Result<Self, String> {
        let mut parsed = ApplyArgs {
            requests: Vec::new(),
            options: Options::default(),
            json: false,
        };
        let mut args = args.iter();
        while let Some(&arg) = args.next() {
            match arg {
                "--force" => parsed.options.force = true,
                "--json" => parsed.json = true,
                "--dry-run" => parsed.options.dry_run = true,
                "--wait" => {
                    let secs = args.next().ok_or("--wait needs a number of seconds")?;
                    let secs = secs
                        .parse()
                        .map_err(|_| format!("--wait takes whole seconds, not {secs:?}"))?;
                    parsed.options.wait = Duration::from_secs(secs);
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
    outcome: &'a Outcome,
}

pub fn print_json(value: &impl serde::Serialize) -> ExitCode {
    emit(|out| {
        serde_json::to_writer(&mut *out, value)?;
        writeln!(out)
    })
}

pub fn emit(write: impl FnOnce(&mut io::StdoutLock) -> io::Result<()>) -> ExitCode {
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
    let mut out = header(inv);
    out.push('\n');
    for items in inv.items.chunk_by(|a, b| a.kind() == b.kind()) {
        let kind = items[0].kind();
        let _ = writeln!(
            out,
            "\n{} ({})  {}",
            section(kind),
            items.len(),
            total(items)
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
            let _ = writeln!(out, "  ... {} more, {}", rest.len(), total(rest));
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

/// `RAM 23.0/24GB  wired 16.6  leak 12.1GB (+235MB/day)  swap 3.2G`, the
/// leak part only when there is one.
fn header(inv: &Inventory) -> String {
    let header = show::header(inv);
    let mut out = format!(
        "RAM {:.1}/{:.0}GB  wired {:.1}",
        header.used.gib(),
        header.ram.gib(),
        header.wired.gib(),
    );
    if let Some(leak) = header.leak {
        let _ = write!(
            out,
            "  leak {:.1}GB (+{:.0}MB/day)",
            leak.bytes.gib(),
            leak.bytes_per_day.mb(),
        );
    }
    let _ = write!(out, "  swap {}", header.swap);
    out
}

/// One line per item: footprint, the action the rules preselect when it is
/// not keep, id, what matters for its kind, title (app and system ids
/// already carry it), and a marker on what runs this command or on a
/// launchd job.
fn row(item: &Item) -> String {
    let (head, tail) = TITLE;
    let title = fit(&item.title, head, tail);
    let detail = match &item.what {
        What::AgentSession(session) => format!("{:<8}  {title}", show::session(session)),
        What::DevServer(dev) | What::Daemon(dev) | What::Other(dev) => {
            let ports: Vec<String> = item.ports.iter().map(|p| format!(":{p}")).collect();
            format!(
                "{:<9} {:<8} age {:>4}  cpu {:>5}  {:<6}  {title}",
                dev.tree.host,
                dev.tree.tty.as_deref().unwrap_or("-"),
                dur(item.age_secs),
                item.cpu_pct
                    .map_or_else(|| "?".to_owned(), |cpu| format!("{cpu:.1}")),
                ports.join(","),
            )
        }
        What::App(_) | What::System(_) => {
            format!("{:>13}", show::processes(item.members.len()))
        }
    };
    let preselected = match item.preselected {
        Action::Keep => String::new(),
        action => format!("[{action}]"),
    };
    let current = match item.protected {
        Some(Protected::CurrentSession) => "  <- current session",
        _ if item.tree().is_some_and(|tree| tree.launchd_job.is_some()) => "  launchd job",
        _ => "",
    };
    format!(
        "{:>6}  {preselected:<9}  {:<22}  {detail}{current}",
        item.footprint,
        item.id().to_string(),
    )
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use crate::fixture::{inventory, procs, snapshot, tree};
    use crate::model::{Bytes, DevKey, ItemKey, Leak};
    use crate::rules::Pin;
    use crate::units::{GIB, MB};

    use super::{ApplyArgs, RuleArgs, header, row};

    #[test]
    fn a_launchd_job_row_ends_with_a_note_and_a_left_behind_server_does_not() {
        let mut machine = procs();
        let web = machine.iter_mut().find(|p| p.pid.0 == 200).unwrap();
        web.own.as_mut().unwrap().launchd = Some("com.example.web".into());
        let inventory = inventory(&snapshot(machine));
        let line = |pid| {
            row(inventory
                .items
                .iter()
                .find(|i| i.id() == tree(pid))
                .unwrap())
        };
        assert!(
            line(200).ends_with("node ~/web/server.js  launchd job"),
            "{}",
            line(200)
        );
        assert!(!line(460).contains("launchd job"), "{}", line(460));
    }

    #[test]
    fn the_header_says_ram_wired_the_leak_when_there_is_one_and_swap() {
        let mut inventory = inventory(&snapshot(procs()));
        inventory.host.swap_used = Bytes(3 * GIB / 2);
        assert_eq!(header(&inventory), "RAM 22.0/24GB  wired 8.0  swap 1.5G");
        inventory.leak = Some(Leak {
            zone: "data.kalloc.1024".into(),
            bytes: Bytes(12 * GIB),
            bytes_per_day: Bytes(235 * MB),
        });
        assert_eq!(
            header(&inventory),
            "RAM 22.0/24GB  wired 8.0  leak 12.0GB (+235MB/day)  swap 1.5G"
        );
    }

    #[test]
    fn rule_takes_a_verb_and_keys_or_list() {
        let dev = ItemKey::Dev(DevKey {
            folder: "~/web".into(),
            command: "next dev --port 3000".into(),
        });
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
        assert_eq!(args.options.wait, Duration::from_secs(3));
        assert!(args.options.force && args.json && args.options.dry_run);

        let plain = ApplyArgs::parse(&["group:zsh=keep"]).unwrap();
        assert_eq!(plain.options.wait, Duration::from_secs(10));
        assert!(!plain.options.force && !plain.json && !plain.options.dry_run);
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
