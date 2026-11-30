use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use crate::model::{
    Action, AgentMeta, AgentStatus, AppMeta, Bytes, Inventory, Item, ItemId, ItemKey, Kind, Leak,
    OwnProc, Pid, Proc, ProcKey, Protected, Snapshot, Zone,
};
use crate::title::dev_command;

const TRANSPARENT: &[&str] = &[
    "zsh", "bash", "sh", "fish", "dash", "tcsh", "ksh", "login", "sudo", "env", "nohup", "script",
    "tmux", "screen",
];
const MUX: &[&str] = &["tmux", "screen"];
const BACKGROUND_PREFIXES: &[&str] = &[
    "/System/",
    "/usr/libexec/",
    "/usr/sbin/",
    "/usr/bin/",
    "/sbin/",
    "/bin/",
    "/Library/",
];
const PACKAGE_PREFIXES: &[&str] = &["/opt/homebrew/", "/usr/local/"];
const DAEMON_MARKERS: &[&str] = &["GradleDaemon", "KotlinCompileDaemon"];
const LEAK_ZONES: &[&str] = &["data.kalloc.1024", "data_shared.kalloc.1024"];
const LEAK_FLOOR: u64 = 1 << 30;
const DAY_SECS: u64 = 86_400;
/// Where the apps the system runs live: Finder, Dock and loginwindow
/// (quitting loginwindow logs the user out) under the first, and what Apple
/// ships outside the sealed system volume, such as XProtect, under the
/// second.
const SYSTEM_APPS: [&str; 2] = ["/System/Library/", "/Library/Apple/System/Library/"];

pub fn build(
    now: &Snapshot,
    prev: Option<&Snapshot>,
    agents: &HashMap<Pid, AgentMeta>,
) -> Inventory {
    let tree = Tree::new(now);
    let (units, loose) = tree.group();
    let taken_at = now.taken_at_ms / 1000;
    let ctx = Ctx {
        now,
        prev,
        agents,
        taken_at,
        home: now.home.to_string_lossy(),
        mine: tree.ancestors(now.me).into_iter().collect(),
        tree: &tree,
    };
    let mut items: Vec<Item> = units.iter().filter_map(|u| ctx.tree_item(u)).collect();
    items.extend(ctx.bucket_items(&loose));
    items.sort_by(|a, b| {
        a.kind
            .cmp(&b.kind)
            .then(b.footprint.cmp(&a.footprint))
            .then_with(|| a.id.to_string().cmp(&b.id.to_string()))
    });

    let my_uid = now.procs.get(&now.me).map(|p| p.uid);
    let uptime_secs = taken_at.saturating_sub(now.host.boot_time);
    Inventory {
        taken_at,
        host: now.host.clone(),
        uptime_secs,
        leak: leak(now, uptime_secs),
        other_users_procs: now.procs.values().filter(|p| Some(p.uid) != my_uid).count(),
        items,
    }
}

pub fn is_claude(p: &Proc, home: &Path) -> bool {
    classify(p, &home.to_string_lossy()).0 == Class::Claude
}

/// Whether `exe` sits directly in `<bundle>/Contents/MacOS/`: the app
/// itself, not a helper in a nested bundle.
pub fn is_main_exe(bundle: &Path, exe: &Path) -> bool {
    exe.parent()
        .and_then(|dir| dir.strip_prefix(bundle).ok())
        .is_some_and(|rest| rest == Path::new("Contents/MacOS"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Class {
    Claude,
    App,
    Shell,
    Dev,
    System,
}

/// The class, the label that names an app or system bucket, and an app's
/// bundle folder.
fn classify(p: &Proc, home: &str) -> (Class, String, Option<PathBuf>) {
    if p.pid == Pid(0) {
        return (Class::System, "kernel_task".to_owned(), None);
    }
    let path = exe_path(p);
    let base = basename(&path);
    let shown = Some(basename(comm(p)))
        .filter(|s| !s.is_empty())
        .unwrap_or(base);
    let bundle = app_bundle(&path)
        .filter(|_| !PACKAGE_PREFIXES.iter().any(|pre| path.starts_with(pre)))
        .filter(|(_, name)| !is_interpreter(name));
    let (class, label) = match bundle {
        None if [base, shown]
            .iter()
            .any(|n| matches!(*n, "claude" | "claude.exe")) =>
        {
            (Class::Claude, "claude")
        }
        Some((_, name)) => (Class::App, name),
        None if TRANSPARENT.contains(&base) => (Class::Shell, base),
        None if is_interpreter(base) => (Class::Dev, shown),
        None if is_background(&path, home) => (Class::System, base),
        None => (Class::Dev, shown),
    };
    let folder = bundle.map(|(folder, _)| PathBuf::from(folder));
    (class, label.to_owned(), folder)
}

/// The name `ps` prints: argv[0], or the kernel's short name when argv is unreadable.
fn comm(p: &Proc) -> &str {
    p.own
        .as_ref()
        .and_then(|o| o.args.first())
        .filter(|a| !a.is_empty())
        .map_or(p.comm.as_str(), String::as_str)
}

fn exe_path(p: &Proc) -> Cow<'_, str> {
    match &p.path {
        Some(path) => path.to_string_lossy(),
        None => Cow::Borrowed(comm(p)),
    }
}

fn basename(path: &str) -> &str {
    path.rsplit('/')
        .next()
        .unwrap_or(path)
        .trim_start_matches('-')
}

/// The first `/<name>.app/` in the path: the folder up to it, and the name.
fn app_bundle(path: &str) -> Option<(&str, &str)> {
    let slashes: Vec<usize> = path.match_indices('/').map(|(at, _)| at).collect();
    slashes.windows(2).find_map(|pair| {
        let name = path[pair[0] + 1..pair[1]]
            .strip_suffix(".app")
            .filter(|name| !name.is_empty())?;
        Some((&path[..pair[1]], name))
    })
}

pub fn is_interpreter(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    match name.strip_prefix("python") {
        Some(version) => version.chars().all(|c| c.is_ascii_digit() || c == '.'),
        None => ["node", "java", "ruby", "perl", "php", "bun", "deno"].contains(&name.as_str()),
    }
}

fn is_background(path: &str, home: &str) -> bool {
    BACKGROUND_PREFIXES.iter().any(|pre| path.starts_with(pre))
        || path.starts_with(&format!("{home}/Library/"))
}

/// A `codex` executable, or an interpreter running a `codex` script (the npm install).
fn is_codex(p: &Proc) -> bool {
    let path = exe_path(p);
    let mut program = basename(&path);
    if is_interpreter(program) {
        program = p
            .own
            .as_ref()
            .and_then(|o| o.args.get(1))
            .map_or("", |script| basename(script));
    }
    matches!(program, "codex" | "codex.js")
}

struct Node<'a> {
    proc: &'a Proc,
    class: Class,
    label: String,
    /// The bundle folder of an app process.
    bundle: Option<PathBuf>,
}

pub struct Tree<'a> {
    nodes: HashMap<Pid, Node<'a>>,
    kids: HashMap<Pid, Vec<Pid>>,
    /// The order `ps -ax` lists processes in (no tty first, then by tty, then pid).
    /// ram.py claims in this order, and it decides which of two nested dev roots wins.
    order: Vec<Pid>,
}

