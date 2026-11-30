use std::collections::HashMap;
use std::fmt;
use std::iter::Sum;
use std::ops::Add;
use std::path::PathBuf;
use std::str::FromStr;

use serde::ser::SerializeMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::units::{GIB, MB};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(transparent)]
pub struct Pid(pub i32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
#[serde(transparent)]
pub struct StartTime(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
pub struct ProcKey {
    pub pid: Pid,
    pub start: StartTime,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Bytes(pub u64);

impl Bytes {
    pub fn gib(self) -> f64 {
        self.0 as f64 / GIB as f64
    }

    pub fn mb(self) -> f64 {
        self.0 as f64 / MB as f64
    }

    pub const fn saturating_sub(self, other: Bytes) -> Bytes {
        Bytes(self.0.saturating_sub(other.0))
    }
}

impl Add for Bytes {
    type Output = Bytes;

    fn add(self, other: Bytes) -> Bytes {
        Bytes(self.0 + other.0)
    }
}

impl Sum for Bytes {
    fn sum<I: Iterator<Item = Bytes>>(sizes: I) -> Bytes {
        Bytes(sizes.map(|b| b.0).sum())
    }
}

/// `1.5G` from a GiB up, `350M` below: the size the CLI and the TUI print.
/// A width pads it.
impl fmt::Display for Bytes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = if self.0 >= GIB {
            format!("{:.1}G", self.gib())
        } else {
            format!("{:.0}M", self.mb())
        };
        f.pad(&text)
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Proc {
    pub pid: Pid,
    pub ppid: Pid,
    pub uid: u32,
    pub comm: String,
    pub path: Option<PathBuf>,
    /// `Some` only when the process belongs to this uid and is not a zombie.
    pub own: Option<OwnProc>,
}

#[derive(Clone, Debug, Serialize)]
pub struct OwnProc {
    pub start: StartTime,
    pub tty: Option<String>,
    pub args: Vec<String>,
    pub cwd: Option<PathBuf>,
    pub footprint: Bytes,
    pub cpu_time_ns: u64,
    pub listen_ports: Vec<u16>,
    /// The cmux tab the process was started in, if any.
    pub cmux: Option<CmuxTab>,
    /// The label of the launchd job the process runs in, from the
    /// `XPC_SERVICE_NAME` launchd puts in a job's environment. `None` for
    /// what an app or a terminal started, and when the environment cannot be
    /// read.
    pub launchd: Option<String>,
}

/// A cmux terminal tab: the `CMUX_SURFACE_ID` and `CMUX_WORKSPACE_ID` cmux
/// puts in the environment of what it runs, read from the environment the
/// process started with. With `XPC_SERVICE_NAME`, the only variables ramster
/// reads from there.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CmuxTab {
    pub surface: String,
    pub workspace: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct Host {
    pub ram: Bytes,
    pub wired: Bytes,
    pub compressed: Bytes,
    pub free: Bytes,
    pub swap_used: Bytes,
    pub swap_total: Bytes,
    pub boot_time: u64,
    pub gpu_alloc: Option<Bytes>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Zone {
    pub name: String,
    pub elem_size: u64,
    pub in_use: u64,
}

#[derive(Clone, Debug, Serialize)]
pub struct Snapshot {
    pub taken_at_ms: u64,
    pub home: PathBuf,
    pub me: Pid,
    #[serde(serialize_with = "procs_by_pid::serialize")]
    pub procs: HashMap<Pid, Proc>,
    pub host: Host,
    pub zones: Vec<Zone>,
}

mod procs_by_pid {
    use std::collections::HashMap;

    use serde::{Serialize, Serializer};

    use super::{Pid, Proc};

    pub fn serialize<S: Serializer>(procs: &HashMap<Pid, Proc>, s: S) -> Result<S::Ok, S::Error> {
        let mut list: Vec<&Proc> = procs.values().collect();
        list.sort_by_key(|p| p.pid);
        list.serialize(s)
    }

    #[cfg(test)]
    mod tests {
        use crate::fixture::{ME, procs, snapshot};
        use crate::units::GIB;

        #[test]
        fn procs_are_a_pid_sorted_array() {
            let json = serde_json::to_value(snapshot(procs())).unwrap();
            let pids: Vec<i64> = json["procs"]
                .as_array()
                .unwrap()
                .iter()
                .map(|p| p["pid"].as_i64().unwrap())
                .collect();
            let mut sorted: Vec<i64> = procs().iter().map(|p| p.pid.0.into()).collect();
            sorted.sort();
            assert_eq!(pids, sorted);
            assert_eq!(json["me"], ME);
            assert_eq!(json["host"]["ram"], 24 * GIB);
        }
    }
}

/// Declared in display order: `list` sorts and sections by it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    AgentSession,
    DevServer,
    Daemon,
    Other,
    App,
    System,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Keep,
    Kill,
    Hibernate,
    Close,
    Restart,
    Quit,
}

impl Action {
    /// Every action, in declaration order.
    pub const ALL: [Action; 6] = [
        Action::Keep,
        Action::Kill,
        Action::Hibernate,
        Action::Close,
        Action::Restart,
        Action::Quit,
    ];
}

/// A new kind or action fails these matches until `Kind::ALL` or
/// `Action::ALL` lists it too.
const _: fn(Kind, Action) = |kind, action| {
    match kind {
        Kind::AgentSession
        | Kind::DevServer
        | Kind::Daemon
        | Kind::Other
        | Kind::App
        | Kind::System => {}
    }
    match action {
        Action::Keep
        | Action::Kill
        | Action::Hibernate
        | Action::Close
        | Action::Restart
        | Action::Quit => {}
    }
};

/// The snake_case name, the same text `apply` takes and `--json` prints.
impl fmt::Display for Action {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.serialize(f)
    }
}

impl Kind {
    /// Every kind, in declaration order.
    pub const ALL: [Kind; 6] = [
        Kind::AgentSession,
        Kind::DevServer,
        Kind::Daemon,
        Kind::Other,
        Kind::App,
        Kind::System,
    ];

    pub const fn actions(self) -> &'static [Action] {
        match self {
            Kind::AgentSession => &[Action::Keep, Action::Hibernate, Action::Close],
            Kind::Daemon | Kind::DevServer | Kind::Other => &[Action::Keep, Action::Kill],
            Kind::App => &[Action::Keep, Action::Restart, Action::Quit],
            Kind::System => &[Action::Keep],
        }
    }
}

/// The text form (`tree:<pid>@<start>`, `app:<bundle>`, `group:<name>`) is what
/// `list` prints and `apply` takes.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum ItemId {
    Tree(ProcKey),
    /// The bundle's name, or its path when another running bundle has the same name.
    App(String),
    Group(String),
}

