use std::collections::HashSet;
use std::fmt;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::thread;
use std::time::{Duration, Instant};

use serde::de::{IntoDeserializer, value};
use serde::{Deserialize, Serialize};

use crate::inventory::{Tree, is_main_exe};
use crate::model::{Action, AppMeta, Inventory, Item, ItemId, Pid, ProcKey, Protected, Snapshot};
use crate::sys::{self, Signal};

const POLL: Duration = Duration::from_millis(500);
const FORCE_WAIT: Duration = Duration::from_secs(1);

/// One `<id>=<action>` argument of `apply`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    pub id: ItemId,
    pub action: Action,
}

impl FromStr for Request {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let (id, action) = text
            .rsplit_once('=')
            .ok_or_else(|| format!("{text:?} is not <id>=<action>"))?;
        Ok(Request {
            id: id.parse().map_err(|e| format!("{e}"))?,
            action: Action::deserialize(action.into_deserializer())
                .map_err(|e: value::Error| format!("{text:?}: {e}"))?,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Refusal {
    /// The id names nothing alive now.
    Gone,
    /// The pid belongs to a process with another start time: it was reused.
    Stale,
    /// The id names live processes of ours but no item: a child inside a
    /// session, or an app name that two running bundles share.
    NotAnItem,
    /// The action is not in `Kind::actions()` for the item's kind.
    NotAllowed,
    CurrentSession,
    NotOurs,
    /// Allowed by the table but not something `act` can do to this item:
    /// not built yet, or an app item with no main process to ask, where only
    /// helpers or extensions of a closed app run.
    Unsupported,
}

impl From<Protected> for Refusal {
    fn from(p: Protected) -> Self {
        match p {
            Protected::CurrentSession => Refusal::CurrentSession,
            Protected::NotOurs => Refusal::NotOurs,
        }
    }
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.serialize(f)
    }
}

/// What `plan` decided for one request. `targets` are the processes the run
/// ends, in the order it acts on them; `keep` runs with none.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Decision {
    Run { how: How, targets: Vec<ProcKey> },
    Refused { reason: Refusal },
}

/// How a run ends its targets.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum How {
    /// `keep`: nothing ends.
    Nothing,
    /// SIGTERM every target, root first; SIGKILL what is left on `--force`.
    Signal,
    /// Ask `main` to quit as the Dock's Quit does, so the app can save its
    /// work, and wait for every target. Never a signal, `--force` or not.
    /// A restart then opens the bundle `reopen` again, in the background.
    Quit {
        main: ProcKey,
        reopen: Option<PathBuf>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum Outcome {
    /// Every target ended; `pids` are the ones signalled, or for an app
    /// every one of its processes the run waited on. A restart is done once
    /// a new process of the bundle runs.
    Done {
        pids: Vec<Pid>,
    },
    /// `pids` are still running. A restart whose app ended but did not come
    /// back has none.
    Survived {
        pids: Vec<Pid>,
    },
    /// A dry run: `pids` are the targets a real run would end, in order.
    WouldRun {
        pids: Vec<Pid>,
    },
    Kept,
    Refused {
        reason: Refusal,
    },
}

impl Outcome {
    /// `apply` exits 0 only when every outcome succeeded. A `gone` id counts:
    /// what it named has already ended.
    pub fn succeeded(&self) -> bool {
        matches!(
            self,
            Outcome::Done { .. }
                | Outcome::WouldRun { .. }
                | Outcome::Kept
                | Outcome::Refused {
                    reason: Refusal::Gone
                }
        )
    }
}

impl Decision {
    /// The outcome of a refusal or a `keep`; `ran` gives it for a decision
    /// that ends its targets.
    fn outcome(&self, ran: impl FnOnce(&How, &[ProcKey]) -> Outcome) -> Outcome {
        match self {
            Decision::Refused { reason } => Outcome::Refused { reason: *reason },
            Decision::Run {
                how: How::Nothing, ..
            } => Outcome::Kept,
            Decision::Run { how, targets } => ran(how, targets),
        }
    }
}

/// One decision per request, in request order. `inventory` must be built from
/// `snapshot`, and both taken now.
pub fn plan(inventory: &Inventory, snapshot: &Snapshot, requests: &[Request]) -> Vec<Decision> {
    let tree = Tree::new(snapshot);
    let guard = Guard {
        inventory,
        snapshot,
        mine: tree.ancestors(snapshot.me).into_iter().collect(),
        my_uid: snapshot.procs.get(&snapshot.me).map(|p| p.uid),
        tree,
    };
    requests
        .iter()
        .map(|req| match guard.decide(req) {
            Ok((how, targets)) => Decision::Run { how, targets },
            Err(reason) => Decision::Refused { reason },
        })
        .collect()
}

struct Guard<'a> {
    inventory: &'a Inventory,
    snapshot: &'a Snapshot,
    tree: Tree<'a>,
    /// This process and its ancestors.
    mine: HashSet<Pid>,
    my_uid: Option<u32>,
}

/// What carrying out an action does to an item's processes.
#[derive(Clone, Copy)]
enum Method {
    Nothing,
    /// Signal the item's tree, root first.
    EndTree,
    /// Ask the app to quit; with `reopen`, open it again once it has.
    QuitApp {
        reopen: bool,
    },
}

/// How each action is carried out, or `None` while it is not built. The one
/// place that knows which actions are built: `plan` refuses the others as
/// `unsupported`, and the TUI offers only the ones `runs_on` accepts.
const fn method(action: Action) -> Option<Method> {
    match action {
        Action::Keep => Some(Method::Nothing),
        Action::Kill | Action::Close => Some(Method::EndTree),
        Action::Quit => Some(Method::QuitApp { reopen: false }),
        Action::Restart => Some(Method::QuitApp { reopen: true }),
        Action::Hibernate => None,
    }
}

pub const fn built(action: Action) -> bool {
    method(action).is_some()
}

/// Whether `plan` runs `action` on `item` once its kind allows it and
/// nothing protects it: the action is built, and an app has a main process
/// to ask.
pub fn runs_on(item: &Item, action: Action) -> bool {
    let has_main = || item.app.as_ref().is_some_and(|app| app.main.is_some());
    built(action) && (!matches!(method(action), Some(Method::QuitApp { .. })) || has_main())
}

impl Guard<'_> {
    /// Earlier arms win: `keep` holds even for a protected item, and a
    /// protected item is refused as such before anything else.
    fn decide(&self, req: &Request) -> Result<(How, Vec<ProcKey>), Refusal> {
        let item = self.resolve(&req.id)?;
        if !item.kind.actions().contains(&req.action) {
            return Err(Refusal::NotAllowed);
        }
        match (method(req.action), item.protected, &item.id, &item.app) {
            (Some(Method::Nothing), ..) => Ok((How::Nothing, Vec::new())),
            (_, Some(p), ..) => Err(p.into()),
            (Some(Method::EndTree), None, ItemId::Tree(root), _) => {
                Ok((How::Signal, self.subtree(root.pid)?))
            }
            (
                Some(Method::QuitApp { reopen }),
                None,
                _,
                Some(AppMeta {
                    bundle,
                    main: Some(main),
                }),
            ) => {
                let how = How::Quit {
                    main: *main,
                    reopen: reopen.then(|| bundle.clone()),
                };
                Ok((how, self.app_processes(item, *main)?))
            }
            (Some(Method::EndTree | Method::QuitApp { .. }) | None, None, ..) => {
                Err(Refusal::Unsupported)
            }
        }
    }

