//! Text that both the CLI and the TUI print.

use std::fmt::Write as _;

use crate::act::Outcome;
use crate::model::{Action, Bytes, Inventory, Item, ItemId, Kind, Pid};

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
    let agent = item.agent.as_ref();
    let status = agent.and_then(|a| a.status.as_deref()).unwrap_or("?");
    match item.idle_secs {
        Some(secs) if status != "busy" => format!("{status} {}", dur(secs)),
        _ => status.to_owned(),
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
            format!("{head}: survived, it ended but did not open again")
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

/// ram.py's `dur`.
pub fn dur(secs: u64) -> String {
    match secs {
        0..60 => "<1m".to_owned(),
        60..3600 => format!("{}m", secs / 60),
        3600..86_400 => format!("{}h", secs / 3600),
        _ => format!("{}d", secs / 86_400),
    }
}