impl fmt::Display for ItemId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ItemId::Tree(key) => write!(f, "tree:{}@{}", key.pid.0, key.start.0),
            ItemId::App(bundle) => write!(f, "app:{bundle}"),
            ItemId::Group(name) => write!(f, "group:{name}"),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct BadItemId(String);

impl fmt::Display for BadItemId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{:?} is not an item id (tree:<pid>@<start>, app:<bundle>, group:<name>)",
            self.0
        )
    }
}

impl std::error::Error for BadItemId {}

impl FromStr for ItemId {
    type Err = BadItemId;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let bad = || BadItemId(text.to_owned());
        let (scheme, rest) = text
            .split_once(':')
            .filter(|(_, rest)| !rest.is_empty())
            .ok_or_else(bad)?;
        match scheme {
            "tree" => {
                let (pid, start) = rest.split_once('@').ok_or_else(bad)?;
                // kill(2) reads a pid of 0 or below as a process group or every process.
                let pid = pid.parse().ok().filter(|&pid: &i32| pid > 0);
                Ok(ItemId::Tree(ProcKey {
                    pid: Pid(pid.ok_or_else(bad)?),
                    start: StartTime(start.parse().map_err(|_| bad())?),
                }))
            }
            "app" => Ok(ItemId::App(rest.to_owned())),
            "group" => Ok(ItemId::Group(rest.to_owned())),
            _ => Err(bad()),
        }
    }
}

impl Serialize for ItemId {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for ItemId {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        String::deserialize(d)?
            .parse()
            .map_err(serde::de::Error::custom)
    }
}

/// What an item is across restarts, for the keep and clean lists: no pid,
/// start time or age. The text form (`app:<id>`, `session:<id>`,
/// `dev:<folder>::<command>`) is what `list --json` prints and the rules
/// file holds.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ItemKey {
    /// The same text as the app's `ItemId::App`.
    App(String),
    /// An agent session's session id.
    Session(String),
    Dev(DevKey),
}

