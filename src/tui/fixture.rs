//! A synthetic machine for the TUI tests, grouped by the real `inventory::build`.

use std::collections::{BTreeMap, HashMap};

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::Size;

use crate::inventory;
use crate::model::{
    AgentMeta, AgentStatus, Bytes, Host, Inventory, ItemId, ItemKey, OwnProc, Pid, Proc, ProcKey,
    Snapshot, StartTime,
};
use crate::rules::{Pin, Rules};

use super::state::{CHROME, Event, State};

pub const NOW: u64 = 2_000_000_000;
pub const DAY: u64 = 86_400;
pub const MB: u64 = 1 << 20;
/// The TUI itself, inside the agent session 103.
pub const ME: i32 = 106;

pub struct Spec {
    pub pid: i32,
    pub ppid: i32,
    pub path: &'static str,
    pub args: &'static [&'static str],
    pub tty: Option<&'static str>,
    pub cwd: Option<&'static str>,
    pub ports: &'static [u16],
    pub mb: u64,
}

const fn spec(
    pid: i32,
    ppid: i32,
    path: &'static str,
    args: &'static [&'static str],
    mb: u64,
) -> Spec {
    Spec {
        pid,
        ppid,
        path,
        args,
        tty: None,
        cwd: None,
        ports: &[],
        mb,
    }
}

fn ours(s: Spec) -> Proc {
    Proc {
        pid: Pid(s.pid),
        ppid: Pid(s.ppid),
        uid: 501,
        comm: s.path.rsplit('/').next().unwrap().into(),
        path: Some(s.path.into()),
        own: Some(OwnProc {
            start: start(s.pid),
            tty: s.tty.map(Into::into),
            args: s.args.iter().map(|a| a.to_string()).collect(),
            cwd: s.cwd.map(Into::into),
            footprint: Bytes(s.mb * MB),
            cpu_time_ns: 0,
            listen_ports: s.ports.to_vec(),
        }),
    }
}

pub fn start(pid: i32) -> StartTime {
    StartTime(NOW - 3 * DAY - pid as u64)
}

pub fn tree(pid: i32) -> ItemId {
    ItemId::Tree(ProcKey {
        pid: Pid(pid),
        start: start(pid),
    })
}

/// Two agent sessions (103 holds this TUI), a dev server with a child, a
/// Gradle daemon, a large and a small other process, two apps (one small)
/// and two system groups (one small).
pub fn procs() -> Vec<Proc> {
    vec![
        Proc {
            pid: Pid(1),
            ppid: Pid(0),
            uid: 0,
            comm: "launchd".into(),
            path: Some("/sbin/launchd".into()),
            own: None,
        },
        ours(spec(
            100,
            1,
            "/Applications/Term.app/Contents/MacOS/Term",
            &["Term"],
            120,
        )),
        ours(Spec {
            tty: Some("ttys001"),
            ..spec(102, 100, "/bin/zsh", &["-zsh"], 5)
        }),
        ours(Spec {
            tty: Some("ttys001"),
            cwd: Some("/home/u/proj"),
            ..spec(103, 102, "/home/u/.local/bin/claude", &["claude"], 700)
        }),
        ours(spec(
            105,
            103,
            "/bin/zsh",
            &["/bin/zsh", "-c", "ramster"],
            5,
        )),
        ours(spec(ME, 105, "/home/u/bin/ramster", &["ramster"], 15)),
        ours(Spec {
            tty: Some("ttys002"),
            ..spec(301, 100, "/bin/zsh", &["-zsh"], 5)
        }),
        ours(Spec {
            tty: Some("ttys002"),
            cwd: Some("/home/u/billing"),
            ..spec(300, 301, "/home/u/.local/bin/claude", &["claude"], 1000)
        }),
        ours(Spec {
            cwd: Some("/home/u/web"),
            ports: &[3000],
            ..spec(
                200,
                1,
                "/usr/local/bin/node",
                &["node", "/home/u/web/server.js"],
                300,
            )
        }),
        ours(spec(
            201,
            200,
            "/home/u/web/node_modules/esbuild",
            &["esbuild"],
            50,
        )),
        ours(Spec {
            cwd: Some("/home/u/.gradle/daemon/8.8"),
            ..spec(
                400,
                1,
                "/opt/jdk/bin/java",
                &[
                    "java",
                    "-cp",
                    "gradle.jar",
                    "org.gradle.launcher.daemon.bootstrap.GradleDaemon",
                    "8.8",
                ],
                600,
            )
        }),
        ours(spec(
            450,
            1,
            "/usr/bin/python3",
            &["python3", "-c", "sleep()  # tagged-sleeper"],
            8,
        )),
        ours(spec(
            460,
            1,
            "/home/u/bin/worker",
            &["/home/u/bin/worker", "--queue", "mail"],
            70,
        )),
        ours(spec(
            500,
            1,
            "/Applications/Chat.app/Contents/MacOS/Chat",
            &["Chat"],
            400,
        )),
        ours(spec(
            501,
            500,
            "/Applications/Chat.app/Contents/Frameworks/Chat Helper.app/Contents/MacOS/Chat Helper",
            &["Chat Helper"],
            250,
        )),
        ours(spec(
            510,
            1,
            "/Applications/Notes.app/Contents/MacOS/Notes",
            &["Notes"],
            10,
        )),
        ours(spec(
            600,
            1,
            "/usr/libexec/smallagent",
            &["/usr/libexec/smallagent"],
            20,
        )),
        ours(spec(
            610,
            1,
            "/System/Library/bigagent",
            &["/System/Library/bigagent"],
            80,
        )),
    ]
}