    fn resolve(&self, id: &ItemId) -> Result<&Item, Refusal> {
        if let Some(item) = self.inventory.items.iter().find(|i| &i.id == id) {
            return Ok(item);
        }
        let ItemId::Tree(key) = id else {
            return Err(if self.shared_name(id) {
                Refusal::NotAnItem
            } else {
                Refusal::Gone
            });
        };
        let Some(proc) = self.snapshot.procs.get(&key.pid) else {
            return Err(Refusal::Gone);
        };
        match &proc.own {
            Some(own) if own.start != key.start => Err(Refusal::Stale),
            Some(_) if Some(proc.uid) == self.my_uid => Err(Refusal::NotAnItem),
            _ => Err(Refusal::Gone),
        }
    }

    /// Whether an app id that matched no item names a running bundle: two
    /// bundles share that name, and each has its folder as id.
    fn shared_name(&self, id: &ItemId) -> bool {
        let ItemId::App(name) = id else {
            return false;
        };
        self.inventory.items.iter().any(|item| {
            item.app
                .as_ref()
                .is_some_and(|app| app.bundle.file_stem() == Some(name.as_ref()))
        })
    }

    /// The processes of the app's bundle under `main`, main first: what
    /// ends when the app quits. Others, such as a widget extension the
    /// system runs, outlive it. Refused when ending the app ends this process.
    fn app_processes(&self, item: &Item, main: ProcKey) -> Result<Vec<ProcKey>, Refusal> {
        let mut under = self.subtree(main.pid)?;
        under.retain(|key| item.members.contains(key));
        Ok(under)
    }

