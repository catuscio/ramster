use std::collections::HashSet;
use std::fmt;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::thread;
use std::time::{Duration, Instant};

use serde::de::{IntoDeserializer, value};
use serde::{Deserialize, Serialize};

use crate::cmux::{Call, Cmux};
use crate::inventory::{Tree, is_main_exe};
use crate::model::{
    Action, App, Inventory, Item, ItemId, Pid, ProcKey, ProcTree, Protected, Snapshot, What,
};
use crate::sys::{self, Signal};

const POLL: Duration = Duration::from_millis(500);
const FORCE_WAIT: Duration = Duration::from_secs(1);
/// How long cmux gets to answer one call.
const CMUX_WAIT: Duration = Duration::from_secs(15);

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
    /// Allowed by the table but not something `act` can do to this item: a
    /// session outside a cmux tab, or with no cmux running, cannot
    /// hibernate; an app item with no main process, where only helpers or
    /// extensions of a closed app run, cannot be asked to quit.
    Unsupported,
    /// The request to quit could not be sent: the app's main process ended
    /// first, or the system does not know it as an app it launched. Found
    /// only when a run asks, so nothing waits on its processes.
    NotSent,
}

impl From<Protected> for Refusal {
    fn from(p: Protected) -> Self {
        match p {
            Protected::CurrentSession => Refusal::CurrentSession,
            Protected::NotOurs => Refusal::NotOurs,
        }
    }
}

/// What a person reads: what happened, and what to do where there is
/// something to do. `--json` prints the snake_case name instead.
impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Refusal::Gone => "nothing by this id is running",
            Refusal::Stale => {
                "the pid now belongs to another process; take a fresh id from `ramster list`"
            }
            Refusal::NotAnItem => "not an item; ids come from `ramster list`",
            Refusal::NotAllowed => "this kind of item does not take that action",
            Refusal::CurrentSession => "it holds the session this ramster runs in",
            Refusal::NotOurs => "it belongs to the system or another user",
            Refusal::Unsupported => {
                "hibernate needs a session in a cmux tab with cmux running, and quit an app process to ask"
            }
            Refusal::NotSent => "the request to quit could not be sent; quit the app itself",
        })
    }
}

/// What `plan` decided for one request. Only `plan` makes one, so `execute`
/// acts only on what `plan` approved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Decision(Verdict);

#[derive(Clone, Debug, PartialEq, Eq)]
enum Verdict {
    /// `keep`: nothing ends.
    Keep,
    /// `targets` are the processes the run ends, in the order it acts on them.
    Run {
        how: How,
        targets: Vec<ProcKey>,
    },
    Refused(Refusal),
    /// cmux turned down the call that runs it, saying this. Found only when
    /// a run makes the call, so nothing waits on its processes.
    Declined(String),
}

impl Decision {
    /// The processes the run ends, in the order it acts on them, none for
    /// `keep`; or why `plan` refused the request.
    pub fn targets(&self) -> Result<&[ProcKey], Refusal> {
        match &self.0 {
            Verdict::Keep => Ok(&[]),
            Verdict::Run { targets, .. } => Ok(targets),
            Verdict::Refused(reason) => Err(*reason),
            Verdict::Declined(_) => Ok(&[]),
        }
    }
}

