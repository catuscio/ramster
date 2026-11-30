<p align="center">
  <img src="assets/logo.png" width="180" alt="A hamster holding a stick of RAM">
</p>

<h1 align="center">RAMster</h1>

<p align="center">
  See what holds your Mac's memory, and clean it up from the terminal.<br>
  <a href="README.ko.md">한국어</a>
</p>

RAMster is one binary for macOS. It groups running processes into the things you think in: agent sessions, dev servers, build daemons, and apps. It shows how much memory each group holds, marks the groups that match your rules, and ends only the groups that you confirm.

- A TUI for people and a CLI with JSON output for scripts and coding agents.
- Rules decide what to suggest. There is no LLM and no network access.
- No `sudo`. RAMster reads the kernel directly and starts no helper process to do so.

```
RAMster  RAM ████████████████ 23.9/24GB  wired 15.6  leak 12.2GB (+239MB/day)  swap 6.9G
 Sessions 8.4G │ Dev 141M [1] │ Apps 9.8G │ System 3.3G
╭────────────────────────────────────────────────────────────────────────────────╮
│ action      what                                  age  ports    memory         │
│ Dev servers                                                        48M         │
│ [kill     ] shop-api  manage.py runserver :8000    7d  :8000       31M ████▌   │
│ [         ] docs  vite --port 5173                 2h  :5173       17M ██▍     │
│ Other dev processes                                                93M         │
│ [         ] codex app-server daemon                4d              44M ██████  │
╰────────────────────────────────────────────────────────────────────────────────╯
╭ Release preview ───────────────────────────────────────── numbers are approximate╮
│ ███████████████████░██████┃███████████████████████████████████████████████████ │
│ demand 34.5G  RAM 24.0G  after cleaning 34.5G (-31M)                            │
╰────────────────────────────────────────────────────────────────────────────────╯
 space/←→ action  tab/1-4 tabs  / filter  K/C always  enter run  q quit  g graphs
```

## Install

RAMster needs macOS on Apple silicon.

```sh
curl -fsSL https://raw.githubusercontent.com/catuscio/ramster/main/install.sh | sh
```

The script downloads the latest release, checks its SHA-256, and puts `ramster` in `~/.local/bin`. Set `RAMSTER_INSTALL_DIR` to use another directory.

To build from source instead, install Rust 1.88 or later and run:

```sh
cargo install --git https://github.com/catuscio/ramster
```

## Clean up in the TUI

Run `ramster` in a terminal.

Rows that match a rule are already chosen when the TUI opens. Change any row, press **Enter**, read the confirmation, and press **y**. RAMster then leaves the TUI, runs the chosen actions, and prints each result with the memory numbers before and after.

| Key | What it does |
|---|---|
| `Tab`, `Shift-Tab`, `1`–`4` | Switch between Sessions, Dev, Apps, and System |
| `↑` `↓`, `j` `k` | Move |
| `Space` | Switch the row between keep and its first action |
| `←` `→`, `h` `l` | Step through the actions the row allows |
| `/` | Filter every tab by title, command, or id |
| `a` | Show rows under 50 MB |
| `K`, `C` | Always keep, or always clean, the thing on this row |
| `g`, `[` `]` | Show or hide the graphs, and change the time window |
| `Enter`, then `y` | Confirm and run |
| `q` | Leave without doing anything |

The confirmation marks each row `rule` or `hand`, so you can see which rows a rule chose for you.

## What RAMster lists

| Tab | Holds | Actions |
|---|---|---|
| Sessions | Claude Code and Codex sessions, each with its child processes | keep, hibernate, close |
| Dev | Dev servers (anything that listens on a port), Gradle and Kotlin daemons, other dev processes | keep, kill |
| Apps | Apps, each with its helper processes | keep, restart, quit |
| System | Everything else that you own | none |

