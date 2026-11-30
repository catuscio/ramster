use std::collections::HashMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Pid(pub i32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct StartTime(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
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
    pub taken_at: u64,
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
                taken_at: 7,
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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    AgentSession,
    Daemon,
    DevServer,
    App,
    Other,
    System,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Action {
    Keep,
    Kill,
    Hibernate,
    Close,
    Restart,
    Quit,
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

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum ItemId {
    Tree(ProcKey),
    App(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Protected {
    CurrentSession,
    NotOurs,
}

#[derive(Clone, Debug)]
pub struct Item {
    pub id: ItemId,
    pub kind: Kind,
    pub title: String,
    pub footprint: Bytes,
    pub members: Vec<ProcKey>,
    pub host: String,
    pub age_secs: u64,
    pub idle_secs: Option<u64>,
    pub cpu_pct: f32,
    pub ports: Vec<u16>,
    pub cwd: Option<PathBuf>,
    pub protected: Option<Protected>,
    pub preselected: Action,
}
