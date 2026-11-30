//! Which action each item starts with. Pure: `config` reads the file into
//! `Rules`, and this module never sees it.

use std::collections::BTreeMap;

use crate::act;
use crate::model::{Action, Item, ItemKey, Kind, What};
use crate::units::{DAY, GIB, HOUR};

/// The list a key is on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pin {
    /// Keep always, whatever the thresholds say.
    Keep,
    /// Clean up always, whatever the thresholds say.
    Clean,
}

/// The thresholds in the units the file states them in, so writing the
/// rules back loses nothing, and the two lists as one map, so no key can
/// be on both.
#[derive(Clone, Debug, PartialEq)]
pub struct Rules {
    /// A daemon below this CPU percentage is cleaned up.
    pub daemon_max_cpu_pct: f64,
    /// A dev server without a terminal is cleaned up from this age.
    pub dev_server_min_age_hours: u32,
    /// An agent session idle this long is hibernated.
    pub agent_idle_days: u32,
    /// An app named in `messengers` is restarted from this footprint.
    pub messenger_min_gb: f64,
    pub messengers: Vec<String>,
    pub pins: BTreeMap<ItemKey, Pin>,
}

impl Default for Rules {
    fn default() -> Self {
        let messengers = [
            "Slack",
            "KakaoTalk",
            "Discord",
            "Microsoft Teams",
            "Telegram",
            "LINE",
            "WhatsApp",
            "Messages",
        ];
        Rules {
            daemon_max_cpu_pct: 1.0,
            dev_server_min_age_hours: 24,
            agent_idle_days: 3,
            messenger_min_gb: 1.0,
            messengers: messengers.map(String::from).to_vec(),
            pins: BTreeMap::new(),
        }
    }
}

impl Rules {
    pub fn pin(&self, key: &ItemKey) -> Option<Pin> {
        self.pins.get(key).copied()
    }

    /// Puts `key` on the list `pin` names, off the other one; `None` takes
    /// it off both.
    pub fn set_pin(&mut self, key: ItemKey, pin: Option<Pin>) {
        match pin {
            Some(pin) => self.pins.insert(key, pin),
            None => self.pins.remove(&key),
        };
    }
}

/// Sets every item's `preselected`. The first that applies wins: a
/// protected item keeps, then the keep list, the clean list, and the
/// thresholds, which pass over a launchd job. What they pick must be
/// something `act` runs on the item; otherwise the item keeps.
pub fn preselect(items: &mut [Item], rules: &Rules) {
    for item in items {
        item.preselected = wanted(item, rules)
            .iter()
            .copied()
            .find(|&action| act::runs_on(item, action))
            .unwrap_or(Action::Keep);
    }
}

/// What the rules ask for `item`, best first; empty to keep it.
fn wanted(item: &Item, rules: &Rules) -> &'static [Action] {
    if item.protected.is_some() {
        return &[];
    }
    let kind = item.kind();
    match item.key().and_then(|key| rules.pin(&key)) {
        Some(Pin::Keep) => return &[],
        Some(Pin::Clean) => return clean_up(kind),
        None => {}
    }
    let over = match &item.what {
        // A launchd job has no terminal by design, and launchd starts and
        // stops it: what these thresholds look for is a process left behind.
        What::Daemon(dev) | What::DevServer(dev) if dev.tree.launchd_job.is_some() => false,
        What::Daemon(_) => item
            .cpu_pct
            .is_some_and(|cpu| f64::from(cpu) < rules.daemon_max_cpu_pct),
        What::DevServer(dev) => {
            dev.tree.tty.is_none()
                && item.age_secs >= u64::from(rules.dev_server_min_age_hours) * HOUR
        }
        What::AgentSession(session) => session
            .idle_secs
            .is_some_and(|idle| idle >= u64::from(rules.agent_idle_days) * DAY),
        What::App(_) => {
            rules.messengers.contains(&item.title)
                && item.footprint.0 as f64 >= rules.messenger_min_gb * GIB as f64
        }
        What::Other(_) | What::System(_) => false,
    };
    if over { past_threshold(kind) } else { &[] }
}

/// What the clean list asks for an item of `kind`, best first: a session
/// hibernates where it can and closes otherwise.
const fn clean_up(kind: Kind) -> &'static [Action] {
    match kind {
        Kind::AgentSession => &[Action::Hibernate, Action::Close],
        Kind::DevServer | Kind::Daemon | Kind::Other => &[Action::Kill],
        Kind::App => &[Action::Quit],
        Kind::System => &[],
    }
}

