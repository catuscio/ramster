use std::borrow::Cow;
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde::Deserialize;

use crate::inventory::Tree;
use crate::model::{AgentMeta, AgentStatus, OwnProc, Pid};

const TAIL_BYTES: u64 = 4_000_000;
const SAME_START_MS: i64 = 300_000;

/// What `read` keeps from one call to the next: each transcript's parsed
/// tail while the file keeps its length and modification time, and the
/// project folder each session's transcript was found in. It holds only
/// what the last call used.
#[derive(Default)]
pub struct Transcripts {
    tails: HashMap<PathBuf, Tail>,
    folders: HashMap<String, PathBuf>,
}

/// What a transcript's tail says, read when the file had `len` bytes and
/// was last modified at `modified`.
struct Tail {
    len: u64,
    modified: SystemTime,
    title: Option<String>,
    last_message_at: Option<u64>,
}

/// What Claude Code records about each running Claude process `tree`
/// holds: its entry in the session registry, then the tail of the
/// session's transcript, read again only when the file changed since
/// `transcripts` last saw it. Both files are internal formats, so a missing
/// or unreadable one leaves its fields `None`.
pub fn read(tree: &Tree, transcripts: &mut Transcripts) -> HashMap<Pid, AgentMeta> {
    let claude = tree.snapshot().home.join(".claude");
    let mut look = Look {
        projects: claude.join("projects"),
        dirs: None,
        was: std::mem::take(transcripts),
        now: transcripts,
    };
    tree.claude()
        .filter_map(|p| {
            let own = p.own.as_ref()?;
            Some((p.pid, look.session_meta(p.pid, own, &claude)))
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

/// A transcript line, borrowing what is only compared or parsed.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Entry<'a> {
    #[serde(rename = "type")]
    kind: Option<&'a str>,
    ai_title: Option<String>,
    custom_title: Option<String>,
    last_prompt: Option<String>,
    timestamp: Option<&'a str>,
}

/// One `read`: `was` is what the last one kept, and `now` gets what this
/// one uses. The project folders are listed once, and only when a session's
/// folder is not known yet.
struct Look<'a> {
    projects: PathBuf,
    dirs: Option<Vec<PathBuf>>,
    was: Transcripts,
    now: &'a mut Transcripts,
}

impl Look<'_> {
    fn session_meta(&mut self, pid: Pid, own: &OwnProc, claude: &Path) -> AgentMeta {
        let mut meta = AgentMeta::default();
        let registry = fs::read(claude.join("sessions").join(format!("{}.json", pid.0)))
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Registry>(&bytes).ok())
            .filter(|r| {
                (r.started_at.unwrap_or(0) - own.start.0 as i64 * 1000).abs() < SAME_START_MS
            });
        if let Some(r) = registry {
            meta.session_id = r.session_id;
            meta.status = r.status.map(AgentStatus::from);
            meta.status_since = r.status_updated_at.filter(|&t| t != 0).map(|t| t / 1000);
        }
        if meta.session_id.as_deref().is_none_or(str::is_empty) {
            meta.session_id = session_from_args(&own.args.join(" "));
        }
        let tail = meta
            .session_id
            .as_deref()
            .filter(|sid| !sid.contains('/'))
            .and_then(|sid| self.tail(sid));
        if let Some(tail) = tail {
            meta.title = tail.title.clone();
            meta.last_message_at = tail.last_message_at;
        }
        meta
    }

    /// The tail of session `sid`'s transcript: the newest `<sid>.jsonl` in
    /// any project folder, looked for in the folder it was found in before
    /// while it is still there.
    fn tail(&mut self, sid: &str) -> Option<&Tail> {
        let name = format!("{sid}.jsonl");
        let known = self.was.folders.get(sid).and_then(|dir| {
            let path = dir.join(&name);
            Some((stamp(&path)?, path))
        });
        let ((len, modified), path) = match known {
            Some(found) => found,
            None => {
                let projects = &self.projects;
                let dirs = self.dirs.get_or_insert_with(|| project_dirs(projects));
                newest(dirs, &name)?
            }
        };
        let dir = path.parent()?.to_owned();
        self.now.folders.insert(sid.to_owned(), dir);
        let kept = self.now.tails.remove(&path);
        let tail = match kept.or_else(|| self.was.tails.remove(&path)) {
            Some(tail) if (tail.len, tail.modified) == (len, modified) => tail,
            _ => {
                let bytes = read_tail(&path)?;
                parse_tail(&bytes, len, modified)
            }
        };
        Some(self.now.tails.entry(path).insert_entry(tail).into_mut())
    }
}

