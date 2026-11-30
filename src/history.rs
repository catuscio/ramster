//! The history file: one sample per line as JSON, added each time `ramster`
//! records one and cut back to the newest when it grows long.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use crate::model::Sample;

/// Past this many lines the file is rewritten with the newest `KEEP` samples.
const MAX_LINES: usize = 20_000;
const KEEP: usize = 10_000;

/// The state folder under the home folder.
pub fn default_dir(home: &Path) -> PathBuf {
    home.join(".local/state/ramster")
}

/// The history file in the state folder `dir`.
pub fn path(dir: &Path) -> PathBuf {
    dir.join("history.jsonl")
}

/// The line a sample is written as, without its newline.
pub fn line(sample: &Sample) -> String {
    serde_json::to_string(sample).expect("a sample is plain numbers")
}

/// Every sample in `path` that parses, in file order, and none when there is
/// no file. A line that does not parse is skipped.
pub fn read(path: &Path) -> io::Result<Vec<Sample>> {
    Ok(parse(&contents(path)?))
}

/// What `path` holds, nothing when there is no file.
fn contents(path: &Path) -> io::Result<Vec<u8>> {
    match fs::read(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        read => read,
    }
}

fn parse(bytes: &[u8]) -> Vec<Sample> {
    lines(bytes).filter_map(parse_line).collect()
}

fn parse_line(line: &[u8]) -> Option<Sample> {
    serde_json::from_slice(line).ok()
}

fn lines(bytes: &[u8]) -> impl DoubleEndedIterator<Item = &[u8]> {
    bytes.split(|&b| b == b'\n').filter(|line| !line.is_empty())
}

/// Whether a sample taken at `at` is due after `newest`, the last one
/// written: it was taken `Sample::FRESH` seconds or more before, or there is
/// none. A newest taken later than `at`, as before the clock was set back,
/// holds nothing back.
fn due(newest: Option<&Sample>, at: u64) -> bool {
    newest.is_none_or(|newest| newest.at > at || at - newest.at >= Sample::FRESH)
}

/// Appends `sample` to `path` when it is `due` after the last line there that
/// parses.
pub fn append_if_due(path: &Path, sample: &Sample) -> io::Result<()> {
    let newest = lines(&contents(path)?).rev().find_map(parse_line);
    if due(newest.as_ref(), sample.at) {
        append(path, sample)?;
    }
    Ok(())
}

/// Adds `sample` as the last line of `path`, creating the folder. A last line
/// cut short, as by a crash, stays a line of its own. When the file would
/// pass `MAX_LINES` lines, it is replaced instead by its newest `KEEP`
/// samples, this one last, through a temporary file in the same folder. So a
/// folder that cannot be written is refused even when the file can be: the
/// file could never be cut back there.
pub fn append(path: &Path, sample: &Sample) -> io::Result<()> {
    let dir = match path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir,
        _ => Path::new("."),
    };
    fs::create_dir_all(dir)?;
    if fs::metadata(dir)?.permissions().readonly() {
        let why = format!("{} is not writable", dir.display());
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, why));
    }
    let mut file = OpenOptions::new()
        .read(true)
        .append(true)
        .create(true)
        .open(path)?;
    let mut had = Vec::new();
    file.read_to_end(&mut had)?;
    if lines(&had).count() >= MAX_LINES {
        let mut samples = parse(&had);
        samples.push(*sample);
        return replace(dir, path, &samples[samples.len().saturating_sub(KEEP)..]);
    }
    let cut = !had.is_empty() && !had.ends_with(b"\n");
    let text = format!("{}{}\n", if cut { "\n" } else { "" }, line(sample));
    file.write_all(text.as_bytes())
}

