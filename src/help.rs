//! The command line's shape and every text `--help` prints: which command a
//! line names, whether it asks for help instead of running, each command's
//! help, the overview, and the short errors that point to them.

use std::fmt::Write as _;
use std::io::Write as _;
use std::process::ExitCode;

use crate::model::{Action, Kind};
use crate::{cli, reboot, restore, show};

pub const LIST_USAGE: &str = "ramster list [--json]";
pub const SAMPLE_USAGE: &str = "ramster sample";
pub const SNAPSHOT_USAGE: &str = "ramster snapshot --json";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    List,
    Apply,
    Reboot,
    Restore,
    Rule,
    Sample,
    Snapshot,
}

impl Command {
    /// Every command, in the overview's order.
    pub const ALL: [Command; 7] = [
        Command::List,
        Command::Apply,
        Command::Reboot,
        Command::Restore,
        Command::Rule,
        Command::Sample,
        Command::Snapshot,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Command::List => "list",
            Command::Apply => "apply",
            Command::Reboot => "reboot",
            Command::Restore => "restore",
            Command::Rule => "rule",
            Command::Sample => "sample",
            Command::Snapshot => "snapshot",
        }
    }

    fn named(name: &str) -> Option<Command> {
        Command::ALL.into_iter().find(|c| c.name() == name)
    }

    /// The usage line or lines, the same text in the overview, the help and
    /// a usage error.
    pub fn usage(self) -> &'static str {
        match self {
            Command::List => LIST_USAGE,
            Command::Apply => cli::APPLY_USAGE,
            Command::Reboot => reboot::USAGE,
            Command::Restore => restore::USAGE,
            Command::Rule => cli::RULE_USAGE,
            Command::Sample => SAMPLE_USAGE,
            Command::Snapshot => SNAPSHOT_USAGE,
        }
    }

    fn help(self) -> String {
        let usage = self.usage();
        match self {
            Command::List => list(usage),
            Command::Apply => apply(usage),
            Command::Reboot => reboot(usage),
            Command::Restore => restore(usage),
            Command::Rule => rule(usage),
            Command::Sample => sample(usage),
            Command::Snapshot => snapshot(usage),
        }
    }
}

/// What a command line asks for.
#[derive(Debug, PartialEq)]
pub enum Line<'a> {
    /// No arguments: the TUI on a terminal, else `list`.
    Bare,
    Version,
    /// Print this help and run nothing: the overview for `None`.
    Help(Option<Command>),
    /// Run `command` with these arguments, none of them a help flag.
    Run(Command, &'a [&'a str]),
    /// Not a line ramster reads, and why.
    Unknown(String),
}

fn is_help(arg: &str) -> bool {
    matches!(arg, "--help" | "-h")
}