/// A transcript's titles and last message time, from its tail. Bytes that
/// are not UTF-8 read as U+FFFD, which takes a copy of the tail.
fn parse_tail(bytes: &[u8], len: u64, modified: SystemTime) -> Tail {
    let text = match std::str::from_utf8(bytes) {
        Ok(text) => Cow::Borrowed(text),
        Err(_) => String::from_utf8_lossy(bytes),
    };
    let (mut custom, mut ai, mut prompt, mut last_message_at) = (None, None, None, None);
    for line in text.split('\n') {
        let Ok(entry) = serde_json::from_str::<Entry>(line) else {
            continue;
        };
        match entry.kind {
            Some("ai-title") => ai = entry.ai_title,
            Some("custom-title") => custom = entry.custom_title,
            Some("last-prompt") => prompt = entry.last_prompt,
            Some("user" | "assistant") => {
                if let Some(t) = entry.timestamp.and_then(epoch_secs) {
                    last_message_at = Some(t);
                }
            }
            _ => {}
        }
    }
    Tail {
        len,
        modified,
        title: [custom, ai, prompt]
            .into_iter()
            .flatten()
            .find(|t| !t.is_empty()),
        last_message_at,
    }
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

/// The length and modification time of the file at `path`.
fn stamp(path: &Path) -> Option<(u64, SystemTime)> {
    let meta = fs::metadata(path).ok()?;
    Some((meta.len(), meta.modified().ok()?))
}

/// The most recently modified `name` among `dirs`, with its stamp.
fn newest(dirs: &[PathBuf], name: &str) -> Option<((u64, SystemTime), PathBuf)> {
    dirs.iter()
        .filter_map(|dir| {
            let path = dir.join(name);
            Some((stamp(&path)?, path))
        })
        .max_by_key(|((_, modified), _)| *modified)
}

/// The last `TAIL_BYTES` of the file at `path`, without the rest of a
/// character the cut split: its first line is cut short either way.
fn read_tail(path: &Path) -> Option<Vec<u8>> {
    let mut file = File::open(path).ok()?;
    let len = file.seek(SeekFrom::End(0)).ok()?;
    let start = len.saturating_sub(TAIL_BYTES);
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut bytes = Vec::new();
    if start > 0 {
        let mut first = [0];
        while file.read(&mut first).ok()? == 1 {
            if first[0] & 0xC0 != 0x80 {
                bytes.push(first[0]);
                break;
            }
        }
    }
    file.read_to_end(&mut bytes).ok()?;
    Some(bytes)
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
    use std::fs;
    use std::path::PathBuf;

    use crate::fixture::{snapshot, spec, start};
    use crate::model::{AgentMeta, AgentStatus, Pid, Proc, Snapshot};

    use crate::inventory::Tree;

    use super::{Transcripts, read};

    /// A Claude process `pid` whose binary has no path, so its arguments name it.
    fn claude_proc(pid: i32, args: &'static [&'static str]) -> Proc {
        spec(pid, 1, "claude.exe", args).no_path().into()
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
                start(10).0 * 1000 + 120_000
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
                (start(20).0 - 3600) * 1000
            ),
        );
        write(
            claude.join("projects/new/s-twenty.jsonl"),
            r#"{"type":"last-prompt","lastPrompt":"  "}
{"type":"last-prompt","lastPrompt":"only a prompt"}"#,
        );
        write(claude.join("sessions/30.json"), "{not json");

        let snap = Snapshot {
            home: home.clone(),
            ..snapshot(vec![
                claude_proc(10, &["claude", "--resume", "s-ignored"]),
                claude_proc(20, &["claude", "--resume=s-twenty", "--verbose"]),
                claude_proc(30, &["claude"]),
                spec(40, 1, "/usr/bin/vim", &["/usr/bin/vim"])
                    .no_path()
                    .into(),
            ])
        };

        let meta = read(&Tree::new(&snap), &mut Transcripts::default());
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
    fn a_transcript_is_read_again_once_it_changes_or_moves() {
        let home = std::env::temp_dir().join(format!("ramster-tails-{}", std::process::id()));
        let claude = home.join(".claude");
        write(
            claude.join("sessions/10.json"),
            &format!(
                r#"{{"sessionId":"s-ten","startedAt":{}}}"#,
                start(10).0 * 1000
            ),
        );
        let first = claude.join("projects/a/s-ten.jsonl");
        let titled = |title: &str| format!(r#"{{"type":"custom-title","customTitle":"{title}"}}"#);
        write(first.clone(), &titled("First"));
        let snap = Snapshot {
            home: home.clone(),
            ..snapshot(vec![claude_proc(10, &["claude"])])
        };
        let mut transcripts = Transcripts::default();
        let mut title = || {
            let meta = read(&Tree::new(&snap), &mut transcripts);
            meta[&Pid(10)].title.clone()
        };

        let seen = [title()];
        let modified = fs::metadata(&first).unwrap().modified().unwrap();
        write(first.clone(), &titled("Sneak"));
        fs::File::options()
            .write(true)
            .open(&first)
            .unwrap()
            .set_modified(modified)
            .unwrap();
        let unchanged = title();
        write(first.clone(), &titled("Second"));
        let grown = title();
        fs::remove_file(&first).unwrap();
        write(claude.join("projects/b/s-ten.jsonl"), &titled("Moved"));
        let moved = title();
        fs::remove_dir_all(&home).unwrap();

        assert_eq!(seen, [Some("First".into())]);
        assert_eq!(
            unchanged,
            Some("First".into()),
            "same length and time: not read again"
        );
        assert_eq!(grown, Some("Second".into()));
        assert_eq!(
            moved,
            Some("Moved".into()),
            "looked for in every folder again"
        );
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
