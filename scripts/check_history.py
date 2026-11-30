#!/usr/bin/env python3
"""Check the history samples: when one is written, what it holds, how the file
stays small and valid, and that the chart shows measured points.

Runs under a temp config whose rules match nothing and a temp state directory.
Never presses `y`. The one process it ends is a detached process it starts.
Exits 1 if any check fails.
"""
import json
import os
import re
import signal
import stat
import subprocess
import sys
import tempfile
import time

import _pty

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
BIN = os.path.join(ROOT, "target", "release", "ramster")
WORK = tempfile.mkdtemp(prefix="ramster-check-history-")
CONFIG = os.path.join(WORK, "config.toml")
STATE = os.path.join(WORK, "state")
HISTORY = os.path.join(STATE, "history.jsonl")
with open(CONFIG, "w") as fh:
    fh.write("daemon_max_cpu_pct = 0.0\ndev_server_min_age_hours = 1000000\nagent_idle_days = 1000000\n"
             "messenger_min_gb = 1000000.0\nmessengers = []\nkeep = []\nclean = []\n")
ENV = dict(os.environ, TERM="xterm-256color", COLORTERM="truecolor", RAMSTER_CONFIG=CONFIG, RAMSTER_STATE_DIR=STATE)
FIELDS = ["at", "boot", "ram", "wired", "compressed", "swap_used", "leak", "other_kernel",
          "sessions", "dev", "apps", "system", "demand"]
FAILS = []
STARTED = []


def check(name, ok, detail=""):
    print("%s  %-46s %s" % ("PASS" if ok else "FAIL", name, detail))
    if not ok:
        FAILS.append(name)


def ramster(*args, env=ENV):
    return subprocess.run([BIN, *args], capture_output=True, text=True, env=env)


def lines():
    if not os.path.exists(HISTORY):
        return []
    with open(HISTORY) as fh:
        return [l for l in fh.read().split("\n") if l]


def orphan():
    r, w = os.pipe()
    middle = os.fork()
    if middle == 0:
        os.setsid()
        p = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(600)"], stdin=subprocess.DEVNULL,
                             stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        os.write(w, str(p.pid).encode())
        os._exit(0)
    os.waitpid(middle, 0)
    os.close(w)
    pid = int(os.read(r, 32))
    os.close(r)
    STARTED.append(pid)
    return pid