    /// `root` and every live descendant of this uid, root first then
    /// breadth-first, unless the tree holds this process or an ancestor.
    fn subtree(&self, root: Pid) -> Result<Vec<ProcKey>, Refusal> {
        let pids = self.tree.subtree(root);
        if pids.iter().any(|pid| self.mine.contains(pid)) {
            return Err(Refusal::CurrentSession);
        }
        Ok(pids
            .into_iter()
            .filter_map(|pid| {
                let proc = self.snapshot.procs.get(&pid)?;
                let own = proc
                    .own
                    .as_ref()
                    .filter(|_| Some(proc.uid) == self.my_uid)?;
                Some(ProcKey {
                    pid,
                    start: own.start,
                })
            })
            .collect())
    }
}

/// Ends every decision's targets together, within one `wait`. A tree gets
/// ram.py's `cmd_kill`: SIGTERM, then SIGKILL what is left if `force`. An app
/// is asked to quit and never signalled. A restart whose app ended opens it
/// again and waits up to `wait` more for it. One outcome per decision.
pub fn execute(decisions: &[Decision], wait: Duration, force: bool) -> Vec<Outcome> {
    let runs: Vec<(&How, &[ProcKey])> = decisions
        .iter()
        .filter_map(|d| match d {
            Decision::Run { how, targets } => Some((how, targets.as_slice())),
            Decision::Refused { .. } => None,
        })
        .collect();
    let mut seen = HashSet::new();
    let mut targets: Vec<ProcKey> = runs.iter().flat_map(|&(_, t)| t).copied().collect();
    targets.retain(|&key| seen.insert(key));
    let signallable: HashSet<ProcKey> = runs
        .iter()
        .filter(|(how, _)| **how == How::Signal)
        .flat_map(|&(_, t)| t)
        .copied()
        .collect();
    let by_signal = |keys: &[ProcKey]| -> Vec<ProcKey> {
        keys.iter()
            .copied()
            .filter(|k| signallable.contains(k))
            .collect()
    };

    let mut signalled = HashSet::new();
    send(&by_signal(&targets), Signal::Term, &mut signalled);
    for (how, _) in &runs {
        if let How::Quit { main, .. } = how {
            sys::quit_app(*main);
        }
    }
    let mut left = settle(&targets, wait);
    let stubborn = by_signal(&left);
    if force && !stubborn.is_empty() {
        send(&stubborn, Signal::Kill, &mut signalled);
        left = settle(&left, FORCE_WAIT);
    }
    let left: HashSet<ProcKey> = left.into_iter().collect();
    let back = reopen(decisions, &left, wait);

    decisions
        .iter()
        .zip(back)
        .map(|(d, back)| {
            d.outcome(|how, targets| {
                let alive = pids(targets, &left);
                match how {
                    _ if !alive.is_empty() => Outcome::Survived { pids: alive },
                    How::Signal => Outcome::Done {
                        pids: pids(targets, &signalled),
                    },
                    How::Quit {
                        reopen: Some(_), ..
                    } if !back => Outcome::Survived { pids: Vec::new() },
                    How::Quit { .. } | How::Nothing => Outcome::Done {
                        pids: targets.iter().map(|k| k.pid).collect(),
                    },
                }
            })
        })
        .collect()
}

