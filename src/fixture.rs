//! The one machine the tests run on, and the builder that adds to it.
//!
//! Every start time here lies in 2033, so no key the tests make names a
//! running process: `act::execute`, `sys::signal` and `sys::quit_app` on
//! one reach nothing.

use std::collections::HashMap;

use crate::inventory::{Tree, build};
use crate::model::{
    Action, AgentMeta, AgentStatus, App, Bytes, CmuxTab, Dev, DevKey, Host, Inventory, Item,
    ItemId, ItemKey, OwnProc, Pid, Proc, ProcKey, ProcTree, Session, Snapshot, StartTime, What,
};
use crate::title::basename;
use crate::units::{DAY, GIB, MB};

/// The tests' clock, in 2033.
pub const NOW: u64 = 2_000_000_000;
/// The `ramster` the tests run as, inside the agent session 103.
pub const ME: i32 = 106;

/// A process for the machine: `spec` makes one of ours, the setters change
/// it, and `Proc::from` builds it.
pub struct Spec {
    pid: i32,
    ppid: i32,
    uid: u32,
    comm: &'static str,
    path: Option<&'static str>,
    args: &'static [&'static str],
    tty: Option<&'static str>,
    cwd: Option<&'static str>,
    ports: &'static [u16],
    mb: u64,
    /// Whether what `OwnProc` holds can be read: ours and not a zombie.
    readable: bool,
    /// The cmux tab's surface and workspace.
    cmux: Option<(&'static str, &'static str)>,
    /// The launchd job's label.
    launchd: Option<&'static str>,
}

/// A process of ours started at `start(pid)`, 10M, with no tty, folder or
/// port. Its `comm` is the last part of `path`.
pub fn spec(pid: i32, ppid: i32, path: &'static str, args: &'static [&'static str]) -> Spec {
    Spec {
        pid,
        ppid,
        uid: 501,
        comm: basename(path),
        path: Some(path),
        args,
        tty: None,
        cwd: None,
        ports: &[],
        mb: 10,
        readable: true,
        cmux: None,
        launchd: None,
    }
}

impl Spec {
    pub fn tty(self, tty: &'static str) -> Self {
        Spec {
            tty: Some(tty),
            ..self
        }
    }

    pub fn cwd(self, cwd: &'static str) -> Self {
        Spec {
            cwd: Some(cwd),
            ..self
        }
    }

    pub fn ports(self, ports: &'static [u16]) -> Self {
        Spec { ports, ..self }
    }

    pub fn mb(self, mb: u64) -> Self {
        Spec { mb, ..self }
    }

    pub fn comm(self, comm: &'static str) -> Self {
        Spec { comm, ..self }
    }

    /// Started in the cmux tab `surface` of the workspace `workspace`.
    pub fn cmux(self, surface: &'static str, workspace: &'static str) -> Self {
        Spec {
            cmux: Some((surface, workspace)),
            ..self
        }
    }

    /// Started by launchd as the job `label`.
    pub fn launchd(self, label: &'static str) -> Self {
        Spec {
            launchd: Some(label),
            ..self
        }
    }

    /// No executable path, as when the binary was replaced on disk.
    pub fn no_path(self) -> Self {
        Spec { path: None, ..self }
    }

    /// Another user's, so nothing in `OwnProc` can be read.
    pub fn theirs(self) -> Self {
        Spec {
            uid: 0,
            readable: false,
            ..self
        }
    }

    /// A zombie of ours, so nothing in `OwnProc` can be read.
    pub fn zombie(self) -> Self {
        Spec {
            readable: false,
            ..self
        }
    }
}

impl From<Spec> for Proc {
    fn from(s: Spec) -> Proc {
        Proc {
            pid: Pid(s.pid),
            ppid: Pid(s.ppid),
            uid: s.uid,
            comm: s.comm.into(),
            path: s.path.map(Into::into),
            own: s.readable.then(|| OwnProc {
                start: start(s.pid),
                tty: s.tty.map(Into::into),
                args: s.args.iter().map(|a| a.to_string()).collect(),
                cwd: s.cwd.map(Into::into),
                footprint: Bytes(s.mb * MB),
                cpu_time_ns: 0,
                listen_ports: s.ports.to_vec(),
                cmux: s.cmux.map(|(surface, workspace)| CmuxTab {
                    surface: surface.into(),
                    workspace: workspace.into(),
                }),
                launchd: s.launchd.map(Into::into),
            }),
        }
    }
}

/// Three days before `NOW`, a second earlier for each pid.
pub fn start(pid: i32) -> StartTime {
    StartTime(NOW - 3 * DAY - pid as u64)
}

pub fn key(pid: i32) -> ProcKey {
    ProcKey {
        pid: Pid(pid),
        start: start(pid),
    }
}

pub fn tree(pid: i32) -> ItemId {
    ItemId::Tree(key(pid))
}

/// Two agent sessions (103 holds `ME`), a dev server with a child, a
/// Gradle daemon, a large and a small other process, two apps (one small)
/// and two system groups (one small).
pub fn procs() -> Vec<Proc> {
    [
        spec(1, 0, "/sbin/launchd", &[]).theirs(),
        spec(
            100,
            1,
            "/Applications/Term.app/Contents/MacOS/Term",
            &["Term"],
        )
        .mb(120),
        spec(102, 100, "/bin/zsh", &["-zsh"]).tty("ttys001").mb(5),
        spec(103, 102, "/home/u/.local/bin/claude", &["claude"])
            .tty("ttys001")
            .cwd("/home/u/proj")
            .mb(700),
        spec(105, 103, "/bin/zsh", &["/bin/zsh", "-c", "ramster"]).mb(5),
        spec(ME, 105, "/home/u/bin/ramster", &["ramster"]).mb(15),
        spec(301, 100, "/bin/zsh", &["-zsh"]).tty("ttys002").mb(5),
        spec(300, 301, "/home/u/.local/bin/claude", &["claude"])
            .tty("ttys002")
            .cwd("/home/u/billing")
            .mb(1000),
        spec(
            200,
            1,
            "/usr/local/bin/node",
            &["node", "/home/u/web/server.js"],
        )
        .cwd("/home/u/web")
        .ports(&[3000])
        .mb(300),
        spec(201, 200, "/home/u/web/node_modules/esbuild", &["esbuild"]).mb(50),
        spec(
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
        )
        .cwd("/home/u/.gradle/daemon/8.8")
        .mb(600),
        spec(
            450,
            1,
            "/usr/bin/python3",
            &["python3", "-c", "sleep()  # tagged-sleeper"],
        )
        .mb(8),
        spec(
            460,
            1,
            "/home/u/bin/worker",
            &["/home/u/bin/worker", "--queue", "mail"],
        )
        .mb(70),
        spec(
            500,
            1,
            "/Applications/Chat.app/Contents/MacOS/Chat",
            &["Chat"],
        )
        .mb(400),
        spec(
            501,
            500,
            "/Applications/Chat.app/Contents/Frameworks/Chat Helper.app/Contents/MacOS/Chat Helper",
            &["Chat Helper"],
        )
        .mb(250),
        spec(
            510,
            1,
            "/Applications/Notes.app/Contents/MacOS/Notes",
            &["Notes"],
        ),
        spec(
            600,
            1,
            "/usr/libexec/smallagent",
            &["/usr/libexec/smallagent"],
        )
        .mb(20),
        spec(
            610,
            1,
            "/System/Library/bigagent",
            &["/System/Library/bigagent"],
        )
        .mb(80),
    ]
    .map(Proc::from)
    .into()
}

/// `procs` on a 24G machine taken at `NOW`, booted ten days before.
pub fn snapshot(procs: Vec<Proc>) -> Snapshot {
    Snapshot {
        taken_at_ms: NOW * 1000,
        home: "/home/u".into(),
        me: Pid(ME),
        procs: procs.into_iter().map(|p| (p.pid, p)).collect(),
        host: Host {
            ram: Bytes(24 * GIB),
            wired: Bytes(8 * GIB),
            compressed: Bytes(0),
            free: Bytes(2 * GIB),
            swap_used: Bytes(0),
            swap_total: Bytes(0),
            boot_time: NOW - 10 * DAY,
            gpu_alloc: None,
        },
        zones: Vec::new(),
    }
}

/// The snapshot of `procs` and its inventory, where the session 300 is
/// idle and titled.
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
    let inventory = build(&Tree::new(&snapshot), None, &agents);
    (snapshot, inventory)
}