pub fn snapshot(procs: Vec<Proc>) -> Snapshot {
    Snapshot {
        taken_at_ms: NOW * 1000,
        home: "/home/u".into(),
        me: Pid(ME),
        procs: procs.into_iter().map(|p| (p.pid, p)).collect(),
        host: Host {
            ram: Bytes(24 << 30),
            wired: Bytes(8 << 30),
            compressed: Bytes(0),
            free: Bytes(2 << 30),
            swap_used: Bytes(0),
            swap_total: Bytes(0),
            boot_time: NOW - 10 * DAY,
            gpu_alloc: None,
        },
        zones: Vec::new(),
    }
}

pub fn listing(procs: Vec<Proc>) -> (Snapshot, Inventory) {
    let snapshot = snapshot(procs);
    let agents = HashMap::from([(
        Pid(300),
        AgentMeta {
            status: Some(AgentStatus::Idle),
            last_message_at: Some(NOW - 4 * DAY),
            title: Some("Refactor billing".into()),
            ..AgentMeta::default()
        },
    )]);
    let inventory = inventory::build(&snapshot, None, &agents);
    (snapshot, inventory)
}

/// Rules no threshold of which matches anything, with these pins.
pub fn rules(pins: &[(&ItemKey, Pin)]) -> Rules {
    Rules {
        daemon_max_cpu_pct: 0.0,
        dev_server_min_age_hours: u32::MAX,
        agent_idle_days: u32::MAX,
        messenger_min_gb: f64::INFINITY,
        messengers: Vec::new(),
        pins: pins
            .iter()
            .map(|&(key, pin)| (key.clone(), pin))
            .collect::<BTreeMap<_, _>>(),
    }
}

/// The key `inventory` gives the dev server 200.
pub fn server_key() -> ItemKey {
    ItemKey::Dev {
        folder: "~/web".into(),
        command: "server.js".into(),
    }
}

/// A terminal 100 columns wide and `rows` lines tall.
pub fn size(rows: u16) -> Size {
    Size::new(100, rows)
}

/// The machine on a terminal `rows` lines tall, under `rules(&[])`.
pub fn state(rows: u16) -> State {
    let (snapshot, inventory) = listing(procs());
    State::new(snapshot, inventory, rules(&[]), size(rows))
}

pub fn tall() -> State {
    state(CHROME + 40)
}

pub fn key(code: KeyCode) -> Event {
    Event::Key(KeyEvent::new(code, KeyModifiers::NONE))
}

pub fn chars(text: &str) -> Vec<Event> {
    text.chars().map(|c| key(KeyCode::Char(c))).collect()
}