/// What `execute` would report, ending nothing: `would_run` with every
/// target in the order a real run would act on them.
pub fn preview(decisions: &[Decision]) -> Vec<Outcome> {
    decisions
        .iter()
        .map(|d| {
            d.outcome(|_, targets| Outcome::WouldRun {
                pids: targets.iter().map(|k| k.pid).collect(),
            })
        })
        .collect()
}

/// Opens again, in the background, the bundle of each restart whose
/// targets all ended, then waits up to `wait` for a process of ours that was
/// not running before to start from each bundle's `Contents/MacOS/`. One flag
/// per decision: whether its app came back.
fn reopen(decisions: &[Decision], left: &HashSet<ProcKey>, wait: Duration) -> Vec<bool> {
    let bundles: Vec<Option<&Path>> = decisions
        .iter()
        .map(|d| match d {
            Decision::Run {
                how:
                    How::Quit {
                        reopen: Some(bundle),
                        ..
                    },
                targets,
            } if !targets.iter().any(|k| left.contains(k)) => Some(bundle.as_path()),
            _ => None,
        })
        .collect();
    let mut back = vec![false; decisions.len()];
    if bundles.iter().all(Option::is_none) {
        return back;
    }
    let before: HashSet<ProcKey> = sys::executables().into_iter().map(|(k, _)| k).collect();
    let opened: Vec<Option<&Path>> = bundles
        .into_iter()
        .map(|bundle| bundle.filter(|&b| sys::open_app(b)))
        .collect();
    poll(wait, || {
        let running = sys::executables();
        for (came, bundle) in back.iter_mut().zip(&opened) {
            *came |= bundle.is_some_and(|b| {
                running
                    .iter()
                    .any(|(key, exe)| !before.contains(key) && is_main_exe(b, exe))
            });
        }
        back.iter()
            .zip(&opened)
            .all(|(&came, b)| came || b.is_none())
    });
    back
}

fn pids(keys: &[ProcKey], among: &HashSet<ProcKey>) -> Vec<Pid> {
    keys.iter()
        .filter(|k| among.contains(k))
        .map(|k| k.pid)
        .collect()
}

fn send(keys: &[ProcKey], sig: Signal, signalled: &mut HashSet<ProcKey>) {
    for &key in keys {
        if sys::signal(key, sig) {
            signalled.insert(key);
        }
    }
}

/// Polls until every key has ended or `limit` passes; returns those still running.
fn settle(keys: &[ProcKey], limit: Duration) -> Vec<ProcKey> {
    let mut left = keys.to_vec();
    poll(limit, || {
        left.retain(|&key| sys::running(key));
        left.is_empty()
    });
    left
}