/// The inventory of `snapshot` with nothing known of its agents.
pub fn inventory(snapshot: &Snapshot) -> Inventory {
    build(&Tree::new(snapshot), None, &HashMap::new())
}

/// The key `inventory` gives the dev server 200.
pub fn server_key() -> ItemKey {
    ItemKey::Dev(DevKey {
        folder: "~/web".into(),
        command: "server.js".into(),
    })
}

/// An item that is `what` and nothing more: no title, members or
/// measures, unprotected, and preselected to keep.
pub fn item(what: What) -> Item {
    Item {
        title: String::new(),
        footprint: Bytes(0),
        members: Vec::new(),
        age_secs: 0,
        cpu_pct: None,
        ports: Vec::new(),
        protected: None,
        preselected: Action::Keep,
        what,
    }
}

/// The tree rooted at `root`, with no host, terminal, folder or launchd
/// job known.
pub fn root(root: ProcKey) -> ProcTree {
    ProcTree {
        root,
        host: String::new(),
        tty: None,
        cwd: None,
        launchd_job: None,
    }
}

/// The session `item` is; any other kind fails the test.
pub fn as_session(item: &Item) -> &Session {
    match &item.what {
        What::AgentSession(session) => session,
        _ => panic!("{} is not a session", item.id()),
    }
}

/// The app `item` is; any other kind fails the test.
pub fn as_app(item: &Item) -> &App {
    match &item.what {
        What::App(app) => app,
        _ => panic!("{} is not an app", item.id()),
    }
}

/// The process tree `item` is; an app or a group fails the test.
pub fn tree_mut(item: &mut Item) -> &mut ProcTree {
    match &mut item.what {
        What::AgentSession(Session { tree, .. })
        | What::DevServer(Dev { tree, .. })
        | What::Daemon(Dev { tree, .. })
        | What::Other(Dev { tree, .. }) => tree,
        What::App(_) | What::System(_) => panic!("not a process tree"),
    }
}
