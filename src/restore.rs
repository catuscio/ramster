//! What `ramster reboot` records so that `ramster restore` can bring back,
//! after the restart and the next login, what was not cleaned; and the
//! restore itself, run once by a launch agent or by hand.

use std::collections::{HashMap, HashSet};
use std::fmt::{self, Write as _};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::thread;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::act::Request;
use crate::cmux::{self, Call, Cmux};
use crate::help::{self, Command};
use crate::inventory::{self, Tree};
use crate::model::{Action, Inventory, Item, ItemId, ItemKey, Protected, Snapshot, What};
use crate::title;
use crate::units::DAY;
use crate::{file, sys};

/// The launch agent's label, and its file's name before `.plist`.
pub const LABEL: &str = "ramster.restore";
pub const USAGE: &str = "ramster restore [--dry-run] [--cancel] [--state <file>]";
/// How long cmux gets to take commands once restore opens it.
const CMUX_START: Duration = Duration::from_secs(60);
/// How long cmux gets to answer one call.
const CMUX_CALL: Duration = Duration::from_secs(15);

/// The files of one reboot and its restore, all in one folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Paths {
    pub state: PathBuf,
    pub report: PathBuf,
    pub export: PathBuf,
    /// Where the launch agent sends what restore prints.
    pub log: PathBuf,
}

impl Paths {
    pub fn in_dir(dir: &Path) -> Paths {
        Paths {
            state: dir.join("restore.json"),
            report: dir.join("restore-report.txt"),
            export: dir.join("cmux-session.json"),
            log: dir.join("restore.log"),
        }
    }
}

/// The launch agent's file in the `LaunchAgents` folder `dir`.
pub fn agent_path(dir: &Path) -> PathBuf {
    dir.join(format!("{LABEL}.plist"))
}

/// What one reboot left for its restore. Times are epoch seconds.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct State {
    pub written_at: u64,
    /// When the machine had booted at `written_at`.
    pub boot: u64,
    pub status: Status,
    /// The cmux app restore opens first; `None` when cmux was not running.
    pub cmux: Option<Cmux>,
    /// The export of cmux's saved session that `unresumed` was read from.
    pub export: Option<PathBuf>,
    /// The bundles of the ordinary apps that ran and were not chosen to quit.
    pub apps: Vec<PathBuf>,
    /// The dev servers that ran and were not chosen to be killed.
    pub servers: Vec<Server>,
    /// The sessions in cmux tabs that cmux does not resume by itself.
    pub unresumed: Vec<Unresumed>,
    /// What was chosen to be cleaned before the restart.
    pub cleaned: Vec<Cleaned>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// Waiting for the restart and the login after it.
    Pending,
    /// Restore ran.
    Done,
    /// The restart did not happen.
    Abandoned,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Server {
    /// What the list shows it as.
    pub title: String,
    pub cwd: Option<PathBuf>,
    pub args: Vec<String>,
    /// What it is known by across restarts, to tell whether it runs already.
    pub key: Option<ItemKey>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Unresumed {
    /// The tab's surface, which is its panel id in the export.
    pub surface: String,
    pub title: String,
    pub cwd: String,
    /// The shell command cmux keeps for resuming it.
    pub command: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cleaned {
    pub id: ItemId,
    pub title: String,
    pub action: Action,
}

/// The state of the machine `inventory` describes, built from `snapshot`,
/// before `cleaning` runs: every app and dev server it does not end comes
/// back, except a launchd job, which launchd starts again, and so does every
/// session cmux will not resume, except one whose tab `cleaning` closes.
/// `unresumed` is what the export at `export` lists.
pub fn record(
    inventory: &Inventory,
    snapshot: &Snapshot,
    cleaning: &[Request],
    cmux: Option<Cmux>,
    export: Option<PathBuf>,
    unresumed: Vec<Unresumed>,
) -> State {
    let chosen: HashMap<&ItemId, Action> = cleaning.iter().map(|r| (&r.id, r.action)).collect();
    let action = |item: &Item| chosen.get(&item.id()).copied().unwrap_or(Action::Keep);
    let items = &inventory.items;
    let apps = items
        .iter()
        .filter(|i| i.protected != Some(Protected::NotOurs) && action(i) != Action::Quit)
        .filter_map(|i| match &i.what {
            What::App(app) if app.main.is_some() => Some(app.bundle.clone()),
            _ => None,
        })
        .filter(|bundle| cmux.as_ref().is_none_or(|c| c.bundle() != bundle.as_path()))
        .collect();
    let servers = items
        .iter()
        .filter(|i| action(i) != Action::Kill)
        .filter_map(|i| match &i.what {
            What::DevServer(dev) if dev.tree.launchd_job.is_none() => Some((i, dev)),
            _ => None,
        })
        .map(|(i, dev)| Server {
            title: title::title(i, snapshot).into_owned(),
            cwd: dev.tree.cwd.clone(),
            args: snapshot
                .procs
                .get(&dev.tree.root.pid)
                .and_then(|p| p.own.as_ref())
                .map(|own| own.args.clone())
                .unwrap_or_default(),
            key: dev.key.clone().map(ItemKey::Dev),
        })
        .collect();
    let closed: HashSet<&str> = items
        .iter()
        .filter(|i| action(i) == Action::Close)
        .filter_map(|i| match &i.what {
            What::AgentSession(session) => Some(session.cmux.as_ref()?.surface.as_str()),
            _ => None,
        })
        .collect();
    let cleaned = cleaning
        .iter()
        .filter(|r| r.action != Action::Keep)
        .filter_map(|r| {
            let item = items.iter().find(|i| i.id() == r.id)?;
            Some(Cleaned {
                id: r.id.clone(),
                title: title::title(item, snapshot).into_owned(),
                action: r.action,
            })
        })
        .collect();
    State {
        written_at: inventory.taken_at,
        boot: inventory.host.boot_time,
        status: Status::Pending,
        cmux,
        export,
        apps,
        servers,
        unresumed: unresumed
            .into_iter()
            .filter(|u| !closed.contains(u.surface.as_str()))
            .collect(),
        cleaned,
    }
}

/// The part of cmux's session export this reads: each terminal panel's
/// resume binding. Everything else in the file is skipped.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Export {
    #[serde(default)]
    windows: Vec<Window>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Window {
    tab_manager: Option<TabManager>,
}

#[derive(Deserialize)]
struct TabManager {
    #[serde(default)]
    workspaces: Vec<Workspace>,
}

#[derive(Deserialize)]
struct Workspace {
    #[serde(default)]
    panels: Vec<Panel>,
}

#[derive(Deserialize)]
struct Panel {
    id: Option<String>,
    #[serde(default)]
    title: String,
    terminal: Option<Terminal>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Terminal {
    resume_binding: Option<Binding>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Binding {
    #[serde(default)]
    auto_resume: bool,
    #[serde(default)]
    cwd: String,
    command: Option<String>,
}

/// The sessions cmux will not resume by itself in the export `bytes`: the
/// terminal panels with a resume binding whose `autoResume` is false and
/// that keep a command to resume them with.
pub fn parse_export(bytes: &[u8]) -> Result<Vec<Unresumed>, String> {
    let export: Export = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
    let panels = export
        .windows
        .into_iter()
        .filter_map(|w| w.tab_manager)
        .flat_map(|t| t.workspaces)
        .flat_map(|w| w.panels);
    Ok(panels
        .filter_map(|panel| {
            let binding = panel.terminal?.resume_binding?;
            let command = binding.command.filter(|c| !c.trim().is_empty())?;
            (!binding.auto_resume).then(|| Unresumed {
                surface: panel.id.unwrap_or_default(),
                title: panel.title,
                cwd: binding.cwd,
                command,
            })
        })
        .collect())
}

/// Why restore does nothing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Idle {
    Missing(PathBuf),
    Unreadable(String),
    Done,
    Abandoned,
    /// The machine has not booted since the state was written.
    SameBoot,
    /// The state is a day old or more.
    Stale,
}

impl fmt::Display for Idle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Idle::Missing(path) => write!(f, "no restore state at {}", path.display()),
            Idle::Unreadable(why) => write!(f, "the restore state cannot be read: {why}"),
            Idle::Done => f.write_str("this restore already ran"),
            Idle::Abandoned => f.write_str("the restart it was written for did not happen"),
            Idle::SameBoot => f.write_str("the Mac has not restarted since it was written"),
            Idle::Stale => f.write_str("it was written a day ago or more"),
        }
    }
}