/// Replaces `path` with one line per sample through a temporary file in
/// `dir`, its folder, so a reader sees the old file or the new one.
fn replace(dir: &Path, path: &Path, samples: &[Sample]) -> io::Result<()> {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let temp = dir.join(format!(".{name}.{}.tmp", std::process::id()));
    let text: String = samples.iter().map(|s| line(s) + "\n").collect();
    let written = File::create(&temp)
        .and_then(|mut file| {
            file.write_all(text.as_bytes())?;
            file.sync_all()
        })
        .and_then(|()| fs::rename(&temp, path));
    if written.is_err() {
        let _ = fs::remove_file(&temp);
    }
    written
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;

    use crate::model::{Bytes, Sample};

    use super::{KEEP, MAX_LINES, append, append_if_due, due, line, read};

    /// A fresh folder for one test, removed when dropped.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("ramster-history-{}-{name}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Scratch(dir)
        }

        fn names(&self, dir: &str) -> Vec<String> {
            let mut names: Vec<String> = fs::read_dir(self.0.join(dir))
                .unwrap()
                .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .collect();
            names.sort();
            names
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(0o700));
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// A made-up sample taken at `at`.
    fn sample(at: u64) -> Sample {
        let gb = |n: u64| Bytes(n << 30);
        Sample {
            at,
            boot: 1_000,
            ram: gb(24),
            wired: gb(9),
            compressed: gb(3),
            swap_used: gb(1),
            leak: gb(5),
            other_kernel: gb(4),
            sessions: gb(6),
            dev: gb(2),
            apps: gb(10),
            system: gb(1),
            demand: gb(28),
        }
    }

    fn ats(samples: &[Sample]) -> Vec<u64> {
        samples.iter().map(|s| s.at).collect()
    }

    #[test]
    fn a_sample_is_one_line_of_every_field_as_a_number_and_reads_back() {
        let text = line(&sample(5_000));
        assert!(!text.contains('\n'), "{text}");
        let json: serde_json::Value = serde_json::from_str(&text).unwrap();
        let mut fields: Vec<&str> = json
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        fields.sort();
        let mut expected = [
            "at",
            "boot",
            "ram",
            "wired",
            "compressed",
            "swap_used",
            "leak",
            "other_kernel",
            "sessions",
            "dev",
            "apps",
            "system",
            "demand",
        ];
        expected.sort();
        assert_eq!(fields, expected);
        assert!(json.as_object().unwrap().values().all(|v| v.is_u64()));
        assert_eq!(json["apps"], 10u64 << 30);
        assert_eq!(
            serde_json::from_str::<Sample>(&text).unwrap(),
            sample(5_000)
        );
    }

    #[test]
    fn reading_skips_what_does_not_parse_and_a_missing_file_is_empty() {
        let scratch = Scratch::new("read");
        let path = scratch.0.join("history.jsonl");
        assert_eq!(read(&path).unwrap(), []);
        let missing_demand = line(&sample(4)).replace(",\"demand\":30064771072", "");
        assert!(!missing_demand.contains("demand"), "{missing_demand}");
        let mut text = Vec::new();
        for bad_or_good in [
            line(&sample(1)).into_bytes(),
            b"this is not json".to_vec(),
            line(&sample(2)).into_bytes(),
            b"".to_vec(),
            vec![0xff, 0xfe, b'{'],
            line(&sample(3))
                .replace("\"at\":3", "\"at\":-3")
                .into_bytes(),
            missing_demand.into_bytes(),
            line(&sample(5)).into_bytes(),
            line(&sample(6)).as_bytes()[..40].to_vec(),
        ] {
            text.extend(bad_or_good);
            text.push(b'\n');
        }
        fs::write(&path, &text).unwrap();
        assert_eq!(ats(&read(&path).unwrap()), [1, 2, 5]);
    }

    #[test]
    fn appending_creates_the_folder_and_adds_a_line_after_one_cut_short() {
        let scratch = Scratch::new("append");
        let path = scratch.0.join("new/state/history.jsonl");
        append(&path, &sample(1)).unwrap();
        append(&path, &sample(2)).unwrap();
        assert_eq!(ats(&read(&path).unwrap()), [1, 2]);

        let cut = &line(&sample(3))[..30];
        let mut text = fs::read_to_string(&path).unwrap();
        text.push_str(cut);
        fs::write(&path, text).unwrap();
        append(&path, &sample(4)).unwrap();
        assert_eq!(ats(&read(&path).unwrap()), [1, 2, 4]);
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.ends_with('\n'));
        assert_eq!(text.lines().nth(2), Some(cut), "the cut line stays apart");
    }

    #[test]
    fn past_the_limit_the_file_keeps_the_newest_samples_and_only_valid_lines() {
        let scratch = Scratch::new("rewrite");
        let path = scratch.0.join("history.jsonl");
        let mut text = String::new();
        for at in 1..MAX_LINES as u64 {
            text += &line(&sample(at));
            text.push('\n');
            if at == MAX_LINES as u64 - 5 {
                text += "garbage\n";
            }
        }
        fs::write(&path, &text).unwrap();
        assert_eq!(text.lines().count(), MAX_LINES, "one line under the limit");
        append(&path, &sample(1_000_000)).unwrap();

        let text = fs::read_to_string(&path).unwrap();
        assert_eq!(text.lines().count(), KEEP);
        let samples = read(&path).unwrap();
        assert_eq!(samples.len(), KEEP, "every line parses");
        let newest: Vec<u64> = ((MAX_LINES - KEEP) as u64 + 1..MAX_LINES as u64)
            .chain([1_000_000])
            .collect();
        assert_eq!(
            ats(&samples),
            newest,
            "the newest, in order, the new one last"
        );
        assert_eq!(
            scratch.names(""),
            ["history.jsonl"],
            "no temporary file left"
        );

        append(&path, &sample(1_000_001)).unwrap();
        assert_eq!(
            read(&path).unwrap().len(),
            KEEP + 1,
            "under the limit it appends"
        );
    }

    #[test]
    fn a_folder_that_cannot_be_written_is_refused_even_when_the_file_can_be() {
        let scratch = Scratch::new("read-only");
        let path = scratch.0.join("history.jsonl");
        append(&path, &sample(1)).unwrap();
        fs::set_permissions(&scratch.0, fs::Permissions::from_mode(0o500)).unwrap();
        let refused = append(&path, &sample(2)).unwrap_err();
        assert_eq!(refused.kind(), std::io::ErrorKind::PermissionDenied);
        assert_eq!(ats(&read(&path).unwrap()), [1], "readable still");
    }

    #[test]
    fn a_sample_is_due_a_minute_after_the_newest_or_when_there_is_none() {
        let at = 10_000;
        assert!(due(None, at));
        assert!(!due(Some(&sample(at)), at));
        assert!(!due(Some(&sample(at - 59)), at));
        assert!(due(Some(&sample(at - 60)), at));
        assert!(
            due(Some(&sample(at + 30)), at),
            "a newest from later, as before the clock was set back, holds nothing back"
        );

        let scratch = Scratch::new("due");
        let path = scratch.0.join("history.jsonl");
        for (at, lines) in [(at, 1), (at + 59, 1), (at + 60, 2), (at + 61, 2)] {
            append_if_due(&path, &sample(at)).unwrap();
            assert_eq!(read(&path).unwrap().len(), lines, "at {at}");
        }
        let fresh_then_old = [line(&sample(at - 30)), line(&sample(at - 120))].join("\n");
        fs::write(&path, fresh_then_old + "\nnot json\n").unwrap();
        append_if_due(&path, &sample(at)).unwrap();
        assert_eq!(
            ats(&read(&path).unwrap()),
            [at - 30, at - 120, at],
            "the newest is the last line that parses, whatever the lines before it say"
        );
    }
}