/// A dev process tree across restarts: its working folder with home as
/// `~`, then the program and arguments `title::dev_command` names it by.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DevKey {
    pub folder: String,
    pub command: String,
}

impl DevKey {
    /// `None` when either part is empty, or when the folder holds `::` and
    /// so would not read back as itself.
    pub fn new(folder: String, command: String) -> Option<Self> {
        (!folder.is_empty() && !folder.contains("::") && !command.is_empty())
            .then_some(DevKey { folder, command })
    }
}

impl fmt::Display for ItemKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ItemKey::App(id) => write!(f, "app:{id}"),
            ItemKey::Session(id) => write!(f, "session:{id}"),
            ItemKey::Dev(DevKey { folder, command }) => write!(f, "dev:{folder}::{command}"),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct BadItemKey(String);

impl fmt::Display for BadItemKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{:?} is not an item key (app:<name>, session:<id>, dev:<folder>::<command>)",
            self.0
        )
    }
}

impl std::error::Error for BadItemKey {}

/// A dev key's folder ends at its first `::`; the command may hold more.
impl FromStr for ItemKey {
    type Err = BadItemKey;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let bad = || BadItemKey(text.to_owned());
        let (scheme, rest) = text
            .split_once(':')
            .filter(|(_, rest)| !rest.is_empty())
            .ok_or_else(bad)?;
        match scheme {
            "app" => Ok(ItemKey::App(rest.to_owned())),
            "session" => Ok(ItemKey::Session(rest.to_owned())),
            "dev" => {
                let (folder, command) = rest.split_once("::").ok_or_else(bad)?;
                let key = DevKey::new(folder.to_owned(), command.to_owned());
                key.map(ItemKey::Dev).ok_or_else(bad)
            }
            _ => Err(bad()),
        }
    }
}

impl Serialize for ItemKey {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for ItemKey {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        String::deserialize(d)?
            .parse()
            .map_err(serde::de::Error::custom)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Protected {
    CurrentSession,
    NotOurs,
}

/// What Claude Code records about a running session. Times are epoch seconds.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct AgentMeta {
    pub session_id: Option<String>,
    pub status: Option<AgentStatus>,
    pub status_since: Option<u64>,
    pub last_message_at: Option<u64>,
    pub title: Option<String>,
}

/// A session's status, read once from the text Claude Code records.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AgentStatus {
    Busy,
    Idle,
    /// A status this version does not know, kept as Claude Code wrote it.
    Other(String),
}

impl From<String> for AgentStatus {
    fn from(text: String) -> Self {
        match text.as_str() {
            "busy" => AgentStatus::Busy,
            "idle" => AgentStatus::Idle,
            _ => AgentStatus::Other(text),
        }
    }
}

/// The text Claude Code records, which `list --json` prints.
impl fmt::Display for AgentStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            AgentStatus::Busy => "busy",
            AgentStatus::Idle => "idle",
            AgentStatus::Other(text) => text,
        })
    }
}

