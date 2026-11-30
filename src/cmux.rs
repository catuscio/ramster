//! The one module that talks to cmux, through the `cmux` command-line tool
//! inside the cmux app's bundle. Every function here builds one call's
//! argument list, or runs a call that was built.
#![allow(
    clippy::disallowed_types,
    clippy::disallowed_methods,
    reason = "cmux takes commands only through its command-line tool, so this module runs it: the one subprocess ramster starts"
)]

use std::borrow::Cow;
use std::fmt;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::model::{CmuxTab, Inventory, What};

/// Where the tool sits in a cmux bundle.
const TOOL: &str = "Contents/Resources/bin/cmux";
const POLL: Duration = Duration::from_millis(50);

/// A cmux app bundle: the calls run the tool inside it, never one on `PATH`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Cmux(PathBuf);

impl Cmux {
    #[cfg(test)]
    pub fn at(bundle: PathBuf) -> Self {
        Cmux(bundle)
    }

    /// The cmux app running among `inventory`'s apps: a bundle named
    /// `cmux.app` with its app process up.
    pub fn running(inventory: &Inventory) -> Option<Cmux> {
        inventory.items.iter().find_map(|item| match &item.what {
            What::App(app) if app.main.is_some() => {
                let named = app.bundle.file_name()? == "cmux.app";
                named.then(|| Cmux(app.bundle.clone()))
            }
            _ => None,
        })
    }

    pub fn bundle(&self) -> &Path {
        &self.0
    }

    fn call(&self, args: &[&str]) -> Call {
        Call {
            program: self.0.join(TOOL),
            args: args.iter().map(|&a| a.to_owned()).collect(),
        }
    }

    /// Stops the agent in `tab` and keeps its session to resume. cmux
    /// refuses when the agent is on screen, busy, or has background work.
    pub fn hibernate(&self, tab: &CmuxTab) -> Call {
        let (surface, workspace) = (&*tab.surface, &*tab.workspace);
        self.call(&[
            "agent-hibernation",
            "hibernate",
            surface,
            "--workspace",
            workspace,
        ])
    }

    /// Closes `tab`. Without `--force` cmux keeps a tab whose process is
    /// still running, which is every tab a session runs in.
    pub fn close(&self, tab: &CmuxTab) -> Call {
        let (surface, workspace) = (&*tab.surface, &*tab.workspace);
        self.call(&[
            "close-surface",
            "--surface",
            surface,
            "--workspace",
            workspace,
            "--force",
        ])
    }

    /// Writes cmux's saved session to `to`, replacing what is there.
    pub fn export(&self, to: &Path) -> Call {
        let to = to.to_string_lossy();
        self.call(&["restore-session", "--export", &to, "--force"])
    }

    /// Answers once cmux takes commands.
    pub fn ping(&self) -> Call {
        self.call(&["ping"])
    }

    /// A workspace named `name` whose terminal starts in `cwd` and runs
    /// `command`, left in the background.
    pub fn new_workspace(&self, name: &str, cwd: &Path, command: &str) -> Call {
        let cwd = cwd.to_string_lossy();
        self.call(&[
            "new-workspace",
            "--name",
            name,
            "--cwd",
            &cwd,
            "--command",
            command,
            "--focus",
            "false",
        ])
    }
}

/// One run of the tool. `Display` prints it quoted for a shell, exactly as
/// it runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Call {
    program: PathBuf,
    args: Vec<String>,
}

impl fmt::Display for Call {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let program = self.program.to_string_lossy();
        let words = [program.as_ref()]
            .into_iter()
            .chain(self.args.iter().map(String::as_str));
        f.write_str(&line(words))
    }
}

impl Call {
    /// Runs the call and waits up to `limit` for it to end. What it printed
    /// when it exits 0; otherwise what it said, or why it did not run. The
    /// output is read once it ends, so a call printing more than a pipe
    /// holds would wait out `limit`; none built here prints that much.
    pub fn run(&self, limit: Duration) -> Result<String, String> {
        let mut child = Command::new(&self.program)
            .args(&self.args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("{}: {e}", self.program.display()))?;
        let deadline = Instant::now() + limit;
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if Instant::now() < deadline => thread::sleep(POLL),
                Ok(None) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!("cmux did not answer within {}s", limit.as_secs()));
                }
                Err(e) => return Err(e.to_string()),
            }
        };
        let (mut out, mut err) = (String::new(), String::new());
        if let Some(pipe) = child.stdout.as_mut() {
            let _ = pipe.read_to_string(&mut out);
        }
        if let Some(pipe) = child.stderr.as_mut() {
            let _ = pipe.read_to_string(&mut err);
        }
        let (out, err) = (out.trim(), err.trim());
        match (status.success(), err.is_empty(), out.is_empty()) {
            (true, ..) => Ok(out.to_owned()),
            (false, false, _) => Err(err.to_owned()),
            (false, true, false) => Err(out.to_owned()),
            (false, true, true) => Err(format!("cmux exited with {status}")),
        }
    }
}

