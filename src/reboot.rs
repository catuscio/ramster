//! `ramster reboot`: choose what to clean, record what to bring back, count
//! down where the person sees it, clean, and ask macOS to restart. After
//! the next login the launch agent it leaves runs `ramster restore`.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::fs;
use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::thread;
use std::time::{Duration, Instant};

use ratatui::crossterm::event::{self, Event, KeyEventKind};
use ratatui::crossterm::terminal;

use crate::act::{self, Request};
use crate::agents::Transcripts;
use crate::cmux::Cmux;
use crate::help::{self, Command};
use crate::inventory::{self, Tree};
use crate::model::{Action, AgentStatus, Inventory, Item, Protected, What};
use crate::restore::{self, Paths, State, Status, Unresumed};
use crate::rules::{self, Rules};
use crate::run::{self, Options};
use crate::{history, show, sys, tui};

pub const USAGE: &str = "ramster reboot [--dry-run] [--yes] [--force] [<id>=<action> ...]";
/// Seconds the person has to cancel.
pub const COUNTDOWN: u64 = 10;
/// How long a restart gets to end this process before it says the Mac has
/// not restarted yet.
pub const STILL_UP_AFTER: Duration = Duration::from_secs(60);
const CMUX_CALL: Duration = Duration::from_secs(15);

#[derive(Debug, PartialEq)]
struct Args {
    dry_run: bool,
    /// Choose by the rules and the requests given, and count down in a
    /// system alert, without asking on the terminal.
    yes: bool,
    /// Restart even while other agent sessions are busy.
    force: bool,
    requests: Vec<Request>,
}

impl Args {
    fn parse(args: &[&str]) -> Result<Args, String> {
        let mut parsed = Args {
            dry_run: false,
            yes: false,
            force: false,
            requests: Vec::new(),
        };
        for &arg in args {
            match arg {
                "--dry-run" => parsed.dry_run = true,
                "--yes" => parsed.yes = true,
                "--force" => parsed.force = true,
                _ if arg.starts_with('-') => return Err(format!("unknown option {arg:?}")),
                _ => parsed.requests.push(arg.parse()?),
            }
        }
        let mut seen = std::collections::HashSet::new();
        if let Some(twice) = parsed.requests.iter().find(|r| !seen.insert(&r.id)) {
            return Err(format!("{} is named more than once", twice.id));
        }
        Ok(parsed)
    }
}

/// How a reboot goes, from its command line and whether it runs on a
/// terminal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    /// Choose in the list and count down on the terminal.
    Interactive,
    /// `--yes`: the rules and the requests given choose, and a system alert
    /// counts down; its timeout restarts.
    ByRules,
    /// No terminal and no `--yes`: nobody said yes, so nothing runs.
    Refused,
}

/// The one place that decides the mode. `--yes` chooses by the rules on a
/// terminal or not; without it only a terminal can choose. `--dry-run`
/// changes nothing here, so a dry run takes the path the same line would
/// take for real.
fn mode(args: &Args, terminal: bool) -> Mode {
    match (args.yes, terminal) {
        (true, _) => Mode::ByRules,
        (false, true) => Mode::Interactive,
        (false, false) => Mode::Refused,
    }
}

/// Why a line without a terminal and without `--yes` is refused.
fn refusal(dry_run: bool) -> &'static str {
    if dry_run {
        "not on a terminal (stdin and stdout), and a restart from a script or an agent needs --yes; a dry run here previews what --yes would do, so pass --dry-run --yes. Nothing was done."
    } else {
        "not on a terminal (stdin and stdout), and a restart from a script or an agent needs --yes. Nothing was done."
    }
}

/// What the rules preselect in `inventory`, with each of `given` in place of
/// the preselection for its item or added to it.
fn choices(inventory: &Inventory, given: &[Request]) -> Vec<Request> {
    let mut chosen: Vec<Request> = inventory
        .items
        .iter()
        .filter(|i| i.preselected != Action::Keep)
        .map(|i| Request {
            id: i.id(),
            action: i.preselected,
        })
        .collect();
    for request in given {
        match chosen.iter_mut().find(|r| r.id == request.id) {
            Some(r) => r.action = request.action,
            None => chosen.push(request.clone()),
        }
    }
    chosen
}

