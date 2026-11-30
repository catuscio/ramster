#!/usr/bin/env python3
"""U4 check: drive the `ramster` TUI through a pseudo-terminal.

Targets are detached Python processes this script starts, found in the TUI by
a unique token on their command line. The only real row touched is the current
session's, which must refuse any change. Exits 1 if any check fails.

The TUI runs every chosen row when `y` is pressed, including rows the rules
preselected. So every run here uses a config whose rules match nothing, and
the script refuses to open the TUI if anything is preselected anyway.
"""
import fcntl
import json
import os
import pty
import re
import select
import signal
import struct
import subprocess
import sys
import tempfile
import termios
import time
import uuid

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
BIN = os.path.join(ROOT, "target", "release", "ramster")
FAILS = []
STARTED = []
NEUTRAL = """daemon_max_cpu_pct = 0.0
dev_server_min_age_hours = 1000000
agent_idle_days = 1000000
messenger_min_gb = 1000000.0
messengers = []
keep = []
clean = []
"""
CONFIG_DIR = tempfile.mkdtemp(prefix="ramster-check-tui-")
with open(os.path.join(CONFIG_DIR, "config.toml"), "w") as fh:
    fh.write(NEUTRAL)
ENV = dict(os.environ, TERM="xterm-256color", RAMSTER_CONFIG=os.path.join(CONFIG_DIR, "config.toml"))
ANSI = re.compile(rb"\x1b\[[0-9;?]*[ -/]*[@-~]|\x1b[()][0-9A-B]|\x1b[=>78]")
LEAVE_ALT_SCREEN = b"\x1b[?1049l"


def check(name, ok, detail=""):
    print("%s  %-44s %s" % ("PASS" if ok else "FAIL", name, detail))
    if not ok:
        FAILS.append(name)


def orphan(token):
    """Start a sleeping Python process reparented to launchd, tagged with `token`."""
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


def listed(pid):
    for _ in range(20):
        out = subprocess.run([BIN, "list", "--json"], capture_output=True, text=True, env=ENV).stdout
        if any(i["id"].startswith("tree:%d@" % pid) for i in json.loads(out)["items"]):
            return True
        time.sleep(0.25)
    return False


def drive(keys, rows=45, cols=150, limit=30):
    """Run the TUI in a pty, send `keys` (bytes, pause) in order, return (exit code, output)."""
    pid, fd = pty.fork()
    if pid == 0:
        os.execve(BIN, [BIN], ENV)
    fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", rows, cols, 0, 0))
    out = b""
    deadline = time.time() + limit

    def pump(seconds, until=None):
        nonlocal out
        end = time.time() + seconds
        while time.time() < min(end, deadline):
            ready, _, _ = select.select([fd], [], [], 0.1)
            if ready:
                try:
                    chunk = os.read(fd, 65536)
                except OSError:
                    return False
                if not chunk:
                    return False
                out += chunk
                if until and until in out:
                    return True
        return True

    pump(6, until=b"RAM")
    pump(0.6)
    for data, pause in keys:
        try:
            os.write(fd, data)
        except OSError:
            break  # the TUI already exited and closed the terminal
        pump(pause)
    while pump(0.5):
        if time.time() >= deadline:
            break
    for _ in range(30):
        done, status = os.waitpid(pid, os.WNOHANG)
        if done:
            return os.waitstatus_to_exitcode(status), out
        time.sleep(0.1)
    os.kill(pid, signal.SIGKILL)
    os.waitpid(pid, 0)
    return None, out


def after_tui(out):
    cut = out.rfind(LEAVE_ALT_SCREEN)
    tail = out[cut + len(LEAVE_ALT_SCREEN):] if cut >= 0 else b""
    return ANSI.sub(b"", tail).decode("utf-8", "replace")