impl Serialize for AgentStatus {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

/// What every item has, and in `what` what only its kind has: its kind, id
/// and key follow from that.
#[derive(Clone, Debug)]
pub struct Item {
    pub title: String,
    pub footprint: Bytes,
    pub members: Vec<ProcKey>,
    pub age_secs: u64,
    /// `None` unless a member ran in both snapshots the inventory compared.
    pub cpu_pct: Option<f32>,
    pub ports: Vec<u16>,
    pub protected: Option<Protected>,
    pub preselected: Action,
    pub what: What,
}

/// One variant per `Kind`, holding what only that kind has.
#[derive(Clone, Debug)]
pub enum What {
    AgentSession(Session),
    DevServer(Dev),
    Daemon(Dev),
    Other(Dev),
    App(App),
    /// What is left outside every tree and app, grouped by this name.
    System(String),
}

/// A process tree's root, which sessions and dev processes are known by.
#[derive(Clone, Debug)]
pub struct ProcTree {
    pub root: ProcKey,
    /// The terminal app, tmux, or launchd that holds the tree.
    pub host: String,
    pub tty: Option<String>,
    pub cwd: Option<PathBuf>,
    /// The label of the launchd job the root runs in. launchd starts it and
    /// stops it, so no threshold cleans it up and a reboot does not start
    /// it again.
    pub launchd_job: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Session {
    pub tree: ProcTree,
    /// `None` for a Codex session, and a Claude one Claude Code records
    /// nothing of.
    pub agent: Option<AgentMeta>,
    pub idle_secs: Option<u64>,
    /// The cmux tab it runs in; `None` outside cmux.
    pub cmux: Option<CmuxTab>,
}

#[derive(Clone, Debug)]
pub struct Dev {
    pub tree: ProcTree,
    /// `None` when its working folder or command is unknown.
    pub key: Option<DevKey>,
}

/// What quitting and reopening an app needs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct App {
    /// The bundle's name, or its path when another running bundle has the
    /// same name: the text of the item's id and key.
    #[serde(skip)]
    pub id: String,
    /// The outermost `.app` folder the item's processes run from.
    pub bundle: PathBuf,
    /// The member running from directly inside `<bundle>/Contents/MacOS/`,
    /// the one quitting asks. `None` when only nested helpers or extensions
    /// run, such as the widget of a closed app.
    pub main: Option<ProcKey>,
}

impl Item {
    pub const fn kind(&self) -> Kind {
        match self.what {
            What::AgentSession(_) => Kind::AgentSession,
            What::DevServer(_) => Kind::DevServer,
            What::Daemon(_) => Kind::Daemon,
            What::Other(_) => Kind::Other,
            What::App(_) => Kind::App,
            What::System(_) => Kind::System,
        }
    }

    pub fn id(&self) -> ItemId {
        match &self.what {
            What::App(app) => ItemId::App(app.id.clone()),
            What::System(name) => ItemId::Group(name.clone()),
            What::AgentSession(Session { tree, .. })
            | What::DevServer(Dev { tree, .. })
            | What::Daemon(Dev { tree, .. })
            | What::Other(Dev { tree, .. }) => ItemId::Tree(tree.root),
        }
    }

    /// `None` for a system group, and for a session or dev tree whose
    /// session id, folder or command is unknown.
    pub fn key(&self) -> Option<ItemKey> {
        match &self.what {
            What::AgentSession(session) => {
                let id = session.agent.as_ref()?.session_id.as_ref();
                id.filter(|id| !id.is_empty())
                    .cloned()
                    .map(ItemKey::Session)
            }
            What::DevServer(dev) | What::Daemon(dev) | What::Other(dev) => {
                dev.key.clone().map(ItemKey::Dev)
            }
            What::App(app) => Some(ItemKey::App(app.id.clone())),
            What::System(_) => None,
        }
    }

    /// `None` for an app or a system group.
    pub fn tree(&self) -> Option<&ProcTree> {
        match &self.what {
            What::AgentSession(Session { tree, .. })
            | What::DevServer(Dev { tree, .. })
            | What::Daemon(Dev { tree, .. })
            | What::Other(Dev { tree, .. }) => Some(tree),
            What::App(_) | What::System(_) => None,
        }
    }
}

/// One flat object, `kind` beside what every item has, as before `what`
/// held part of it: a field of another kind is left out, while one of its
/// kind with no value is `null`.
impl Serialize for Item {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let tree = self.tree();
        let session = match &self.what {
            What::AgentSession(session) => Some(session),
            _ => None,
        };
        let mut map = s.serialize_map(None)?;
        map.serialize_entry("id", &self.id())?;
        if !matches!(self.what, What::System(_)) {
            map.serialize_entry("key", &self.key())?;
        }
        map.serialize_entry("kind", &self.kind())?;
        map.serialize_entry("title", &self.title)?;
        map.serialize_entry("footprint", &self.footprint)?;
        map.serialize_entry("members", &self.members)?;
        if let Some(tree) = tree {
            map.serialize_entry("host", &tree.host)?;
            map.serialize_entry("tty", &tree.tty)?;
        }
        map.serialize_entry("age_secs", &self.age_secs)?;
        if let Some(session) = session {
            map.serialize_entry("idle_secs", &session.idle_secs)?;
        }
        map.serialize_entry("cpu_pct", &self.cpu_pct)?;
        map.serialize_entry("ports", &self.ports)?;
        if let Some(tree) = tree {
            map.serialize_entry("cwd", &tree.cwd)?;
        }
        map.serialize_entry("protected", &self.protected)?;
        map.serialize_entry("preselected", &self.preselected)?;
        if let Some(session) = session {
            map.serialize_entry("agent", &session.agent)?;
        }
        if let What::App(app) = &self.what {
            map.serialize_entry("app", app)?;
        }
        if let Some(session) = session {
            map.serialize_entry("cmux", &session.cmux)?;
        }
        if let Some(tree) = tree {
            map.serialize_entry("launchd_job", &tree.launchd_job)?;
        }
        map.end()
    }
}

