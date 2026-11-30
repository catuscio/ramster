mod act;
mod agents;
mod cli;
mod config;
mod file;
#[cfg(test)]
mod fixture;
mod held;
mod history;
mod inventory;
mod model;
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

use rules::Rules;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        [] if std::io::stdout().is_terminal() => {
            with_history(|history| with_rules(|rules, path| tui::run(rules, path, &history)))
        }
        [] | ["list"] => {
            with_history(|history| with_rules(|rules, _| cli::list(false, &rules, &history)))
        }
        ["list", "--json"] => {
            with_history(|history| with_rules(|rules, _| cli::list(true, &rules, &history)))
        }
        ["rule", rest @ ..] => match config_path() {
            Ok(path) => cli::rule(rest, &path),
            Err(code) => code,
        },
        ["apply", requests @ ..] => with_history(|history| cli::apply(requests, &history)),
        ["sample"] => with_history(|history| cli::sample(&history)),
        ["snapshot", "--json"] => cli::print_json(&sys::snapshot()),
        _ => {
            eprintln!(
                "usage: ramster\n       ramster list [--json]\n       {}\n       {}\n       ramster sample\n       ramster snapshot --json",
                cli::APPLY_USAGE,
                cli::RULE_USAGE,
            );
            ExitCode::from(2)
        }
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
    match history_path() {
        Ok(path) => command(path),
        Err(code) => code,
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

/// `history.jsonl` in `RAMSTER_STATE_DIR` when it is set, else in
/// `~/.local/state/ramster`. The one place that reads the variable.
fn history_path() -> Result<PathBuf, ExitCode> {
    let dir = match std::env::var_os("RAMSTER_STATE_DIR") {
        Some(dir) if dir.is_empty() => return Err(usage("RAMSTER_STATE_DIR is set but empty")),
        Some(dir) => PathBuf::from(dir),
        None => std::env::home_dir()
            .map(|home| history::default_dir(&home))
            .ok_or_else(|| usage("no home folder to find .local/state/ramster in"))?,
    };
    Ok(history::path(&dir))
}

/// Says why the environment cannot be used, for an exit with code 2.
fn usage(why: &str) -> ExitCode {
    eprintln!("ramster: {why}");
    ExitCode::from(2)
}