/// What a kind's threshold asks for: an idle session only hibernates, a
/// large messenger restarts, the rest are cleaned up.
const fn past_threshold(kind: Kind) -> &'static [Action] {
    match kind {
        Kind::AgentSession => &[Action::Hibernate],
        Kind::App => &[Action::Restart],
        kind => clean_up(kind),
    }
}

#[cfg(test)]
mod tests {
    use crate::fixture;
    use crate::model::{
        Action, AgentMeta, App, Bytes, CmuxTab, Dev, DevKey, Item, ItemKey, Kind, Pid, ProcKey,
        ProcTree, Protected, Session, StartTime, What,
    };

    use crate::units::{DAY, GIB, HOUR};

    use super::{Pin, Rules, preselect};

    const MAIN: ProcKey = ProcKey {
        pid: Pid(10),
        start: StartTime(1),
    };

    /// An unprotected item that is `what`, rooted at `MAIN` or with it as
    /// its app process.
    fn thing(what: What) -> Item {
        Item {
            title: "Thing".into(),
            members: vec![MAIN],
            ..fixture::item(what)
        }
    }

    /// An unprotected item of `kind` that no default threshold matches, with
    /// a key unless it is a system group, and for an app a main process to
    /// ask.
    fn item(kind: Kind) -> Item {
        thing(match kind {
            Kind::AgentSession => session_in(None, None),
            Kind::DevServer => What::DevServer(dev(None)),
            Kind::Daemon => What::Daemon(dev(None)),
            Kind::Other => What::Other(dev(None)),
            Kind::App => What::App(thing_app(Some(MAIN))),
            Kind::System => What::System("thing".into()),
        })
    }

    /// A dev tree with a key, on the terminal `tty` if any.
    fn dev(tty: Option<&str>) -> Dev {
        Dev {
            tree: ProcTree {
                tty: tty.map(Into::into),
                ..fixture::root(MAIN)
            },
            key: Some(DevKey {
                folder: "~/thing".into(),
                command: "thing".into(),
            }),
        }
    }

    fn thing_app(main: Option<ProcKey>) -> App {
        App {
            id: "Thing".into(),
            bundle: "/Applications/Thing.app".into(),
            main,
        }
    }

    fn picked(item: Item, rules: &Rules) -> Action {
        let mut items = [item];
        preselect(&mut items, rules);
        items[0].preselected
    }

    fn with_pin(item: &Item, pin: Pin) -> Rules {
        let mut rules = Rules::default();
        rules.set_pin(item.key().unwrap(), Some(pin));
        rules
    }

    fn daemon(cpu: Option<f32>) -> Item {
        Item {
            cpu_pct: cpu,
            ..item(Kind::Daemon)
        }
    }

    fn server(age_secs: u64, tty: Option<&str>) -> Item {
        Item {
            age_secs,
            ..thing(What::DevServer(dev(tty)))
        }
    }

    /// A session with a session id, in the cmux tab `cmux` if any.
    fn session_in(cmux: Option<CmuxTab>, idle_secs: Option<u64>) -> What {
        What::AgentSession(Session {
            tree: fixture::root(MAIN),
            agent: Some(AgentMeta {
                session_id: Some("thing".into()),
                ..AgentMeta::default()
            }),
            idle_secs,
            cmux,
        })
    }

    /// A session outside cmux.
    fn session(idle_secs: Option<u64>) -> Item {
        thing(session_in(None, idle_secs))
    }

    /// A session in a cmux tab, where it can hibernate.
    fn in_cmux(idle_secs: Option<u64>) -> Item {
        let tab = CmuxTab {
            surface: "S".into(),
            workspace: "W".into(),
        };
        thing(session_in(Some(tab), idle_secs))
    }

    fn app(title: &str, footprint: u64) -> Item {
        Item {
            title: title.into(),
            footprint: Bytes(footprint),
            ..item(Kind::App)
        }
    }

    #[test]
    fn a_daemon_below_the_cpu_threshold_is_killed() {
        let rules = Rules::default();
        assert_eq!(picked(daemon(Some(0.99)), &rules), Action::Kill);
        assert_eq!(picked(daemon(Some(1.0)), &rules), Action::Keep, "at 1.0");
        assert_eq!(picked(daemon(Some(0.0)), &rules), Action::Kill);
        assert_eq!(
            picked(daemon(None), &rules),
            Action::Keep,
            "unmeasured is not idle"
        );
    }