/// How a run ends its targets.
#[derive(Clone, Debug, PartialEq, Eq)]
enum How {
    /// SIGTERM every target, root first; SIGKILL what is left on `--force`.
    Signal,
    /// Ask `main` to quit as the Dock's Quit does, so the app can save its
    /// work, and wait for every target. Never a signal, `--force` or not.
    /// A restart then opens the bundle `reopen` again, in the background.
    Quit {
        main: ProcKey,
        reopen: Option<PathBuf>,
    },
    /// Make the cmux call, then wait for every target to end; SIGKILL what
    /// is left on `--force`. Never SIGTERM: cmux ends what it stops.
    Cmux(Call),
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
    /// A dry run: `pids` are the targets a real run would end, in order,
    /// and `call` the cmux command line it would run first, if any. `--json`
    /// leaves `call` out.
    WouldRun {
        pids: Vec<Pid>,
        #[serde(skip)]
        call: Option<String>,
    },
    Kept,
    Refused {
        reason: Refusal,
    },
    /// cmux turned the call down; `reason` is what it said.
    Declined {
        reason: String,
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

impl Verdict {
    /// The outcome of a `keep`, a refusal or a call cmux declined; `ran`
    /// gives it for a run.
    fn outcome(&self, ran: impl FnOnce(&How, &[ProcKey]) -> Outcome) -> Outcome {
        match self {
            Verdict::Keep => Outcome::Kept,
            Verdict::Run { how, targets } => ran(how, targets),
            Verdict::Refused(reason) => Outcome::Refused { reason: *reason },
            Verdict::Declined(said) => Outcome::Declined {
                reason: said.clone(),
            },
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
        tree,
        cmux: Cmux::running(inventory),
    };
    requests
        .iter()
        .map(|req| Decision(guard.decide(req).unwrap_or_else(Verdict::Refused)))
        .collect()
}

struct Guard<'a> {
    inventory: &'a Inventory,
    snapshot: &'a Snapshot,
    tree: Tree<'a>,
    /// This process and its ancestors.
    mine: HashSet<Pid>,
    /// The cmux app whose tool takes a session's calls, if one runs.
    cmux: Option<Cmux>,
}

/// What carrying out an action does to an item's processes, before `plan`
/// knows which processes: the cases of `Verdict` and `How` it becomes.
#[derive(Clone, Copy)]
enum Method {
    Keep,
    /// Signal the item's tree, root first.
    Signal,
    /// Close the session's cmux tab; signal its tree, as `Signal`, when it
    /// is in none.
    Close,
    /// Ask cmux to hibernate the session's tab; only in one.
    Hibernate,
    /// Ask the app to quit; with `reopen`, open it again once it has.
    Quit {
        reopen: bool,
    },
}

/// How each action is carried out: the one table `plan` and `runs_on` read.
const fn method(action: Action) -> Method {
    match action {
        Action::Keep => Method::Keep,
        Action::Kill => Method::Signal,
        Action::Close => Method::Close,
        Action::Hibernate => Method::Hibernate,
        Action::Quit => Method::Quit { reopen: false },
        Action::Restart => Method::Quit { reopen: true },
    }
}

/// Whether `plan` runs `action` on `item` once its kind allows it and
/// nothing protects it: a session hibernates only in a cmux tab, and an app
/// needs a main process to ask. The TUI offers only these, and the rules
/// preselect only these.
pub fn runs_on(item: &Item, action: Action) -> bool {
    match method(action) {
        Method::Keep | Method::Signal | Method::Close => true,
        Method::Hibernate => matches!(&item.what, What::AgentSession(s) if s.cmux.is_some()),
        Method::Quit { .. } => matches!(&item.what, What::App(app) if app.main.is_some()),
    }
}

impl Guard<'_> {
    /// `keep` holds even for a protected item, and a protected item is
    /// refused as such before anything else. A session in a cmux tab goes
    /// through cmux while cmux runs.
    fn decide(&self, req: &Request) -> Result<Verdict, Refusal> {
        let item = self.resolve(&req.id)?;
        if !item.kind().actions().contains(&req.action) {
            return Err(Refusal::NotAllowed);
        }
        let method = method(req.action);
        if let Method::Keep = method {
            return Ok(Verdict::Keep);
        }
        if let Some(p) = item.protected {
            return Err(p.into());
        }
        let run = |how, tree: &ProcTree| -> Result<Verdict, Refusal> {
            let targets = self.subtree(tree.root.pid)?;
            Ok(Verdict::Run { how, targets })
        };
        match (method, &item.what) {
            (Method::Hibernate, What::AgentSession(session)) => match (&session.cmux, &self.cmux) {
                (Some(tab), Some(cmux)) => run(How::Cmux(cmux.hibernate(tab)), &session.tree),
                _ => Err(Refusal::Unsupported),
            },
            (Method::Close, What::AgentSession(session)) => match (&session.cmux, &self.cmux) {
                (Some(tab), Some(cmux)) => run(How::Cmux(cmux.close(tab)), &session.tree),
                _ => run(How::Signal, &session.tree),
            },
            (Method::Signal, What::DevServer(dev) | What::Daemon(dev) | What::Other(dev)) => {
                run(How::Signal, &dev.tree)
            }
            (
                Method::Quit { reopen },
                What::App(App {
                    bundle,
                    main: Some(main),
                    ..
                }),
            ) => Ok(Verdict::Run {
                how: How::Quit {
                    main: *main,
                    reopen: reopen.then(|| bundle.clone()),
                },
                targets: self.app_processes(item, *main)?,
            }),
            _ => Err(Refusal::Unsupported),
        }
    }

    fn resolve(&self, id: &ItemId) -> Result<&Item, Refusal> {
        if let Some(item) = self.inventory.items.iter().find(|i| i.id() == *id) {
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
            Some(_) => Err(Refusal::NotAnItem),
            None => Err(Refusal::Gone),
        }
    }

    /// Whether an app id that matched no item names a running bundle: two
    /// bundles share that name, and each has its folder as id.
    fn shared_name(&self, id: &ItemId) -> bool {
        let ItemId::App(name) = id else {
            return false;
        };
        self.inventory.items.iter().any(|item| {
            matches!(&item.what, What::App(app) if app.bundle.file_stem() == Some(name.as_ref()))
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

    /// `root` and every descendant with `own` (ours and not a zombie), root
    /// first then breadth-first, unless the tree holds this process or an
    /// ancestor.
    fn subtree(&self, root: Pid) -> Result<Vec<ProcKey>, Refusal> {
        let pids = self.tree.subtree(root);
        if pids.iter().any(|pid| self.mine.contains(pid)) {
            return Err(Refusal::CurrentSession);
        }
        Ok(pids
            .into_iter()
            .filter_map(|pid| {
                let own = self.snapshot.procs.get(&pid)?.own.as_ref()?;
                Some(ProcKey {
                    pid,
                    start: own.start,
                })
            })
            .collect())
    }
}

/// Ends every decision's targets together, within one `wait`. A tree gets
/// SIGTERM, a session in cmux the cmux call, then SIGKILL on what is left of
/// either if `force`. An app is asked to quit and never signalled; one whose
/// request does not go out is refused as `not_sent` at once and waits on
/// nothing, as does a call cmux declines. A restart whose app ended opens it
/// again and waits up to `wait` more for it. One outcome per decision.
pub fn execute(decisions: &[Decision], wait: Duration, force: bool) -> Vec<Outcome> {
    let of = |wanted: fn(&How) -> bool| {
        let verdicts = decisions.iter().map(|d| &d.0);
        run_targets(verdicts.filter(move |v| matches!(v, Verdict::Run { how, .. } if wanted(how))))
    };
    let trees = of(|how| matches!(how, How::Signal));
    let signallable: HashSet<ProcKey> = of(|how| matches!(how, How::Signal | How::Cmux(_)))
        .into_iter()
        .collect();
    let mut signalled = HashSet::new();
    send(&trees, Signal::Term, &mut signalled);
    let verdicts: Vec<Verdict> = decisions.iter().map(|d| ask(&d.0)).collect();
    let mut left = settle(&run_targets(verdicts.iter()), wait);
    let stubborn: Vec<ProcKey> = left
        .iter()
        .copied()
        .filter(|k| signallable.contains(k))
        .collect();
    if force && !stubborn.is_empty() {
        send(&stubborn, Signal::Kill, &mut signalled);
        left = settle(&left, FORCE_WAIT);
    }
    let left: HashSet<ProcKey> = left.into_iter().collect();
    let back = reopen(&verdicts, &left, wait);

    verdicts
        .iter()
        .zip(back)
        .map(|(verdict, back)| {
            verdict.outcome(|how, targets| {
                let alive = pids(targets, &left);
                match how {
                    _ if !alive.is_empty() => Outcome::Survived { pids: alive },
                    How::Signal => Outcome::Done {
                        pids: pids(targets, &signalled),
                    },
                    How::Quit {
                        reopen: Some(_), ..
                    } if !back => Outcome::Survived { pids: Vec::new() },
                    How::Quit { .. } | How::Cmux(_) => Outcome::Done {
                        pids: targets.iter().map(|k| k.pid).collect(),
                    },
                }
            })
        })
        .collect()
}

/// What `execute` would report, ending nothing: `would_run` with every
/// target in the order a real run would act on them, and the cmux call it
/// would make.
pub fn preview(decisions: &[Decision]) -> Vec<Outcome> {
    decisions
        .iter()
        .map(|d| {
            d.0.outcome(|how, targets| Outcome::WouldRun {
                pids: targets.iter().map(|k| k.pid).collect(),
                call: match how {
                    How::Cmux(call) => Some(call.to_string()),
                    How::Signal | How::Quit { .. } => None,
                },
            })
        })
        .collect()
}

/// Asks the app of a quit or a restart to quit, and makes a session's cmux
/// call. The verdict comes back as it was once the request went out or cmux
/// took the call; refused as `not_sent` when the request did not go out,
/// and declined with what cmux said when it turned the call down. Any other
/// verdict comes back as it was.
fn ask(verdict: &Verdict) -> Verdict {
    match verdict {
        Verdict::Run {
            how: How::Quit { main, .. },
            ..
        } if !sys::quit_app(*main) => Verdict::Refused(Refusal::NotSent),
        Verdict::Run {
            how: How::Cmux(call),
            ..
        } => match call.run(CMUX_WAIT) {
            Ok(_) => verdict.clone(),
            Err(said) => Verdict::Declined(said),
        },
        verdict => verdict.clone(),
    }
}

/// The targets of the verdicts that run, each once, in the order they come.
fn run_targets<'a>(verdicts: impl Iterator<Item = &'a Verdict>) -> Vec<ProcKey> {
    let mut seen = HashSet::new();
    verdicts
        .flat_map(|v| match v {
            Verdict::Run { targets, .. } => targets.as_slice(),
            Verdict::Keep | Verdict::Refused(_) | Verdict::Declined(_) => &[],
        })
        .copied()
        .filter(|&key| seen.insert(key))
        .collect()
}

/// Opens again, in the background, the bundle of each restart whose
/// targets all ended, then waits up to `wait` for a process of ours that was
/// not running before to start from each bundle's `Contents/MacOS/`. One flag
/// per verdict: whether its app came back.
fn reopen(verdicts: &[Verdict], left: &HashSet<ProcKey>, wait: Duration) -> Vec<bool> {
    let bundles: Vec<Option<&Path>> = verdicts
        .iter()
        .map(|v| match v {
            Verdict::Run {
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
    let mut back = vec![false; verdicts.len()];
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
    use std::time::Duration;

    use crate::cmux::Cmux;
    use crate::fixture::{self, ME, key, spec, tree};
    use crate::model::{
        Action, App, Bytes, CmuxTab, Dev, Inventory, Item, ItemId, Kind, Pid, Proc, ProcKey,
        Protected, Session, Snapshot, StartTime, What,
    };
    use crate::run::Run;

    use super::{
        Decision, How, Outcome, Refusal, Request, Verdict, execute, plan, preview, runs_on,
    };

    /// The standard machine, where this process 106 runs inside the agent
    /// session 103 below the terminal 100. The dev server 200 also has a
    /// child 203, a grandchild 202 under 201, a child 204 of another user
    /// (with a child 206 of ours below it) and a zombie 205, and the session
    /// 300 has a child 302. Apps: Chat with a helper and a widget the system
    /// runs, the Dock, the widget of a closed Clock, and two bundles named
    /// Foo.
    fn snapshot() -> Snapshot {
        let mut procs = fixture::procs();
        procs.extend(
            [
                spec(203, 200, "/home/u/bin/watch", &["watch"]),
                spec(202, 201, "/home/u/bin/watch", &["watch"]),
                spec(204, 200, "/usr/bin/sudo", &[]).theirs(),
                spec(206, 204, "/home/u/bin/watch", &["watch"]),
                spec(205, 200, "/home/u/bin/watch", &[]).zombie(),
                spec(302, 300, "/usr/local/bin/node", &["node", "mcp.js"]),
                spec(
                    502,
                    1,
                    "/Applications/Chat.app/Contents/PlugIns/Widget.appex/Contents/MacOS/Widget",
                    &[],
                ),
                spec(
                    900,
                    1,
                    "/System/Library/CoreServices/Dock.app/Contents/MacOS/Dock",
                    &[],
                ),
                spec(
                    930,
                    1,
                    "/Applications/Clock.app/Contents/PlugIns/Widget.appex/Contents/MacOS/Widget",
                    &[],
                ),
                spec(910, 1, "/Applications/Foo.app/Contents/MacOS/Foo", &[]),
                spec(
                    920,
                    1,
                    "/home/u/Applications/Foo.app/Contents/MacOS/Foo",
                    &[],
                ),
            ]
            .map(Proc::from),
        );
        fixture::snapshot(procs)
    }

    /// An item of `kind`: a session outside cmux or a dev tree, rooted at
    /// `pid`; for an app, Chat's processes, and for a system kind the group
    /// zsh, whatever `pid` is.
    fn item(kind: Kind, pid: i32, protected: Option<Protected>) -> Item {
        let tree = fixture::root(key(pid));
        let dev = || Dev {
            tree: tree.clone(),
            key: None,
        };
        let what = match kind {
            Kind::AgentSession => What::AgentSession(Session {
                tree: tree.clone(),
                agent: None,
                idle_secs: None,
                cmux: None,
            }),
            Kind::DevServer => What::DevServer(dev()),
            Kind::Daemon => What::Daemon(dev()),
            Kind::Other => What::Other(dev()),
            Kind::App => What::App(App {
                id: "Chat".into(),
                bundle: "/Applications/Chat.app".into(),
                main: Some(key(500)),
            }),
            Kind::System => What::System("zsh".into()),
        };
        Item {
            protected,
            members: if kind == Kind::App {
                vec![key(500), key(501)]
            } else {
                Vec::new()
            },
            ..fixture::item(what)
        }
    }

    /// The inventory of `snapshot()` with these items instead of its own.
    fn inventory(items: Vec<Item>) -> Inventory {
        Inventory {
            items,
            ..fixture::inventory(&snapshot())
        }
    }

    /// Items picked by hand. The terminal 100, above this process's session,
    /// is left unmarked on purpose: `plan` must find this process in its
    /// tree by itself.
    fn machine() -> Inventory {
        inventory(vec![
            item(Kind::AgentSession, 103, Some(Protected::CurrentSession)),
            item(Kind::Other, 100, None),
            item(Kind::DevServer, 200, None),
            item(Kind::AgentSession, 300, None),
            item(Kind::Daemon, 400, Some(Protected::NotOurs)),
            item(Kind::App, 500, None),
            item(Kind::System, 0, Some(Protected::NotOurs)),
        ])
    }

    fn decide(inv: &Inventory, requests: &[&str]) -> Vec<Decision> {
        let requests: Vec<Request> = requests.iter().map(|r| r.parse().unwrap()).collect();
        plan(inv, &snapshot(), &requests)
    }

    fn refused(reason: Refusal) -> Decision {
        Decision(Verdict::Refused(reason))
    }

    fn kept() -> Decision {
        Decision(Verdict::Keep)
    }

    fn run(how: How, pids: &[i32]) -> Decision {
        Decision(Verdict::Run {
            how,
            targets: pids.iter().map(|&pid| key(pid)).collect(),
        })
    }

    fn quit(main: i32, reopen: Option<&str>) -> How {
        How::Quit {
            main: key(main),
            reopen: reopen.map(Into::into),
        }
    }

    /// `plan` on the inventory `inventory::build` makes of `snapshot()`.
    fn decide_built(requests: &[&str]) -> Vec<Decision> {
        decide(&fixture::inventory(&snapshot()), requests)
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
                run(How::Signal, &[300, 302]),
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
            "app:Clock=quit",
        ]);
        assert_eq!(
            decisions,
            [
                run(quit(500, None), &[500, 501]),
                run(quit(500, Some("/Applications/Chat.app")), &[500, 501]),
                refused(Refusal::NotOurs),
                refused(Refusal::NotOurs),
                kept(),
                refused(Refusal::NotAllowed),
                refused(Refusal::Unsupported),
            ],
            "the widget 502 outlives Chat, so quitting does not wait on it"
        );
    }

    /// Chat's main process 500 started in 2033 by the fixture's clock, so
    /// it names no running process and the request to quit never goes out:
    /// no app is asked, opened or signalled. That such a run also skips the
    /// wait shows only on a live app, whose processes are still running.
    #[test]
    fn a_quit_request_that_cannot_be_sent_is_refused_and_ends_nothing() {
        let decisions = decide_built(&["app:Chat=quit", "app:Chat=restart", "app:Dock=keep"]);
        assert_eq!(
            decisions[..2],
            [
                run(quit(500, None), &[500, 501]),
                run(quit(500, Some("/Applications/Chat.app")), &[500, 501]),
            ]
        );
        let outcomes = execute(&decisions, Duration::from_secs(5), false);
        let not_sent = Outcome::Refused {
            reason: Refusal::NotSent,
        };
        assert_eq!(outcomes, [not_sent.clone(), not_sent, Outcome::Kept]);
        let run = Run {
            before: snapshot(),
            decisions,
            outcomes,
            after: None,
        };
        assert_eq!(
            run.ended(),
            (0, Bytes(0)),
            "a request that did not go out ended nothing"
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
            start: StartTime(1),
            ..key(200)
        });
        let decisions = decide(
            &machine(),
            &[
                &format!("{reused}=kill"),
                &format!("{}=kill", tree(999)),
                &format!("{}=kill", tree(205)),
                &format!("{}=kill", tree(204)),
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
                    call: None,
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
                &format!("{}=kill", tree(400)),
                "group:zsh=keep",
            ],
        );
        assert_eq!(
            decisions,
            [
                refused(Refusal::CurrentSession),
                kept(),
                refused(Refusal::NotOurs),
                kept(),
            ]
        );
    }

    #[test]
    fn refuses_a_tree_holding_this_process_even_when_unmarked() {
        let decisions = decide(&machine(), &[&format!("{}=kill", tree(100))]);
        assert_eq!(decisions, [refused(Refusal::CurrentSession)]);
    }

    /// The standard machine with cmux running (700) and an agent session
    /// 800 started in its tab, under a shell 801.
    fn in_cmux(cmux_running: bool) -> (Snapshot, Inventory) {
        let mut procs = fixture::procs();
        procs.extend(
            [
                spec(801, 100, "/bin/zsh", &["-zsh"]).cmux("S-800", "W-1"),
                spec(800, 801, "/home/u/.local/bin/claude", &["claude"]).cmux("S-800", "W-1"),
                spec(802, 800, "/usr/local/bin/node", &["node", "mcp.js"]).cmux("S-800", "W-1"),
            ]
            .map(Proc::from),
        );
        if cmux_running {
            procs.push(spec(700, 1, "/Applications/cmux.app/Contents/MacOS/cmux", &[]).into());
        }
        let snapshot = fixture::snapshot(procs);
        let inventory = fixture::inventory(&snapshot);
        (snapshot, inventory)
    }

    fn decide_in(machine: &(Snapshot, Inventory), requests: &[&str]) -> Vec<Decision> {
        let requests: Vec<Request> = requests.iter().map(|r| r.parse().unwrap()).collect();
        plan(&machine.1, &machine.0, &requests)
    }

    fn tab() -> CmuxTab {
        CmuxTab {
            surface: "S-800".into(),
            workspace: "W-1".into(),
        }
    }

    #[test]
    fn a_session_in_cmux_hibernates_and_closes_through_cmux() {
        let machine = in_cmux(true);
        let cmux = Cmux::at("/Applications/cmux.app".into());
        let decisions = decide_in(
            &machine,
            &[
                &format!("{}=hibernate", tree(800)),
                &format!("{}=close", tree(800)),
            ],
        );
        assert_eq!(
            decisions,
            [
                run(How::Cmux(cmux.hibernate(&tab())), &[800, 802]),
                run(How::Cmux(cmux.close(&tab())), &[800, 802]),
            ]
        );
        let preview = preview(&decisions);
        assert_eq!(
            preview,
            [
                Outcome::WouldRun {
                    pids: vec![Pid(800), Pid(802)],
                    call: Some(
                        "/Applications/cmux.app/Contents/Resources/bin/cmux agent-hibernation hibernate S-800 --workspace W-1"
                            .into()
                    ),
                },
                Outcome::WouldRun {
                    pids: vec![Pid(800), Pid(802)],
                    call: Some(
                        "/Applications/cmux.app/Contents/Resources/bin/cmux close-surface --surface S-800 --workspace W-1 --force"
                            .into()
                    ),
                },
            ]
        );
    }

    #[test]
    fn a_session_outside_cmux_cannot_hibernate_and_closes_by_signal() {
        for (machine, session) in [(in_cmux(true), 300), (in_cmux(false), 800)] {
            let decisions = decide_in(
                &machine,
                &[
                    &format!("{}=hibernate", tree(session)),
                    &format!("{}=close", tree(session)),
                ],
            );
            let targets: &[i32] = if session == 300 { &[300] } else { &[800, 802] };
            assert_eq!(
                decisions,
                [refused(Refusal::Unsupported), run(How::Signal, targets)],
                "session {session}: outside cmux, or in a tab with no cmux running"
            );
        }
        let (_, inventory) = in_cmux(true);
        let session = |pid| {
            let id = tree(pid);
            inventory.items.iter().find(|i| i.id() == id).unwrap()
        };
        assert!(runs_on(session(800), Action::Hibernate));
        assert!(!runs_on(session(300), Action::Hibernate));
        assert!(runs_on(session(300), Action::Close));
    }

    /// The fixture's processes started in 2033, so none of them runs and no
    /// real cmux exists at this bundle: the call fails to start, as a call
    /// cmux turns down fails, and nothing waits on the session.
    #[test]
    fn a_call_cmux_does_not_take_is_declined_with_what_was_said_and_waits_on_nothing() {
        let gone = Cmux::at("/nonexistent/cmux.app".into());
        let decisions = [run(How::Cmux(gone.hibernate(&tab())), &[800, 802]), kept()];
        let started = std::time::Instant::now();
        let outcomes = execute(&decisions, Duration::from_secs(5), true);
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "{:?}",
            started.elapsed()
        );
        let Outcome::Declined { reason } = &outcomes[0] else {
            panic!("{outcomes:?}");
        };
        assert!(
            reason.starts_with("/nonexistent/cmux.app/Contents/Resources/bin/cmux: "),
            "{reason}"
        );
        assert_eq!(outcomes[1], Outcome::Kept);
        assert!(!outcomes[0].succeeded());
    }

    #[test]
    fn every_kind_and_action_follows_the_action_table() {
        for kind in Kind::ALL {
            let item = item(kind, 200, None);
            let id = item.id();
            let inv = inventory(vec![item]);
            for action in Action::ALL {
                let decision = decide(&inv, &[&format!("{id}={action}")]).remove(0);
                assert_eq!(
                    decision != refused(Refusal::NotAllowed),
                    kind.actions().contains(&action),
                    "{kind:?} {action:?}: {decision:?}"
                );
                assert_eq!(
                    decision == refused(Refusal::Unsupported),
                    kind.actions().contains(&action) && action == Action::Hibernate,
                    "{kind:?} {action:?}: {decision:?}, outside cmux"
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