def main():
    listing = subprocess.run([BIN, "list", "--json"], capture_output=True, text=True, env=ENV)
    chosen = [i["id"] for i in json.loads(listing.stdout)["items"] if i["preselected"] != "keep"] \
        if listing.returncode == 0 else ["list failed: %s" % listing.stderr.strip()[:80]]
    check("nothing is preselected under the neutral config", not chosen, str(chosen[:5]))
    if chosen:
        print("refusing to drive the TUI: pressing y would run rows this script did not choose")
        return

    # 1. filter to a test process, select it, confirm, and it ends
    token = "ramster-check-" + uuid.uuid4().hex[:10]
    target = orphan(token)
    check("test process is listed", listed(target), "pid %d" % target)
    code, out = drive([(b"/" + token.encode() + b"\r", 0.8), (b" ", 0.5), (b"\r", 0.8), (b"y", 1.0)])
    text = after_tui(out)
    check("TUI drew the header", b"RAM" in out)
    check("used the alternate screen", b"\x1b[?1049h" in out and LEAVE_ALT_SCREEN in out)
    check("confirmed run exits 0", code == 0, "exit %r" % code)
    check("selected process ended", not alive(target), "pid %d" % target)
    check("outcome line after the TUI", "tree:%d@" % target in text and "done" in text, text.strip()[:160].replace("\n", " | "))
    check("before/after summary", "RAM" in text and (("before" in text.lower() and "after" in text.lower())
                                                      or "->" in text or "→" in text),
          text.strip()[-200:].replace("\n", " | "))

    # 2. select, then quit: nothing is signalled
    token = "ramster-check-" + uuid.uuid4().hex[:10]
    target = orphan(token)
    check("second test process is listed", listed(target))
    code, out = drive([(b"/" + token.encode() + b"\r", 0.8), (b" ", 0.5), (b"q", 0.5)])
    check("quit exits 0", code == 0, "exit %r" % code)
    check("quit signals nothing", alive(target))
    check("quit prints no outcome", "tree:%d@" % target not in after_tui(out))

    # 3. cancel at the confirmation: nothing is signalled
    code, out = drive([(b"/" + token.encode() + b"\r", 0.8), (b" ", 0.5), (b"\r", 0.8), (b"n", 0.5), (b"q", 0.5)])
    check("cancel then quit exits 0", code == 0, "exit %r" % code)
    check("cancel signals nothing", alive(target))

    # 3b. tabs: a choice made through the filter survives clearing it and switching tabs
    code, out = drive([(b"/" + token.encode() + b"\r", 0.8), (b" ", 0.5), (b"\x1b", 0.5),
                       (b"\t", 0.4), (b"\t", 0.4), (b"\x1b[Z", 0.4), (b"3", 0.4), (b"1", 0.4),
                       (b"\r", 0.8), (b"y", 1.0)])
    check("tab bar is drawn", all(name in out for name in (b"Sessions", b"Dev", b"Apps", b"System")))
    check("choice survives tab switches, exit 0", code == 0, "exit %r" % code)
    check("process chosen before switching ended", not alive(target), "pid %d" % target)
    check("its outcome line is printed", "tree:%d@" % target in after_tui(out))

    # 4. the current session's row refuses every change
    items = json.loads(subprocess.run([BIN, "list", "--json"], capture_output=True, text=True, env=ENV).stdout)["items"]
    mine = [i for i in items if i["kind"] == "agent_session" and i.get("protected") == "current_session"]
    if mine:
        root = int(re.match(r"tree:(\d+)@", mine[0]["id"]).group(1))
        needle = mine[0]["id"].split("@")[0].encode()
        code, out = drive([(b"/" + needle + b"\r", 0.8), (b" ", 0.4), (b"\x1b[C", 0.4), (b"l", 0.4),
                           (b"\r", 0.8), (b"y", 0.8), (b"q", 0.5), (b"q", 0.5)])
        check("protected row: session still alive", alive(root), "pid %d" % root)
        check("protected row: no outcome printed", mine[0]["id"] not in after_tui(out), after_tui(out).strip()[:120])
    else:
        check("current session item found", False)

    # 5. not a terminal: same sections as `list`
    piped = subprocess.run([BIN], capture_output=True, text=True, env=ENV).stdout
    plain = subprocess.run([BIN, "list"], capture_output=True, text=True, env=ENV).stdout
    heads = lambda t: [re.sub(r"[\d.]+[KMG]?", "#", l) for l in t.splitlines() if l and not l.startswith(" ")][:8]
    check("piped output is the list", piped.startswith("RAM ") and heads(piped)[1:] == heads(plain)[1:],
          "%s" % heads(piped)[:3])


if __name__ == "__main__":
    try:
        main()
    finally:
        for pid in STARTED:
            try:
                os.kill(pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
        os.remove(os.path.join(CONFIG_DIR, "config.toml"))
        os.rmdir(CONFIG_DIR)
    print("\n%d failed" % len(FAILS) if FAILS else "\nall passed")
    sys.exit(1 if FAILS else 0)
