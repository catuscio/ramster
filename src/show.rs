//! Text that both the CLI and the TUI print.

use std::fmt::Write as _;

use crate::act::Outcome;
use crate::model::{Action, AgentStatus, Bytes, Inventory, Item, ItemId, Kind, Pid};

/// `RAM 23.0/24GB  wired 16.6  leak 12.1GB (+235MB/day)`, the leak part only
/// when there is one.
pub fn header(inv: &Inventory) -> String {
    let host = &inv.host;
    let mut out = format!(
        "RAM {:.1}/{:.0}GB  wired {:.1}",
        gib(host.ram.0.saturating_sub(host.free.0)),
        gib(host.ram.0),
        gib(host.wired.0),
    );
    if let Some(leak) = &inv.leak {
        let _ = write!(
            out,
            "  leak {:.1}GB (+{:.0}MB/day)",
            gib(leak.bytes.0),
            leak.bytes_per_day.0 as f64 / (1u64 << 20) as f64,
        );
    }
    out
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
pub fn session(item: &Item) -> String {
    let status = item.agent.as_ref().and_then(|a| a.status.as_ref());
    let text = status.map_or_else(|| "?".to_owned(), ToString::to_string);
    match item.idle_secs {
        Some(secs) if status != Some(&AgentStatus::Busy) => format!("{text} {}", dur(secs)),
        _ => text,
    }
}

/// One `apply` result: `<id> <action>: <outcome>`. Quit and restart ask an
/// app to quit and never signal it, so their lines say so.
pub fn outcome(id: &ItemId, action: Action, outcome: &Outcome, forced: bool) -> String {
    let head = format!("{id} {action}");
    let app = matches!(action, Action::Quit | Action::Restart);
    let restart = action == Action::Restart;
    let either = |restarted: &'static str| if restart { restarted } else { "" };
    match outcome {
        Outcome::Done { pids: ended } if app => format!(
            "{head}: done, ended {}{}",
            pids(ended),
            either(" and opened it again")
        ),
        Outcome::Done { pids: ended } => format!("{head}: done, signalled {}", pids(ended)),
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
        Outcome::WouldRun { pids: targets } if app => format!(
            "{head}: would run, quitting {}{}",
            pids(targets),
            either(" and opening it again")
        ),
        Outcome::WouldRun { pids: targets } => {
            format!("{head}: would run, signalling {}", pids(targets))
        }
        Outcome::Kept => format!("{head}: kept"),
        Outcome::Refused { reason } => format!("{head}: refused, {reason}"),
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

pub fn gib(bytes: u64) -> f64 {
    bytes as f64 / (1u64 << 30) as f64
}

pub fn size(bytes: Bytes) -> String {
    if bytes.0 >= 1 << 30 {
        format!("{:.1}G", gib(bytes.0))
    } else {
        format!("{:.0}M", bytes.0 as f64 / (1u64 << 20) as f64)
    }
}

/// A duration in its largest whole unit: `<1m`, `5m`, `3h`, `2d`.
pub fn dur(secs: u64) -> String {
    match secs {
        0..60 => "<1m".to_owned(),
        60..3600 => format!("{}m", secs / 60),
        3600..86_400 => format!("{}h", secs / 3600),
        _ => format!("{}d", secs / 86_400),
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
                "not built yet, or there is no app process to ask",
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