impl Idle {
    /// Whether the state can never come due, so the launch agent that runs
    /// restore at each login has nothing left to do. A state from this boot
    /// still can, after a restart; one missing or unreadable says nothing.
    pub fn retires_agent(&self) -> bool {
        match self {
            Idle::Done | Idle::Abandoned | Idle::Stale => true,
            Idle::SameBoot | Idle::Missing(_) | Idle::Unreadable(_) => false,
        }
    }
}

/// Whether restore acts on `state` on a machine booted at `boot`, at `now`:
/// only once, after a restart that followed the state, and within a day. A
/// day-old state is stale whether or not the Mac restarted since.
pub fn due(state: &State, boot: u64, now: u64) -> Result<(), Idle> {
    match state.status {
        Status::Done => Err(Idle::Done),
        Status::Abandoned => Err(Idle::Abandoned),
        Status::Pending if now.saturating_sub(state.written_at) >= DAY => Err(Idle::Stale),
        Status::Pending if boot <= state.written_at => Err(Idle::SameBoot),
        Status::Pending => Ok(()),
    }
}

/// The state at `path`; `None` when there is no file.
pub fn load(path: &Path) -> Result<Option<State>, String> {
    match fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|e| format!("{}: {e}", path.display())),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// Replaces `path` with `state` whole, creating its folder.
pub fn save(path: &Path, state: &State) -> io::Result<()> {
    let text = serde_json::to_string_pretty(state).expect("a state is plain data") + "\n";
    place(path, text.as_bytes())
}

/// Replaces `path` with `bytes` through a temporary file in its folder,
/// which it creates.
fn place(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let dir = path.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(dir)?;
    file::replace(dir, path, bytes)
}

/// Writes the launch agent's file `text` at `path`. launchd loads it at the
/// next login; nothing here asks it to load now.
pub fn install_agent(path: &Path, text: &str) -> io::Result<()> {
    place(path, text.as_bytes())
}

/// Removes the launch agent's file at `path`; one already gone is fine.
pub fn remove_agent(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// The launch agent that runs `program restore --state <state>` once at the
/// next login in the person's session, sending what it prints to `log`.
/// `program` must be absolute: launchd does not search `PATH` for it.
pub fn plist(program: &Path, state: &Path, log: &Path) -> String {
    let text = |path: &Path| xml(&path.to_string_lossy());
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>Label</key>
	<string>{LABEL}</string>
	<key>ProgramArguments</key>
	<array>
		<string>{}</string>
		<string>restore</string>
		<string>--state</string>
		<string>{}</string>
	</array>
	<key>RunAtLoad</key>
	<true/>
	<key>LimitLoadToSessionType</key>
	<string>Aqua</string>
	<key>StandardOutPath</key>
	<string>{}</string>
	<key>StandardErrorPath</key>
	<string>{}</string>
</dict>
</plist>
"#,
        text(program),
        text(state),
        text(log),
        text(log),
    )
}

/// `text` with the characters XML gives a meaning written as entities.
fn xml(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c => out.push(c),
        }
    }
    out
}

/// What runs now, as restore asks before opening or starting anything.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Running {
    /// The bundles of apps whose app process runs.
    pub apps: HashSet<PathBuf>,
    /// The keys of the process trees that are not sessions.
    pub dev: HashSet<ItemKey>,
}

impl Running {
    pub fn of(inventory: &Inventory) -> Running {
        let items = &inventory.items;
        Running {
            apps: items
                .iter()
                .filter_map(|i| match &i.what {
                    What::App(app) if app.main.is_some() => Some(app.bundle.clone()),
                    _ => None,
                })
                .collect(),
            dev: items
                .iter()
                .filter_map(|i| match &i.what {
                    What::DevServer(dev) | What::Daemon(dev) | What::Other(dev) => dev.key.clone(),
                    _ => None,
                })
                .map(ItemKey::Dev)
                .collect(),
        }
    }
}

/// Everything restore does to the machine and its files, so that a dry run
/// and the tests can stand in for it.
pub trait Machine {
    /// Opens the app at `bundle` in the background; whether LaunchServices
    /// took it.
    fn open(&mut self, bundle: &Path) -> bool;
    /// Waits for cmux's tool to answer, or says why it did not.
    fn cmux_ready(&mut self, cmux: &Cmux) -> Result<(), String>;
    fn cmux(&mut self, call: &Call) -> Result<(), String>;
    fn running(&mut self) -> Running;
    fn write_report(&mut self, path: &Path, text: &str) -> Result<(), String>;
    /// Posts a notice for the person at the console; whether it went out.
    fn notify(&mut self, header: &str, message: &str) -> bool;
    fn save_state(&mut self, path: &Path, state: &State) -> Result<(), String>;
    fn remove_agent(&mut self, path: &Path) -> Result<(), String>;
}

/// One thing restore brings back, and how that went.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Step {
    pub what: String,
    pub result: Result<Back, String>,
    /// A shell command line that brings it back by hand, for one that did
    /// not come back.
    pub by_hand: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Back {
    Opened,
    /// It ran already, so nothing was done.
    Running,
    /// Started in a new cmux workspace.
    Started,
}

impl Back {
    fn text(self) -> &'static str {
        match self {
            Back::Opened => "opened",
            Back::Running => "was running already",
            Back::Started => "started in a new cmux workspace",
        }
    }
}

const NOT_OPENED: &str = "LaunchServices did not open it";

/// Brings back what `state` lists through `machine`: cmux first, then the
/// apps that do not run, then each dev server in a cmux workspace of its
/// own. A step that fails is reported and the next one still runs; what
/// runs already is left alone, so a second pass changes nothing.
pub fn bring_back(state: &State, machine: &mut impl Machine) -> Vec<Step> {
    let mut steps = Vec::new();
    let cmux = state.cmux.as_ref().map(|cmux| {
        let ready = if machine.open(cmux.bundle()) {
            machine.cmux_ready(cmux)
        } else {
            Err(NOT_OPENED.to_owned())
        };
        steps.push(Step {
            what: "cmux".to_owned(),
            result: ready.clone().map(|()| Back::Opened),
            by_hand: None,
        });
        (cmux, ready)
    });
    let running = machine.running();
    for bundle in &state.apps {
        let result = if running.apps.contains(bundle) {
            Ok(Back::Running)
        } else if machine.open(bundle) {
            Ok(Back::Opened)
        } else {
            Err(NOT_OPENED.to_owned())
        };
        let name = bundle.file_stem().unwrap_or(bundle.as_os_str());
        steps.push(Step {
            what: format!("app {}", name.to_string_lossy()),
            result,
            by_hand: None,
        });
    }
    for server in &state.servers {
        let command = cmux::line(server.args.iter().map(String::as_str));
        let running = server.key.as_ref().is_some_and(|k| running.dev.contains(k));
        let result = match (&server.cwd, &cmux) {
            _ if running => Ok(Back::Running),
            (None, _) => Err("its working folder was not known".to_owned()),
            (Some(_), None) => Err("cmux was not running before the restart".to_owned()),
            (Some(_), Some((_, Err(why)))) => Err(format!("cmux did not answer: {why}")),
            (Some(cwd), Some((cmux, Ok(())))) => machine
                .cmux(&cmux.new_workspace(&server.title, cwd, &command))
                .map(|()| Back::Started),
        };
        let by_hand = server
            .cwd
            .as_ref()
            .filter(|_| result.is_err())
            .map(|cwd| format!("cd {} && {command}", cmux::line([&*cwd.to_string_lossy()])));
        steps.push(Step {
            what: format!("dev server {}", server.title),
            result,
            by_hand,
        });
    }
    for session in &state.unresumed {
        steps.push(Step {
            what: format!("session {}", session.title),
            result: Err("cmux does not resume it by itself".to_owned()),
            by_hand: Some(format!(
                "cd {} && {}",
                cmux::line([session.cwd.as_str()]),
                session.command
            )),
        });
    }
    steps
}