- **kill** sends SIGTERM to the whole process tree, root first, then waits. `--force` sends SIGKILL to what remains.
- **quit** asks the app to quit the way the Dock does, so the app can save. RAMster never signals an app, even with `--force`.
- **restart** quits the app, then opens it again in the background.
- **hibernate** and **close** act on the terminal tab when the session runs in [cmux](https://cmux.com). See [Agent sessions and cmux](#agent-sessions-and-cmux).

RAMster refuses to act on the session it runs in, on system apps such as Finder, Dock, and loginwindow, and on anything that another user owns.

## Rules

A rule preselects an action. You still confirm it.

| Rule | Default | Setting |
|---|---|---|
| Kill a Gradle or Kotlin daemon that uses less CPU than this | 1% | `daemon_max_cpu_pct` |
| Kill a dev server that has no terminal and is at least this old | 24 hours | `dev_server_min_age_hours` |
| Hibernate an agent session that has been idle this long | 3 days | `agent_idle_days` |
| Restart a messenger app that holds at least this much | 1 GB | `messenger_min_gb`, `messengers` |

A threshold never preselects a launchd job, such as a LaunchAgent that listens on a port. That job has no terminal on purpose.

The settings live in `~/.config/ramster/config.toml`. RAMster creates the file the first time you press `K` or `C`. A missing file means the defaults.

Two lists override the thresholds. **Keep always** protects a thing from every rule. **Clean always** selects it every time. Each entry is a key that stays the same when the thing restarts, such as `app:Slack` or `dev:~/work/shop-api::manage.py runserver :8000`.

```sh
ramster rule list
ramster rule keep 'dev:~/work/shop-api::manage.py runserver :8000'
ramster rule clean app:Slack
ramster rule forget app:Slack
```

RAMster rewrites the whole file when a rule changes, so comments in the file are lost.

## Command line

Every command that the TUI runs is also a command, and each command has its own help: `ramster apply --help`.

```sh
ramster list                      # the same groups as text
ramster list --json               # ids, kinds, keys, footprints, and what the rules chose
ramster apply --dry-run tree:4121@1796042920=kill
ramster apply app:Slack=restart tree:4121@1796042920=kill
ramster sample                    # record one line of history
```

An id comes from `ramster list`. `tree:<pid>@<start>` names a process tree by its root's pid and start time. RAMster checks both before every signal, so an id cannot hit a process that reused the pid.

`ramster apply` parses every request before it acts. If one argument is malformed, nothing runs.

| Exit code | Meaning |
|---|---|
| 0 | Every request ended what it named, was `keep`, or named something already gone |
| 1 | A request was refused, or a process survived |
| 2 | Usage error or unreadable config. Nothing ran |

With `--json`, each result has an `outcome` (`done`, `kept`, `survived`, `refused`, `declined` when cmux says no, or `would_run` in a dry run) and, for a refusal, a `reason`:

| Reason | Meaning |
|---|---|
| `gone` | Nothing by this id is running |
| `stale` | The pid now belongs to another process |
| `not_an_item` | The process exists but is a member of an item, not an item |
| `not_allowed` | This kind of item does not take that action |
| `current_session` | The item holds the session that RAMster runs in |
| `not_ours` | The item belongs to the system or to another user |
| `unsupported` | The action cannot run on this item |
| `not_sent` | The quit request could not be sent to the app |

## The graphs

The TUI draws **memory demand**, not the percentage that a menu bar monitor shows. Demand is the kernel's wired memory plus the footprint of every process you own. It is what the system must hold somewhere, in RAM or in swap.

Demand is the honest number for this job. A process that has been idle for days sits mostly in swap, so ending it barely moves the used percentage. It moves demand by exactly its footprint.

- **Release preview** stacks demand by category and marks the part that the chosen rows would release. A marker shows the size of your RAM.
- **Memory held now** places each running process at the time it started. The chart shows when today's memory was taken. The chart is a reconstruction from start times and current footprints, not recorded history.
- Dots on the chart are measured samples. RAMster records one each time it runs, in `~/.local/state/ramster/history.jsonl`. It installs no background collector. To sample on a schedule, call `ramster sample` from launchd or cron.

## The `leak` in the header

Some macOS 26 versions leak about 1 KiB of wired kernel memory each time a script that starts with `#!` runs. The memory sits in the kernel zone `data.kalloc.1024` and only a restart frees it. A machine that runs many agent tools can lose several hundred megabytes a day. [This write-up](https://photon.codes/blog/we-found-a-kernel-memory-leak-in-macos-that-any-shell-script-can-trigger) describes the leak.

RAMster shows the size of that zone and its growth per day when the zone holds 1 GiB or more. No process owns that memory, so no clean-up releases it. When the number is large, restart.

## Restart and restore

> This part is experimental. The checks in this repository run the dry runs only. The real restart, the restore after login, and hibernate and close in cmux have not been run by any check. Run `ramster reboot --dry-run` and read it before the first real use.

```sh
ramster reboot --dry-run     # print everything that would happen, change nothing
ramster reboot               # choose in the TUI, then restart
ramster reboot --yes         # use what the rules chose, for scripts and agents
```

`ramster reboot` records what is running, shows a 10-second countdown that you can cancel, cleans what you chose, and asks macOS to restart. After you log in, `ramster restore` runs once on its own.

| What | How it comes back |
|---|---|
| cmux windows, splits, tabs, and agent sessions | cmux restores them itself |
| Apps that were running | RAMster opens them again |
| Dev servers | RAMster starts each one in its own cmux tab, in its folder, with its command. Environment variables are not restored |
| A session that cmux does not resume | The report gives the command to paste |
| A turn or a background task that was in progress | It does not come back |
| Anything you chose to clean | RAMster does not bring it back |

RAMster writes what came back, and what did not, to `~/.local/state/ramster/restore-report.txt`. If macOS has not restarted after a minute, `ramster reboot` tells you which apps are still running. The restore stays scheduled and runs only after an actual restart within a day. `ramster restore --cancel` calls it off.

`ramster reboot` stops if another agent session is busy. `--force` skips that check. RAMster cannot tell whether a Codex session is busy, so the check does not stop for one.

Without a terminal, `ramster reboot` needs `--yes`. With `--yes` it takes what the rules chose and counts down in a system alert. When nobody presses Cancel, the restart goes ahead.

The restore step runs from a launch agent at `~/Library/LaunchAgents/ramster.restore.plist`. RAMster writes that file before the restart and removes it after the restore.

One limit is known. cmux can be set to accept commands only from processes that started inside it. With that setting the restore step cannot start dev servers, because it runs outside cmux. The report then lists the commands to paste. Apps still reopen, and cmux still restores its own tabs.

## Agent sessions and cmux

RAMster reads a session's title, its state, and the time of its last message from the files that Claude Code keeps under `~/.claude`.

When a session runs in cmux, RAMster acts on its tab. These two actions are experimental:

- **hibernate** asks cmux to stop the agent and keep the tab. cmux resumes the session when you open the tab again. cmux declines when the agent is on screen, busy, or has background work, and RAMster reports what cmux said.
- **close** closes the tab.

Outside cmux, **close** ends the session's process tree and **hibernate** is not offered. You can resume a closed session with `claude --resume <session id>`.

## What RAMster will not do

- It does not use `sudo`, and it has no network code.
- It does not start helper processes to read the system. The one exception is the `cmux` command, which RAMster runs to act on cmux tabs.
- It does not end anything that you did not confirm, except with `ramster reboot --yes`, which uses the rules.
- It does not signal an app, the session it runs in, a system app, or another user's process.

The toolchain enforces two of these. The compiler denies `unsafe` code outside `src/sys`, and clippy rejects `std::process::Command` outside the cmux module.

## Files

| Path | What it holds |
|---|---|
| `~/.config/ramster/config.toml` | Thresholds and the keep and clean lists. `RAMSTER_CONFIG` overrides the path |
| `~/.local/state/ramster/history.jsonl` | One measured sample per line. `RAMSTER_STATE_DIR` overrides the directory |
| `~/.local/state/ramster/restore.json`, `restore-report.txt`, `restore.log` | Written by `ramster reboot` and `ramster restore` |

## Build and check

```sh
cargo build --release
cargo test --release
cargo clippy --all-targets -- -D warnings
```

The scripts in `scripts/` check the real binary on a real Mac. They start their own test processes, end only those processes, and run every rule under a config that matches nothing.

```sh
python3 scripts/check_apply.py
python3 scripts/check_reboot.py     # dry runs only, cannot restart
```

`scripts/release.sh <tag> <dir>` builds the release archive in a neutral folder, so the binary carries no path from the machine that built it.

## Uninstall

```sh
rm ~/.local/bin/ramster
rm -rf ~/.config/ramster ~/.local/state/ramster
rm -f ~/Library/LaunchAgents/ramster.restore.plist
```

## License

MIT. See [LICENSE](LICENSE).
