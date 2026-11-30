mod act;
mod agents;
mod cli;
mod config;
mod inventory;
mod model;
mod rules;
mod show;
mod sys;
mod title;
mod tui;

use std::io::IsTerminal;
use std::path::PathBuf;
use std::process::ExitCode;

use rules::Rules;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        [] if std::io::stdout().is_terminal() => with_rules(tui::run),
        [] | ["list"] => with_rules(|rules, _| cli::list(false, &rules)),
        ["list", "--json"] => with_rules(|rules, _| cli::list(true, &rules)),
        ["rule", rest @ ..] => match config_path() {
            Ok(path) => cli::rule(rest, &path),
            Err(code) => code,
        },
        ["apply", requests @ ..] => cli::apply(requests),
        ["snapshot", "--json"] => cli::print_json(&sys::snapshot()),
        _ => {
            eprintln!(
                "usage: ramster\n       ramster list [--json]\n       {}\n       {}\n       ramster snapshot --json",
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

/// `RAMSTER_CONFIG` when it is set, else `~/.config/ramster/config.toml`.
/// The one place that reads the variable.
fn config_path() -> Result<PathBuf, ExitCode> {
    let fail = |why: &str| {
        eprintln!("ramster: {why}");
        ExitCode::from(2)
    };
    match std::env::var_os("RAMSTER_CONFIG") {
        Some(path) if path.is_empty() => Err(fail("RAMSTER_CONFIG is set but empty")),
        Some(path) => Ok(path.into()),
        None => std::env::home_dir()
            .map(|home| config::default_path(&home))
            .ok_or_else(|| fail("no home folder to find .config/ramster/config.toml in")),
    }
}