/// The report restore writes: what came back, what did not and why, the
/// commands that bring the rest back by hand, and what was cleaned.
pub fn report(state: &State, steps: &[Step]) -> String {
    let (back, lost): (Vec<&Step>, Vec<&Step>) = steps.iter().partition(|s| s.result.is_ok());
    let mut out = String::from("RAMster restore after the restart\n");
    let _ = writeln!(out, "\nCame back ({}):", back.len());
    for step in &back {
        if let Ok(how) = step.result {
            let _ = writeln!(out, "  {}: {}", step.what, how.text());
        }
    }
    let _ = writeln!(out, "\nDid not come back ({}):", lost.len());
    for step in &lost {
        if let Err(why) = &step.result {
            let _ = writeln!(out, "  {}: {why}", step.what);
        }
    }
    let commands: Vec<&str> = lost.iter().filter_map(|s| s.by_hand.as_deref()).collect();
    if !commands.is_empty() {
        out.push_str("\nTo bring these back by hand, paste each line into a terminal tab:\n");
        for command in commands {
            let _ = writeln!(out, "{command}");
        }
    }
    let _ = writeln!(
        out,
        "\nCleaned before the restart, so not brought back ({}):",
        state.cleaned.len()
    );
    for cleaned in &state.cleaned {
        let _ = writeln!(
            out,
            "  {:<9}  {}  {}",
            cleaned.action.to_string(),
            cleaned.id,
            cleaned.title
        );
    }
    out
}

/// The notice restore posts: how many things came back, how many did not,
/// and where the report is.
pub fn notice(steps: &[Step], report: &Path) -> (String, String) {
    let back = steps.iter().filter(|s| s.result.is_ok()).count();
    let lost = steps.len() - back;
    let things = |n: usize| if n == 1 { "thing" } else { "things" };
    (
        "RAMster restored your session".to_owned(),
        format!(
            "{back} {} came back and {lost} did not. The report is at {}.",
            things(back),
            report.display()
        ),
    )
}

/// Restores the state at `paths.state` when it is `due` on a machine booted
/// at `boot`, at `now`: brings back what it lists, writes the report, posts
/// the notice, marks the state done and removes the launch agent at
/// `agent`. Otherwise brings nothing back and says why, and removes the
/// launch agent when the state can never come due.
pub fn restore_at(
    paths: &Paths,
    agent: &Path,
    boot: u64,
    now: u64,
    machine: &mut impl Machine,
) -> Result<Vec<Step>, Idle> {
    let state = read(paths)?;
    if let Err(idle) = due(&state, boot, now) {
        if idle.retires_agent() {
            let _ = machine.remove_agent(agent);
        }
        return Err(idle);
    }
    Ok(restore(state, paths, agent, machine))
}

/// Calls off the restore the state at `paths.state` schedules: marks a
/// pending state abandoned, then removes the launch agent at `agent`
/// whatever the state says or whether marking it worked, so a run stopped
/// halfway is finished by the next. `Ok(None)` when it called off a pending
/// state, `Ok(Some(why))` when there was none to call off; an error names a
/// file it could not change.
pub fn cancel(
    paths: &Paths,
    agent: &Path,
    machine: &mut impl Machine,
) -> Result<Option<Idle>, String> {
    let found = match read(paths) {
        Ok(state) => match state.status {
            Status::Pending => {
                let abandoned = State {
                    status: Status::Abandoned,
                    ..state
                };
                machine.save_state(&paths.state, &abandoned).map(|()| None)
            }
            Status::Done => Ok(Some(Idle::Done)),
            Status::Abandoned => Ok(Some(Idle::Abandoned)),
        },
        Err(idle) => Ok(Some(idle)),
    };
    let removed = machine.remove_agent(agent);
    let found = found?;
    removed?;
    Ok(found)
}

/// The state at `paths.state`.
fn read(paths: &Paths) -> Result<State, Idle> {
    match load(&paths.state) {
        Ok(Some(state)) => Ok(state),
        Ok(None) => Err(Idle::Missing(paths.state.clone())),
        Err(why) => Err(Idle::Unreadable(why)),
    }
}

/// Brings back what `state` lists, writes the report beside it, posts the
/// notice, marks the state at `paths.state` done and removes the launch
/// agent at `agent`.
fn restore(state: State, paths: &Paths, agent: &Path, machine: &mut impl Machine) -> Vec<Step> {
    let steps = bring_back(&state, machine);
    let text = report(&state, &steps);
    let written = machine.write_report(&paths.report, &text);
    let (header, message) = notice(&steps, &paths.report);
    let message = match &written {
        Ok(()) => message,
        Err(why) => format!("{message} It could not be written: {why}"),
    };
    let _ = machine.notify(&header, &message);
    let done = State {
        status: Status::Done,
        ..state
    };
    let _ = machine.save_state(&paths.state, &done);
    let _ = machine.remove_agent(agent);
    steps
}

/// The machine itself.
struct Real;

impl Machine for Real {
    fn open(&mut self, bundle: &Path) -> bool {
        sys::open_app(bundle)
    }

    /// Asks every second for up to `CMUX_START`. A refusal that says access
    /// is denied ends the wait at once: waiting does not change it.
    fn cmux_ready(&mut self, cmux: &Cmux) -> Result<(), String> {
        let deadline = Instant::now() + CMUX_START;
        loop {
            match cmux.ping().run(CMUX_CALL) {
                Ok(_) => return Ok(()),
                Err(why) if why.contains("denied") || Instant::now() >= deadline => {
                    return Err(why);
                }
                Err(_) => thread::sleep(Duration::from_secs(1)),
            }
        }
    }

    fn cmux(&mut self, call: &Call) -> Result<(), String> {
        call.run(CMUX_CALL).map(drop)
    }

    fn running(&mut self) -> Running {
        let snapshot = sys::snapshot();
        Running::of(&inventory::build(
            &Tree::new(&snapshot),
            None,
            &HashMap::new(),
        ))
    }

    fn write_report(&mut self, path: &Path, text: &str) -> Result<(), String> {
        place(path, text.as_bytes()).map_err(|e| format!("{}: {e}", path.display()))
    }

    fn notify(&mut self, header: &str, message: &str) -> bool {
        sys::notice(header, message)
    }

    fn save_state(&mut self, path: &Path, state: &State) -> Result<(), String> {
        save(path, state).map_err(|e| format!("{}: {e}", path.display()))
    }

    fn remove_agent(&mut self, path: &Path) -> Result<(), String> {
        remove_agent(path).map_err(|e| format!("{}: {e}", path.display()))
    }
}