struct Unit {
    root: Pid,
    claude: bool,
    members: Vec<Pid>,
}

impl<'a> Tree<'a> {
    pub fn new(snap: &'a Snapshot) -> Self {
        let home = snap.home.to_string_lossy();
        let tty = |p: &Proc| p.own.as_ref().and_then(|o| o.tty.clone());
        let mut procs: Vec<&Proc> = snap.procs.values().collect();
        procs.sort_by_cached_key(|p| (tty(p), p.pid));
        let mut kids: HashMap<Pid, Vec<Pid>> = HashMap::new();
        for p in &procs {
            kids.entry(p.ppid).or_default().push(p.pid);
        }
        let nodes = procs
            .iter()
            .map(|&proc| {
                let (class, label, bundle) = classify(proc, &home);
                let node = Node {
                    proc,
                    class,
                    label,
                    bundle,
                };
                (proc.pid, node)
            })
            .collect();
        Self {
            nodes,
            kids,
            order: procs.iter().map(|p| p.pid).collect(),
        }
    }

    fn class(&self, pid: Pid) -> Class {
        self.nodes[&pid].class
    }

    /// `pid` first, then its parents up to the top of the table.
    pub fn ancestors(&self, pid: Pid) -> Vec<Pid> {
        let mut chain = Vec::new();
        let mut cur = pid;
        while let Some(node) = self.nodes.get(&cur) {
            if chain.contains(&cur) {
                break;
            }
            chain.push(cur);
            cur = node.proc.ppid;
        }
        chain
    }

    /// Parents below launchd, nearest first.
    fn parents(&self, pid: Pid) -> impl Iterator<Item = &Node<'a>> {
        self.ancestors(pid)
            .into_iter()
            .skip(1)
            .take_while(|p| p.0 > 1)
            .map(|p| &self.nodes[&p])
    }

    /// `root` first, then its descendants breadth-first.
    pub fn subtree(&self, root: Pid) -> Vec<Pid> {
        let mut order = vec![root];
        let mut seen = HashSet::from([root]);
        let mut i = 0;
        while let Some(&pid) = order.get(i) {
            for &kid in self.kids.get(&pid).into_iter().flatten() {
                if seen.insert(kid) {
                    order.push(kid);
                }
            }
            i += 1;
        }
        order
    }

    /// The terminal app, tmux, or launchd that holds the tree: the nearest
    /// parent that is a multiplexer or not a shell.
    fn host_of(&self, pid: Pid) -> String {
        self.parents(pid)
            .find(|n| MUX.contains(&n.label.as_str()) || n.class != Class::Shell)
            .map_or_else(|| "launchd".to_owned(), |n| n.label.clone())
    }

    fn is_dev_root(&self, pid: Pid) -> bool {
        self.parents(pid)
            .find(|n| n.class != Class::Shell)
            .is_none_or(|n| n.class != Class::Dev)
    }

    /// Claude sessions own their whole tree, then dev roots own what is left
    /// of theirs. Returns the units and the unclaimed processes.
    fn group(&self) -> (Vec<Unit>, Vec<Pid>) {
        let mut claimed = HashSet::new();
        let mut units = Vec::new();
        let sessions: Vec<Pid> = self
            .order
            .iter()
            .copied()
            .filter(|&pid| {
                self.class(pid) == Class::Claude
                    && !self.ancestors(pid)[1..]
                        .iter()
                        .any(|&a| self.class(a) == Class::Claude)
            })
            .collect();
        for root in sessions {
            let members = self.claim(root, &mut claimed);
            units.push(Unit {
                root,
                claude: true,
                members,
            });
        }
        let dev_roots: Vec<Pid> = self
            .order
            .iter()
            .copied()
            .filter(|&pid| {
                self.class(pid) == Class::Dev && !claimed.contains(&pid) && self.is_dev_root(pid)
            })
            .collect();
        for root in dev_roots {
            let members = self.claim(root, &mut claimed);
            units.push(Unit {
                root,
                claude: false,
                members,
            });
        }
        let loose = self
            .order
            .iter()
            .copied()
            .filter(|pid| !claimed.contains(pid))
            .collect();
        (units, loose)
    }

    /// The part of `root`'s tree that no earlier unit holds.
    fn claim(&self, root: Pid, claimed: &mut HashSet<Pid>) -> Vec<Pid> {
        self.subtree(root)
            .into_iter()
            .filter(|&pid| claimed.insert(pid))
            .collect()
    }
}