/// The agent sessions a restart would cut off mid-task: busy by what Claude
/// Code records, other than the session this runs in. A session whose
/// status is unknown, as a Codex one, does not count.
fn busy(inventory: &Inventory) -> Vec<&Item> {
    inventory
        .items
        .iter()
        .filter(|i| i.protected != Some(Protected::CurrentSession))
        .filter(|i| match &i.what {
            What::AgentSession(session) => {
                let status = session.agent.as_ref().and_then(|a| a.status.as_ref());
                status == Some(&AgentStatus::Busy)
            }
            _ => false,
        })
        .collect()
}

/// What will be cleaned, one `apply --dry-run` line each, and what restore
/// will bring back.
fn summary(cleaning: &[String], state: &State) -> String {
    let mut out = String::from("Before the restart, ramster cleans:\n");
    if cleaning.is_empty() {
        out.push_str("  nothing\n");
    }
    for line in cleaning {
        let _ = writeln!(out, "  {}", line.replace('\n', "\n  "));
    }
    out.push_str("After you log in again, ramster restore brings back:\n");
    let back = brought_back(state);
    if back.is_empty() {
        out.push_str("  nothing\n");
    }
    for line in back {
        let _ = writeln!(out, "  {line}");
    }
    out
}

/// One line per kind of thing restore brings back.
fn brought_back(state: &State) -> Vec<String> {
    let names = |names: Vec<String>| names.join(", ");
    let mut lines = Vec::new();
    if state.cmux.is_some() {
        lines.push("cmux, which resumes its own sessions".to_owned());
    }
    if !state.apps.is_empty() {
        let apps = state.apps.iter().map(|b| {
            let name = b.file_stem().unwrap_or(b.as_os_str());
            name.to_string_lossy().into_owned()
        });
        lines.push(format!(
            "{}: {}",
            count(state.apps.len(), "app"),
            names(apps.collect())
        ));
    }
    if !state.servers.is_empty() {
        let titles = state.servers.iter().map(|s| s.title.clone());
        lines.push(format!(
            "{}, each in a new cmux workspace: {}",
            count(state.servers.len(), "dev server"),
            names(titles.collect())
        ));
    }
    if !state.unresumed.is_empty() {
        lines.push(format!(
            "{} cmux will not resume: their commands go in the report",
            count(state.unresumed.len(), "session")
        ));
    }
    lines
}

/// `1 app`, `3 apps`.
fn count(n: usize, what: &str) -> String {
    match n {
        1 => format!("1 {what}"),
        n => format!("{n} {what}s"),
    }
}

/// The alert's text, for a person who may not be watching the terminal the
/// reboot started on, if it had one.
fn alert_text(cleaning: usize, state: &State) -> String {
    let back = brought_back(state);
    let back = if back.is_empty() {
        "nothing".to_owned()
    } else {
        back.join("; ")
    };
    format!(
        "ramster reboot --yes chose by the rules, so it counts down here. Before the restart it cleans {}. After you log in again it brings back {back}. Press Cancel to stop now: nothing has changed yet.",
        count(cleaning, "item")
    )
}

/// Whether the countdown ran out.
enum Go {
    Restart,
    Cancel,
    /// It could not be shown, so no one could cancel it.
    Unseen(String),
}

/// Counts down on the terminal; any key cancels.
fn countdown_terminal() -> Go {
    if let Err(e) = terminal::enable_raw_mode() {
        return Go::Unseen(e.to_string());
    }
    let go = tick();
    let _ = terminal::disable_raw_mode();
    println!();
    go
}

fn tick() -> Go {
    let mut out = io::stdout();
    for left in (1..=COUNTDOWN).rev() {
        let _ = write!(out, "\rRestarting in {left:>2}s. Press any key to cancel. ");
        let _ = out.flush();
        let until = Instant::now() + Duration::from_secs(1);
        while let Some(wait) = until.checked_duration_since(Instant::now()) {
            match event::poll(wait).and_then(|ready| ready.then(event::read).transpose()) {
                Ok(Some(Event::Key(key))) if key.kind == KeyEventKind::Press => return Go::Cancel,
                Ok(Some(_)) => {}
                Ok(None) => break,
                Err(e) => return Go::Unseen(e.to_string()),
            }
        }
    }
    Go::Restart
}

