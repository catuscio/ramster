use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::inventory;
use crate::model::{AgentMeta, AgentStatus, OwnProc, Pid, Snapshot};

const TAIL_BYTES: u64 = 4_000_000;
const SAME_START_MS: i64 = 300_000;

/// What Claude Code records about each running Claude process: its entry in
/// the session registry, then the tail of the session's transcript. Both
/// files are internal formats, so a missing or unreadable one leaves its
/// fields `None`.
pub fn read(snap: &Snapshot) -> HashMap<Pid, AgentMeta> {
    let claude = snap.home.join(".claude");
    let projects = project_dirs(&claude.join("projects"));
    snap.procs
        .values()
        .filter(|p| inventory::is_claude(p, &snap.home))
        .filter_map(|p| {
            let own = p.own.as_ref()?;
            Some((p.pid, session_meta(p.pid, own, &claude, &projects)))
        })
        .collect()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Registry {
    started_at: Option<i64>,
    session_id: Option<String>,
    status: Option<String>,
    status_updated_at: Option<u64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Entry {
    #[serde(rename = "type")]
    kind: Option<String>,
    ai_title: Option<String>,
    custom_title: Option<String>,
    last_prompt: Option<String>,
    timestamp: Option<String>,
}

fn session_meta(pid: Pid, own: &OwnProc, claude: &Path, projects: &[PathBuf]) -> AgentMeta {
    let mut meta = AgentMeta::default();
    let registry = fs::read(claude.join("sessions").join(format!("{}.json", pid.0)))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Registry>(&bytes).ok())
        .filter(|r| (r.started_at.unwrap_or(0) - own.start.0 as i64 * 1000).abs() < SAME_START_MS);
    if let Some(r) = registry {
        meta.session_id = r.session_id;
        meta.status = r.status.map(AgentStatus::from);
        meta.status_since = r.status_updated_at.filter(|&t| t != 0).map(|t| t / 1000);
    }
    if meta.session_id.as_deref().is_none_or(str::is_empty) {
        meta.session_id = session_from_args(&own.args.join(" "));
    }

    let Some(tail) = meta
        .session_id
        .as_deref()
        .filter(|sid| !sid.contains('/'))
        .and_then(|sid| newest(projects, &format!("{sid}.jsonl")))
        .and_then(|path| read_tail(&path))
    else {
        return meta;
    };
    let (mut custom, mut ai, mut prompt) = (None, None, None);
    for line in tail.split('\n') {
        let Ok(entry) = serde_json::from_str::<Entry>(line) else {
            continue;
        };
        match entry.kind.as_deref() {
            Some("ai-title") => ai = entry.ai_title,
            Some("custom-title") => custom = entry.custom_title,
            Some("last-prompt") => prompt = entry.last_prompt,
            Some("user" | "assistant") => {
                if let Some(t) = entry.timestamp.as_deref().and_then(epoch_secs) {
                    meta.last_message_at = Some(t);
                }
            }
            _ => {}
        }
    }
    meta.title = [custom, ai, prompt]
        .into_iter()
        .flatten()
        .find(|t| !t.is_empty());
    meta
}

/// The id after the first `--session-id` or `--resume` on the command line,
/// joined to it by a space or `=`, up to the next whitespace.
fn session_from_args(command: &str) -> Option<String> {
    command.match_indices("--").find_map(|(at, _)| {
        let rest = &command[at + 2..];
        let rest = rest
            .strip_prefix("session-id")
            .or_else(|| rest.strip_prefix("resume"))?
            .strip_prefix([' ', '='])?;
        let id: String = rest.chars().take_while(|c| !c.is_whitespace()).collect();
        (!id.is_empty()).then_some(id)
    })
}

fn project_dirs(projects: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(projects) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter(|e| !e.file_name().to_string_lossy().starts_with('.'))
        .map(|e| e.path())
        .collect()
}

fn newest(dirs: &[PathBuf], name: &str) -> Option<PathBuf> {
    dirs.iter()
        .filter_map(|dir| {
            let path = dir.join(name);
            let modified = fs::metadata(&path).ok()?.modified().ok()?;
            Some((modified, path))
        })
        .max_by_key(|(modified, _)| *modified)
        .map(|(_, path)| path)
}

fn read_tail(path: &Path) -> Option<String> {
    let mut file = File::open(path).ok()?;
    let len = file.seek(SeekFrom::End(0)).ok()?;
    file.seek(SeekFrom::Start(len.saturating_sub(TAIL_BYTES)))
        .ok()?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// `YYYY-MM-DDTHH:MM:SS[.frac][Z|±HH:MM]` as epoch seconds.
fn epoch_secs(stamp: &str) -> Option<u64> {
    let field = |range: std::ops::Range<usize>| -> Option<i64> {
        let text = stamp.get(range)?;
        text.bytes()
            .all(|b| b.is_ascii_digit())
            .then(|| text.parse().ok())?
    };
    let sep = |at: usize, ok: &[u8]| stamp.as_bytes().get(at).is_some_and(|b| ok.contains(b));
    if !(sep(4, b"-") && sep(7, b"-") && sep(10, b"T ") && sep(13, b":") && sep(16, b":")) {
        return None;
    }
    let (year, month, day) = (field(0..4)?, field(5..7)?, field(8..10)?);
    let (hour, minute, second) = (field(11..13)?, field(14..16)?, field(17..19)?);
    let mut rest = &stamp[19..];
    if let Some(frac) = rest.strip_prefix('.') {
        rest = frac.trim_start_matches(|c: char| c.is_ascii_digit());
    }
    let offset = match rest.as_bytes() {
        [] | [b'Z'] => 0,
        [sign @ (b'+' | b'-'), _, _, b':', _, _] => {
            let secs = field(20..22)? * 3600 + field(23..25)? * 60;
            if *sign == b'+' { secs } else { -secs }
        }
        _ => return None,
    };
    let secs =
        days_from_civil(year, month, day) * 86_400 + hour * 3600 + minute * 60 + second - offset;
    u64::try_from(secs).ok()
}

fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let day_of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::fs;
    use std::path::PathBuf;

    use crate::model::{
        AgentMeta, AgentStatus, Bytes, Host, OwnProc, Pid, Proc, Snapshot, StartTime,
    };

    use super::read;

    const START: u64 = 1_767_000_000;

    fn proc(pid: i32, args: &[&str], start: u64) -> Proc {
        Proc {
            pid: Pid(pid),
            ppid: Pid(1),
            uid: 501,
            comm: "claude.exe".into(),
            path: None,
            own: Some(OwnProc {
                start: StartTime(start),
                tty: None,
                args: args.iter().map(|a| a.to_string()).collect(),
                cwd: None,
                footprint: Bytes(0),
                cpu_time_ns: 0,
                listen_ports: Vec::new(),
            }),
        }
    }

    fn write(path: PathBuf, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    #[test]
    fn reads_registry_and_transcript_tail_and_tolerates_missing_files() {
        let home = std::env::temp_dir().join(format!("ramster-agents-{}", std::process::id()));
        let claude = home.join(".claude");
        write(
            claude.join("sessions/10.json"),
            &format!(
                r#"{{"sessionId":"s-ten","startedAt":{},"status":"idle","statusUpdatedAt":1767320000999}}"#,
                START * 1000 + 120_000
            ),
        );
        let older = claude.join("projects/old/s-ten.jsonl");
        write(
            older.clone(),
            r#"{"type":"user","timestamp":"2020-01-01T00:00:00Z"}"#,
        );
        fs::File::options()
            .write(true)
            .open(older)
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH)
            .unwrap();
        write(
            claude.join("projects/new/s-ten.jsonl"),
            &[
                r#"ial line cut by the tail","timestamp":"2030-01-01T00:00:00Z"}"#,
                r#"{"type":"ai-title","aiTitle":"Generated title"}"#,
                r#"{"type":"user","timestamp":"2026-01-02T03:04:05.678Z","message":{"type":"x"}}"#,
                r#"{"type":"custom-title","customTitle":"Named by hand"}"#,
                r#"{"type":"assistant","timestamp":"2026-01-02T12:30:00+09:00"}"#,
                r#"{"type":"last-prompt","lastPrompt":"latest prompt"}"#,
                r#"{"type":"system","timestamp":"2027-01-01T00:00:00Z"}"#,
                "",
            ]
            .join("\n"),
        );
        // pid 20 is a reused pid: its registry belongs to a process that started an hour earlier.
        write(
            claude.join("sessions/20.json"),
            &format!(
                r#"{{"sessionId":"stale","startedAt":{},"status":"busy"}}"#,
                (START - 3600) * 1000
            ),
        );
        write(
            claude.join("projects/new/s-twenty.jsonl"),
            r#"{"type":"last-prompt","lastPrompt":"  "}
{"type":"last-prompt","lastPrompt":"only a prompt"}"#,
        );
        write(claude.join("sessions/30.json"), "{not json");

        let mut snap = Snapshot {
            taken_at_ms: 0,
            home: home.clone(),
            me: Pid(99),
            procs: HashMap::new(),
            host: Host {
                ram: Bytes(0),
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
        let mut not_claude = proc(40, &["/usr/bin/vim"], START);
        not_claude.comm = "vim".into();
        for p in [
            proc(10, &["claude", "--resume", "s-ignored"], START),
            proc(20, &["claude", "--resume=s-twenty", "--verbose"], START),
            proc(30, &["claude"], START),
            not_claude,
        ] {
            snap.procs.insert(p.pid, p);
        }

        let meta = read(&snap);
        fs::remove_dir_all(&home).unwrap();

        assert_eq!(
            meta[&Pid(10)],
            AgentMeta {
                session_id: Some("s-ten".into()),
                status: Some(AgentStatus::Idle),
                status_since: Some(1_767_320_000),
                last_message_at: Some(1_767_324_600),
                title: Some("Named by hand".into()),
            }
        );
        assert_eq!(
            meta[&Pid(20)],
            AgentMeta {
                session_id: Some("s-twenty".into()),
                title: Some("only a prompt".into()),
                ..AgentMeta::default()
            }
        );
        assert_eq!(meta[&Pid(30)], AgentMeta::default());
        assert!(!meta.contains_key(&Pid(40)));
    }

    #[test]
    fn epoch_secs_reads_iso_8601_with_fractions_and_offsets() {
        use super::epoch_secs;
        assert_eq!(epoch_secs("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(epoch_secs("2000-02-29T23:59:59Z"), Some(951_868_799));
        assert_eq!(epoch_secs("2026-01-02T03:04:05.678Z"), Some(1_767_323_045));
        assert_eq!(epoch_secs("2026-01-02T12:30:00+09:00"), Some(1_767_324_600));
        assert_eq!(epoch_secs("yesterday"), None);
        assert_eq!(epoch_secs("2026-01-02T03:04:05Zjunk"), None);
    }
}