/// A restore that changes nothing and says what it would do instead. It
/// still looks at what runs, which changes nothing either.
#[derive(Default)]
struct DryRun {
    said: Vec<String>,
}

impl Machine for DryRun {
    fn open(&mut self, bundle: &Path) -> bool {
        self.said
            .push(format!("would open {} in the background", bundle.display()));
        true
    }

    fn cmux_ready(&mut self, cmux: &Cmux) -> Result<(), String> {
        let ping = cmux.ping();
        let secs = CMUX_START.as_secs();
        self.said
            .push(format!("would wait up to {secs}s for `{ping}` to answer"));
        Ok(())
    }

    fn cmux(&mut self, call: &Call) -> Result<(), String> {
        self.said.push(format!("would run {call}"));
        Ok(())
    }

    fn running(&mut self) -> Running {
        Real.running()
    }

    fn write_report(&mut self, path: &Path, text: &str) -> Result<(), String> {
        let indented: String = text.lines().map(|l| format!("  | {l}\n")).collect();
        self.said.push(format!(
            "would write the report to {}:\n{}",
            path.display(),
            indented.trim_end()
        ));
        Ok(())
    }

    fn notify(&mut self, header: &str, message: &str) -> bool {
        self.said
            .push(format!("would post a notice: {header}: {message}"));
        true
    }

    fn save_state(&mut self, path: &Path, state: &State) -> Result<(), String> {
        let status = match state.status {
            Status::Pending => "pending",
            Status::Done => "done",
            Status::Abandoned => "abandoned",
        };
        self.said
            .push(format!("would mark {} as {status}", path.display()));
        Ok(())
    }