/// A process whose footprint we can read: our own uid, not a zombie.
#[derive(Clone, Copy)]
struct Member<'a> {
    pid: Pid,
    own: &'a OwnProc,
}

struct Ctx<'a> {
    now: &'a Snapshot,
    prev: Option<&'a Snapshot>,
    agents: &'a HashMap<Pid, AgentMeta>,
    taken_at: u64,
    home: Cow<'a, str>,
    mine: HashSet<Pid>,
    tree: &'a Tree<'a>,
}

impl Ctx<'_> {
    fn measured(&self, pids: &[Pid]) -> Vec<Member<'_>> {
        pids.iter()
            .filter_map(|pid| {
                let own = self.tree.nodes[pid].proc.own.as_ref()?;
                Some(Member { pid: *pid, own })
            })
            .collect()
    }

    fn tree_item(&self, unit: &Unit) -> Option<Item> {
        let root = self.tree.nodes[&unit.root].proc;
        let own = root.own.as_ref()?;
        let members = self.measured(&unit.members);
        if members.is_empty() {
            return None;
        }
        let ports = ports(&members);
        let kind = if unit.claude || (own.tty.is_some() && is_codex(root)) {
            Kind::AgentSession
        } else if members.iter().any(|m| {
            m.own
                .args
                .iter()
                .any(|a| DAEMON_MARKERS.iter().any(|marker| a.contains(marker)))
        }) {
            Kind::Daemon
        } else if ports.is_empty() {
            Kind::Other
        } else {
            Kind::DevServer
        };
        let agent = unit
            .claude
            .then(|| self.agents.get(&root.pid).cloned())
            .flatten();
        let cwd = own.cwd.as_deref().map(|c| self.tilde(c));
        let key = match kind {
            Kind::AgentSession => agent
                .as_ref()
                .and_then(|a| a.session_id.clone())
                .filter(|id| !id.is_empty())
                .map(ItemKey::Session),
            _ => cwd
                .clone()
                .and_then(|folder| ItemKey::dev(folder, dev_command(&own.args))),
        };
        let command = Some(short(&own.args, &self.home)).filter(|c| !c.is_empty());
        let label = &self.tree.nodes[&root.pid].label;
        let title = match kind {
            Kind::AgentSession => agent
                .as_ref()
                .and_then(|a| a.title.as_deref())
                .map(|t| t.split_whitespace().collect::<Vec<_>>().join(" "))
                .filter(|t| !t.is_empty())
                .or(cwd)
                .or(command),
            _ => command,
        }
        .unwrap_or_else(|| label.clone());
        let idle_since = agent.as_ref().and_then(|a| {
            a.last_message_at.or(a
                .status_since
                .filter(|_| a.status == Some(AgentStatus::Idle)))
        });
        Some(Item {
            id: ItemId::Tree(ProcKey {
                pid: root.pid,
                start: own.start,
            }),
            key,
            kind,
            title,
            footprint: footprint(&members),
            members: keys(&members),
            host: Some(self.tree.host_of(root.pid)),
            tty: own.tty.clone(),
            age_secs: self.taken_at.saturating_sub(own.start.0),
            idle_secs: idle_since.map(|t| self.taken_at.saturating_sub(t)),
            cpu_pct: self.cpu_pct(&members),
            ports,
            cwd: own.cwd.clone(),
            protected: self
                .touches_me(&members)
                .then_some(Protected::CurrentSession),
            preselected: Action::Keep,
            agent,
            app: None,
        })
    }

    /// Unclaimed processes: apps by bundle folder, the rest by name. An app
    /// is known by its name unless another bundle of that name runs too;
    /// then each is known by its folder.
    fn bucket_items(&self, loose: &[Pid]) -> Vec<Item> {
        let mut apps: HashMap<(&Path, &str), Vec<Member>> = HashMap::new();
        let mut groups: HashMap<&str, Vec<Member>> = HashMap::new();
        for m in self.measured(loose) {
            let node = &self.tree.nodes[&m.pid];
            match &node.bundle {
                Some(bundle) => apps.entry((bundle, &node.label)).or_default().push(m),
                None => groups.entry(&node.label).or_default().push(m),
            }
        }
        let mut bundles_named: HashMap<&str, usize> = HashMap::new();
        for &(_, name) in apps.keys() {
            *bundles_named.entry(name).or_default() += 1;
        }
        let apps = apps.into_iter().map(|((bundle, name), members)| {
            let id = match bundles_named[name] {
                1 => name.to_owned(),
                _ => bundle.to_string_lossy().into_owned(),
            };
            let app = AppMeta {
                bundle: bundle.to_owned(),
                main: self.main(bundle, &members),
            };
            self.bucket(ItemId::App(id), name, &members, Some(app))
        });
        let groups = groups.into_iter().map(|(label, members)| {
            self.bucket(ItemId::Group(label.to_owned()), label, &members, None)
        });
        apps.chain(groups).collect()
    }

    /// An app bucket when `app` is given, else a system group. System groups
    /// and apps in `SYSTEM_APPS` are not ours to end.
    fn bucket(&self, id: ItemId, title: &str, members: &[Member], app: Option<AppMeta>) -> Item {
        let theirs = app.as_ref().is_none_or(|app| {
            SYSTEM_APPS
                .iter()
                .any(|folder| app.bundle.starts_with(folder))
        });
        let protected = if self.touches_me(members) {
            Some(Protected::CurrentSession)
        } else {
            theirs.then_some(Protected::NotOurs)
        };
        let oldest = members.iter().map(|m| m.own.start.0).min();
        let key = match &id {
            ItemId::App(id) => Some(ItemKey::App(id.clone())),
            _ => None,
        };
        Item {
            id,
            key,
            kind: if app.is_some() {
                Kind::App
            } else {
                Kind::System
            },
            title: title.to_owned(),
            footprint: footprint(members),
            members: keys(members),
            host: None,
            tty: None,
            age_secs: oldest.map_or(0, |t| self.taken_at.saturating_sub(t)),
            idle_secs: None,
            cpu_pct: self.cpu_pct(members),
            ports: ports(members),
            cwd: None,
            protected,
            preselected: Action::Keep,
            agent: None,
            app,
        }
    }

    /// The member running from directly inside `<bundle>/Contents/MacOS/`.
    /// One started from outside the app wins over one the app started (a
    /// backend next to the main executable), then the oldest.
    fn main(&self, bundle: &Path, members: &[Member]) -> Option<ProcKey> {
        let pids: HashSet<Pid> = members.iter().map(|m| m.pid).collect();
        members
            .iter()
            .map(|m| (m, self.tree.nodes[&m.pid].proc))
            .filter(|(_, proc)| is_main_exe(bundle, Path::new(exe_path(proc).as_ref())))
            .min_by_key(|(m, proc)| (pids.contains(&proc.ppid), m.own.start.0, m.pid))
            .map(|(m, _)| ProcKey {
                pid: m.pid,
                start: m.own.start,
            })
    }

    fn touches_me(&self, members: &[Member]) -> bool {
        members.iter().any(|m| self.mine.contains(&m.pid))
    }

    /// CPU time the members used between the two snapshots, as a percentage
    /// of one core; `None` without an earlier snapshot holding one of them,
    /// so an unmeasured item never reads as idle.
    fn cpu_pct(&self, members: &[Member]) -> Option<f32> {
        let prev = self.prev?;
        let wall_ns = self.now.taken_at_ms.saturating_sub(prev.taken_at_ms) * 1_000_000;
        if wall_ns == 0 {
            return None;
        }
        let used_ns = members
            .iter()
            .filter_map(|m| {
                let before = prev.procs.get(&m.pid)?.own.as_ref()?;
                (before.start == m.own.start)
                    .then(|| m.own.cpu_time_ns.saturating_sub(before.cpu_time_ns))
            })
            .reduce(u64::saturating_add)?;
        Some((used_ns as f64 / wall_ns as f64 * 100.0) as f32)
    }

    /// `path` with the home folder, as a whole path component, shown as `~`.
    fn tilde(&self, path: &Path) -> String {
        let home = &self.now.home;
        match path.strip_prefix(home) {
            Ok(rest) if !home.as_os_str().is_empty() => match rest.to_string_lossy() {
                rest if rest.is_empty() => "~".to_owned(),
                rest => format!("~/{rest}"),
            },
            _ => path.to_string_lossy().into_owned(),
        }
    }
}