    #[test]
    fn a_dev_server_without_a_terminal_is_killed_from_the_age_threshold() {
        let rules = Rules::default();
        assert_eq!(picked(server(24 * HOUR, None), &rules), Action::Kill);
        assert_eq!(picked(server(24 * HOUR - 1, None), &rules), Action::Keep);
        assert_eq!(
            picked(server(30 * DAY, Some("ttys001")), &rules),
            Action::Keep,
            "it has a terminal"
        );
        let zero = Rules {
            dev_server_min_age_hours: 0,
            ..Rules::default()
        };
        assert_eq!(picked(server(0, None), &zero), Action::Kill);
    }

    /// An idle session's threshold asks only for hibernate, which runs only
    /// in a cmux tab: a session outside cmux keeps, and none is ever closed.
    #[test]
    fn an_idle_session_in_cmux_hibernates_and_one_outside_keeps() {
        let rules = Rules::default();
        assert_eq!(
            picked(in_cmux(Some(3 * DAY)), &rules),
            Action::Hibernate,
            "at 3 days"
        );
        assert_eq!(picked(in_cmux(Some(3 * DAY - 1)), &rules), Action::Keep);
        assert_eq!(picked(in_cmux(Some(300 * DAY)), &rules), Action::Hibernate);
        assert_eq!(
            picked(in_cmux(None), &rules),
            Action::Keep,
            "idle for an unknown time"
        );
        assert_eq!(
            picked(session(Some(300 * DAY)), &rules),
            Action::Keep,
            "outside cmux it cannot hibernate, and the threshold never closes"
        );
        let eager = Rules {
            agent_idle_days: 0,
            ..Rules::default()
        };
        assert_eq!(picked(in_cmux(Some(0)), &eager), Action::Hibernate);
        assert_eq!(picked(session(Some(300 * DAY)), &eager), Action::Keep);
    }

    #[test]
    fn a_large_messenger_restarts() {
        let rules = Rules::default();
        assert_eq!(
            picked(app("Slack", GIB), &rules),
            Action::Restart,
            "at 1 GB"
        );
        assert_eq!(picked(app("Slack", GIB - 1), &rules), Action::Keep);
        assert_eq!(
            picked(app("Microsoft Teams", 3 * GIB), &rules),
            Action::Restart
        );
        assert_eq!(
            picked(app("Google Chrome", 7 * GIB), &rules),
            Action::Keep,
            "not a messenger"
        );
        assert_eq!(
            picked(app("slack", 2 * GIB), &rules),
            Action::Keep,
            "by exact name"
        );
        let mine = Rules {
            messengers: vec!["Chat".into()],
            messenger_min_gb: 0.5,
            ..Rules::default()
        };
        assert_eq!(picked(app("Chat", GIB / 2), &mine), Action::Restart);
        assert_eq!(picked(app("Slack", 2 * GIB), &mine), Action::Keep);
    }

    #[test]
    fn protected_beats_keep_beats_clean_beats_thresholds() {
        let past = server(30 * DAY, None);
        let protected = Item {
            protected: Some(Protected::CurrentSession),
            ..past.clone()
        };
        assert_eq!(
            picked(protected.clone(), &with_pin(&protected, Pin::Clean)),
            Action::Keep,
            "protected over the clean list and the threshold"
        );
        let not_ours = Item {
            protected: Some(Protected::NotOurs),
            ..app("Slack", 5 * GIB)
        };
        assert_eq!(picked(not_ours, &Rules::default()), Action::Keep);
        assert_eq!(
            picked(past.clone(), &with_pin(&past, Pin::Keep)),
            Action::Keep,
            "keep over the threshold"
        );
        let young = server(0, None);
        assert_eq!(
            picked(young.clone(), &with_pin(&young, Pin::Clean)),
            Action::Kill,
            "clean over the threshold"
        );
        let other = item(Kind::Other);
        assert_eq!(picked(other.clone(), &Rules::default()), Action::Keep);
        assert_eq!(
            picked(other.clone(), &with_pin(&other, Pin::Clean)),
            Action::Kill
        );
        let idle = in_cmux(Some(300 * DAY));
        assert_eq!(
            picked(idle.clone(), &with_pin(&idle, Pin::Keep)),
            Action::Keep,
            "keep over the idle threshold"
        );
        let protected = Item {
            protected: Some(Protected::CurrentSession),
            ..idle
        };
        assert_eq!(
            picked(protected, &Rules::default()),
            Action::Keep,
            "the session ramster runs in never hibernates"
        );
    }

    /// The clean list asks a session to hibernate and else to close.
    #[test]
    fn the_clean_list_hibernates_a_session_in_cmux_and_closes_one_outside() {
        let tabbed = in_cmux(None);
        assert_eq!(
            picked(tabbed.clone(), &with_pin(&tabbed, Pin::Clean)),
            Action::Hibernate
        );
        let busy = session(None);
        assert_eq!(
            picked(busy.clone(), &with_pin(&busy, Pin::Clean)),
            Action::Close
        );
        let slack = app("Slack", 0);
        assert_eq!(
            picked(slack.clone(), &with_pin(&slack, Pin::Clean)),
            Action::Quit
        );
    }

