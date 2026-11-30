mod act;
mod agents;
mod cli;
mod inventory;
mod model;
mod show;
mod sys;
mod tui;

use std::io::IsTerminal;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        [] if std::io::stdout().is_terminal() => tui::run(),
        [] | ["list"] => cli::list(false),
        ["list", "--json"] => cli::list(true),
        ["apply", requests @ ..] => cli::apply(requests),
        ["snapshot", "--json"] => cli::print_json(&sys::snapshot()),
        _ => {
            eprintln!(
                "usage: ramster\n       ramster list [--json]\n       {}\n       ramster snapshot --json",
                cli::APPLY_USAGE
            );
            ExitCode::from(2)
        }
    }
}
