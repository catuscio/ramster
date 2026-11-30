use std::collections::HashMap;
use std::fmt;
use std::path::PathBuf;
use std::str::FromStr;

use serde::{Deserialize, Serialize, Serializer};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Pid(pub i32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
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

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Proc {
    pub pid: Pid,
    pub ppid: Pid,
    pub uid: u32,
    pub comm: String,
    pub path: Option<PathBuf>,
    pub own: Option<OwnProc>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OwnProc {
    pub start: StartTime,
    pub tty: Option<String>,
    pub args: Vec<String>,
    pub cwd: Option<PathBuf>,
    pub footprint: Bytes,
    pub cpu_time_ns: u64,
    pub listen_ports: Vec<u16>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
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

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Zone {
    pub name: String,
    pub elem_size: u64,
    pub in_use: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Snapshot {
    pub taken_at_ms: u64,
    pub home: PathBuf,
    pub me: Pid,
    #[serde(with = "procs_by_pid")]
    pub procs: HashMap<Pid, Proc>,
    pub host: Host,
    pub zones: Vec<Zone>,
}

mod procs_by_pid {
    use std::collections::HashMap;

    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    use super::{Pid, Proc};

    pub fn serialize<S: Serializer>(procs: &HashMap<Pid, Proc>, s: S) -> Result<S::Ok, S::Error> {
        let mut list: Vec<&Proc> = procs.values().collect();
        list.sort_by_key(|p| p.pid);
        list.serialize(s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<HashMap<Pid, Proc>, D::Error> {
        let list = Vec::<Proc>::deserialize(d)?;
        Ok(list.into_iter().map(|p| (p.pid, p)).collect())
    }

    #[cfg(test)]
    mod tests {
        use crate::model::{Bytes, Host, Pid, Proc, Snapshot};

        #[test]
        fn procs_are_a_pid_sorted_array_that_reads_back_into_the_map() {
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

            let back: Snapshot = serde_json::from_value(json).unwrap();
            let mut keys: Vec<i32> = back.procs.keys().map(|p| p.0).collect();
            keys.sort();
            assert_eq!(keys, [2, 41, 300]);
            assert_eq!(back.procs[&Pid(41)].pid, Pid(41));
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

/// The snake_case name, the same text `apply` takes and `--json` prints.
impl fmt::Display for Action {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.serialize(f)
    }
}

impl Kind {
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
pub struct BadItemId(pub String);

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
    pub status: Option<String>,
    pub status_since: Option<u64>,
    pub last_message_at: Option<u64>,
    pub title: Option<String>,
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
    pub kind: Kind,
    pub title: String,
    pub footprint: Bytes,
    pub members: Vec<ProcKey>,
    pub host: Option<String>,
    pub tty: Option<String>,
    pub age_secs: u64,
    pub idle_secs: Option<u64>,
    pub cpu_pct: f32,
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

#[derive(Clone, Debug, Serialize)]
pub struct Inventory {
    pub taken_at: u64,
    pub host: Host,
    pub uptime_secs: u64,
    pub leak: Option<Leak>,
    pub other_users_procs: usize,
    pub items: Vec<Item>,
}