def main():
    run = ramster("sample")
    rows = lines()
    check("sample writes one line", run.returncode == 0 and len(rows) == 1, "exit %d, %d lines" % (run.returncode, len(rows)))
    if not rows:
        return
    s = json.loads(rows[0])
    check("every field is a number", all(isinstance(s.get(f), (int, float)) for f in FIELDS),
          str([f for f in FIELDS if not isinstance(s.get(f), (int, float))]))
    parts = sum(s[f] for f in ("leak", "other_kernel", "sessions", "dev", "apps", "system"))
    check("demand is the sum of its parts", s["demand"] == parts, "%d vs %d" % (s["demand"], parts))
    boot = int(re.search(r"sec = (\d+)", subprocess.run(["sysctl", "-n", "kern.boottime"], capture_output=True, text=True).stdout).group(1))
    memsize = int(subprocess.run(["sysctl", "-n", "hw.memsize"], capture_output=True, text=True).stdout)
    check("boot and ram match the system", s["boot"] == boot and s["ram"] == memsize, "")
    check("taken now", abs(s["at"] - time.time()) < 5, "")
    check("sample prints the path", HISTORY in run.stdout + run.stderr, (run.stdout + run.stderr).strip()[:80])

    ramster("sample")
    check("a second sample appends", len(lines()) == 2, "%d lines" % len(lines()))
    listing = ramster("list", "--json")
    check("list within a minute writes nothing", listing.returncode == 0 and len(lines()) == 2, "%d lines" % len(lines()))

    rows = lines()
    newest = json.loads(rows[-1])
    newest["at"] -= 120
    with open(HISTORY, "w") as fh:
        fh.write("\n".join(rows[:-1] + [json.dumps(newest)]) + "\n")
    ramster("list")
    check("list after a minute writes one", len(lines()) == 3, "%d lines" % len(lines()))

    group = next(i["id"] for i in json.loads(listing.stdout)["items"] if i["id"].startswith("group:"))
    before = len(lines())
    ramster("apply", "--dry-run", "%s=keep" % group)
    ramster("snapshot", "--json")
    ramster("rule", "list")
    check("dry run, snapshot and rule write nothing", len(lines()) == before, "%d -> %d" % (before, len(lines())))

    target = orphan()
    item_id = None
    for _ in range(24):
        found = [i["id"] for i in json.loads(ramster("list", "--json").stdout)["items"] if i["id"].startswith("tree:%d@" % target)]
        if found:
            item_id = found[0]
            break
        time.sleep(0.25)
    before = len(lines())
    run = ramster("apply", "--wait", "5", "%s=kill" % item_id)
    check("apply that ended a process records a sample", run.returncode == 0 and len(lines()) == before + 1,
          "exit %d, %d -> %d" % (run.returncode, before, len(lines())))

    rows = lines()
    with open(HISTORY, "w") as fh:
        fh.write("\n".join(rows[:1] + ["this is not json"] + rows[1:]) + "\n")
    run = ramster("list")
    check("a bad line does not break list", run.returncode == 0 and run.stdout.startswith("RAM"), "exit %d" % run.returncode)
    before = len(lines())
    run = ramster("sample")
    check("sample appends after a bad line", run.returncode == 0 and len(lines()) == before + 1, "exit %d" % run.returncode)

    # rotation
    base = json.loads(lines()[0])
    start = int(time.time()) - 30000
    with open(HISTORY, "w") as fh:
        for n in range(20001):
            fh.write(json.dumps(dict(base, at=start + n)) + "\n")
    run = ramster("sample")
    rows = lines()
    parsed = [json.loads(l) for l in rows]
    check("rewrite keeps about the newest 10000", run.returncode == 0 and 10000 <= len(rows) <= 10001, "%d lines" % len(rows))
    check("oldest lines were dropped, newest kept", parsed[0]["at"] > start + 9000 and abs(parsed[-1]["at"] - time.time()) < 5,
          "first at +%d" % (parsed[0]["at"] - start))
    check("no temp file left behind", os.listdir(STATE) == ["history.jsonl"], str(os.listdir(STATE)))

    # an unwritable state directory
    os.chmod(STATE, stat.S_IRUSR | stat.S_IXUSR)
    try:
        run = ramster("list")
        check("list works without a writable history", run.returncode == 0 and run.stdout.startswith("RAM"), "exit %d" % run.returncode)
        check("sample reports the failure", ramster("sample").returncode == 1)
    finally:
        os.chmod(STATE, stat.S_IRWXU)
    check("empty RAMSTER_STATE_DIR is a usage error", ramster("list", env=dict(ENV, RAMSTER_STATE_DIR="")).returncode == 2)

    # the chart shows measured points for samples in its window
    now = int(time.time())
    with open(HISTORY, "w") as fh:
        for n in range(40):
            at = now - 6 * 86400 + n * 3600 * 3
            fh.write(json.dumps(dict(base, at=at, demand=base["demand"] * (60 + n) // 100, leak=base["leak"] * (50 + n) // 100)) + "\n")
    listing = ramster("list", "--json")
    chosen = [i["id"] for i in json.loads(listing.stdout)["items"] if i["preselected"] != "keep"]
    check("nothing is preselected under the neutral config", not chosen, str(chosen[:3]))
    if not chosen:
        code, out, marks = _pty.drive_marked(BIN, ENV, [(b"]", 0.9), (b"q", 0.5)], rows=50, cols=160)
        after = _pty.ANSI.sub(b" ", out[marks[0]:]).decode("utf-8", "replace")
        check("7 day window shows the measured legend", code == 0 and "measured" in after and re.search(r"7\s?d", after) is not None,
              "exit %r" % code)


if __name__ == "__main__":
    try:
        main()
    finally:
        for pid in STARTED:
            try:
                os.kill(pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
        if os.path.isdir(STATE):
            os.chmod(STATE, stat.S_IRWXU)
            for name in os.listdir(STATE):
                os.remove(os.path.join(STATE, name))
            os.rmdir(STATE)
        os.remove(CONFIG)
        os.rmdir(WORK)
    print("\n%d failed" % len(FAILS) if FAILS else "\nall passed")
    sys.exit(1 if FAILS else 0)