/// Counts down in a system alert. Its default button cancels, so Return
/// does not restart by accident; running out of time restarts.
fn countdown_alert(text: &str) -> Go {
    let header = format!("RAMster will restart this Mac in {COUNTDOWN} seconds");
    match sys::alert(
        &header,
        text,
        "Cancel",
        "Restart Now",
        Duration::from_secs(COUNTDOWN),
    ) {
        Some(sys::Answer::Default) => Go::Cancel,
        Some(sys::Answer::Alternate | sys::Answer::TimedOut) => Go::Restart,
        None => Go::Unseen("the system alert could not be shown".to_owned()),
    }
}

/// Asks `cmux` to write its saved session to `to`, and reads from it the
/// sessions cmux will not resume by itself.
fn export(cmux: &Cmux, to: &Path) -> Result<Vec<Unresumed>, String> {
    if let Some(dir) = to.parent() {
        fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    cmux.export(to).run(CMUX_CALL)?;
    let bytes = fs::read(to).map_err(|e| format!("{}: {e}", to.display()))?;
    restore::parse_export(&bytes)
}

/// Where a dry run has cmux write its export, removed once read.
fn scratch() -> PathBuf {
    std::env::temp_dir().join(format!("ramster-reboot-{}", std::process::id()))
}

/// The names of the ordinary apps running now.
fn running_apps() -> Vec<String> {
    let snapshot = sys::snapshot();
    let inventory = inventory::build(&Tree::new(&snapshot), None, &HashMap::new());
    inventory
        .items
        .into_iter()
        .filter(|i| i.protected != Some(Protected::NotOurs))
        .filter(|i| matches!(&i.what, What::App(app) if app.main.is_some()))
        .map(|i| i.title)
        .collect()
}

/// The restart is off: the launch agent goes and the state says so, so no
/// later login restores it.
fn abandon(paths: &Paths, agent: &Path, state: &State) {
    let _ = restore::remove_agent(agent);
    let abandoned = State {
        status: Status::Abandoned,
        ..state.clone()
    };
    let _ = restore::save(&paths.state, &abandoned);
}

/// `ramster reboot`. `rules` come from `config`, the state goes in `dir`,
/// and the launch agent in the `LaunchAgents` folder `agents`. Exits 2 on a
/// bad argument or without a terminal and `--yes`, 1 when it does not
/// restart, and does not exit when the restart happens.
pub fn run(args: &[&str], rules: Rules, config: &Path, dir: &Path, agents: &Path) -> ExitCode {
    let args = match Args::parse(args) {
        Ok(args) => args,
        Err(why) => return help::bad(Command::Reboot, &why),
    };
    let terminal = io::stdin().is_terminal() && io::stdout().is_terminal();
    let interactive = match mode(&args, terminal) {
        Mode::Refused => return help::bad(Command::Reboot, refusal(args.dry_run)),
        Mode::Interactive => true,
        Mode::ByRules => false,
    };
    if interactive && !args.requests.is_empty() {
        return help::bad(
            Command::Reboot,
            "<id>=<action> goes with --yes; on a terminal, choose in the list",
        );
    }
    let history = history::path(dir);
    let picked = if interactive {
        let then = if args.dry_run {
            tui::Reboot::DryRun
        } else {
            tui::Reboot::Restart
        };
        match tui::choose(rules.clone(), config, &history, Some(then)) {
            Ok(Some(requests)) => Some(requests),
            Ok(None) => {
                println!("quit: nothing was cleaned and no restart was asked for");
                return ExitCode::SUCCESS;
            }
            Err(e) => {
                eprintln!("ramster: {e}");
                return ExitCode::FAILURE;
            }
        }
    } else {
        None
    };

    let (snapshot, mut inventory) = run::measure(&mut Transcripts::default());
    rules::preselect(&mut inventory.items, &rules);
    let requests = picked.unwrap_or_else(|| choices(&inventory, &args.requests));
    let busy = busy(&inventory);
    if !busy.is_empty() {
        let names: String = busy
            .iter()
            .map(|i| format!("  {}  {}\n", i.id(), i.title))
            .collect();
        if !args.force {
            eprint!(
                "ramster reboot: these agent sessions are busy, and the restart would cut them off:\n{names}Wait for them to finish, or pass --force to restart anyway.\n"
            );
            return ExitCode::FAILURE;
        }
        eprint!("ramster reboot: restarting with these sessions busy, as --force asks:\n{names}");
    }

    let decisions = act::plan(&inventory, &snapshot, &requests);
    let lines: Vec<String> = requests
        .iter()
        .zip(act::preview(&decisions))
        .map(|(r, outcome)| show::outcome(&r.id, r.action, &outcome, false))
        .collect();
    let cleaning: Vec<Request> = requests
        .iter()
        .zip(&decisions)
        .filter(|(r, d)| r.action != Action::Keep && d.targets().is_ok())
        .map(|(r, _)| r.clone())
        .collect();
    let paths = Paths::in_dir(dir);
    let cmux = Cmux::running(&inventory);
    let exported = cmux.as_ref().map(|cmux| {
        if args.dry_run {
            let scratch = scratch();
            let read = export(cmux, &scratch.join("cmux-session.json"));
            let _ = fs::remove_dir_all(&scratch);
            read
        } else {
            export(cmux, &paths.export)
        }
    });
    let (export_path, unresumed) = match exported {
        Some(Ok(unresumed)) => (Some(paths.export.clone()), unresumed),
        Some(Err(why)) => {
            eprintln!(
                "ramster reboot: cmux did not export its session ({why}); the sessions it will not resume are not known"
            );
            (None, Vec::new())
        }
        None => (None, Vec::new()),
    };
    let state = restore::record(
        &inventory,
        &snapshot,
        &cleaning,
        cmux,
        export_path,
        unresumed,
    );
    let program = match std::env::current_exe().and_then(fs::canonicalize) {
        Ok(program) => program,
        Err(e) => {
            eprintln!("ramster reboot: cannot find this program's path for the launch agent: {e}");
            return ExitCode::FAILURE;
        }
    };
    let plist = restore::plist(&program, &paths.state, &paths.log);
    let agent = restore::agent_path(agents);

    if args.dry_run {
        let mut out = format!("Choices ({}):\n", lines.len());
        for line in &lines {
            let _ = writeln!(out, "  {}", line.replace('\n', "\n  "));
        }
        let json = serde_json::to_string_pretty(&state).expect("a state is plain data");
        let _ = write!(
            out,
            "\nRestore state, written to {} on a real run:\n{json}\n\nLaunch agent, written to {} on a real run:\n{plist}\nThen ramster would ask macOS to restart, with the kAERestart Apple event to loginwindow.\nThis was a dry run: nothing was cleaned or written, no alert was shown, and no restart was asked for.\n",
            paths.state.display(),
            agent.display(),
        );
        let _ = io::stdout().lock().write_all(out.as_bytes());
        return ExitCode::SUCCESS;
    }

    print!("{}", summary(&lines, &state));
    let go = if interactive {
        countdown_terminal()
    } else {
        countdown_alert(&alert_text(cleaning.len(), &state))
    };
    match go {
        Go::Restart => {}
        Go::Cancel => {
            println!("cancelled: nothing was cleaned and no restart was asked for");
            return ExitCode::FAILURE;
        }
        Go::Unseen(why) => {
            eprintln!(
                "ramster reboot: the countdown could not be shown ({why}), so no one could cancel it: nothing was cleaned and no restart was asked for"
            );
            return ExitCode::FAILURE;
        }
    }
    if let Err(e) = restore::save(&paths.state, &state) {
        eprintln!(
            "ramster reboot: {}: {e}; nothing was cleaned and no restart was asked for",
            paths.state.display()
        );
        return ExitCode::FAILURE;
    }
    let cleaned = run::run(&requests, Options::default(), &history);
    for (r, outcome) in requests.iter().zip(&cleaned.outcomes) {
        println!("{}", show::outcome(&r.id, r.action, outcome, false));
    }
    if let Err(e) = restore::install_agent(&agent, &plist) {
        abandon(&paths, &agent, &state);
        eprintln!(
            "ramster reboot: {}: {e}; not restarting, since nothing would bring the rest back",
            agent.display()
        );
        return ExitCode::FAILURE;
    }
    if let Err(code) = sys::restart() {
        abandon(&paths, &agent, &state);
        eprintln!(
            "ramster reboot: macOS did not take the restart request (Apple event error {code})"
        );
        return ExitCode::FAILURE;
    }
    println!(
        "Asked macOS to restart. If the Mac still runs in {}s, ramster says which apps are left.",
        STILL_UP_AFTER.as_secs()
    );
    let _ = io::stdout().flush();
    thread::sleep(STILL_UP_AFTER);

    // The restart may still come, as apps take their time to quit, so the
    // restore stays scheduled; `ramster restore` decides from the state and
    // the boot time whether it acts, waits or retires.
    let text = still_up(&running_apps());
    eprintln!("ramster reboot: {text}");
    let _ = sys::notice("RAMster: the Mac has not restarted yet", &text);
    ExitCode::FAILURE
}

/// What a reboot says when the Mac still runs a while after the restart was
/// asked for, with `apps` the apps still running.
fn still_up(apps: &[String]) -> String {
    let apps = if apps.is_empty() {
        "no apps".to_owned()
    } else {
        apps.join(", ")
    };
    format!(
        "macOS has not restarted after {}s. Still running: {apps}. The restore stays scheduled and runs only after an actual restart within a day; `ramster restore --cancel` calls it off.",
        STILL_UP_AFTER.as_secs()
    )
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::path::PathBuf;

    use crate::act::Request;
    use crate::cmux::Cmux;
    use crate::fixture::{self, NOW, procs, snapshot, tree};
    use crate::inventory::{Tree, build};
    use crate::model::{Action, AgentMeta, AgentStatus, ItemId, Pid};
    use crate::restore::{Server, State, Status, Unresumed};
    use crate::rules::{Pin, Rules, preselect};
    use crate::units::DAY;

    use super::{Args, Mode, alert_text, busy, choices, mode, refusal, still_up, summary};

    #[test]
    fn reboot_takes_its_flags_anywhere_and_requests_once_each() {
        let args = Args::parse(&["--yes", "tree:12@345=close", "--force", "--dry-run"]).unwrap();
        assert!(args.yes && args.force && args.dry_run);
        assert_eq!(
            args.requests,
            [Request {
                id: tree_id(12, 345),
                action: Action::Close,
            }]
        );
        let none = Args::parse(&[]).unwrap();
        assert!(!none.yes && !none.force && !none.dry_run && none.requests.is_empty());
        for bad in [
            &["--now"][..],
            &["nonsense"],
            &["tree:12@345=explode"],
            &["tree:12@345=close", "tree:12@345=keep"],
        ] {
            assert!(Args::parse(bad).is_err(), "{bad:?}");
        }
    }

    /// Every mix of --yes, --dry-run and a terminal: --yes always chooses by
    /// the rules, a terminal without it chooses in the list, and neither is
    /// refused, a dry run too, so a script or an agent never restarts the
    /// Mac without --yes.
    #[test]
    fn without_a_terminal_only_yes_goes_on_and_a_dry_run_is_no_exception() {
        for (line, terminal, want) in [
            (&[][..], true, Mode::Interactive),
            (&["--dry-run"], true, Mode::Interactive),
            (&["--yes"], true, Mode::ByRules),
            (&["--dry-run", "--yes"], true, Mode::ByRules),
            (&[], false, Mode::Refused),
            (&["--dry-run"], false, Mode::Refused),
            (&["--yes"], false, Mode::ByRules),
            (&["--yes", "--dry-run"], false, Mode::ByRules),
        ] {
            let args = Args::parse(line).unwrap();
            assert_eq!(mode(&args, terminal), want, "{line:?} terminal {terminal}");
        }
        assert!(refusal(false).contains("needs --yes"));
        assert!(
            refusal(true).contains("--dry-run --yes"),
            "a dry run is told the line that previews"
        );
    }

    #[test]
    fn a_mac_still_up_after_the_request_is_told_to_the_person_and_the_restore_stays() {
        assert_eq!(
            still_up(&["Notes".into(), "Chat".into()]),
            "macOS has not restarted after 60s. Still running: Notes, Chat. The restore stays scheduled and runs only after an actual restart within a day; `ramster restore --cancel` calls it off."
        );
        assert!(still_up(&[]).contains("Still running: no apps."));
    }

    fn tree_id(pid: i32, start: u64) -> ItemId {
        format!("tree:{pid}@{start}").parse().unwrap()
    }

    #[test]
    fn the_choices_are_the_preselection_with_the_given_requests_in_place() {
        let mut inventory = fixture::inventory(&snapshot(procs()));
        let mut rules = Rules::default();
        rules.set_pin(fixture::server_key(), Some(Pin::Clean));
        preselect(&mut inventory.items, &rules);
        let request = |id: ItemId, action| Request { id, action };
        assert_eq!(
            choices(&inventory, &[]),
            [request(tree(200), Action::Kill)],
            "the server's key is on the clean list; nothing else matches"
        );
        assert_eq!(
            choices(
                &inventory,
                &[
                    request(tree(200), Action::Keep),
                    request(tree(300), Action::Close),
                ]
            ),
            [
                request(tree(200), Action::Keep),
                request(tree(300), Action::Close),
            ]
        );
    }

    #[test]
    fn only_busy_sessions_other_than_this_one_hold_the_restart() {
        let snap = snapshot(procs());
        let meta = |status: Option<AgentStatus>| AgentMeta {
            status,
            ..AgentMeta::default()
        };
        let agents = HashMap::from([
            (Pid(103), meta(Some(AgentStatus::Busy))),
            (Pid(300), meta(Some(AgentStatus::Busy))),
        ]);
        let inventory = build(&Tree::new(&snap), None, &agents);
        let ids: Vec<String> = busy(&inventory)
            .iter()
            .map(|i| i.id().to_string())
            .collect();
        assert_eq!(ids, [tree(300).to_string()], "103 runs this ramster");

        for status in [
            Some(AgentStatus::Idle),
            Some(AgentStatus::Other("waiting".into())),
            None,
        ] {
            let agents = HashMap::from([(Pid(300), meta(status.clone()))]);
            let inventory = build(&Tree::new(&snap), None, &agents);
            assert!(busy(&inventory).is_empty(), "{status:?}");
        }
    }

    fn state() -> State {
        State {
            written_at: NOW,
            boot: NOW - DAY,
            status: Status::Pending,
            cmux: Some(Cmux::at("/Applications/cmux.app".into())),
            export: None,
            apps: ["/Applications/Chat.app", "/Applications/Notes.app"]
                .map(PathBuf::from)
                .to_vec(),
            servers: vec![Server {
                title: "web  server.js".into(),
                cwd: Some("/home/u/web".into()),
                args: vec!["node".into(), "server.js".into()],
                key: None,
            }],
            unresumed: vec![Unresumed {
                surface: "S".into(),
                title: "t".into(),
                cwd: "/".into(),
                command: "claude --resume t".into(),
            }],
            cleaned: Vec::new(),
        }
    }

    #[test]
    fn the_summary_says_what_goes_and_what_comes_back() {
        let lines = vec![
            "tree:300@1 hibernate: would run, /c/cmux agent-hibernation hibernate S --workspace W\n  then wait for 300 to end".to_owned(),
        ];
        assert_eq!(
            summary(&lines, &state()),
            "Before the restart, ramster cleans:
  tree:300@1 hibernate: would run, /c/cmux agent-hibernation hibernate S --workspace W
    then wait for 300 to end
After you log in again, ramster restore brings back:
  cmux, which resumes its own sessions
  2 apps: Chat, Notes
  1 dev server, each in a new cmux workspace: web  server.js
  1 session cmux will not resume: their commands go in the report
"
        );
        let empty = State {
            cmux: None,
            apps: Vec::new(),
            servers: Vec::new(),
            unresumed: Vec::new(),
            ..state()
        };
        assert_eq!(
            summary(&[], &empty),
            "Before the restart, ramster cleans:\n  nothing\nAfter you log in again, ramster restore brings back:\n  nothing\n"
        );
        assert_eq!(
            alert_text(1, &empty),
            "ramster reboot --yes chose by the rules, so it counts down here. Before the restart it cleans 1 item. After you log in again it brings back nothing. Press Cancel to stop now: nothing has changed yet."
        );
    }
}
