//! The rules file: flat TOML keys, read into `Rules` and written back whole.

use std::collections::BTreeMap;
use std::fmt;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::model::ItemKey;
use crate::rules::{Pin, Rules};

/// Where the rules live under the home folder.
pub fn default_path(home: &Path) -> PathBuf {
    home.join(".config/ramster/config.toml")
}

/// The file's shape. A key left out takes its value from `Rules::default()`.
#[derive(Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    daemon_max_cpu_pct: f64,
    dev_server_min_age_hours: u32,
    agent_idle_days: u32,
    messenger_min_gb: f64,
    messengers: Vec<String>,
    keep: Vec<ItemKey>,
    clean: Vec<ItemKey>,
}

impl Default for Config {
    fn default() -> Self {
        Config::from(&Rules::default())
    }
}

impl From<&Rules> for Config {
    fn from(rules: &Rules) -> Self {
        let on = |list: Pin| -> Vec<ItemKey> {
            let pins = rules.pins.iter().filter(|&(_, &pin)| pin == list);
            pins.map(|(key, _)| key.clone()).collect()
        };
        Config {
            daemon_max_cpu_pct: rules.daemon_max_cpu_pct,
            dev_server_min_age_hours: rules.dev_server_min_age_hours,
            agent_idle_days: rules.agent_idle_days,
            messenger_min_gb: rules.messenger_min_gb,
            messengers: rules.messengers.clone(),
            keep: on(Pin::Keep),
            clean: on(Pin::Clean),
        }
    }
}

impl TryFrom<Config> for Rules {
    type Error = String;

    fn try_from(config: Config) -> Result<Self, String> {
        let mut pins = BTreeMap::new();
        pins.extend(config.keep.into_iter().map(|key| (key, Pin::Keep)));
        for key in config.clean {
            if pins.insert(key.clone(), Pin::Clean) == Some(Pin::Keep) {
                return Err(format!("{key} is in both keep and clean"));
            }
        }
        Ok(Rules {
            daemon_max_cpu_pct: config.daemon_max_cpu_pct,
            dev_server_min_age_hours: config.dev_server_min_age_hours,
            agent_idle_days: config.agent_idle_days,
            messenger_min_gb: config.messenger_min_gb,
            messengers: config.messengers,
            pins,
        })
    }
}

/// Why the rules file could not be read or written, with its path.
#[derive(Debug)]
pub struct Error {
    pub path: PathBuf,
    pub reason: String,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.path.display(), self.reason)
    }
}

/// The rules in `path`, or the defaults when there is no such file. Writes
/// nothing.
pub fn load(path: &Path) -> Result<Rules, Error> {
    let fail = |reason: String| Error {
        path: path.to_owned(),
        reason,
    };
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Rules::default()),
        Err(e) => return Err(fail(e.to_string())),
    };
    let config: Config = toml::from_str(&text).map_err(|e| fail(e.to_string()))?;
    Rules::try_from(config).map_err(fail)
}

/// The file `save` writes for `rules`: every key, defaults included.
pub fn render(rules: &Rules) -> String {
    toml::to_string_pretty(&Config::from(rules)).expect("every field is a plain TOML value")
}

