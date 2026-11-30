use std::fmt::Write as _;
use std::io::{self, Write};
use std::process::ExitCode;
use std::thread;
use std::time::{Duration, Instant};

use crate::model::{Bytes, Inventory, Item, Kind, Protected};
use crate::{agents, inventory, sys};

/// The two snapshots `list` compares, so CPU is a rate over this window.
const CPU_WINDOW: Duration = Duration::from_millis(250);
const SYSTEM_ROWS: usize = 8;
const TITLE_CHARS: usize = 100;

pub fn list(json: bool) -> ExitCode {
    let started = Instant::now();
    let prev = sys::snapshot();
    let agents = agents::read(&prev);
    thread::sleep(CPU_WINDOW.saturating_sub(started.elapsed()));
    let now = sys::snapshot();
    let inventory = inventory::build(&now, Some(&prev), &agents);
    if json {
        print_json(&inventory)
    } else {
        emit(|out| out.write_all(render(&inventory).as_bytes()))
    }
}

pub fn print_json(value: &impl serde::Serialize) -> ExitCode {
    emit(|out| {
        serde_json::to_writer(&mut *out, value)?;
        writeln!(out)
    })
}

fn emit(write: impl FnOnce(&mut io::StdoutLock) -> io::Result<()>) -> ExitCode {
    let mut out = io::stdout().lock();
    match write(&mut out).and_then(|()| out.flush()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("ramster: {e}");
            ExitCode::FAILURE
        }
    }
}

fn render(inv: &Inventory) -> String {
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
    out.push('\n');
    for items in inv.items.chunk_by(|a, b| a.kind == b.kind) {
        let kind = items[0].kind;
        let _ = writeln!(
            out,
            "\n{} ({})  {}",
            section(kind),
            items.len(),
            size(total(items))
        );
        let shown = if kind == Kind::System {
            SYSTEM_ROWS
        } else {
            items.len()
        };
        for item in &items[..shown.min(items.len())] {
            let _ = writeln!(out, "  {}", row(item));
        }
        if let Some(rest) = items.get(shown..).filter(|rest| !rest.is_empty()) {
            let _ = writeln!(out, "  ... {} more, {}", rest.len(), size(total(rest)));
        }
    }
    if inv.other_users_procs > 0 {
        let _ = writeln!(
            out,
            "\n{} processes of other users are not measured",
            inv.other_users_procs
        );
    }
    out
}

fn section(kind: Kind) -> &'static str {
    match kind {
        Kind::AgentSession => "Agent sessions",
        Kind::DevServer => "Dev servers",
        Kind::Daemon => "Daemons",
        Kind::Other => "Other dev processes",
        Kind::App => "Apps",
        Kind::System => "System (info only)",
    }
}

/// One line per item: footprint, id, what matters for its kind, title (app
/// and system ids already carry it), and a marker on what runs this command.
pub fn row(item: &Item) -> String {
    let title = fit(&item.title, TITLE_CHARS);
    let detail = match item.kind {
        Kind::AgentSession => format!(
            "{:<5} idle {:>4}  {title}",
            item.agent
                .as_ref()
                .and_then(|a| a.status.as_deref())
                .unwrap_or("?"),
            item.idle_secs.map_or_else(|| "?".to_owned(), dur),
        ),
        Kind::DevServer | Kind::Daemon | Kind::Other => {
            let ports: Vec<String> = item.ports.iter().map(|p| format!(":{p}")).collect();
            format!(
                "{:<9} {:<8} age {:>4}  cpu {:>5.1}  {:<6}  {title}",
                item.host.as_deref().unwrap_or("?"),
                item.tty.as_deref().unwrap_or("-"),
                dur(item.age_secs),
                item.cpu_pct,
                ports.join(","),
            )
        }
        Kind::App | Kind::System => format!("{:>3} procs", item.members.len()),
    };
    let current = match item.protected {
        Some(Protected::CurrentSession) => "  <- current session",
        _ => "",
    };
    format!(
        "{:>6}  {:<22}  {detail}{current}",
        size(item.footprint),
        item.id.to_string(),
    )
}

fn total(items: &[Item]) -> Bytes {
    Bytes(items.iter().map(|i| i.footprint.0).sum())
}

fn gib(bytes: u64) -> f64 {
    bytes as f64 / (1u64 << 30) as f64
}

fn size(bytes: Bytes) -> String {
    if bytes.0 >= 1 << 30 {
        format!("{:.1}G", gib(bytes.0))
    } else {
        format!("{:.0}M", bytes.0 as f64 / (1u64 << 20) as f64)
    }
}

/// ram.py's `dur`.
fn dur(secs: u64) -> String {
    match secs {
        0..60 => "<1m".to_owned(),
        60..3600 => format!("{}m", secs / 60),
        3600..86_400 => format!("{}h", secs / 3600),
        _ => format!("{}d", secs / 86_400),
    }
}

fn fit(text: &str, max: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= max {
        return text.to_owned();
    }
    let head = max * 2 / 5;
    let tail = max - head - 3;
    let head: String = chars[..head].iter().collect();
    let tail: String = chars[chars.len() - tail..].iter().collect();
    format!("{head} … {tail}")
}
