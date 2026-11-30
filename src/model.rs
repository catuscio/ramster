use std::collections::HashMap;
use std::fmt;
use std::path::PathBuf;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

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
        use crate::model::{Bytes, Host, Pid, Proc, Snapshot};

        #[test]
        fn procs_are_a_pid_sorted_array() {
            let proc = |pid| Proc {
                pid: Pid(pid),
                ppid: Pid(1),
                uid: 501,
                comm: "x".into(),
                path: None,
                own: None,
            };
            let snap = Snapshot {
                taken_at_ms: 7,
                home: "/home/u".into(),
                me: Pid(42),
                procs: [proc(300), proc(2), proc(41)]
                    .into_iter()
                    .map(|p| (p.pid, p))
                    .collect(),
                host: Host {
                    ram: Bytes(1),
                    wired: Bytes(0),
                    compressed: Bytes(0),
                    free: Bytes(0),
                    swap_used: Bytes(0),
                    swap_total: Bytes(0),
                    boot_time: 0,
                    gpu_alloc: None,
                },
                zones: Vec::new(),
            };
            let json = serde_json::to_value(&snap).unwrap();
            let pids: Vec<i64> = json["procs"]
                .as_array()
                .unwrap()
                .iter()
                .map(|p| p["pid"].as_i64().unwrap())
                .collect();
            assert_eq!(pids, [2, 41, 300]);
            assert_eq!(json["me"], 42);
            assert_eq!(json["host"]["ram"], 1);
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
    #[cfg(test)]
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
    #[cfg(test)]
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
    /// A dev process tree: its working folder with home as `~`, then the
    /// program and arguments `title::dev_command` names it by.
    Dev { folder: String, command: String },
}

impl ItemKey {
    /// `None` when either part is empty, or when the folder holds `::` and
    /// so would not read back as itself.
    pub fn dev(folder: String, command: String) -> Option<Self> {
        (!folder.is_empty() && !folder.contains("::") && !command.is_empty())
            .then_some(ItemKey::Dev { folder, command })
    }
}

impl fmt::Display for ItemKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ItemKey::App(id) => write!(f, "app:{id}"),
            ItemKey::Session(id) => write!(f, "session:{id}"),
            ItemKey::Dev { folder, command } => write!(f, "dev:{folder}::{command}"),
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
                ItemKey::dev(folder.to_owned(), command.to_owned()).ok_or_else(bad)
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

/// What quitting and reopening an app needs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct AppMeta {
    /// The outermost `.app` folder the item's processes run from.
    pub bundle: PathBuf,
    /// The member running from directly inside `<bundle>/Contents/MacOS/`,
    /// the one quitting asks. `None` when only nested helpers or extensions
    /// run, such as the widget of a closed app.
    pub main: Option<ProcKey>,
}

/// `host`, `tty` and `cwd` describe the root of a process tree; app and
/// group buckets have none. Only app items have `app`.
#[derive(Clone, Debug, Serialize)]
pub struct Item {
    pub id: ItemId,
    /// `None` for system groups, and for sessions and dev trees whose
    /// session id, folder or command is unknown.
    pub key: Option<ItemKey>,
    pub kind: Kind,
    pub title: String,
    pub footprint: Bytes,
    pub members: Vec<ProcKey>,
    pub host: Option<String>,
    pub tty: Option<String>,
    pub age_secs: u64,
    pub idle_secs: Option<u64>,
    /// `None` unless a member ran in both snapshots the inventory compared.
    pub cpu_pct: Option<f32>,
    pub ports: Vec<u16>,
    pub cwd: Option<PathBuf>,
    pub protected: Option<Protected>,
    pub preselected: Action,
    pub agent: Option<AgentMeta>,
    pub app: Option<AppMeta>,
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
    use super::{AgentStatus, ItemKey};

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
        let dev = |folder: &str, command: &str| ItemKey::Dev {
            folder: folder.into(),
            command: command.into(),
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
        assert!(ItemKey::dev("~/web".into(), "next dev".into()).is_some());
        assert_eq!(ItemKey::dev("".into(), "next dev".into()), None);
        assert_eq!(ItemKey::dev("~/web".into(), "".into()), None);
        assert_eq!(
            ItemKey::dev("~/a::b".into(), "next dev".into()),
            None,
            "would read back as folder ~/a"
        );
    }
}