/// The summed footprint of `items`.
pub fn total<'a>(items: impl IntoIterator<Item = &'a Item>) -> Bytes {
    items.into_iter().map(|i| i.footprint).sum()
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Leak {
    pub zone: String,
    pub bytes: Bytes,
    pub bytes_per_day: Bytes,
}

/// One line of the history file: what `ramster` measured when it ran. Times
/// are epoch seconds. `leak` through `system` are what holds memory as
/// `held` divides it, and `demand` is their sum.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sample {
    pub at: u64,
    /// When the machine booted, so a reboot shows in the file.
    pub boot: u64,
    pub ram: Bytes,
    pub wired: Bytes,
    pub compressed: Bytes,
    pub swap_used: Bytes,
    pub leak: Bytes,
    pub other_kernel: Bytes,
    pub sessions: Bytes,
    pub dev: Bytes,
    pub apps: Bytes,
    pub system: Bytes,
    pub demand: Bytes,
}

impl Sample {
    /// How long a sample stands for the present, in seconds: `list` and the
    /// TUI record no other while the newest is younger, and the chart draws
    /// none this young, its last column being the present already.
    pub const FRESH: u64 = 60;
}

#[derive(Clone, Debug, Serialize)]
pub struct Inventory {
    pub taken_at: u64,
    pub host: Host,
    pub uptime_secs: u64,
    pub leak: Option<Leak>,
    pub other_users_procs: usize,
    pub items: Vec<Item>,
}

#[cfg(test)]
mod tests {
    use super::{AgentStatus, DevKey, ItemKey};

    #[test]
    fn an_agent_status_prints_the_text_it_was_read_from() {
        for (text, status) in [
            ("busy", AgentStatus::Busy),
            ("idle", AgentStatus::Idle),
            ("waiting", AgentStatus::Other("waiting".into())),
            ("Busy", AgentStatus::Other("Busy".into())),
        ] {
            assert_eq!(AgentStatus::from(text.to_owned()), status, "{text}");
            assert_eq!(serde_json::to_value(&status).unwrap(), text);
        }
    }

    #[test]
    fn item_keys_round_trip_through_text() {
        let dev = |folder: &str, command: &str| {
            ItemKey::Dev(DevKey {
                folder: folder.into(),
                command: command.into(),
            })
        };
        for (text, key) in [
            ("app:Slack", ItemKey::App("Slack".into())),
            (
                "app:/Applications/Foo.app",
                ItemKey::App("/Applications/Foo.app".into()),
            ),
            ("session:4f1c-9a", ItemKey::Session("4f1c-9a".into())),
            ("dev:~/web::next dev", dev("~/web", "next dev")),
            ("dev:~::http.server :9000", dev("~", "http.server :9000")),
            (
                "dev:/srv/api::serve --bind [::]:80",
                dev("/srv/api", "serve --bind [::]:80"),
            ),
        ] {
            assert_eq!(text.parse::<ItemKey>(), Ok(key.clone()), "{text}");
            assert_eq!(key.to_string(), text);
            assert_eq!(serde_json::to_value(&key).unwrap(), text);
            assert_eq!(serde_json::from_value::<ItemKey>(text.into()).unwrap(), key);
        }
        for bad in [
            "",
            "Slack",
            "app:",
            "session:",
            "dev:~/web",
            "dev:::cmd",
            "dev:~/web::",
            "tree:12@345",
            "group:zsh",
        ] {
            assert!(bad.parse::<ItemKey>().is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_dev_key_needs_both_parts_and_a_folder_that_reads_back() {
        assert!(DevKey::new("~/web".into(), "next dev".into()).is_some());
        assert_eq!(DevKey::new("".into(), "next dev".into()), None);
        assert_eq!(DevKey::new("~/web".into(), "".into()), None);
        assert_eq!(
            DevKey::new("~/a::b".into(), "next dev".into()),
            None,
            "would read back as folder ~/a"
        );
    }
}
