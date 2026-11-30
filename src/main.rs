mod act;
mod agents;
mod cli;
mod cmux;
mod config;
mod file;
#[cfg(test)]
mod fixture;
mod held;
mod help;
mod history;
mod inventory;
mod model;
mod reboot;
mod restore;
mod rules;
mod run;
mod show;
mod sys;
mod tab;
mod title;
mod tui;
mod units;

use std::io::IsTerminal;
use std::path::PathBuf;
use std::process::ExitCode;

use help::{Command, Line};
use rules::Rules;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match help::read(&args) {
        Line::Bare if std::io::stdout().is_terminal() => {
            with_history(|history| with_rules(|rules, path| tui::run(rules, path, &history)))
        }
        Line::Bare => run(Command::List, &[]),
        Line::Run(command, rest) => run(command, rest),
        Line::Help(about) => help::print(about),
        Line::Version => {
            println!("ramster {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        Line::Unknown(why) => help::unknown(&why),
    }
}

/// Runs `command` with `args`, none of them a help flag.
fn run(command: Command, args: &[&str]) -> ExitCode {
    match (command, args) {
        (Command::List, []) => {
            with_history(|history| with_rules(|rules, _| cli::list(false, &rules, &history)))
        }
        (Command::List, ["--json"]) => {
            with_history(|history| with_rules(|rules, _| cli::list(true, &rules, &history)))
        }
        (Command::List, rest) => help::bad(command, &help::unexpected(&["--json"], rest)),
        (Command::Rule, rest) => match config_path() {
            Ok(path) => cli::rule(rest, &path),
            Err(code) => code,
        },
        (Command::Apply, requests) => with_history(|history| cli::apply(requests, &history)),
        (Command::Reboot, rest) => with_state(|dir, agents| {
            with_rules(|rules, config| reboot::run(rest, rules, &config, &dir, &agents))
        }),
        (Command::Restore, rest) => with_state(|dir, agents| restore::run(rest, &dir, &agents)),
        (Command::Sample, []) => with_history(|history| cli::sample(&history)),
        (Command::Sample, rest) => help::bad(command, &help::unexpected(&[], rest)),
        (Command::Snapshot, ["--json"]) => cli::print_json(&sys::snapshot()),
        (Command::Snapshot, rest) => help::bad(command, &help::unexpected(&["--json"], rest)),
    }
}

/// Runs `command` with the rules and the file they came from, or says why
/// the file cannot be read and exits 2 without running it.
fn with_rules(command: impl FnOnce(Rules, PathBuf) -> ExitCode) -> ExitCode {
    let path = match config_path() {
        Ok(path) => path,
        Err(code) => return code,
    };
    match config::load(&path) {
        Ok(rules) => command(rules, path),
        Err(e) => {
            eprintln!("ramster: {e}");
            ExitCode::from(2)
        }
    }
}

/// Runs `command` with the history file, or says why there is none and
/// exits 2 without running it.
fn with_history(command: impl FnOnce(PathBuf) -> ExitCode) -> ExitCode {
    match state_dir() {
        Ok(dir) => command(history::path(&dir)),
        Err(code) => code,
    }
}

/// Runs `command` with the state folder and the `LaunchAgents` folder, or
/// says why there is none and exits 2 without running it.
fn with_state(command: impl FnOnce(PathBuf, PathBuf) -> ExitCode) -> ExitCode {
    let agents = std::env::home_dir()
        .map(|home| home.join("Library/LaunchAgents"))
        .ok_or_else(|| usage("no home folder to find Library/LaunchAgents in"));
    match (state_dir(), agents) {
        (Ok(dir), Ok(agents)) => command(dir, agents),
        (Err(code), _) | (_, Err(code)) => code,
    }
}

/// `RAMSTER_CONFIG` when it is set, else `~/.config/ramster/config.toml`.
/// The one place that reads the variable.
fn config_path() -> Result<PathBuf, ExitCode> {
    match std::env::var_os("RAMSTER_CONFIG") {
        Some(path) if path.is_empty() => Err(usage("RAMSTER_CONFIG is set but empty")),
        Some(path) => Ok(path.into()),
        None => std::env::home_dir()
            .map(|home| config::default_path(&home))
            .ok_or_else(|| usage("no home folder to find .config/ramster/config.toml in")),
    }
}

/// `RAMSTER_STATE_DIR` when it is set, else `~/.local/state/ramster`: where
/// the history and the restore state live. The one place that reads the
/// variable.
fn state_dir() -> Result<PathBuf, ExitCode> {
    match std::env::var_os("RAMSTER_STATE_DIR") {
        Some(dir) if dir.is_empty() => Err(usage("RAMSTER_STATE_DIR is set but empty")),
        Some(dir) => Ok(PathBuf::from(dir)),
        None => std::env::home_dir()
            .map(|home| history::default_dir(&home))
            .ok_or_else(|| usage("no home folder to find .local/state/ramster in")),
    }
}

/// Says why the environment cannot be used, for an exit with code 2.
fn usage(why: &str) -> ExitCode {
    eprintln!("ramster: {why}");
    ExitCode::from(2)
}