/// Replaces `path` with `rules` whole, through a temporary file in the same
/// folder, so a reader sees the old file or the new one. Creates the folder.
/// A symlink at `path` keeps pointing at the file it names.
pub fn save(path: &Path, rules: &Rules) -> Result<(), Error> {
    let fail = |e: io::Error| Error {
        path: path.to_owned(),
        reason: e.to_string(),
    };
    let target = fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
    let (Some(dir), Some(name)) = (target.parent(), target.file_name()) else {
        return Err(fail(io::Error::other("not a file path")));
    };
    fs::create_dir_all(dir).map_err(fail)?;
    let temp = dir.join(format!(
        ".{}.{}.tmp",
        name.to_string_lossy(),
        std::process::id()
    ));
    let written = File::create(&temp)
        .and_then(|mut file| {
            file.write_all(render(rules).as_bytes())?;
            file.sync_all()
        })
        .and_then(|()| fs::rename(&temp, &target));
    if written.is_err() {
        let _ = fs::remove_file(&temp);
    }
    written.map_err(fail)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};

    use crate::model::ItemKey;
    use crate::rules::{Pin, Rules};

    use super::{load, save};

    /// A fresh folder for one test, removed when dropped.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("ramster-config-{}-{name}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Scratch(dir)
        }

        fn file(&self, text: &str) -> PathBuf {
            let path = self.0.join("config.toml");
            fs::write(&path, text).unwrap();
            path
        }

        fn names(&self, dir: &Path) -> Vec<String> {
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
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_missing_file_gives_the_defaults_and_writes_nothing() {
        let scratch = Scratch::new("missing");
        let path = scratch.0.join("ramster/config.toml");
        assert_eq!(load(&path).unwrap(), Rules::default());
        assert!(!scratch.0.join("ramster").exists());
    }

    #[test]
    fn a_partial_file_takes_the_defaults_for_what_it_leaves_out() {
        let scratch = Scratch::new("partial");
        let path = scratch.file(
            "# mine\nagent_idle_days = 7\nmessenger_min_gb = 2\nkeep = [\"app:Slack\", \"app:Slack\"]\n",
        );
        let mut expected = Rules {
            agent_idle_days: 7,
            messenger_min_gb: 2.0,
            ..Rules::default()
        };
        expected.set_pin(ItemKey::App("Slack".into()), Some(Pin::Keep));
        assert_eq!(load(&path).unwrap(), expected);
        assert_eq!(load(&scratch.file("")).unwrap(), Rules::default());
    }

    #[test]
    fn a_file_it_cannot_read_is_an_error_that_names_the_file() {
        let scratch = Scratch::new("bad");
        for (case, text, says) in [
            ("malformed", "keep = [\n", "TOML parse error"),
            ("unknown key", "agent_idle_dayz = 3\n", "unknown field"),
            (
                "wrong type",
                "agent_idle_days = \"three\"\n",
                "invalid type",
            ),
            (
                "float for whole hours",
                "dev_server_min_age_hours = 1.5\n",
                "invalid type",
            ),
            (
                "negative hours",
                "dev_server_min_age_hours = -1\n",
                "invalid value",
            ),
            (
                "list of the wrong type",
                "messengers = \"Slack\"\n",
                "invalid type",
            ),
            (
                "bad key",
                "clean = [\"tree:12@345\"]\n",
                "is not an item key",
            ),
            (
                "dev key without a command",
                "keep = [\"dev:~/web::\"]\n",
                "is not an item key",
            ),
            (
                "both lists",
                "keep = [\"app:Slack\"]\nclean = [\"session:abc\", \"app:Slack\"]\n",
                "app:Slack is in both keep and clean",
            ),
        ] {
            let path = scratch.file(text);
            let error = load(&path).expect_err(case).to_string();
            assert!(
                error.starts_with(&format!("{}: ", path.display())) && error.contains(says),
                "{case}: {error}"
            );
        }
        let error = load(&scratch.0).expect_err("a folder").to_string();
        assert!(
            error.starts_with(&scratch.0.display().to_string()),
            "{error}"
        );
    }

    #[test]
    fn what_save_writes_load_reads_back() {
        let scratch = Scratch::new("round-trip");
        let mut rules = Rules {
            daemon_max_cpu_pct: 2.5,
            dev_server_min_age_hours: 0,
            agent_idle_days: 1_000_000,
            messenger_min_gb: 1.1,
            messengers: vec!["Chat \"Pro\"".into(), "카카오톡".into()],
            ..Rules::default()
        };
        let keys = [
            ("app:/Applications/Foo.app", Pin::Keep),
            ("session:4f1c-9a", Pin::Clean),
            (
                "dev:~/my web::next dev --bind [::]:3000 # x = \"y\"",
                Pin::Clean,
            ),
            ("dev:/srv/api::api-1.2.jar --server.port=8080", Pin::Keep),
        ];
        for (key, pin) in keys {
            rules.set_pin(key.parse().unwrap(), Some(pin));
        }
        let path = scratch.0.join("new/folder/config.toml");
        save(&path, &rules).unwrap();
        assert_eq!(load(&path).unwrap(), rules);
        assert_eq!(
            scratch.names(Path::new("new/folder")),
            ["config.toml"],
            "no temporary file left behind"
        );

        rules.set_pin("session:4f1c-9a".parse().unwrap(), Some(Pin::Keep));
        save(&path, &rules).unwrap();
        assert_eq!(
            load(&path).unwrap(),
            rules,
            "saving again replaces the file"
        );
    }

    #[test]
    fn saving_through_a_symlink_writes_the_file_it_points_at() {
        let scratch = Scratch::new("symlink");
        let real = scratch.file("agent_idle_days = 5\n");
        let link = scratch.0.join("link.toml");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let rules = Rules {
            agent_idle_days: 9,
            ..Rules::default()
        };
        save(&link, &rules).unwrap();
        assert!(
            fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(load(&real).unwrap(), rules);
    }
}