/// Asks `done` now and every `POLL` after until it says yes or `limit` passes.
fn poll(limit: Duration, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + limit;
    while !done() {
        let now = Instant::now();
        if now >= deadline {
            return;
        }
        thread::sleep(POLL.min(deadline - now));
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use crate::inventory;
    use crate::model::{
        Action, AppMeta, Bytes, Host, Inventory, Item, ItemId, Kind, OwnProc, Pid, Proc, ProcKey,
        Protected, Snapshot, StartTime,
    };

    use super::{Decision, How, Outcome, Refusal, Request, built, plan, preview};

    const T0: u64 = 1_900_000_000;
    const UID: u32 = 501;
    const ME: i32 = 106;

    fn key(pid: i32) -> ProcKey {
        ProcKey {
            pid: Pid(pid),
            start: StartTime(T0 + pid as u64),
        }
    }

    fn tree(pid: i32) -> String {
        ItemId::Tree(key(pid)).to_string()
    }

    fn proc(pid: i32, ppid: i32, uid: u32, live: bool) -> Proc {
        Proc {
            pid: Pid(pid),
            ppid: Pid(ppid),
            uid,
            comm: format!("p{pid}"),
            path: Some(format!("/home/u/bin/p{pid}").into()),
            own: live.then(|| OwnProc {
                start: key(pid).start,
                tty: None,
                args: Vec::new(),
                cwd: None,
                footprint: Bytes(1),
                cpu_time_ns: 0,
                listen_ports: Vec::new(),
            }),
        }
    }

    fn ours(pid: i32, ppid: i32) -> Proc {
        proc(pid, ppid, UID, true)
    }

    fn app(pid: i32, ppid: i32, path: &str) -> Proc {
        Proc {
            path: Some(path.into()),
            ..ours(pid, ppid)
        }
    }

    /// Process 106 runs this command inside the agent session 103, which an
    /// orchestrator 400 started. 200 is a server tree with a grandchild, a
    /// child of another user (with a child of ours below it) and a zombie.
    /// Apps: Chat with a helper and a widget the system runs, the Dock, the
    /// widget of a closed Notes, and two bundles named Foo.
    fn snapshot() -> Snapshot {
        let procs = [
            Proc {
                path: Some("/sbin/launchd".into()),
                ..proc(1, 0, 0, false)
            },
            ours(400, 1),
            ours(102, 400),
            ours(103, 102),
            ours(105, 103),
            ours(ME, 105),
            ours(200, 1),
            ours(201, 200),
            ours(203, 200),
            proc(204, 200, 0, true),
            proc(205, 200, UID, false),
            ours(202, 201),
            ours(206, 204),
            ours(300, 1),
            ours(301, 300),
            ours(500, 1),
            ours(600, 1),
            ours(700, 1),
            app(800, 1, "/Applications/Chat.app/Contents/MacOS/Chat"),
            app(
                801,
                800,
                "/Applications/Chat.app/Contents/Frameworks/Chat Helper.app/Contents/MacOS/Chat Helper",
            ),
            app(
                802,
                1,
                "/Applications/Chat.app/Contents/PlugIns/Widget.appex/Contents/MacOS/Widget",
            ),
            app(
                900,
                1,
                "/System/Library/CoreServices/Dock.app/Contents/MacOS/Dock",
            ),
            app(
                930,
                1,
                "/Applications/Notes.app/Contents/PlugIns/Widget.appex/Contents/MacOS/Widget",
            ),
            app(910, 1, "/Applications/Foo.app/Contents/MacOS/Foo"),
            app(920, 1, "/home/u/Applications/Foo.app/Contents/MacOS/Foo"),
        ];
        Snapshot {
            taken_at_ms: T0 * 1000,
            home: "/home/u".into(),
            me: Pid(ME),
            procs: procs.into_iter().map(|p| (p.pid, p)).collect(),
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
        }
    }

    /// An app item is Chat's processes, whatever its id says.
    fn item(id: &str, kind: Kind, protected: Option<Protected>) -> Item {
        let app = (kind == Kind::App).then(|| AppMeta {
            bundle: "/Applications/Chat.app".into(),
            main: Some(key(800)),
        });
        Item {
            id: id.parse().unwrap(),
            key: None,
            kind,
            title: String::new(),
            footprint: Bytes(0),
            members: if app.is_some() {
                vec![key(800), key(801)]
            } else {
                Vec::new()
            },
            host: None,
            tty: None,
            age_secs: 0,
            idle_secs: None,
            cpu_pct: None,
            ports: Vec::new(),
            cwd: None,
            protected,
            preselected: Action::Keep,
            agent: None,
            app,
        }
    }

    fn inventory(items: Vec<Item>) -> Inventory {
        Inventory {
            taken_at: T0,
            host: snapshot().host,
            uptime_secs: 0,
            leak: None,
            other_users_procs: 0,
            items,
        }
    }

    /// The orchestrator 400 is left unmarked on purpose: `plan` must find this
    /// process in its tree by itself.
    fn machine() -> Inventory {
        inventory(vec![
            item(
                &tree(103),
                Kind::AgentSession,
                Some(Protected::CurrentSession),
            ),
            item(&tree(400), Kind::Other, None),
            item(&tree(200), Kind::DevServer, None),
            item(&tree(300), Kind::AgentSession, None),
            item(&tree(500), Kind::Daemon, Some(Protected::NotOurs)),
            item("app:Chat", Kind::App, None),
            item("group:zsh", Kind::System, Some(Protected::NotOurs)),
        ])
    }

    fn decide(inv: &Inventory, requests: &[&str]) -> Vec<Decision> {
        let requests: Vec<Request> = requests.iter().map(|r| r.parse().unwrap()).collect();
        plan(inv, &snapshot(), &requests)
    }

    fn refused(reason: Refusal) -> Decision {
        Decision::Refused { reason }
    }

    fn run(how: How, pids: &[i32]) -> Decision {
        Decision::Run {
            how,
            targets: pids.iter().map(|&pid| key(pid)).collect(),
        }
    }

    fn quit(main: i32, reopen: Option<&str>) -> How {
        How::Quit {
            main: key(main),
            reopen: reopen.map(Into::into),
        }
    }

    /// `plan` on the inventory `inventory::build` makes of `snapshot()`.
    fn decide_built(requests: &[&str]) -> Vec<Decision> {
        let snap = snapshot();
        let inv = inventory::build(&snap, None, &HashMap::new());
        let requests: Vec<Request> = requests.iter().map(|r| r.parse().unwrap()).collect();
        plan(&inv, &snap, &requests)
    }

    #[test]
    fn ends_the_whole_tree_root_first_with_only_our_live_processes() {
        let decisions = decide(
            &machine(),
            &[
                &format!("{}=kill", tree(200)),
                &format!("{}=close", tree(300)),
            ],
        );
        assert_eq!(
            decisions,
            [
                run(How::Signal, &[200, 201, 203, 202, 206]),
                run(How::Signal, &[300, 301]),
            ]
        );
    }

    #[test]
    fn quits_and_restarts_an_ordinary_app_but_refuses_a_system_one() {
        let decisions = decide_built(&[
            "app:Chat=quit",
            "app:Chat=restart",
            "app:Dock=quit",
            "app:Dock=restart",
            "app:Dock=keep",
            "app:Chat=kill",
            "app:Notes=quit",
        ]);
        assert_eq!(
            decisions,
            [
                run(quit(800, None), &[800, 801]),
                run(quit(800, Some("/Applications/Chat.app")), &[800, 801]),
                refused(Refusal::NotOurs),
                refused(Refusal::NotOurs),
                run(How::Nothing, &[]),
                refused(Refusal::NotAllowed),
                refused(Refusal::Unsupported),
            ],
            "the widget 802 outlives Chat, so quitting does not wait on it"
        );
    }

    #[test]
    fn an_app_name_two_bundles_share_names_no_item() {
        let decisions = decide_built(&[
            "app:Foo=quit",
            "app:/home/u/Applications/Foo.app=quit",
            "app:Bar=quit",
        ]);
        assert_eq!(
            decisions,
            [
                refused(Refusal::NotAnItem),
                run(quit(920, None), &[920]),
                refused(Refusal::Gone),
            ]
        );
    }

    #[test]
    fn refuses_ids_that_name_nothing_now() {
        let reused = ItemId::Tree(ProcKey {
            pid: Pid(200),
            start: StartTime(T0 + 1),
        });
        let decisions = decide(
            &machine(),
            &[
                &format!("{reused}=kill"),
                &format!("{}=kill", ItemId::Tree(key(999))),
                &format!("{}=kill", ItemId::Tree(key(205))),
                &format!("{}=kill", ItemId::Tree(key(204))),
                "app:Gone=keep",
                "group:gone=kill",
            ],
        );
        assert_eq!(
            decisions,
            [
                refused(Refusal::Stale),
                refused(Refusal::Gone),
                refused(Refusal::Gone),
                refused(Refusal::Gone),
                refused(Refusal::Gone),
                refused(Refusal::Gone),
            ]
        );
    }

    #[test]
    fn refuses_a_live_member_of_an_item_as_not_an_item() {
        let decisions = decide(
            &machine(),
            &[
                &format!("{}=kill", tree(201)),
                &format!("{}=keep", tree(202)),
                &format!("{}=close", tree(ME)),
            ],
        );
        assert_eq!(decisions, vec![refused(Refusal::NotAnItem); 3]);
    }

    #[test]
    fn a_dry_run_names_the_targets_and_keeps_keeps_and_refusals() {
        let decisions = decide(
            &machine(),
            &[
                &format!("{}=kill", tree(200)),
                &format!("{}=keep", tree(300)),
                &format!("{}=kill", tree(201)),
                &format!("{}=close", tree(103)),
            ],
        );
        let outcomes = preview(&decisions);
        assert_eq!(
            outcomes,
            [
                Outcome::WouldRun {
                    pids: [200, 201, 203, 202, 206].map(Pid).to_vec(),
                },
                Outcome::Kept,
                Outcome::Refused {
                    reason: Refusal::NotAnItem,
                },
                Outcome::Refused {
                    reason: Refusal::CurrentSession,
                },
            ]
        );
        let succeeded: Vec<bool> = outcomes.iter().map(Outcome::succeeded).collect();
        assert_eq!(succeeded, [true, true, false, false]);
    }

    #[test]
    fn refuses_actions_the_kind_does_not_offer() {
        let decisions = decide(
            &machine(),
            &[
                &format!("{}=restart", tree(200)),
                &format!("{}=kill", tree(300)),
                "app:Chat=kill",
                "group:zsh=kill",
            ],
        );
        assert_eq!(decisions, vec![refused(Refusal::NotAllowed); 4]);
    }

    #[test]
    fn keeps_protected_items_but_ends_none() {
        let decisions = decide(
            &machine(),
            &[
                &format!("{}=close", tree(103)),
                &format!("{}=keep", tree(103)),
                &format!("{}=kill", tree(500)),
                "group:zsh=keep",
            ],
        );
        assert_eq!(
            decisions,
            [
                refused(Refusal::CurrentSession),
                run(How::Nothing, &[]),
                refused(Refusal::NotOurs),
                run(How::Nothing, &[]),
            ]
        );
    }

    #[test]
    fn refuses_a_tree_holding_this_process_even_when_unmarked() {
        let decisions = decide(&machine(), &[&format!("{}=kill", tree(400))]);
        assert_eq!(decisions, [refused(Refusal::CurrentSession)]);
    }

    #[test]
    fn reports_allowed_actions_not_built_yet() {
        let decisions = decide(&machine(), &[&format!("{}=hibernate", tree(300))]);
        assert_eq!(decisions, [refused(Refusal::Unsupported)]);
    }

    const KINDS: [Kind; 6] = [
        Kind::AgentSession,
        Kind::DevServer,
        Kind::Daemon,
        Kind::Other,
        Kind::App,
        Kind::System,
    ];
    const ACTIONS: [Action; 6] = [
        Action::Keep,
        Action::Kill,
        Action::Hibernate,
        Action::Close,
        Action::Restart,
        Action::Quit,
    ];

    /// Fails to compile when a variant is added, so the lists above stay whole.
    fn every_variant_listed(kind: Kind, action: Action) {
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
    }

    #[test]
    fn every_kind_and_action_follows_the_action_table() {
        for kind in KINDS {
            let inv = inventory(vec![item(&tree(200), kind, None)]);
            for action in ACTIONS {
                every_variant_listed(kind, action);
                let decision = decide(&inv, &[&format!("{}={action}", tree(200))]).remove(0);
                assert_eq!(
                    decision != refused(Refusal::NotAllowed),
                    kind.actions().contains(&action),
                    "{kind:?} {action:?}: {decision:?}"
                );
                assert_eq!(
                    decision == refused(Refusal::Unsupported),
                    kind.actions().contains(&action) && !built(action),
                    "{kind:?} {action:?}: {decision:?}"
                );
            }
        }
    }

    #[test]
    fn parses_requests_and_rejects_the_rest() {
        assert_eq!(
            "tree:12@345=kill".parse(),
            Ok(Request {
                id: ItemId::Tree(ProcKey {
                    pid: Pid(12),
                    start: StartTime(345),
                }),
                action: Action::Kill,
            })
        );
        assert_eq!(
            "app:Google Chrome=quit".parse(),
            Ok(Request {
                id: ItemId::App("Google Chrome".into()),
                action: Action::Quit,
            })
        );
        for bad in [
            "nonsense",
            "tree:12@345",
            "tree:12@345=",
            "tree:12@345=Kill",
            "tree:12@345=explode",
            "=kill",
            "tree:0@1=kill",
            "app:=keep",
        ] {
            assert!(bad.parse::<Request>().is_err(), "{bad}");
        }
    }
}