    #[test]
    fn a_rule_whose_action_cannot_run_keeps() {
        let closed = |title: &str, footprint| Item {
            what: What::App(thing_app(None)),
            ..app(title, footprint)
        };
        assert_eq!(
            picked(closed("Slack", 5 * GIB), &Rules::default()),
            Action::Keep,
            "no main process to ask to restart"
        );
        let widget = closed("Notes", 0);
        assert_eq!(
            picked(widget.clone(), &with_pin(&widget, Pin::Clean)),
            Action::Keep,
            "no main process to ask to quit"
        );
    }

    #[test]
    fn a_key_matches_only_itself_and_an_item_without_one_follows_the_thresholds() {
        let past = server(30 * DAY, None);
        let mut rules = Rules::default();
        rules.set_pin(
            ItemKey::Dev(DevKey {
                folder: "~/elsewhere".into(),
                command: "thing".into(),
            }),
            Some(Pin::Keep),
        );
        assert_eq!(picked(past.clone(), &rules), Action::Kill);
        let keyless = Item {
            what: What::DevServer(Dev {
                key: None,
                ..dev(None)
            }),
            ..past
        };
        assert_eq!(picked(keyless, &Rules::default()), Action::Kill);
    }

    #[test]
    fn every_preselection_is_an_action_the_kind_offers() {
        let eager = Rules {
            daemon_max_cpu_pct: f64::INFINITY,
            dev_server_min_age_hours: 0,
            agent_idle_days: 0,
            messenger_min_gb: 0.0,
            messengers: vec!["Thing".into()],
            ..Rules::default()
        };
        let tabbed = Item {
            cpu_pct: Some(0.0),
            ..in_cmux(Some(0))
        };
        for past in Kind::ALL
            .map(|kind| match kind {
                Kind::AgentSession => session(Some(0)),
                kind => item(kind),
            })
            .map(|item| Item {
                cpu_pct: Some(0.0),
                ..item
            })
            .into_iter()
            .chain([tabbed])
        {
            let kind = past.kind();
            let pinned = past.key().map(|_| with_pin(&past, Pin::Clean));
            for rules in [Some(eager.clone()), pinned].into_iter().flatten() {
                let action = picked(past.clone(), &rules);
                assert!(kind.actions().contains(&action), "{kind:?} {action:?}");
            }
        }
    }

    /// A launchd job has no terminal by design: the dev server and daemon
    /// thresholds pass over it, while the lists a person writes still apply.
    #[test]
    fn a_launchd_job_is_not_cleaned_by_a_threshold_but_the_clean_list_still_can() {
        let job = |mut item: Item| {
            fixture::tree_mut(&mut item).launchd_job = Some("com.example.job".into());
            item
        };
        let eager = Rules {
            daemon_max_cpu_pct: f64::INFINITY,
            dev_server_min_age_hours: 0,
            ..Rules::default()
        };
        let server = server(30 * DAY, None);
        let idle = daemon(Some(0.0));
        for rules in [Rules::default(), eager.clone()] {
            assert_eq!(picked(server.clone(), &rules), Action::Kill, "not a job");
            assert_eq!(picked(idle.clone(), &rules), Action::Kill, "not a job");
            assert_eq!(picked(job(server.clone()), &rules), Action::Keep);
            assert_eq!(picked(job(idle.clone()), &rules), Action::Keep);
        }
        for item in [job(server), job(idle)] {
            assert_eq!(
                picked(item.clone(), &with_pin(&item, Pin::Clean)),
                Action::Kill,
                "a person put it on the clean list"
            );
            assert_eq!(
                picked(item.clone(), &with_pin(&item, Pin::Keep)),
                Action::Keep
            );
        }
    }

    #[test]
    fn set_pin_moves_a_key_between_lists_and_off_both() {
        let key = ItemKey::App("Slack".into());
        let mut rules = Rules::default();
        rules.set_pin(key.clone(), Some(Pin::Clean));
        rules.set_pin(key.clone(), Some(Pin::Keep));
        assert_eq!(rules.pin(&key), Some(Pin::Keep));
        assert_eq!(rules.pins.len(), 1);
        rules.set_pin(key.clone(), None);
        rules.set_pin(key.clone(), None);
        assert_eq!(rules.pin(&key), None);
        assert!(rules.pins.is_empty());
    }
}
