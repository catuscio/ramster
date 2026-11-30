#!/usr/bin/env python3
"""U5 check: rules, the config file, and the keep/clean lists.

Every run uses a temp config through RAMSTER_CONFIG. Rule results are read
with `list --json`, which acts on nothing. The single TUI run that presses `y`
happens only after `list --json` shows that exactly one row is preselected and
that it is this script's own process. Exits 1 if any check fails.
"""
import json
import os
import signal
import socket
import subprocess
import sys
import tempfile
import time
import tomllib
import uuid

import _pty

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
BIN = os.path.join(ROOT, "target", "release", "ramster")
REAL_CONFIG_DIR = os.path.expanduser("~/.config/ramster")
WORK = os.path.realpath(tempfile.mkdtemp(prefix="ramster-check-rules-"))
CONFIG = os.path.join(WORK, "config.toml")
ENV = dict(os.environ, TERM="xterm-256color", RAMSTER_CONFIG=CONFIG)
NEUTRAL = {
    "daemon_max_cpu_pct": 0.0,
    "dev_server_min_age_hours": 1000000,
    "agent_idle_days": 1000000,
    "messenger_min_gb": 1000000.0,
    "messengers": [],
    "keep": [],
    "clean": [],
}
FAILS = []
STARTED = []


def check(name, ok, detail=""):
    print("%s  %-46s %s" % ("PASS" if ok else "FAIL", name, detail))
    if not ok:
        FAILS.append(name)


def write_config(**overrides):
    values = dict(NEUTRAL, **overrides)
    with open(CONFIG, "w") as fh:
        for key, value in values.items():
            fh.write("%s = %s\n" % (key, json.dumps(value)))


def read_config():
    with open(CONFIG, "rb") as fh:
        return tomllib.load(fh)


def ramster(*args):
    return subprocess.run([BIN, *args], capture_output=True, text=True, env=ENV)


def items():
    return json.loads(ramster("list", "--json").stdout)["items"]