    fn remove_agent(&mut self, path: &Path) -> Result<(), String> {
        self.said.push(format!(
            "would remove the launch agent {}, if it is there",
            path.display()
        ));
        Ok(())
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Args {
    dry_run: bool,
    /// Call the scheduled restore off instead of running it.
    cancel: bool,
    state: Option<PathBuf>,
}

impl Args {
    fn parse(args: &[&str]) -> Result<Args, String> {
        let mut parsed = Args {
            dry_run: false,
            cancel: false,
            state: None,
        };
        let mut args = args.iter();
        while let Some(&arg) = args.next() {
            match arg {
                "--dry-run" => parsed.dry_run = true,
                "--cancel" => parsed.cancel = true,
                "--state" => {
                    let path = args.next().ok_or("--state needs a file")?;
                    parsed.state = Some(PathBuf::from(path));
                }
                _ => return Err(format!("unknown argument {arg:?}")),
            }
        }
        Ok(parsed)
    }
}

/// `ramster restore`: restores the state in `dir`, or the file `--state`
/// names, whose folder then also gets the report; with `--cancel`, calls it
/// off. `agents` is the `LaunchAgents` folder. Exits 0 when it restored,
/// called off or had nothing to do, 1 when the state cannot be read or a
/// file cannot be changed, and 2 on a bad argument.
pub fn run(args: &[&str], dir: &Path, agents: &Path) -> ExitCode {
    let args = match Args::parse(args) {
        Ok(args) => args,
        Err(why) => return help::bad(Command::Restore, &why),
    };
    let paths = match &args.state {
        Some(state) => Paths {
            state: state.clone(),
            ..Paths::in_dir(state.parent().unwrap_or(Path::new(".")))
        },
        None => Paths::in_dir(dir),
    };
    let agent = agent_path(agents);
    if args.cancel {
        return if args.dry_run {
            let mut dry = DryRun::default();
            let cancelled = cancel(&paths, &agent, &mut dry);
            say_cancelled(&dry.said, cancelled, &paths, true)
        } else {
            let cancelled = cancel(&paths, &agent, &mut Real);
            say_cancelled(&[], cancelled, &paths, false)
        };
    }
    let snapshot = sys::snapshot();
    let (boot, now) = (snapshot.host.boot_time, snapshot.taken_at_ms / 1000);
    let (restored, said) = if args.dry_run {
        let mut dry = DryRun::default();
        let mut restored = restore_at(&paths, &agent, boot, now, &mut dry);
        if let (Err(idle @ Idle::SameBoot), Ok(state)) = (&restored, read(&paths)) {
            dry.said.push(format!(
                "a real restore now would do nothing, since {idle}; after a restart within a day it would:"
            ));
            restored = Ok(restore(state, &paths, &agent, &mut dry));
        }
        (restored, dry.said)
    } else {
        (restore_at(&paths, &agent, boot, now, &mut Real), Vec::new())
    };
    let mut out = io::stdout().lock();
    for line in said {
        let _ = writeln!(out, "{line}");
    }
    match restored {
        Ok(steps) => {
            let back = steps.iter().filter(|s| s.result.is_ok()).count();
            let _ = writeln!(
                out,
                "{} {back} of {} back; the report is {}",
                if args.dry_run {
                    "would bring"
                } else {
                    "brought"
                },
                steps.len(),
                paths.report.display()
            );
            ExitCode::SUCCESS
        }
        Err(idle @ Idle::Unreadable(_)) => {
            eprintln!("ramster restore: {idle}");
            ExitCode::FAILURE
        }
        Err(idle) if idle.retires_agent() && args.dry_run => {
            let _ = writeln!(
                out,
                "nothing to restore: {idle}, so a real restore only removes the launch agent"
            );
            ExitCode::SUCCESS
        }
        Err(idle) if idle.retires_agent() && agent.exists() => {
            eprintln!(
                "ramster restore: nothing to restore: {idle}, but the launch agent {} could not be removed",
                agent.display()
            );
            ExitCode::FAILURE
        }
        Err(idle) if idle.retires_agent() => {
            let _ = writeln!(out, "nothing to restore: {idle}; the launch agent is gone");
            ExitCode::SUCCESS
        }
        Err(idle @ Idle::SameBoot) => {
            let _ = writeln!(
                out,
                "nothing to restore yet: {idle}; the launch agent stays for the first login after a restart within a day"
            );
            ExitCode::SUCCESS
        }
        Err(idle) => {
            let _ = writeln!(out, "nothing to restore: {idle}");
            ExitCode::SUCCESS
        }
    }
}

/// Prints what `--cancel` did, or with `dry_run` would do: the lines the
/// machine `said`, then the outcome. Exits 1 when a file could not be
/// changed or the state cannot be read.
fn say_cancelled(
    said: &[String],
    cancelled: Result<Option<Idle>, String>,
    paths: &Paths,
    dry_run: bool,
) -> ExitCode {
    let mut out = io::stdout().lock();
    for line in said {
        let _ = writeln!(out, "{line}");
    }
    let agent_goes = if dry_run {
        "a real run removes the launch agent"
    } else {
        "the launch agent is gone"
    };
    let path = paths.state.display();
    match cancelled {
        Ok(None) if dry_run => {
            let _ = writeln!(out, "would call off the restore {path} schedules");
            ExitCode::SUCCESS
        }
        Ok(None) => {
            let _ = writeln!(
                out,
                "called off the restore {path} schedules: it is marked abandoned and the launch agent is gone"
            );
            ExitCode::SUCCESS
        }
        Ok(Some(idle @ Idle::Unreadable(_))) => {
            eprintln!("ramster restore: {idle}; {agent_goes}, and the state is left as it is");
            ExitCode::FAILURE
        }
        Ok(Some(idle)) => {
            let _ = writeln!(out, "nothing to call off: {idle}; {agent_goes}");
            ExitCode::SUCCESS
        }
        Err(why) => {
            eprintln!("ramster restore: --cancel could not change {why}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::fs;
    use std::path::{Path, PathBuf};

    use crate::act::Request;
    use crate::cmux::{Call, Cmux};
    use crate::fixture::{self, NOW, procs, server_key, snapshot, spec, tree};
    use crate::model::{Action, ItemId, ItemKey, Proc};
    use crate::units::{DAY, HOUR};

    use super::{
        Args, Back, Cleaned, Idle, Machine, Paths, Running, Server, State, Status, Step, Unresumed,
        agent_path, bring_back, cancel, due, install_agent, load, notice, parse_export, plist,
        record, remove_agent, report, restore_at, save,
    };

    /// A fresh folder for one test, removed when dropped.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("ramster-restore-{}-{name}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Scratch(dir)
        }

        fn names(&self) -> Vec<String> {
            let mut names: Vec<String> = fs::read_dir(&self.0)
                .unwrap()
                .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .collect();
            names.sort();
            names
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn cmux() -> Cmux {
        Cmux::at("/Applications/cmux.app".into())
    }

    fn unresumed(surface: &str, title: &str) -> Unresumed {
        Unresumed {
            surface: surface.into(),
            title: title.into(),
            cwd: "/home/u/proj".into(),
            command: format!("claude --resume {title}"),
        }
    }

    /// An export as cmux writes one, made up: two windows; a panel cmux
    /// resumes, two it does not (one in a folder with a space), one with no
    /// binding, one whose binding keeps no command, and a browser panel.
    const EXPORT: &str = r#"{
      "version": 1, "createdAt": 1.5,
      "windows": [
        {"tabManager": {"selectedWorkspaceIndex": 0, "workspaces": [
          {"workspaceId": "W-1", "panels": [
            {"id": "S-1", "type": "terminal", "title": "auto",
             "terminal": {"wasAgentRunning": true, "resumeBinding":
               {"kind": "claude", "checkpointId": "c-1", "autoResume": true,
                "command": "claude --resume c-1", "cwd": "/home/u/a"}}},
            {"id": "S-2", "type": "terminal", "title": "cleared session",
             "terminal": {"wasAgentRunning": false, "resumeBinding":
               {"kind": "claude", "checkpointId": "c-2", "autoResume": false,
                "command": "claude --resume c-2", "cwd": "/home/u/my proj"}}},
            {"id": "S-3", "type": "terminal", "title": "plain shell",
             "terminal": {"workingDirectory": "/home/u"}},
            {"id": "S-4", "type": "terminal", "title": "no command",
             "terminal": {"resumeBinding": {"kind": "claude", "autoResume": false, "cwd": "/x"}}},
            {"id": "B-1", "type": "browser", "title": "docs", "browser": {}}
          ]}
        ]}},
        {"tabManager": {"workspaces": [
          {"panels": [
            {"id": "S-5", "type": "terminal", "title": "codex",
             "terminal": {"resumeBinding": {"kind": "codex", "checkpointId": "c-5",
               "autoResume": false, "command": "codex resume c-5", "cwd": "/home/u/b"}}}
          ]}
        ]}},
        {"frame": {"x": 0}}
      ]
    }"#;

    #[test]
    fn the_export_gives_the_sessions_cmux_will_not_resume() {
        assert_eq!(
            parse_export(EXPORT.as_bytes()).unwrap(),
            [
                Unresumed {
                    surface: "S-2".into(),
                    title: "cleared session".into(),
                    cwd: "/home/u/my proj".into(),
                    command: "claude --resume c-2".into(),
                },
                Unresumed {
                    surface: "S-5".into(),
                    title: "codex".into(),
                    cwd: "/home/u/b".into(),
                    command: "codex resume c-5".into(),
                },
            ]
        );
        assert_eq!(parse_export(b"{}").unwrap(), []);
        assert!(parse_export(b"{\"windows\": [").is_err());
        assert!(parse_export(b"42").is_err());
    }

    /// The standard machine, with cmux running (700) and a session 800 in
    /// its tab S-800, a second dev server 210, the Dock and a widget of a
    /// closed Clock.
    fn machine() -> (crate::model::Snapshot, crate::model::Inventory) {
        let mut procs = procs();
        procs.extend(
            [
                spec(700, 1, "/Applications/cmux.app/Contents/MacOS/cmux", &[]),
                spec(800, 100, "/home/u/.local/bin/claude", &["claude"]).cmux("S-800", "W-1"),
                spec(210, 1, "/usr/local/bin/node", &["node", "/home/u/api/a.js"])
                    .cwd("/home/u/api")
                    .ports(&[4000]),
                spec(
                    900,
                    1,
                    "/System/Library/CoreServices/Dock.app/Contents/MacOS/Dock",
                    &[],
                ),
                spec(
                    930,
                    1,
                    "/Applications/Clock.app/Contents/PlugIns/W.appex/Contents/MacOS/W",
                    &[],
                ),
            ]
            .map(Proc::from),
        );
        let snapshot = snapshot(procs);
        let inventory = fixture::inventory(&snapshot);
        (snapshot, inventory)
    }

    fn request(id: ItemId, action: Action) -> Request {
        Request { id, action }
    }

    #[test]
    fn the_state_brings_back_what_is_not_cleaned_and_nothing_of_the_system() {
        let (snapshot, inventory) = machine();
        let cleaning = [
            request(tree(800), Action::Close),
            request(tree(210), Action::Kill),
            request(ItemId::App("Notes".into()), Action::Quit),
            request(ItemId::App("Chat".into()), Action::Restart),
        ];
        let export = PathBuf::from("/s/cmux-session.json");
        let state = record(
            &inventory,
            &snapshot,
            &cleaning,
            Some(cmux()),
            Some(export.clone()),
            vec![unresumed("S-800", "closed"), unresumed("S-9", "kept")],
        );
        assert_eq!(state.written_at, NOW);
        assert_eq!(state.boot, NOW - 10 * DAY);
        assert_eq!(state.status, Status::Pending);
        assert_eq!(state.cmux, Some(cmux()));
        assert_eq!(state.export, Some(export));
        let apps: HashSet<&str> = state.apps.iter().map(|p| p.to_str().unwrap()).collect();
        assert_eq!(
            apps,
            HashSet::from(["/Applications/Chat.app", "/Applications/Term.app"]),
            "Notes quits, the Dock is the system's, Clock has no app running, cmux opens first"
        );
        assert_eq!(
            state.servers,
            [Server {
                title: "web  server.js".into(),
                cwd: Some("/home/u/web".into()),
                args: vec!["node".into(), "/home/u/web/server.js".into()],
                key: Some(server_key()),
            }],
            "the server 210 is killed"
        );
        assert_eq!(
            state.unresumed,
            [unresumed("S-9", "kept")],
            "the tab closed before the restart does not come back"
        );
        let cleaned: Vec<(String, Action)> = state
            .cleaned
            .iter()
            .map(|c| (c.id.to_string(), c.action))
            .collect();
        assert_eq!(
            cleaned,
            [
                (tree(800).to_string(), Action::Close),
                (tree(210).to_string(), Action::Kill),
                ("app:Notes".into(), Action::Quit),
                ("app:Chat".into(), Action::Restart),
            ]
        );
        let back: State = serde_json::from_str(&serde_json::to_string(&state).unwrap()).unwrap();
        assert_eq!(back, state, "the state reads back as written");
    }

    #[test]
    fn a_launchd_job_is_not_recorded_to_start_again() {
        let (snapshot, mut inventory) = machine();
        let api = inventory
            .items
            .iter_mut()
            .find(|i| i.id() == tree(210))
            .unwrap();
        fixture::tree_mut(api).launchd_job = Some("com.example.api".into());
        let state = record(&inventory, &snapshot, &[], None, None, Vec::new());
        let titles: Vec<&str> = state.servers.iter().map(|s| s.title.as_str()).collect();
        assert_eq!(
            titles,
            ["web  server.js"],
            "launchd starts the job 210 itself"
        );
    }

    fn pending(written_at: u64) -> State {
        State {
            written_at,
            boot: written_at - DAY,
            status: Status::Pending,
            cmux: None,
            export: None,
            apps: Vec::new(),
            servers: Vec::new(),
            unresumed: Vec::new(),
            cleaned: Vec::new(),
        }
    }

    #[test]
    fn restore_acts_once_after_a_restart_that_followed_the_state_within_a_day() {
        let at = NOW;
        let boot = at + 120;
        assert_eq!(due(&pending(at), boot, boot + HOUR), Ok(()));
        let with = |status| State {
            status,
            ..pending(at)
        };
        assert_eq!(due(&with(Status::Done), boot, boot), Err(Idle::Done));
        assert_eq!(
            due(&with(Status::Abandoned), boot, boot),
            Err(Idle::Abandoned)
        );
        assert_eq!(
            due(&pending(at), at - 7 * DAY, at + 60),
            Err(Idle::SameBoot),
            "a login without a restart"
        );
        assert_eq!(due(&pending(at), at, at + 60), Err(Idle::SameBoot));
        assert_eq!(
            due(&pending(at), boot, at + DAY),
            Err(Idle::Stale),
            "a day old"
        );
        assert_eq!(
            due(&pending(at), at - HOUR, at + DAY),
            Err(Idle::Stale),
            "a day old with no restart since: it can never come due"
        );
        assert_eq!(due(&pending(at), boot, at + DAY - 1), Ok(()));
        assert_eq!(
            due(&pending(at), boot, at - HOUR),
            Ok(()),
            "a clock set back makes it no older"
        );
    }

    /// The machine as the tests see it: what runs, which calls fail, and
    /// every call made. Files go to the real file functions.
    #[derive(Default)]
    struct Recorder {
        running: Running,
        fail_open: HashSet<PathBuf>,
        cmux_down: Option<String>,
        fail_calls: bool,
        calls: Vec<String>,
    }

    impl Machine for Recorder {
        fn open(&mut self, bundle: &Path) -> bool {
            self.calls.push(format!("open {}", bundle.display()));
            !self.fail_open.contains(bundle)
        }

        fn cmux_ready(&mut self, _: &Cmux) -> Result<(), String> {
            self.calls.push("ready".into());
            self.cmux_down.clone().map_or(Ok(()), Err)
        }

        fn cmux(&mut self, call: &Call) -> Result<(), String> {
            self.calls.push(call.to_string());
            if self.fail_calls {
                Err("Error: no window".into())
            } else {
                Ok(())
            }
        }

        fn running(&mut self) -> Running {
            self.calls.push("running".into());
            self.running.clone()
        }

        fn write_report(&mut self, path: &Path, text: &str) -> Result<(), String> {
            self.calls.push("report".into());
            fs::write(path, text).map_err(|e| e.to_string())
        }

        fn notify(&mut self, header: &str, message: &str) -> bool {
            self.calls.push(format!("notify {header}: {message}"));
            true
        }

        fn save_state(&mut self, path: &Path, state: &State) -> Result<(), String> {
            self.calls.push("save".into());
            save(path, state).map_err(|e| e.to_string())
        }

        fn remove_agent(&mut self, path: &Path) -> Result<(), String> {
            self.calls.push("remove agent".into());
            remove_agent(path).map_err(|e| e.to_string())
        }
    }

    fn server(title: &str, cwd: Option<&str>, key: Option<ItemKey>) -> Server {
        Server {
            title: title.into(),
            cwd: cwd.map(Into::into),
            args: vec!["node".into(), "server.js".into(), "--name=a b".into()],
            key,
        }
    }

    fn full() -> State {
        State {
            cmux: Some(cmux()),
            apps: ["/A/Chat.app", "/A/Gone.app", "/A/Notes.app"]
                .map(PathBuf::from)
                .to_vec(),
            servers: vec![
                server("web", Some("/home/u/web"), Some(server_key())),
                server("api", Some("/home/u/my api"), None),
                server("lost", None, None),
            ],
            unresumed: vec![unresumed("S-2", "cleared")],
            cleaned: vec![Cleaned {
                id: ItemId::App("Slack".into()),
                title: "Slack".into(),
                action: Action::Quit,
            }],
            ..pending(NOW)
        }
    }

    #[test]
    fn a_failure_in_one_step_does_not_stop_the_next() {
        let mut machine = Recorder {
            fail_open: HashSet::from(["/A/Gone.app".into()]),
            running: Running {
                apps: HashSet::from(["/A/Notes.app".into()]),
                dev: HashSet::new(),
            },
            ..Recorder::default()
        };
        let steps = bring_back(&full(), &mut machine);
        let results: Vec<(&str, Result<Back, &str>)> = steps
            .iter()
            .map(|s| {
                (
                    s.what.as_str(),
                    s.result.as_ref().copied().map_err(String::as_str),
                )
            })
            .collect();
        assert_eq!(
            results,
            [
                ("cmux", Ok(Back::Opened)),
                ("app Chat", Ok(Back::Opened)),
                ("app Gone", Err("LaunchServices did not open it")),
                ("app Notes", Ok(Back::Running)),
                ("dev server web", Ok(Back::Started)),
                ("dev server api", Ok(Back::Started)),
                ("dev server lost", Err("its working folder was not known")),
                ("session cleared", Err("cmux does not resume it by itself")),
            ]
        );
        let tool = "/Applications/cmux.app/Contents/Resources/bin/cmux";
        assert_eq!(
            machine.calls,
            [
                "open /Applications/cmux.app".to_owned(),
                "ready".into(),
                "running".into(),
                "open /A/Chat.app".into(),
                "open /A/Gone.app".into(),
                format!(
                    "{tool} new-workspace --name web --cwd /home/u/web --command 'node server.js '\\''--name=a b'\\''' --focus false"
                ),
                format!(
                    "{tool} new-workspace --name api --cwd '/home/u/my api' --command 'node server.js '\\''--name=a b'\\''' --focus false"
                ),
            ],
            "Notes runs, so it is not opened again"
        );
        assert_eq!(
            steps[7].by_hand.as_deref(),
            Some("cd /home/u/proj && claude --resume cleared")
        );

        let mut down = Recorder {
            cmux_down: Some(
                "Access denied - only processes started inside cmux can connect".into(),
            ),
            fail_open: HashSet::from(["/A/Chat.app".into()]),
            ..Recorder::default()
        };
        let steps = bring_back(&full(), &mut down);
        let failed: Vec<(&str, &str)> = steps
            .iter()
            .filter_map(|s| Some((s.what.as_str(), s.result.as_ref().err()?.as_str())))
            .collect();
        assert_eq!(
            failed[..2],
            [
                (
                    "cmux",
                    "Access denied - only processes started inside cmux can connect"
                ),
                ("app Chat", "LaunchServices did not open it"),
            ]
        );
        assert_eq!(
            steps[2].result,
            Ok(Back::Opened),
            "the next app still opens"
        );
        assert_eq!(
            steps[4].result,
            Err("cmux did not answer: Access denied - only processes started inside cmux can connect".into()),
            "no tab to start a server in, so none is started"
        );
        assert_eq!(
            steps[4].by_hand.as_deref(),
            Some("cd /home/u/web && node server.js '--name=a b'"),
            "and it can be started by hand"
        );
        assert!(down.calls.contains(&"open /A/Notes.app".to_owned()));
        assert!(!down.calls.iter().any(|c| c.contains("new-workspace")));

        let mut refusing = Recorder {
            fail_calls: true,
            ..Recorder::default()
        };
        let steps = bring_back(&full(), &mut refusing);
        assert_eq!(steps[4].result, Err("Error: no window".into()));
        assert_eq!(
            steps[5].result,
            Err("Error: no window".into()),
            "tried still"
        );
    }

    #[test]
    fn what_runs_already_is_left_alone_and_nothing_is_brought_back_without_cmux() {
        let mut machine = Recorder {
            running: Running {
                apps: HashSet::new(),
                dev: HashSet::from([server_key()]),
            },
            ..Recorder::default()
        };
        let state = State {
            cmux: None,
            ..full()
        };
        let steps = bring_back(&state, &mut machine);
        let servers: Vec<_> = steps
            .iter()
            .filter(|s| s.what.starts_with("dev server"))
            .map(|s| s.result.clone())
            .collect();
        assert_eq!(
            servers,
            [
                Ok(Back::Running),
                Err("cmux was not running before the restart".into()),
                Err("its working folder was not known".into()),
            ]
        );
        assert!(!machine.calls.iter().any(|c| c.contains("cmux")));
    }

    #[test]
    fn the_report_says_what_came_back_what_did_not_and_how_to_bring_it_back() {
        let steps = vec![
            Step {
                what: "app Chat".into(),
                result: Ok(Back::Opened),
                by_hand: None,
            },
            Step {
                what: "dev server web".into(),
                result: Err("cmux did not answer: denied".into()),
                by_hand: Some("cd /home/u/web && node server.js".into()),
            },
            Step {
                what: "session cleared".into(),
                result: Err("cmux does not resume it by itself".into()),
                by_hand: Some("cd /home/u/proj && claude --resume c-2".into()),
            },
        ];
        assert_eq!(
            report(&full(), &steps),
            "RAMster restore after the restart

Came back (1):
  app Chat: opened

Did not come back (2):
  dev server web: cmux did not answer: denied
  session cleared: cmux does not resume it by itself

To bring these back by hand, paste each line into a terminal tab:
cd /home/u/web && node server.js
cd /home/u/proj && claude --resume c-2

Cleaned before the restart, so not brought back (1):
  quit       app:Slack  Slack
"
        );
        assert_eq!(
            notice(&steps, Path::new("/s/restore-report.txt")),
            (
                "RAMster restored your session".into(),
                "1 thing came back and 2 did not. The report is at /s/restore-report.txt.".into()
            )
        );
    }

    #[test]
    fn a_second_restore_does_nothing() {
        let scratch = Scratch::new("twice");
        let paths = Paths::in_dir(&scratch.0);
        let agent = agent_path(&scratch.0.join("LaunchAgents"));
        let state = full();
        save(&paths.state, &state).unwrap();
        install_agent(&agent, "<plist/>").unwrap();
        let boot = state.written_at + 300;
        let mut machine = Recorder::default();
        let steps = restore_at(&paths, &agent, boot, boot + 60, &mut machine).unwrap();
        assert_eq!(steps.len(), 8);
        assert_eq!(
            load(&paths.state).unwrap().unwrap(),
            State {
                status: Status::Done,
                ..state
            }
        );
        assert!(!agent.exists(), "the launch agent removed itself");
        let report = fs::read_to_string(&paths.report).unwrap();
        assert!(
            report.starts_with("RAMster restore after the restart\n"),
            "{report}"
        );
        assert!(
            machine
                .calls
                .iter()
                .any(|c| c.starts_with("notify RAMster restored your session: ")),
            "{:?}",
            machine.calls
        );

        let mut again = Recorder::default();
        assert_eq!(
            restore_at(&paths, &agent, boot, boot + 120, &mut again),
            Err(Idle::Done)
        );
        assert_eq!(
            again.calls,
            ["remove agent"],
            "only the launch agent goes again, gone already"
        );
        assert!(!agent.exists());
        assert_eq!(fs::read_to_string(&paths.report).unwrap(), report);
    }

    /// Every branch of what restore does with the state it finds, on a
    /// state written at `NOW`: whether it acts, and whether the launch agent
    /// is still there after. Only a state that can never come due takes the
    /// agent away without acting; one from this boot keeps it for the login
    /// after a restart.
    #[test]
    fn restore_removes_the_launch_agent_exactly_when_the_state_can_never_come_due() {
        let restarted = NOW + 300;
        let same_boot = NOW - DAY;
        let with = |status| State { status, ..full() };
        let cases = [
            (
                "pending, restarted since, an hour on",
                Some(full()),
                restarted,
                NOW + HOUR,
                Ok(()),
                false,
            ),
            (
                "pending, no restart since",
                Some(full()),
                same_boot,
                NOW + 60,
                Err(Idle::SameBoot),
                true,
            ),
            (
                "pending, booted as it was written",
                Some(full()),
                NOW,
                NOW + 60,
                Err(Idle::SameBoot),
                true,
            ),
            (
                "pending, restarted since, a day on",
                Some(full()),
                restarted,
                NOW + DAY,
                Err(Idle::Stale),
                false,
            ),
            (
                "pending, no restart, a day on",
                Some(full()),
                same_boot,
                NOW + DAY,
                Err(Idle::Stale),
                false,
            ),
            (
                "done",
                Some(with(Status::Done)),
                restarted,
                NOW + HOUR,
                Err(Idle::Done),
                false,
            ),
            (
                "abandoned",
                Some(with(Status::Abandoned)),
                restarted,
                NOW + HOUR,
                Err(Idle::Abandoned),
                false,
            ),
            (
                "abandoned, no restart since",
                Some(with(Status::Abandoned)),
                same_boot,
                NOW + 60,
                Err(Idle::Abandoned),
                false,
            ),
            (
                "missing",
                None,
                restarted,
                NOW + HOUR,
                Err(Idle::Missing(PathBuf::new())),
                true,
            ),
        ];
        for (name, state, boot, now, want, agent_stays) in cases {
            let scratch = Scratch::new("branch");
            let paths = Paths::in_dir(&scratch.0);
            let agent = agent_path(&scratch.0.join("LaunchAgents"));
            install_agent(&agent, "<plist/>").unwrap();
            if let Some(state) = &state {
                save(&paths.state, state).unwrap();
            }
            let before = fs::read(&paths.state).ok();
            let mut machine = Recorder::default();
            let got = restore_at(&paths, &agent, boot, now, &mut machine).map(drop);
            let want = match want {
                Err(Idle::Missing(_)) => Err(Idle::Missing(paths.state.clone())),
                want => want,
            };
            assert_eq!(got, want, "{name}");
            assert_eq!(agent.exists(), agent_stays, "{name}: the launch agent");
            if got.is_err() {
                assert_eq!(fs::read(&paths.state).ok(), before, "{name}: the state");
                assert!(!paths.report.exists(), "{name}: no report");
                let only_removal = machine.calls.iter().all(|c| c == "remove agent");
                assert!(only_removal, "{name}: {:?}", machine.calls);
            }
        }

        let scratch = Scratch::new("unreadable");
        let paths = Paths::in_dir(&scratch.0);
        let agent = agent_path(&scratch.0);
        install_agent(&agent, "<plist/>").unwrap();
        fs::write(&paths.state, "{not json").unwrap();
        let mut machine = Recorder::default();
        assert!(matches!(
            restore_at(&paths, &agent, NOW + 60, NOW + 120, &mut machine),
            Err(Idle::Unreadable(_))
        ));
        assert!(machine.calls.is_empty(), "{:?}", machine.calls);
        assert!(agent.exists(), "a state it cannot read says nothing");
    }

    #[test]
    fn cancel_marks_a_pending_state_abandoned_and_takes_the_launch_agent_away() {
        let scratch = Scratch::new("cancel");
        let paths = Paths::in_dir(&scratch.0);
        let agent = agent_path(&scratch.0.join("LaunchAgents"));
        save(&paths.state, &full()).unwrap();
        install_agent(&agent, "<plist/>").unwrap();
        let before = fs::read(&paths.state).unwrap();

        let mut dry = super::DryRun::default();
        assert_eq!(cancel(&paths, &agent, &mut dry), Ok(None));
        assert_eq!(
            fs::read(&paths.state).unwrap(),
            before,
            "a dry run writes nothing"
        );
        assert!(agent.exists(), "and removes nothing");
        assert_eq!(
            dry.said,
            [
                format!("would mark {} as abandoned", paths.state.display()),
                format!(
                    "would remove the launch agent {}, if it is there",
                    agent.display()
                ),
            ]
        );

        let mut machine = Recorder::default();
        assert_eq!(cancel(&paths, &agent, &mut machine), Ok(None));
        assert_eq!(
            load(&paths.state).unwrap().unwrap(),
            State {
                status: Status::Abandoned,
                ..full()
            }
        );
        assert!(!agent.exists());
        let boot = NOW + 300;
        assert_eq!(
            restore_at(&paths, &agent, boot, boot + 60, &mut Recorder::default()),
            Err(Idle::Abandoned),
            "a restart after it brings nothing back"
        );

        install_agent(&agent, "<plist/>").unwrap();
        assert_eq!(
            cancel(&paths, &agent, &mut Recorder::default()),
            Ok(Some(Idle::Abandoned)),
            "twice: nothing left to call off, and the agent still goes"
        );
        assert!(!agent.exists());
        fs::remove_file(&paths.state).unwrap();
        install_agent(&agent, "<plist/>").unwrap();
        assert_eq!(
            cancel(&paths, &agent, &mut Recorder::default()),
            Ok(Some(Idle::Missing(paths.state.clone())))
        );
        assert!(!agent.exists(), "with no state, the agent goes too");
    }

    #[test]
    fn a_new_reboot_replaces_an_earlier_pending_state() {
        let scratch = Scratch::new("replace");
        let paths = Paths::in_dir(&scratch.0);
        let agent = agent_path(&scratch.0);
        save(&paths.state, &full()).unwrap();
        let later = State {
            written_at: NOW + HOUR,
            apps: vec![PathBuf::from("/A/Later.app")],
            servers: Vec::new(),
            unresumed: Vec::new(),
            cmux: None,
            ..full()
        };
        save(&paths.state, &later).unwrap();
        let boot = NOW + 2 * HOUR;
        let steps = restore_at(&paths, &agent, boot, boot + 60, &mut Recorder::default()).unwrap();
        let what: Vec<&str> = steps.iter().map(|s| s.what.as_str()).collect();
        assert_eq!(what, ["app Later"], "only what the later reboot recorded");
    }

    #[test]
    fn the_state_and_the_agent_are_written_whole_and_removed_once() {
        let scratch = Scratch::new("files");
        let path = scratch.0.join("restore.json");
        assert_eq!(load(&path), Ok(None));
        save(&path, &full()).unwrap();
        save(&path, &full()).unwrap();
        assert_eq!(load(&path).unwrap(), Some(full()));
        let agent = agent_path(&scratch.0);
        install_agent(&agent, "text").unwrap();
        assert_eq!(fs::read_to_string(&agent).unwrap(), "text");
        assert_eq!(scratch.names(), ["ramster.restore.plist", "restore.json"]);
        remove_agent(&agent).unwrap();
        remove_agent(&agent).unwrap();
        assert_eq!(scratch.names(), ["restore.json"], "no temporary file left");
    }

    /// Checks `text` is well-formed XML: tags nest and close, text holds no
    /// raw `<` or bare `&`, and attributes are quoted. Returns the text of
    /// every `<string>` element, entities read back.
    fn strings_of_well_formed(text: &str) -> Vec<String> {
        let body = text
            .strip_prefix("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n")
            .expect("the XML declaration and the plist doctype");
        let mut open: Vec<&str> = Vec::new();
        let mut strings = Vec::new();
        let mut rest = body;
        while let Some(at) = rest.find('<') {
            let content = &rest[..at];
            assert!(!content.contains('>'), "raw > in {content:?}");
            let read = unescape(content);
            if open.last() == Some(&"string") {
                strings.push(read);
            }
            let end = rest[at..].find('>').expect("a tag closes") + at;
            let tag = &rest[at + 1..end];
            if let Some(name) = tag.strip_prefix('/') {
                assert_eq!(open.pop(), Some(name), "</{name}> closes what opened last");
            } else if !tag.ends_with('/') {
                let name = tag.split(' ').next().unwrap();
                for attribute in tag.split(' ').skip(1) {
                    let (_, value) = attribute.split_once('=').expect("name=value");
                    assert!(
                        value.starts_with('"') && value.ends_with('"'),
                        "{attribute}"
                    );
                }
                open.push(name);
            }
            rest = &rest[end + 1..];
        }
        assert!(open.is_empty(), "left open: {open:?}");
        assert_eq!(rest.trim(), "");
        strings
    }

    fn unescape(text: &str) -> String {
        let mut out = String::new();
        let mut rest = text;
        while let Some(at) = rest.find('&') {
            out.push_str(&rest[..at]);
            let end = rest[at..].find(';').expect("an entity ends") + at;
            out.push(match &rest[at + 1..end] {
                "amp" => '&',
                "lt" => '<',
                "gt" => '>',
                "quot" => '"',
                "apos" => '\'',
                other => panic!("unknown entity &{other};"),
            });
            rest = &rest[end + 1..];
        }
        assert!(!rest.contains('<'));
        out + rest
    }

    #[test]
    fn the_launch_agent_runs_this_binary_by_its_absolute_path_once_at_login() {
        let program = Path::new("/Users/u/R&D <tools>/bin/ramster");
        let state = Path::new("/Users/u/.local/state/ramster/restore.json");
        let log = Path::new("/Users/u/.local/state/ramster/restore.log");
        let text = plist(program, state, log);
        assert_eq!(
            strings_of_well_formed(&text),
            [
                "ramster.restore",
                "/Users/u/R&D <tools>/bin/ramster",
                "restore",
                "--state",
                "/Users/u/.local/state/ramster/restore.json",
                "Aqua",
                "/Users/u/.local/state/ramster/restore.log",
                "/Users/u/.local/state/ramster/restore.log",
            ]
        );
        assert!(text.contains("<key>RunAtLoad</key>\n\t<true/>"), "{text}");
        assert!(!text.contains("KeepAlive"), "once, not kept alive");
        assert_eq!(
            agent_path(Path::new("/Users/u/Library/LaunchAgents")),
            Path::new("/Users/u/Library/LaunchAgents/ramster.restore.plist")
        );
    }

    #[test]
    fn restore_takes_dry_run_cancel_and_a_state_file() {
        assert_eq!(
            Args::parse(&["--dry-run", "--state", "/t/s.json"]),
            Ok(Args {
                dry_run: true,
                cancel: false,
                state: Some("/t/s.json".into()),
            })
        );
        assert_eq!(
            Args::parse(&["--cancel", "--dry-run"]),
            Ok(Args {
                dry_run: true,
                cancel: true,
                state: None,
            })
        );
        assert_eq!(
            Args::parse(&[]),
            Ok(Args {
                dry_run: false,
                cancel: false,
                state: None,
            })
        );
        for bad in [&["--state"][..], &["--now"], &["now"]] {
            assert!(Args::parse(bad).is_err(), "{bad:?}");
        }
    }
}
