//! Text that both the CLI and the TUI print.

use crate::act::Outcome;
use crate::model::{Action, AgentStatus, Bytes, Inventory, ItemId, Kind, Leak, Pid, Session};
use crate::units::{DAY, HOUR, MINUTE};

/// What both headers say about memory: RAM used of all of it, wired, the
/// kernel leak with how much it grows a day when there is one, and swap
/// used. Each front end lays these out and styles them its own way.
pub struct Header<'a> {
    pub used: Bytes,
    pub ram: Bytes,
    pub wired: Bytes,
    pub leak: Option<&'a Leak>,
    pub swap: Bytes,
}

pub fn header(inv: &Inventory) -> Header<'_> {
    let host = &inv.host;
    Header {
        used: host.ram.saturating_sub(host.free),
        ram: host.ram,
        wired: host.wired,
        leak: inv.leak.as_ref(),
        swap: host.swap_used,
    }
}

pub fn section(kind: Kind) -> &'static str {
    match kind {
        Kind::AgentSession => "Agent sessions",
        Kind::DevServer => "Dev servers",
        Kind::Daemon => "Daemons",
        Kind::Other => "Other dev processes",
        Kind::App => "Apps",
        Kind::System => "System (info only)",
    }
}

/// An agent session's status with how long it has been idle: `busy`,
/// `idle 5h`, or `? 6d` when the status is unknown. The time is left out
/// when it is unknown too.
pub fn session(session: &Session) -> String {
    let status = session.agent.as_ref().and_then(|a| a.status.as_ref());
    let text = status.map_or_else(|| "?".to_owned(), ToString::to_string);
    match session.idle_secs {
        Some(secs) if status != Some(&AgentStatus::Busy) => format!("{text} {}", dur(secs)),
        _ => text,
    }
}

/// One `apply` result: `<id> <action>: <outcome>`. Quit and restart ask an
/// app to quit and never signal it, and a dry run of a session in cmux
/// prints the cmux command line it would run, so their lines say so.
pub fn outcome(id: &ItemId, action: Action, outcome: &Outcome, forced: bool) -> String {
    let head = format!("{id} {action}");
    let app = matches!(action, Action::Quit | Action::Restart);
    let restart = action == Action::Restart;
    let either = |restarted: &'static str| if restart { restarted } else { "" };
    match outcome {
        Outcome::Done { pids: ended } if action == Action::Kill => {
            format!("{head}: done, signalled {}", pids(ended))
        }
        Outcome::Done { pids: ended } => format!(
            "{head}: done, ended {}{}",
            pids(ended),
            either(" and opened it again")
        ),
        Outcome::Survived { pids: alive } if app && alive.is_empty() => {
            format!("{head}: quit, but did not reopen")
        }
        Outcome::Survived { pids: alive } if app => format!(
            "{head}: survived, still running {}{}{}",
            pids(alive),
            either(", not opened again"),
            if forced {
                " (--force never kills an app)"
            } else {
                ""
            },
        ),
        Outcome::Survived { pids: alive } if forced => {
            format!("{head}: survived, still running {}", pids(alive))
        }
        Outcome::Survived { pids: alive } => format!(
            "{head}: survived, still running {} (--force sends SIGKILL)",
            pids(alive)
        ),
        Outcome::WouldRun {
            pids: targets,
            call: Some(call),
        } => format!(
            "{head}: would run, {call}\n  then wait for {} to end",
            pids(targets)
        ),
        Outcome::WouldRun { pids: targets, .. } if app => format!(
            "{head}: would run, quitting {}{}",
            pids(targets),
            either(" and opening it again")
        ),
        Outcome::WouldRun { pids: targets, .. } => {
            format!("{head}: would run, signalling {}", pids(targets))
        }
        Outcome::Kept => format!("{head}: kept"),
        Outcome::Refused { reason } => format!("{head}: refused, {reason}"),
        Outcome::Declined { reason } => format!("{head}: declined by cmux: {reason}"),
    }
}

fn pids(pids: &[Pid]) -> String {
    if pids.is_empty() {
        return "none".to_owned();
    }
    let pids: Vec<String> = pids.iter().map(|p| p.0.to_string()).collect();
    pids.join(",")
}