/// The command line with the home folder as `~`, cut in the middle.
fn short(args: &[String], home: &str) -> String {
    const HEAD: usize = 60;
    const TAIL: usize = 100;
    let mut text = args.join(" ").replace('\n', " ");
    if !home.is_empty() {
        text = text.replace(home, "~");
    }
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= HEAD + TAIL + 5 {
        return text;
    }
    let head: String = chars[..HEAD].iter().collect();
    let tail: String = chars[chars.len() - TAIL..].iter().collect();
    format!("{head} … {tail}")
}

fn footprint(members: &[Member]) -> Bytes {
    Bytes(members.iter().map(|m| m.own.footprint.0).sum())
}

fn keys(members: &[Member]) -> Vec<ProcKey> {
    members
        .iter()
        .map(|m| ProcKey {
            pid: m.pid,
            start: m.own.start,
        })
        .collect()
}

fn ports(members: &[Member]) -> Vec<u16> {
    let mut ports: Vec<u16> = members
        .iter()
        .flat_map(|m| m.own.listen_ports.iter().copied())
        .collect();
    ports.sort_unstable();
    ports.dedup();
    ports
}

fn leak(now: &Snapshot, uptime_secs: u64) -> Option<Leak> {
    let size = |z: &Zone| z.elem_size.saturating_mul(z.in_use);
    let zone = now
        .zones
        .iter()
        .filter(|z| LEAK_ZONES.contains(&z.name.as_str()))
        .max_by_key(|z| size(z))?;
    let bytes = size(zone);
    let per_day = bytes as u128 * DAY_SECS as u128 / uptime_secs.max(1) as u128;
    (bytes >= LEAK_FLOOR).then(|| Leak {
        zone: zone.name.clone(),
        bytes: Bytes(bytes),
        bytes_per_day: Bytes(per_day as u64),
    })
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::path::PathBuf;

    use crate::model::{
        AgentMeta, AgentStatus, AppMeta, Bytes, Host, Inventory, Item, ItemId, ItemKey, Kind,
        OwnProc, Pid, Proc, ProcKey, Protected, Snapshot, StartTime, Zone,
    };

    use super::build;

    const NOW: u64 = 2_000_000_000;
    const DAY: u64 = 86_400;
    const MB: u64 = 1 << 20;

    struct Spec {
        pid: i32,
        ppid: i32,
        comm: &'static str,
        path: Option<&'static str>,
        args: &'static [&'static str],
        tty: Option<&'static str>,
        cwd: Option<&'static str>,
        ports: &'static [u16],
        mb: u64,
    }

    const fn spec(pid: i32, ppid: i32, path: &'static str, args: &'static [&'static str]) -> Spec {
        Spec {
            pid,
            ppid,
            comm: "",
            path: Some(path),
            args,
            tty: None,
            cwd: None,
            ports: &[],
            mb: 10,
        }
    }

    fn mine(s: Spec) -> Proc {
        let base = s.path.or(s.args.first().copied()).unwrap_or_default();
        Proc {
            pid: Pid(s.pid),
            ppid: Pid(s.ppid),
            uid: 501,
            comm: if s.comm.is_empty() {
                base.rsplit('/').next().unwrap()
            } else {
                s.comm
            }
            .into(),
            path: s.path.map(PathBuf::from),
            own: Some(OwnProc {
                start: StartTime(NOW - 1000 - s.pid as u64),
                tty: s.tty.map(Into::into),
                args: s.args.iter().map(|a| a.to_string()).collect(),
                cwd: s.cwd.map(PathBuf::from),
                footprint: Bytes(s.mb * MB),
                cpu_time_ns: 0,
                listen_ports: s.ports.to_vec(),
            }),
        }
    }

    fn theirs(pid: i32, ppid: i32, path: &str) -> Proc {
        Proc {
            pid: Pid(pid),
            ppid: Pid(ppid),
            uid: 0,
            comm: path.rsplit('/').next().unwrap().into(),
            path: Some(path.into()),
            own: None,
        }
    }

    /// A terminal app holding a Claude session (whose binary was replaced on
    /// disk, so it has no path) and a Codex session, plus an orphan dev server,
    /// a Gradle daemon, a chat app with a helper, loose shells, a system agent
    /// and processes of other users.
    fn machine() -> Snapshot {
        let procs = vec![
            theirs(1, 0, "/sbin/launchd"),
            theirs(700, 1, "/usr/sbin/coreaudiod"),
            mine(spec(
                100,
                1,
                "/Applications/Term.app/Contents/MacOS/Term",
                &["Term"],
            )),
            theirs(101, 100, "/usr/bin/login"),
            mine(Spec {
                tty: Some("ttys001"),
                ..spec(102, 101, "/bin/zsh", &["-zsh"])
            }),
            mine(Spec {
                comm: "2.1.0",
                path: None,
                tty: Some("ttys001"),
                cwd: Some("/home/u/proj"),
                mb: 500,
                ..spec(103, 102, "", &["claude", "--resume", "s-old"])
            }),
            mine(Spec {
                mb: 200,
                ..spec(104, 103, "/usr/local/bin/node", &["node", "mcp.js"])
            }),
            mine(spec(
                105,
                103,
                "/bin/zsh",
                &["/bin/zsh", "-c", "ramster list"],
            )),
            mine(spec(106, 105, "/home/u/bin/ramster", &["ramster", "list"])),
            mine(Spec {
                tty: Some("ttys003"),
                ..spec(801, 100, "/bin/zsh", &["-zsh"])
            }),
            mine(Spec {
                tty: Some("ttys003"),
                cwd: Some("/home/u/other"),
                ..spec(
                    800,
                    801,
                    "/usr/local/bin/node",
                    &["node", "/home/u/.nvm/bin/codex"],
                )
            }),
            mine(spec(802, 800, "/home/u/.nvm/lib/codex/codex", &["codex"])),
            mine(Spec {
                ports: &[3000],
                mb: 300,
                ..spec(
                    200,
                    1,
                    "/usr/local/bin/node",
                    &["node", "/home/u/web/server.js"],
                )
            }),
            mine(Spec {
                mb: 50,
                ..spec(201, 200, "/home/u/web/node_modules/esbuild", &["esbuild"])
            }),
            mine(Spec {
                ports: &[40123],
                mb: 600,
                ..spec(
                    300,
                    1,
                    "/opt/homebrew/opt/openjdk/bin/java",
                    &[
                        "java",
                        "-cp",
                        "gradle.jar",
                        "org.gradle.launcher.daemon.bootstrap.GradleDaemon",
                        "8.8",
                    ],
                )
            }),
            mine(Spec {
                mb: 400,
                ..spec(
                    400,
                    1,
                    "/Applications/Chat.app/Contents/MacOS/Chat",
                    &["Chat"],
                )
            }),
            mine(Spec {
                mb: 250,
                ..spec(
                    401,
                    400,
                    "/Applications/Chat.app/Contents/Frameworks/Chat Helper.app/Contents/MacOS/Chat Helper",
                    &["Chat Helper"],
                )
            }),
            mine(Spec {
                tty: Some("ttys002"),
                ..spec(500, 100, "/bin/zsh", &["-zsh"])
            }),
            mine(Spec {
                tty: Some("ttys004"),
                ..spec(501, 100, "/bin/zsh", &["-zsh"])
            }),
            mine(spec(
                600,
                1,
                "/usr/libexec/someagent",
                &["/usr/libexec/someagent"],
            )),
        ];
        Snapshot {
            taken_at_ms: NOW * 1000,
            home: "/home/u".into(),
            me: Pid(106),
            procs: procs.into_iter().map(|p| (p.pid, p)).collect(),
            host: Host {
                ram: Bytes(24 << 30),
                wired: Bytes(8 << 30),
                compressed: Bytes(0),
                free: Bytes(1 << 30),
                swap_used: Bytes(0),
                swap_total: Bytes(0),
                boot_time: NOW - 2 * DAY,
                gpu_alloc: None,
            },
            zones: vec![
                Zone {
                    name: "data.kalloc.1024".into(),
                    elem_size: 1024,
                    in_use: 1 << 20,
                },
                Zone {
                    name: "data_shared.kalloc.1024".into(),
                    elem_size: 1024,
                    in_use: 1000,
                },
                Zone {
                    name: "vm.objects".into(),
                    elem_size: 1024,
                    in_use: 1 << 30,
                },
            ],
        }
    }

    fn key(snap: &Snapshot, pid: i32) -> ProcKey {
        ProcKey {
            pid: Pid(pid),
            start: snap.procs[&Pid(pid)].own.as_ref().unwrap().start,
        }
    }

    fn item<'a>(inv: &'a Inventory, id: &str) -> &'a Item {
        let id: ItemId = id.parse().unwrap();
        inv.items
            .iter()
            .find(|i| i.id == id)
            .unwrap_or_else(|| panic!("no item {id}"))
    }

    fn pids(item: &Item) -> Vec<i32> {
        let mut pids: Vec<i32> = item.members.iter().map(|k| k.pid.0).collect();
        pids.sort();
        pids
    }

    #[test]
    fn groups_a_hand_built_machine_into_items() {
        let now = machine();
        let session_meta = AgentMeta {
            session_id: Some("s-new".into()),
            status: Some(AgentStatus::Busy),
            status_since: Some(NOW - 30),
            last_message_at: Some(NOW - 3600),
            title: Some("Fix  the\nbuild".into()),
        };
        let agents = HashMap::from([(Pid(103), session_meta.clone())]);
        let inv = build(&now, None, &agents);
        let id = |pid| ItemId::Tree(key(&now, pid)).to_string();

        let session = item(&inv, &id(103));
        assert_eq!(session.key, Some(ItemKey::Session("s-new".into())));
        assert_eq!(session.kind, Kind::AgentSession);
        assert_eq!(pids(session), [103, 104, 105, 106]);
        assert_eq!(session.footprint, Bytes((500 + 200 + 10 + 10) * MB));
        assert_eq!(session.title, "Fix the build");
        assert_eq!(session.idle_secs, Some(3600));
        assert_eq!(session.agent, Some(session_meta));
        assert_eq!(session.host.as_deref(), Some("Term"));
        assert_eq!(session.protected, Some(Protected::CurrentSession));

        let codex = item(&inv, &id(800));
        assert_eq!(codex.kind, Kind::AgentSession);
        assert_eq!(pids(codex), [800, 802]);
        assert_eq!(codex.title, "~/other");
        assert_eq!(codex.key, None, "no session id known");
        assert_eq!(codex.idle_secs, None);
        assert_eq!(codex.protected, None);

        let server = item(&inv, &id(200));
        assert_eq!(server.kind, Kind::DevServer);
        assert_eq!(pids(server), [200, 201]);
        assert_eq!(server.ports, [3000]);
        assert_eq!(server.host.as_deref(), Some("launchd"));
        assert_eq!(server.title, "node ~/web/server.js");
        assert_eq!(server.key, None, "no working folder known");

        let gradle = item(&inv, &id(300));
        assert_eq!(gradle.kind, Kind::Daemon);
        assert_eq!(pids(gradle), [300]);

        let chat = item(&inv, "app:Chat");
        assert_eq!(chat.key, Some(ItemKey::App("Chat".into())));
        assert_eq!(chat.kind, Kind::App);
        assert_eq!(pids(chat), [400, 401]);
        assert_eq!(chat.footprint, Bytes(650 * MB));
        assert_eq!(chat.protected, None);
        assert_eq!(
            chat.app,
            Some(AppMeta {
                bundle: "/Applications/Chat.app".into(),
                main: Some(key(&now, 400)),
            }),
            "the outer bundle, not the helper's"
        );

        let terminal = item(&inv, "app:Term");
        assert_eq!(pids(terminal), [100]);
        assert_eq!(terminal.protected, Some(Protected::CurrentSession));

        let shells = item(&inv, "group:zsh");
        assert_eq!(shells.kind, Kind::System);
        assert_eq!(pids(shells), [102, 500, 501, 801]);
        let agent = item(&inv, "group:someagent");
        assert_eq!((shells.key.as_ref(), agent.key.as_ref()), (None, None));
        assert_eq!(agent.kind, Kind::System);
        assert_eq!(agent.protected, Some(Protected::NotOurs));

        assert_eq!(inv.other_users_procs, 3);
        let mut listed: Vec<i32> = inv.items.iter().flat_map(pids).collect();
        listed.sort();
        let mut expected: Vec<i32> = now
            .procs
            .values()
            .filter(|p| p.uid == 501)
            .map(|p| p.pid.0)
            .collect();
        expected.sort();
        assert_eq!(listed, expected, "every own process in exactly one item");

        let order: Vec<(Kind, u64)> = inv.items.iter().map(|i| (i.kind, i.footprint.0)).collect();
        let mut sorted = order.clone();
        sorted.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)));
        assert_eq!(order, sorted);
        assert_eq!(inv.items[0].kind, Kind::AgentSession);
        assert_eq!(inv.items.last().unwrap().kind, Kind::System);
    }

    #[test]
    fn apps_know_their_bundle_and_main_and_whether_they_are_ours() {
        let mut now = machine();
        let apps = [
            spec(
                900,
                1,
                "/System/Library/CoreServices/Dock.app/Contents/MacOS/Dock",
                &[],
            ),
            spec(
                910,
                1,
                "/System/Applications/Calc.app/Contents/MacOS/Calc",
                &[],
            ),
            spec(920, 1, "/Applications/Foo.app/Contents/MacOS/Foo", &[]),
            spec(
                921,
                1,
                "/home/u/Applications/Foo.app/Contents/MacOS/Foo",
                &[],
            ),
            spec(
                930,
                1,
                "/Applications/Notes.app/Contents/PlugIns/Widget.appex/Contents/MacOS/Widget",
                &[],
            ),
            spec(
                950,
                1,
                "/Library/Apple/System/Library/CoreServices/XProtect.app/Contents/MacOS/XProtect",
                &[],
            ),
            spec(940, 1, "/Applications/Box.app/Contents/MacOS/Box", &[]),
            spec(
                941,
                940,
                "/Applications/Box.app/Contents/MacOS/box-backend",
                &[],
            ),
        ];
        now.procs
            .extend(apps.into_iter().map(|s| (Pid(s.pid), mine(s))));
        let inv = build(&now, None, &HashMap::new());
        let app = |id: &str| {
            let item = item(&inv, id);
            assert_eq!(item.kind, Kind::App, "{id}");
            (
                item.title.as_str(),
                item.protected,
                item.app.clone().unwrap(),
            )
        };
        let meta = |bundle: &str, main: Option<i32>| AppMeta {
            bundle: bundle.into(),
            main: main.map(|pid| key(&now, pid)),
        };

        assert_eq!(
            app("app:Dock"),
            (
                "Dock",
                Some(Protected::NotOurs),
                meta("/System/Library/CoreServices/Dock.app", Some(900))
            ),
            "a system app is not ours to quit"
        );
        assert_eq!(
            app("app:XProtect"),
            (
                "XProtect",
                Some(Protected::NotOurs),
                meta(
                    "/Library/Apple/System/Library/CoreServices/XProtect.app",
                    Some(950)
                )
            ),
            "Apple ships system apps outside the sealed volume too"
        );
        assert_eq!(
            app("app:Calc"),
            (
                "Calc",
                None,
                meta("/System/Applications/Calc.app", Some(910))
            )
        );
        assert_eq!(
            app("app:/Applications/Foo.app"),
            ("Foo", None, meta("/Applications/Foo.app", Some(920))),
            "two bundles named Foo: each goes by its folder"
        );
        assert_eq!(
            item(&inv, "app:/Applications/Foo.app").key,
            Some(ItemKey::App("/Applications/Foo.app".into())),
            "an app's key is the text of its id"
        );
        assert_eq!(
            app("app:/home/u/Applications/Foo.app").2,
            meta("/home/u/Applications/Foo.app", Some(921))
        );
        assert!(!inv.items.iter().any(|i| i.id.to_string() == "app:Foo"));
        assert_eq!(
            app("app:Notes"),
            ("Notes", None, meta("/Applications/Notes.app", None)),
            "only a widget runs: no app to ask"
        );
        assert_eq!(
            app("app:Box").2,
            meta("/Applications/Box.app", Some(940)),
            "the backend Box started is older but is not the app"
        );
    }

    #[test]
    fn a_dev_key_names_the_same_program_across_restarts_and_its_folder() {
        let moved = |snap: &mut Snapshot, pid: i32, to: i32, cwd: &str| {
            let mut proc = snap.procs.remove(&Pid(pid)).unwrap();
            proc.pid = Pid(to);
            let own = proc.own.as_mut().unwrap();
            own.start = StartTime(NOW - 5 - to as u64);
            own.cwd = Some(cwd.into());
            snap.procs.insert(Pid(to), proc);
        };
        let key_of = |snap: &Snapshot, pid: i32| {
            let id = ItemId::Tree(key(snap, pid)).to_string();
            let inv = build(snap, None, &HashMap::new());
            item(&inv, &id).key.clone()
        };
        let mut before = machine();
        moved(&mut before, 200, 200, "/home/u/web");
        let server = key_of(&before, 200);
        assert_eq!(
            server.as_ref().map(ToString::to_string).as_deref(),
            Some("dev:~/web::server.js")
        );

        let mut again = machine();
        moved(&mut again, 201, 251, "/home/u/web");
        again.procs.get_mut(&Pid(251)).unwrap().ppid = Pid(250);
        moved(&mut again, 200, 250, "/home/u/web");
        assert_ne!(key(&again, 250), key(&before, 200));
        assert_eq!(key_of(&again, 250), server, "new pid and start, same key");

        let mut elsewhere = machine();
        moved(&mut elsewhere, 200, 200, "/home/u/shop");
        assert_eq!(
            key_of(&elsewhere, 200).unwrap().to_string(),
            "dev:~/shop::server.js",
            "another folder is another thing"
        );
        for (cwd, folder) in [
            ("/home/u", "~"),
            ("/home/user2/web", "/home/user2/web"),
            ("/srv", "/srv"),
        ] {
            let mut snap = machine();
            moved(&mut snap, 200, 200, cwd);
            let key = key_of(&snap, 200).unwrap().to_string();
            assert_eq!(key, format!("dev:{folder}::server.js"), "{cwd}");
        }

        let gradle = key_of(
            &{
                let mut snap = machine();
                moved(&mut snap, 300, 300, "/home/u/.gradle/daemon/8.8");
                snap
            },
            300,
        );
        assert_eq!(
            gradle.unwrap().to_string(),
            "dev:~/.gradle/daemon/8.8::GradleDaemon 8.8",
            "the command part is the dev title without its folder"
        );
    }

    #[test]
    fn idle_falls_back_to_status_time_and_title_to_cwd() {
        let now = machine();
        let agents = HashMap::from([(
            Pid(103),
            AgentMeta {
                status: Some(AgentStatus::Idle),
                status_since: Some(NOW - 50),
                ..AgentMeta::default()
            },
        )]);
        let inv = build(&now, None, &agents);
        let session = item(&inv, &ItemId::Tree(key(&now, 103)).to_string());
        assert_eq!(session.idle_secs, Some(50));
        assert_eq!(session.title, "~/proj");

        let busy = HashMap::from([(
            Pid(103),
            AgentMeta {
                status: Some(AgentStatus::Busy),
                status_since: Some(NOW - 50),
                ..AgentMeta::default()
            },
        )]);
        let inv = build(&now, None, &busy);
        assert_eq!(
            item(&inv, &ItemId::Tree(key(&now, 103)).to_string()).idle_secs,
            None
        );
    }

    #[test]
    fn cpu_is_a_rate_between_snapshots_of_the_same_process() {
        let mut prev = machine();
        let mut now = machine();
        prev.taken_at_ms -= 250;
        let cpu = |snap: &mut Snapshot, pid: i32, ns: u64| {
            snap.procs
                .get_mut(&Pid(pid))
                .unwrap()
                .own
                .as_mut()
                .unwrap()
                .cpu_time_ns = ns;
        };
        cpu(&mut prev, 200, 1_000_000_000);
        cpu(&mut now, 200, 1_125_000_000);
        prev.procs.remove(&Pid(201));
        cpu(&mut now, 201, 900_000_000);
        cpu(&mut prev, 300, 0);
        cpu(&mut now, 300, 5_000_000_000);
        prev.procs
            .get_mut(&Pid(300))
            .unwrap()
            .own
            .as_mut()
            .unwrap()
            .start = StartTime(1);

        let inv = build(&now, Some(&prev), &HashMap::new());
        let rate = |pid| item(&inv, &ItemId::Tree(key(&now, pid)).to_string()).cpu_pct;
        let server = rate(200).unwrap();
        assert!((server - 50.0).abs() < 0.01, "{server}");
        assert_eq!(
            rate(300),
            None,
            "a reused pid is a new process, not measured"
        );
        assert!(
            build(&now, None, &HashMap::new())
                .items
                .iter()
                .all(|i| i.cpu_pct.is_none()),
            "one snapshot measures nothing"
        );
    }

    #[test]
    fn reports_the_kernel_leak_from_one_gib() {
        let mut now = machine();
        let leak = build(&now, None, &HashMap::new()).leak.unwrap();
        assert_eq!(leak.zone, "data.kalloc.1024");
        assert_eq!(leak.bytes, Bytes(1 << 30));
        assert_eq!(leak.bytes_per_day, Bytes(1 << 29));

        now.zones[0].in_use = (1 << 20) - 1;
        assert_eq!(build(&now, None, &HashMap::new()).leak, None);

        now.zones[1].in_use = 2 << 20;
        let leak = build(&now, None, &HashMap::new()).leak.unwrap();
        assert_eq!(leak.zone, "data_shared.kalloc.1024");
    }

    #[test]
    fn item_ids_round_trip_through_text() {
        let now = machine();
        for item in build(&now, None, &HashMap::new()).items {
            assert_eq!(item.id.to_string().parse::<ItemId>(), Ok(item.id.clone()));
            assert_eq!(
                serde_json::to_value(&item).unwrap()["id"],
                item.id.to_string()
            );
        }
        assert_eq!(
            "tree:12@345".parse::<ItemId>().map(|id| id.to_string()),
            Ok("tree:12@345".to_owned())
        );
        assert_eq!(
            "app:Google Chrome".parse::<ItemId>(),
            Ok(ItemId::App("Google Chrome".into()))
        );
        for bad in [
            "tree:12",
            "tree:x@1",
            "tree:0@1",
            "tree:-1@1",
            "app:",
            "group",
            "pid:12",
        ] {
            assert!(bad.parse::<ItemId>().is_err(), "{bad}");
        }
    }
}