/// `words` as one shell command line, each quoted where a shell would
/// read it otherwise.
pub fn line<'a>(words: impl IntoIterator<Item = &'a str>) -> String {
    let quoted: Vec<Cow<str>> = words.into_iter().map(quote).collect();
    quoted.join(" ")
}

fn quote(word: &str) -> Cow<'_, str> {
    let plain = |c: char| c.is_ascii_alphanumeric() || "_@%+=:,./-".contains(c);
    if !word.is_empty() && word.chars().all(plain) {
        Cow::Borrowed(word)
    } else {
        Cow::Owned(format!("'{}'", word.replace('\'', r"'\''")))
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::time::Duration;

    use crate::fixture::{self, procs, snapshot, spec};
    use crate::model::{CmuxTab, Proc};

    use super::{Cmux, line};

    const BUNDLE: &str = "/Applications/cmux.app";

    fn cmux() -> Cmux {
        Cmux::at(BUNDLE.into())
    }

    fn tab() -> CmuxTab {
        CmuxTab {
            surface: "5A0C-S".into(),
            workspace: "9F1E-W".into(),
        }
    }

    const TOOL: &str = "/Applications/cmux.app/Contents/Resources/bin/cmux";

    #[test]
    fn each_call_runs_the_tool_inside_the_bundle_with_its_arguments() {
        assert_eq!(
            cmux().hibernate(&tab()).to_string(),
            format!("{TOOL} agent-hibernation hibernate 5A0C-S --workspace 9F1E-W")
        );
        assert_eq!(
            cmux().close(&tab()).to_string(),
            format!("{TOOL} close-surface --surface 5A0C-S --workspace 9F1E-W --force")
        );
        assert_eq!(
            cmux().export(Path::new("/s/cmux-session.json")).to_string(),
            format!("{TOOL} restore-session --export /s/cmux-session.json --force")
        );
        assert_eq!(cmux().ping().to_string(), format!("{TOOL} ping"));
        assert_eq!(
            cmux()
                .new_workspace(
                    "node ~/web/server.js",
                    Path::new("/u/my web"),
                    "node server.js"
                )
                .to_string(),
            format!(
                "{TOOL} new-workspace --name 'node ~/web/server.js' --cwd '/u/my web' --command 'node server.js' --focus false"
            )
        );
    }

    #[test]
    fn a_word_is_quoted_only_where_a_shell_would_split_or_expand_it() {
        assert_eq!(
            line([
                "node",
                "--port=3000",
                "a b",
                "",
                "it's",
                "$HOME",
                "~/x",
                "*.js"
            ]),
            r#"node --port=3000 'a b' '' 'it'\''s' '$HOME' '~/x' '*.js'"#
        );
    }

    #[test]
    fn finds_the_running_cmux_app_and_only_that() {
        let without = fixture::inventory(&snapshot(procs()));
        assert_eq!(Cmux::running(&without), None);
        let mut machine = procs();
        machine.extend(
            [
                spec(700, 1, "/Applications/cmux.app/Contents/MacOS/cmux", &[]),
                spec(
                    710,
                    1,
                    "/Applications/cmuxed.app/Contents/MacOS/cmuxed",
                    &[],
                ),
            ]
            .map(Proc::from),
        );
        let with = fixture::inventory(&snapshot(machine));
        assert_eq!(Cmux::running(&with), Some(cmux()));
        let mut helper_only = procs();
        helper_only.push(
            spec(
                700,
                1,
                "/Applications/cmux.app/Contents/Resources/bin/cmux-helper",
                &[],
            )
            .into(),
        );
        let closed = fixture::inventory(&snapshot(helper_only));
        assert_eq!(Cmux::running(&closed), None, "no app process to talk to");
    }

    #[test]
    fn a_tool_that_is_not_there_is_an_error_not_a_hang() {
        let gone = Cmux::at("/nonexistent/cmux.app".into());
        let said = gone.ping().run(Duration::from_secs(1)).unwrap_err();
        assert!(
            said.starts_with("/nonexistent/cmux.app/Contents/Resources/bin/cmux: "),
            "{said}"
        );
    }
}
