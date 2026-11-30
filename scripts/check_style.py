#!/usr/bin/env python3
"""Check the TUI's look through a pseudo-terminal: palettes, column headers,
the terminal title, and the bottom panel reacting to a choice.

Runs under a temp config whose rules match nothing and never presses `y`.
The one row it changes is a detached process this script starts.
Exits 1 if any check fails.
"""
import json
import os
import re
import signal
import subprocess
import sys
import tempfile
import time
import uuid

import _pty

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
BIN = os.path.join(ROOT, "target", "release", "ramster")
WORK = tempfile.mkdtemp(prefix="ramster-check-style-")
CONFIG = os.path.join(WORK, "config.toml")
with open(CONFIG, "w") as fh:
    fh.write("daemon_max_cpu_pct = 0.0\ndev_server_min_age_hours = 1000000\nagent_idle_days = 1000000\n"
             "messenger_min_gb = 1000000.0\nmessengers = []\nkeep = []\nclean = []\n")
FAILS = []
STARTED = []
RGB = re.compile(rb"\x1b\[[0-9;]*[34]8;2;")
INDEXED = re.compile(rb"\x1b\[[0-9;]*[34]8;5;")
BASIC = re.compile(rb"\x1b\[(?:[0-9;]*;)?(?:3[0-7]|4[0-7]|9[0-7]|10[0-7])(?:;[0-9;]*)?m")
TITLE = re.compile(rb"\x1b\][02];([^\x07\x1b]*)(?:\x07|\x1b\\)")
PUSH = re.compile(rb"\x1b\[22(?:;[0-2])?t")
POP = re.compile(rb"\x1b\[23(?:;[0-2])?t")
AFTER = re.compile(r"after cleaning\s+[\d.]+\s?[KMGT]?i?B?\s+\(-([^)]*)\)")


def check(name, ok, detail=""):
    print("%s  %-46s %s" % ("PASS" if ok else "FAIL", name, detail))
    if not ok:
        FAILS.append(name)


def env(**extra):
    base = {k: v for k, v in os.environ.items() if k not in ("COLORTERM", "NO_COLOR")}
    return dict(base, TERM="xterm-256color", RAMSTER_CONFIG=CONFIG, **extra)


def text(raw):
    return _pty.ANSI.sub(b" ", TITLE.sub(b"", raw)).decode("utf-8", "replace")