/// A count of processes: `1 process`, `2 processes`.
pub fn processes(count: usize) -> String {
    match count {
        1 => "1 process".to_owned(),
        n => format!("{n} processes"),
    }
}

/// A duration in its largest whole unit: `<1m`, `5m`, `3h`, `2d`.
pub fn dur(secs: u64) -> String {
    match secs {
        0..MINUTE => "<1m".to_owned(),
        MINUTE..HOUR => format!("{}m", secs / MINUTE),
        HOUR..DAY => format!("{}h", secs / HOUR),
        _ => format!("{}d", secs / DAY),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use crate::act::{Outcome, Refusal};
    use crate::model::{Action, ItemId, Pid};

    use super::outcome;

    #[test]
    fn a_refusal_reads_as_a_sentence_while_json_keeps_its_name() {
        let id: ItemId = "tree:12@345".parse().unwrap();
        for (reason, name, sentence) in [
            (
                Refusal::Stale,
                "stale",
                "the pid now belongs to another process; take a fresh id from `ramster list`",
            ),
            (
                Refusal::NotAnItem,
                "not_an_item",
                "not an item; ids come from `ramster list`",
            ),
            (
                Refusal::Unsupported,
                "unsupported",
                "hibernate needs a session in a cmux tab with cmux running, and quit an app process to ask",
            ),
            (
                Refusal::NotSent,
                "not_sent",
                "the request to quit could not be sent; quit the app itself",
            ),
        ] {
            let refused = Outcome::Refused { reason };
            assert_eq!(
                outcome(&id, Action::Kill, &refused, false),
                format!("tree:12@345 kill: refused, {sentence}")
            );
            assert_eq!(
                serde_json::to_value(&refused).unwrap(),
                json!({"outcome": "refused", "reason": name})
            );
        }
    }

    #[test]
    fn a_session_in_cmux_shows_the_call_and_what_cmux_said_while_json_keeps_its_shape() {
        let id: ItemId = "tree:12@345".parse().unwrap();
        let would = Outcome::WouldRun {
            pids: vec![Pid(12), Pid(13)],
            call: Some("/c/cmux agent-hibernation hibernate S --workspace W".into()),
        };
        assert_eq!(
            outcome(&id, Action::Hibernate, &would, false),
            "tree:12@345 hibernate: would run, /c/cmux agent-hibernation hibernate S --workspace W\n  then wait for 12,13 to end"
        );
        assert_eq!(
            serde_json::to_value(&would).unwrap(),
            json!({"outcome": "would_run", "pids": [12, 13]})
        );
        let declined = Outcome::Declined {
            reason: "Error: the agent is busy".into(),
        };
        assert_eq!(
            outcome(&id, Action::Hibernate, &declined, false),
            "tree:12@345 hibernate: declined by cmux: Error: the agent is busy"
        );
        assert_eq!(
            serde_json::to_value(&declined).unwrap(),
            json!({"outcome": "declined", "reason": "Error: the agent is busy"})
        );
        let closed = Outcome::Done {
            pids: vec![Pid(12)],
        };
        assert_eq!(
            outcome(&id, Action::Close, &closed, false),
            "tree:12@345 close: done, ended 12"
        );
        assert_eq!(
            outcome(&id, Action::Kill, &closed, false),
            "tree:12@345 kill: done, signalled 12"
        );
    }

    #[test]
    fn a_restart_reads_as_quit_once_its_app_ended_even_if_it_did_not_reopen() {
        let chat: ItemId = "app:Chat".parse().unwrap();
        let line = |outcome_of: Outcome| outcome(&chat, Action::Restart, &outcome_of, false);
        assert_eq!(
            line(Outcome::Survived { pids: Vec::new() }),
            "app:Chat restart: quit, but did not reopen"
        );
        assert_eq!(
            line(Outcome::Survived {
                pids: vec![Pid(800)]
            }),
            "app:Chat restart: survived, still running 800, not opened again"
        );
        assert_eq!(
            line(Outcome::Done {
                pids: vec![Pid(800), Pid(801)]
            }),
            "app:Chat restart: done, ended 800,801 and opened it again"
        );
    }
}
