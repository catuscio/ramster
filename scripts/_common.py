"""Helpers shared by the check scripts: results, the binary, test processes, temp files.

Importing this module stops the script if target/release/ramster is missing or
older than the sources, so no check ever runs against a stale binary.
"""
import json
import os
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import time

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
BIN = os.path.join(ROOT, "target", "release", "ramster")
FAILS = []
STARTED = []
TEMP = []
# Rules under which nothing matches, so a run does not depend on the user's config
# and the TUI preselects no row.
NEUTRAL = {
    "daemon_max_cpu_pct": 0.0,
    "dev_server_min_age_hours": 1000000,
    "agent_idle_days": 1000000,
    "messenger_min_gb": 1000000.0,
    "messengers": [],
    "keep": [],
    "clean": [],
}


# The one module allowed to start another program: it runs the cmux command-line tool.
SUBPROCESS_ALLOWED = ("src/cmux.rs",)


def subprocess_users():
    """Source files outside the allowed module that start another program."""
    return [rel for rel, text in src_texts()
            if rel.endswith(".rs") and rel not in SUBPROCESS_ALLOWED and "Command::new" in text]


def src_texts():
    """(path relative to ROOT, text) for every file under src/."""
    for base, _, files in os.walk(os.path.join(ROOT, "src")):
        for name in files:
            path = os.path.join(base, name)
            with open(path) as fh:
                yield os.path.relpath(path, ROOT), fh.read()


def require_fresh_binary():
    if not os.path.exists(BIN):
        sys.exit("%s is missing: run `cargo build --release` first" % BIN)
    built = os.path.getmtime(BIN)
    sources = [rel for rel, _ in src_texts()] + ["Cargo.toml", "Cargo.lock"]
    newer = [rel for rel in sources
             if os.path.exists(os.path.join(ROOT, rel)) and os.path.getmtime(os.path.join(ROOT, rel)) > built]
    if newer:
        sys.exit("%s is older than %s: run `cargo build --release` first" % (BIN, ", ".join(newer[:3])))


require_fresh_binary()


def check(name, ok, detail=""):
    print("%s  %-46s %s" % ("PASS" if ok else "FAIL", name, detail))
    if not ok:
        FAILS.append(name)


def run_checks(main, kill_children=False):
    """Run main, then end every started process and remove every temp path even if
    a check raised, print the summary and exit 1 if any check failed."""
    try:
        main()
    finally:
        for pid in STARTED:
            for target in (children(pid) if kill_children else []) + [pid]:
                try:
                    os.kill(target, signal.SIGKILL)
                except ProcessLookupError:
                    pass
        for path in TEMP:
            shutil.rmtree(path)
    print("\n%d failed" % len(FAILS) if FAILS else "\nall passed")
    sys.exit(1 if FAILS else 0)


def temp_dir(prefix):
    path = os.path.realpath(tempfile.mkdtemp(prefix=prefix))
    TEMP.append(path)
    return path


def config_text(**overrides):
    return "".join("%s = %s\n" % (key, json.dumps(value)) for key, value in dict(NEUTRAL, **overrides).items())


def neutral_env(**extra):
    """os.environ plus `extra`, with RAMSTER_CONFIG pointing at a temp file holding the neutral rules."""
    path = os.path.join(temp_dir("ramster-check-neutral-"), "config.toml")
    with open(path, "w") as fh:
        fh.write(config_text())
    return dict(os.environ, RAMSTER_CONFIG=path, **extra)


def orphan(argv, cwd=None):
    """Start argv reparented to launchd (double fork), so it is an item of its own; return its pid."""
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


def tagged_sleeper(token):
    """argv of a Python process that sleeps for ten minutes with `token` on its command line."""
    return [sys.executable, "-c", "import time; time.sleep(600)  # %s" % token]


def alive(pid):
    out = subprocess.run(["ps", "-o", "stat=", "-p", str(pid)], capture_output=True, text=True).stdout.strip()
    return bool(out) and not out.startswith("Z")


def children(pid):
    return [int(x) for x in subprocess.run(["pgrep", "-P", str(pid)], capture_output=True, text=True).stdout.split()]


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


def ramster(*args, env=None):
    return subprocess.run([BIN, *args], capture_output=True, text=True, env=env)


def items(env=None):
    return json.loads(ramster("list", "--json", env=env).stdout)["items"]


def wait_item(pid, env=None, tries=20):
    """The item rooted at pid, polling `list --json` until it shows up; None if it never does."""
    for _ in range(tries):
        for i in items(env):
            if i["id"].startswith("tree:%d@" % pid):
                return i
        time.sleep(0.25)
    return None


def item_of(pid, env=None, tries=20):
    found = wait_item(pid, env, tries)
    if found is None:
        raise SystemExit("pid %d never showed up as an item" % pid)
    return found


def apply(*args):
    """`ramster apply --json args`: (exit code, parsed results or None)."""
    proc = ramster("apply", "--json", *args)
    try:
        return proc.returncode, json.loads(proc.stdout)
    except ValueError:
        return proc.returncode, None


def one(result):
    return result[0] if isinstance(result, list) and len(result) == 1 else {}


def preselected(env):
    """Ids `list --json` preselects under env. The TUI runs every one of them when `y` is pressed."""
    listing = ramster("list", "--json", env=env)
    if listing.returncode != 0:
        return ["list failed: %s" % listing.stderr.strip()[:80]]
    return [i["id"] for i in json.loads(listing.stdout)["items"] if i["preselected"] != "keep"]


def nothing_preselected(env):
    """The gate before driving the TUI under the neutral config: true only if no row is preselected."""
    chosen = preselected(env)
    check("nothing is preselected under the neutral config", not chosen, str(chosen[:5]))
    if chosen:
        print("refusing to drive the TUI: pressing y would run rows this script did not choose")
    return not chosen