/// Reads the command and looks for a help flag among its arguments before
/// anything else: the one place that decides help wins.
pub fn read<'a>(args: &'a [&'a str]) -> Line<'a> {
    match args {
        [] => Line::Bare,
        ["--version" | "-V"] => Line::Version,
        ["--version" | "-V", ..] => Line::Unknown("--version takes nothing after it".into()),
        [ask] if is_help(ask) || *ask == "help" => Line::Help(None),
        [ask, name] if is_help(ask) || *ask == "help" => match Command::named(name) {
            Some(command) => Line::Help(Some(command)),
            None => Line::Unknown(format!("no command {name:?} to help with")),
        },
        [ask, ..] if is_help(ask) || *ask == "help" => {
            Line::Unknown("help takes one command".into())
        }
        [first, rest @ ..] => match Command::named(first) {
            Some(command) if rest.iter().any(|arg| is_help(arg)) => Line::Help(Some(command)),
            Some(command) => Line::Run(command, rest),
            None if first.starts_with('-') => Line::Unknown(format!("unknown option {first:?}")),
            None => Line::Unknown(format!("unknown command {first:?}")),
        },
    }
}

/// Prints the help for `about`, or the overview, on stdout.
pub fn print(about: Option<Command>) -> ExitCode {
    let text = about.map_or_else(overview, Command::help);
    cli::emit(|out| out.write_all(text.as_bytes()))
}

/// A command line that names no command: says why and exits 2.
pub fn unknown(why: &str) -> ExitCode {
    eprintln!("ramster: {why}\nsee: ramster --help");
    ExitCode::from(2)
}

/// A command that cannot use its arguments: says why, with its usage, and
/// exits 2.
pub fn bad(command: Command, why: &str) -> ExitCode {
    let name = command.name();
    eprintln!(
        "ramster {name}: {why}\nusage: {}\nsee: ramster {name} --help",
        command.usage()
    );
    ExitCode::from(2)
}

/// What is wrong with `args` for a command whose only form is the words
/// `takes`.
pub fn unexpected(takes: &[&str], args: &[&str]) -> String {
    let fits = args.iter().zip(takes).take_while(|(a, t)| a == t).count();
    match args.get(fits) {
        Some(arg) => format!("unexpected {arg:?}"),
        None => format!("missing {}", takes[fits..].join(" ")),
    }
}

/// What `ramster --help` and `ramster help` print.
pub fn overview() -> String {
    let actions: Vec<String> = Action::ALL.iter().map(Action::to_string).collect();
    format!(
        "ramster {version}: see what holds your Mac's memory, and clean it up

usage: ramster                    open the TUI (prints the list when not on a terminal)
       {LIST_USAGE:<27}the same groups as text or JSON
       {apply}
       {reboot}
       {restore}
       {rule}
       {SAMPLE_USAGE:<27}record one line of history
       {SNAPSHOT_USAGE:<27}the raw process and memory snapshot
       ramster help [<command>]
       ramster --version
       ramster --help

`ramster <command> --help` gives a command's options, arguments and exit codes.
An <id> comes from `ramster list`. Actions: {actions}.
`ramster reboot` cleans up and restarts the Mac. `ramster restore` runs once after login.
With --dry-run, apply, reboot and restore print what would happen and change nothing.
Config: ~/.config/ramster/config.toml (RAMSTER_CONFIG overrides the path).
History: ~/.local/state/ramster/history.jsonl (RAMSTER_STATE_DIR overrides the folder).
",
        version = env!("CARGO_PKG_VERSION"),
        apply = cli::APPLY_USAGE,
        reboot = reboot::USAGE,
        restore = restore::USAGE,
        rule = cli::RULE_USAGE,
        actions = actions.join(", "),
    )
}

/// What each kind of item takes, from `Kind::actions()`, under the section
/// name `ramster list` gives the kind.
fn kinds() -> String {
    let mut out = String::new();
    for kind in Kind::ALL {
        let actions: Vec<String> = kind.actions().iter().map(Action::to_string).collect();
        let _ = writeln!(out, "  {:<21}{}", show::section(kind), actions.join(", "));
    }
    out
}

fn meaning(action: Action) -> &'static str {
    match action {
        Action::Keep => "leave it as it is",
        Action::Kill => "SIGTERM its process tree, root first",
        Action::Hibernate => "have cmux hibernate the session in its tab, to resume later",
        Action::Close => "close the session's cmux tab, or SIGTERM it outside cmux",
        Action::Restart => "quit the app as the Dock does, then open it again",
        Action::Quit => "quit the app as the Dock does, so it can save its work",
    }
}

fn meanings() -> String {
    let mut out = String::new();
    for action in Action::ALL {
        let _ = writeln!(out, "  {:<11}{}", action.to_string(), meaning(action));
    }
    out
}

const IDS: &str =
    "  <id>=<action>  An id is what `ramster list` prints after the size, or \"id\" in
                 its --json: tree:<pid>@<start>, app:<bundle>, group:<name>. Once each.";

fn list(usage: &str) -> String {
    format!(
        "ramster list: print what holds this Mac's memory, grouped by kind of item.

usage: {usage}

Each row: footprint, the action the rules preselect, the item's id, then what
matters for its kind. `ramster` with no arguments prints this list too when
stdout is not a terminal. A list also records a history line when one is due.

options:
  --json      print the whole inventory as one JSON object (default: text)
  -h, --help  print this help

exit codes:
  0  printed
  1  stdout could not be written
  2  a bad argument, or a config file or state folder it cannot use

examples:
  ramster list
  ramster list --json
"
    )
}

fn apply(usage: &str) -> String {
    format!(
        "ramster apply: act on items by id, as the TUI does, without it.

usage: {usage}

options:
  --dry-run      print what each request would do; signal nothing (default: off)
  --force        SIGKILL what is left after --wait; never an app (default: off)
  --wait <secs>  whole seconds to wait for each item to end (default: 10)
  --json         print the outcomes as one JSON array (default: a line each)
  -h, --help     print this help

arguments:
{IDS}

actions each kind of item takes (its section in `ramster list`):
{kinds}
what each action does:
{meanings}
exit codes:
  0  every request succeeded, or named something that had already ended
  1  a request was refused or declined, or left something running
  2  a bad argument or a state folder it cannot use; nothing was done

examples:
  ramster apply --dry-run tree:4242@1733000000=kill
  ramster apply --wait 5 --force tree:4242@1733000000=kill
  ramster apply app:Slack=restart
",
        kinds = kinds(),
        meanings = meanings(),
    )
}