def orphan(token):
    code = "import time; time.sleep(600)  # %s" % token
    r, w = os.pipe()
    middle = os.fork()
    if middle == 0:
        os.setsid()
        p = subprocess.Popen([sys.executable, "-c", code], stdin=subprocess.DEVNULL,
                             stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        os.write(w, str(p.pid).encode())
        os._exit(0)
    os.waitpid(middle, 0)
    os.close(w)
    pid = int(os.read(r, 32))
    os.close(r)
    STARTED.append(pid)
    return pid


def alive(pid):
    out = subprocess.run(["ps", "-o", "stat=", "-p", str(pid)], capture_output=True, text=True).stdout.strip()
    return bool(out) and not out.startswith("Z")


def main():
    listing = subprocess.run([BIN, "list", "--json"], capture_output=True, text=True, env=env())
    chosen = [i["id"] for i in json.loads(listing.stdout)["items"] if i["preselected"] != "keep"]
    check("nothing is preselected under the neutral config", not chosen, str(chosen[:5]))
    if chosen:
        return

    # palettes
    code, out = _pty.drive(BIN, env(COLORTERM="truecolor"), [(b"q", 0.5)])
    check("true color: RGB sequences", bool(RGB.search(out)), "exit %r" % code)
    titles = [t.decode("utf-8", "replace") for t in TITLE.findall(out)]
    check("terminal title is set to RAMster", any("RAMster" in t for t in titles), str(titles[:3]))
    check("title carries the hamster", any("\U0001F439" in t for t in titles), str(titles[:3]))
    check("title stack pushed and popped", bool(PUSH.search(out)) and bool(POP.search(out))
          and PUSH.search(out).start() < POP.search(out).start(), "")
    grid = text(out)
    check("no emoji in the cell grid", "\U0001F439" not in grid)
    check("wordmark is drawn", "RAMster" in re.sub(r"\s+", "", grid), "")
    lowered = grid.lower()
    check("Sessions column titles", all(w in lowered for w in ("title", "state", "mem")),
          str([w for w in ("title", "state", "mem") if w not in lowered]))
    check("tab bar is drawn", all(name in grid for name in ("Sessions", "Dev", "Apps", "System")))

    code, out = _pty.drive(BIN, env(), [(b"q", 0.5)])
    check("256 colors: indexed and no RGB", bool(INDEXED.search(out)) and not RGB.search(out), "exit %r" % code)

    code, out = _pty.drive(BIN, env(NO_COLOR="1"), [(b"q", 0.5)])
    check("NO_COLOR: no color sequences", not RGB.search(out) and not INDEXED.search(out) and not BASIC.search(out),
          "exit %r" % code)
    check("NO_COLOR: still draws", "Sessions" in text(out))

    # column titles on the other tabs
    code, out, marks = _pty.drive_marked(BIN, env(COLORTERM="truecolor"),
                                         [(b"2", 0.6), (b"3", 0.6), (b"4", 0.6), (b"q", 0.5)])
    dev, apps, system = (text(out[marks[i]:marks[i + 1]]).lower() for i in range(3))
    check("Dev column titles", "age" in dev and "port" in dev, dev.strip()[:80])
    check("Apps column titles", "app" in apps and "proc" in apps, apps.strip()[:80])
    check("System column titles", "name" in system and "proc" in system, system.strip()[:80])

    # the panel reacts to a choice, and g toggles it
    token = "ramster-style-" + uuid.uuid4().hex[:10]
    target = orphan(token)
    for _ in range(20):
        found = subprocess.run([BIN, "list", "--json"], capture_output=True, text=True, env=env()).stdout
        if "tree:%d@" % target in found:
            break
        time.sleep(0.25)
    keys = [(b"/" + token.encode() + b"\r", 0.9), (b" ", 0.7), (b" ", 0.7),
            (b"g", 0.7), (b"g", 0.7), (b"]", 0.7), (b"]", 0.7), (b"[", 0.7), (b"\x1b", 0.4), (b"q", 0.5), (b"q", 0.3)]
    code, out, marks = _pty.drive_marked(BIN, env(COLORTERM="truecolor"), keys, rows=50, cols=160)
    part = lambda i: text(out[marks[i]:marks[i + 1] if i + 1 < len(marks) else len(out)])
    first = AFTER.findall(text(out[:marks[0]]))
    check("preview starts at (-0)", bool(first) and first[-1].strip() == "0", str(first[-1:]))
    chose = AFTER.findall(part(1))
    check("choosing a row changes the preview", bool(chose) and chose[-1].strip() not in ("0", ""), str(chose[-1:]))
    back = AFTER.findall(part(2))
    check("choosing keep again returns it to (-0)", bool(back) and back[-1].strip() == "0", str(back[-1:]))
    check("g hides the panel", "after cleaning" not in part(3))
    check("g shows it again", "after cleaning" in part(4))
    windows = [re.findall(r"24\s?h|7\s?d|boot", part(i), re.I) for i in (5, 6, 7)]
    check("[ and ] change the chart window", all(windows) and len({w[-1].lower() for w in windows}) >= 2, str(windows))
    check("quit leaves the test process alone", code == 0 and alive(target), "exit %r" % code)
    check("nothing left after the TUI", _pty.after_tui(out).strip() == "", repr(_pty.after_tui(out).strip()[:60]))

    # small terminals
    for rows, cols in ((24, 80), (10, 40), (5, 20)):
        code, out = _pty.drive(BIN, env(COLORTERM="truecolor"), [(b"2", 0.3), (b"g", 0.3), (b"q", 0.5)], rows=rows, cols=cols)
        check("%dx%d exits cleanly" % (cols, rows), code == 0, "exit %r" % code)


if __name__ == "__main__":
    try:
        main()
    finally:
        for pid in STARTED:
            try:
                os.kill(pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
        os.remove(CONFIG)
        os.rmdir(WORK)
    print("\n%d failed" % len(FAILS) if FAILS else "\nall passed")
    sys.exit(1 if FAILS else 0)