def orphan(argv, cwd):
    r, w = os.pipe()
    middle = os.fork()
    if middle == 0:
        os.setsid()
        p = subprocess.Popen(argv, cwd=cwd, stdin=subprocess.DEVNULL,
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


def item_of(pid):
    for _ in range(24):
        for i in items():
            if i["id"].startswith("tree:%d@" % pid):
                return i
        time.sleep(0.25)
    raise SystemExit("pid %d never showed up as an item" % pid)


def free_port():
    s = socket.socket()
    s.bind(("127.0.0.1", 0))
    port = s.getsockname()[1]
    s.close()
    return port


def wait_port(port, want_open):
    for _ in range(50):
        with socket.socket() as s:
            if (s.connect_ex(("127.0.0.1", port)) == 0) == want_open:
                return
        time.sleep(0.1)


def main():
    existed = os.path.exists(REAL_CONFIG_DIR)
    token = "ramster-rules-" + uuid.uuid4().hex[:10]
    port = free_port()
    server_argv = [sys.executable, "-m", "http.server", str(port), "--bind", "127.0.0.1"]
    sleeper_argv = [sys.executable, "-c", "import time; time.sleep(600)  # %s" % token]

    # defaults: a config path that does not exist
    run = ramster("list", "--json")
    check("missing config file uses defaults", run.returncode == 0 and not os.path.exists(CONFIG), "exit %d" % run.returncode)
    chosen = [(i["kind"], i["title"][:40], i["preselected"]) for i in json.loads(run.stdout)["items"] if i["preselected"] != "keep"]
    print("      default rules preselect %d real item(s) here (not acted on): %s" % (len(chosen), chosen[:6]))

    write_config()
    server = orphan(server_argv, WORK)
    wait_port(port, True)
    sleeper = orphan(sleeper_argv, WORK)
    a, b = item_of(server), item_of(sleeper)
    check("listening process is a dev server", a["kind"] == "dev_server", a["kind"])
    check("dev key shape", (a.get("key") or "").startswith("dev:") and "::" in a["key"], str(a.get("key")))
    check("neutral config preselects nothing", all(i["preselected"] == "keep" for i in items()))

    write_config(dev_server_min_age_hours=0)
    check("age threshold 0 preselects the server", item_of(server)["preselected"] == "kill")
    check("the threshold does not reach an 'other' process", item_of(sleeper)["preselected"] == "keep")
    write_config(dev_server_min_age_hours=0, keep=[a["key"]])
    check("keep list beats the threshold", item_of(server)["preselected"] == "keep")

    write_config()
    run = ramster("rule", "clean", b["key"])
    check("rule clean", run.returncode == 0 and b["key"] in read_config()["clean"], "exit %d %s" % (run.returncode, run.stderr.strip()[:80]))
    check("clean list preselects kill", item_of(sleeper)["preselected"] == "kill")
    run = ramster("rule", "keep", b["key"])
    cfg = read_config()
    check("rule keep moves the key", run.returncode == 0 and b["key"] in cfg["keep"] and b["key"] not in cfg["clean"], str(cfg))
    check("keep list preselects keep", item_of(sleeper)["preselected"] == "keep")
    listed = ramster("rule", "list", "--json")
    check("rule list --json", listed.returncode == 0 and b["key"] in json.dumps(json.loads(listed.stdout or "null")), listed.stdout.strip()[:100])
    run = ramster("rule", "forget", b["key"])
    cfg = read_config()
    check("rule forget", run.returncode == 0 and b["key"] not in cfg["keep"] + cfg["clean"], str(cfg))
    check("rule with a bad key exits 2", ramster("rule", "keep", "nonsense").returncode == 2)

    # the same program started again has the same key and a different id
    os.kill(server, signal.SIGKILL)
    wait_port(port, False)
    again = orphan(server_argv, WORK)
    wait_port(port, True)
    a2 = item_of(again)
    check("key survives a restart", a2["key"] == a["key"] and a2["id"] != a["id"], "%s | %s" % (a2["key"], a2["id"]))

    # a protected item stays keep even on the clean list
    mine = [i for i in items() if i["kind"] == "agent_session" and i.get("protected") == "current_session"]
    if mine and mine[0].get("key"):
        write_config(clean=[mine[0]["key"]])
        now = [i for i in items() if i["id"] == mine[0]["id"]]
        check("protected item ignores the clean list", bool(now) and now[0]["preselected"] == "keep")
    else:
        check("current session has a key", False, str(mine[:1]))

    # messenger rule, read only: an app this script launches
    app = next((x for x in ("Chess", "Stickies", "Dictionary")
                if not subprocess.run(["pgrep", "-f", "/System/Applications/%s.app/Contents/MacOS/" % x],
                                      capture_output=True).stdout), None)
    if app:
        try:
            write_config(messengers=[app], messenger_min_gb=0.0)
            subprocess.run(["open", "-g", "-a", app])
            found = []
            for _ in range(40):
                found = [i for i in items() if i["kind"] == "app" and i["title"] == app]
                if found:
                    break
                time.sleep(0.25)
            check("messenger rule preselects restart", bool(found) and found[0]["preselected"] == "restart",
                  str(found and found[0]["preselected"]))
            write_config(messengers=[app], messenger_min_gb=1000000.0)
            found = [i for i in items() if i["kind"] == "app" and i["title"] == app]
            check("messenger below the size stays keep", bool(found) and found[0]["preselected"] == "keep")
        finally:
            subprocess.run(["osascript", "-e", 'quit app "%s"' % app], capture_output=True)

    # config errors
    for label, text in (
        ("unknown key", "no_such_setting = 1\n"),
        ("wrong type", 'agent_idle_days = "three"\n'),
        ("bad key string", 'keep = ["nonsense"]\n'),
        ("same key in keep and clean", 'keep = ["app:X"]\nclean = ["app:X"]\n'),
        ("broken TOML", "keep = [\n"),
    ):
        with open(CONFIG, "w") as fh:
            fh.write(text)
        run = ramster("list")
        check("config error: %s" % label, run.returncode == 2 and CONFIG in run.stderr, "exit %d %s" % (run.returncode, run.stderr.strip()[:70]))
    check("TUI entry refuses a bad config", ramster().returncode == 2)

    # TUI: a clean-list row is already chosen; Enter and y run it without any selection key
    write_config(clean=[b["key"]])
    chosen = [i["id"] for i in items() if i["preselected"] != "keep"]
    only_mine = chosen == [item_of(sleeper)["id"]]
    check("exactly this script's process is preselected", only_mine, str(chosen))
    if only_mine:
        code, out = _pty.drive(BIN, ENV, [(b"\r", 1.0), (b"y", 1.0)])
        text = _pty.after_tui(out)
        check("preselected row runs on Enter, y", code == 0 and not alive(sleeper), "exit %r" % code)
        check("its outcome is printed", "tree:%d@" % sleeper in text and "done" in text, text.strip()[:100])
        check("the other test process was not touched", alive(again))

    # TUI: K puts the row's key on the keep list
    write_config()
    needle = str(port).encode()
    code, out = _pty.drive(BIN, ENV, [(b"/" + needle + b"\r", 0.8), (b"K", 0.8), (b"q", 0.5), (b"q", 0.5)])
    check("K writes the key to the keep list", code == 0 and a["key"] in read_config()["keep"], str(read_config()["keep"]))
    check("K signals nothing", alive(again))
    check("row shows keep always", b"keep always" in out)

    check("real config dir untouched", os.path.exists(REAL_CONFIG_DIR) == existed, REAL_CONFIG_DIR)


if __name__ == "__main__":
    try:
        main()
    finally:
        for pid in STARTED:
            try:
                os.kill(pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
        for name in os.listdir(WORK):
            os.remove(os.path.join(WORK, name))
        os.rmdir(WORK)
    print("\n%d failed" % len(FAILS) if FAILS else "\nall passed")
    sys.exit(1 if FAILS else 0)