fn reboot(usage: &str) -> String {
    format!(
        "ramster reboot: clean up, restart the Mac, and bring things back after login.

usage: {usage}

On a terminal you choose in the list, then a {secs}s countdown runs; any key
cancels. With --yes the rules and the requests given choose, and a system
alert counts down; its timeout restarts. A script or an agent, with no
terminal on stdin and stdout, needs --yes: without it reboot refuses and
exits 2, a dry run too, which then previews with --dry-run --yes. Then it
cleans, leaves a launch agent that runs `ramster restore` once, and restarts.
The busy check never stops for a Codex session: it has no busy state to read.

options:
  --dry-run   print the plan and stop: nothing is cleaned, written or restarted
  --yes       choose by the rules, not in the list (default: off)
  --force     restart even while other agent sessions are busy (default: off)
  -h, --help  print this help

arguments, with --yes (each overrides the rules):
{IDS}

actions each kind of item takes (what each does: `ramster apply --help`):
{kinds}
exit codes:
  0  a dry run printed, or you quit the list; nothing changed
  1  no restart yet: cancelled, sessions busy, a step failed, or the Mac still
     up {still}s on (the restore stays scheduled: `ramster restore --help`)
  2  a bad argument, no terminal and no --yes, or an unusable config or state
  On a restart it does not exit.

examples:
  ramster reboot --dry-run --yes
  ramster reboot --yes --force tree:4242@1733000000=hibernate
",
        secs = reboot::COUNTDOWN,
        still = reboot::STILL_UP_AFTER.as_secs(),
        kinds = kinds(),
    )
}

fn restore(usage: &str) -> String {
    format!(
        "ramster restore: bring back what the last `ramster reboot` recorded.

usage: {usage}

The launch agent `ramster reboot` leaves runs this after the next login. It
opens cmux, which resumes its own sessions, reopens the apps, starts the dev
servers in new cmux workspaces, writes a report, and removes the launch agent.
It acts once, on a state written before the latest restart and within a day.
A state from this boot waits for a restart and keeps the launch agent; one
that ran, was called off or is a day old only removes the launch agent.

options:
  --dry-run       print what it would do; change nothing (default: off)
  --cancel        call off the scheduled restore: mark a pending state
                  abandoned and remove the launch agent (default: off)
  --state <file>  restore this file, and write the report next to it
                  (default: restore.json in the state folder)
  -h, --help      print this help

exit codes:
  0  restored, called off, or nothing to do, as it says
  1  the state file cannot be read, or a file could not be changed
  2  a bad argument or a state folder it cannot use; nothing was done

examples:
  ramster restore --dry-run
  ramster restore --dry-run --state ./restore.json
  ramster restore --cancel
"
    )
}

fn rule(usage: &str) -> String {
    format!(
        "ramster rule: always keep or always clean an item, or print the rules.

usage: {usage}

keep and clean put each key on that list and off the other, whatever the
thresholds say; forget takes it off both. The list, the TUI and reboot
preselect a clean key for cleaning and never preselect a kept one.
list prints the rules in effect, thresholds included.

options:
  --json      with list, print the rules as one JSON object (default: TOML)
  -h, --help  print this help

arguments:
  <key>  An item's \"key\" in `ramster list --json`: app:<name>, session:<id>
         or dev:<folder>::<command>. Unlike an id, it outlives the process.

The rules live in ~/.config/ramster/config.toml, or where RAMSTER_CONFIG
points. A change rewrites that file whole, and comments in it are lost.

exit codes:
  0  done
  1  the config file could not be written
  2  a bad argument or a config file it cannot read; nothing was written

examples:
  ramster rule keep app:Slack
  ramster rule clean 'dev:~/web::next dev --port 3000'
  ramster rule list
"
    )
}

fn sample(usage: &str) -> String {
    format!(
        "ramster sample: record one line of memory history now.

usage: {usage}

Appends the memory totals and what each kind of item holds to history.jsonl
in the state folder, however recent its last line, and prints the line.
`ramster list` and the TUI add one on their own when one is due.

options:
  -h, --help  print this help

exit codes:
  0  recorded
  1  the history file could not be written
  2  a bad argument or a state folder it cannot use

examples:
  ramster sample
"
    )
}

fn snapshot(usage: &str) -> String {
    format!(
        "ramster snapshot: print the raw process and memory snapshot ramster reads.

usage: {usage}

Every process with its parent, owner and command (and for your own, start
time, footprint, CPU time, ports and cwd), the host's memory and swap, and
the kernel zones, as one JSON object. `ramster list --json` groups it.

options:
  --json      print it as JSON, the only form it has, so it is required
  -h, --help  print this help

exit codes:
  0  printed
  1  stdout could not be written
  2  a bad argument

examples:
  ramster snapshot --json
  ramster snapshot --json > snapshot.json
"
    )
}

#[cfg(test)]
mod tests {
    use crate::model::Kind;
    use crate::show;

    use super::{Command, Line, overview, read, unexpected};

    #[test]
    fn every_command_has_help_with_its_usage_and_the_overview_names_it() {
        let overview = overview();
        for command in Command::ALL {
            let help = command.help();
            let name = command.name();
            assert!(
                help.starts_with(&format!("ramster {name}: ")),
                "{name}: one line on what it does first"
            );
            assert!(
                help.contains(&format!("usage: {}\n", command.usage())),
                "{name}"
            );
            for part in ["options:", "exit codes:", "examples:"] {
                assert!(help.contains(part), "{name}: {part}");
            }
            assert!(
                help.lines().count() <= 40,
                "{name}: {} lines",
                help.lines().count()
            );
            assert!(!help.contains('\x1b'), "{name}: plain text");
            assert!(overview.contains(command.usage()), "{name}");
            assert!(overview.contains(&format!("ramster {name}")), "{name}");
        }
    }

    #[test]
    fn apply_and_reboot_list_what_each_kind_takes() {
        for command in [Command::Apply, Command::Reboot] {
            let help = command.help();
            for kind in Kind::ALL {
                let actions: Vec<String> = kind.actions().iter().map(ToString::to_string).collect();
                let line = format!("{:<21}{}", show::section(kind), actions.join(", "));
                assert!(help.contains(&line), "{command:?}: {line}");
            }
        }
    }

    #[test]
    fn a_help_flag_anywhere_wins_over_running() {
        for (args, command) in [
            (&["apply", "tree:1@1=kill", "--help"][..], Command::Apply),
            (&["apply", "--force", "-h", "tree:1@1=kill"], Command::Apply),
            (&["apply", "nonsense", "--help"], Command::Apply),
            (&["reboot", "--yes", "--help"], Command::Reboot),
            (
                &["reboot", "-h", "--yes", "app:Slack=quit"],
                Command::Reboot,
            ),
            (&["rule", "keep", "app:Slack", "--help"], Command::Rule),
            (&["rule", "-h"], Command::Rule),
            (&["help", "rule"], Command::Rule),
            (&["--help", "restore"], Command::Restore),
            (&["list", "--json", "-h"], Command::List),
        ] {
            assert_eq!(read(args), Line::Help(Some(command)), "{args:?}");
        }
        for args in [&["--help"][..], &["-h"], &["help"]] {
            assert_eq!(read(args), Line::Help(None), "{args:?}");
        }
    }

    #[test]
    fn reads_the_command_and_passes_the_rest_on() {
        let args = ["apply", "tree:1@1=kill", "--dry-run"];
        assert_eq!(read(&args), Line::Run(Command::Apply, &args[1..]));
        assert_eq!(read(&[]), Line::Bare);
        assert_eq!(read(&["-V"]), Line::Version);
        for bad in [
            &["nope"][..],
            &["--bogus"],
            &["help", "nope"],
            &["help", "apply", "rule"],
            &["--version", "apply"],
        ] {
            assert!(matches!(read(bad), Line::Unknown(_)), "{bad:?}");
        }
    }

    #[test]
    fn names_the_first_word_a_fixed_form_does_not_take() {
        assert_eq!(
            unexpected(&["--json"], &["--yaml"]),
            "unexpected \"--yaml\""
        );
        assert_eq!(
            unexpected(&["--json"], &["--json", "x"]),
            "unexpected \"x\""
        );
        assert_eq!(unexpected(&["--json"], &[]), "missing --json");
        assert_eq!(unexpected(&[], &["x"]), "unexpected \"x\"");
    }
}
