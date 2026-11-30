#!/usr/bin/env python3
"""U6 check: quit and restart an app through `ramster apply`.

The only app touched is a small Apple app this script launches itself, chosen
from ones that are not running. System apps are tested with --dry-run only.
Exits 1 if any check fails.
"""
import json
import os
import subprocess
import sys
import time

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
BIN = os.path.join(ROOT, "target", "release", "ramster")
CANDIDATES = ["Chess", "Stickies", "Calculator", "Dictionary"]
FAILS = []


def sh(*cmd):
    return subprocess.run(cmd, capture_output=True, text=True).stdout.strip()


def check(name, ok, detail=""):
    print("%s  %-44s %s" % ("PASS" if ok else "FAIL", name, detail))
    if not ok:
        FAILS.append(name)


def pids_of(app):
    return [int(x) for x in sh("pgrep", "-f", "/System/Applications/%s.app/Contents/MacOS/" % app).split()]


def items():
    return json.loads(subprocess.run([BIN, "list", "--json"], capture_output=True, text=True).stdout)["items"]


def find(title):
    return [i for i in items() if i["kind"] == "app" and i["title"] == title]


def apply(*args):
    run = subprocess.run([BIN, "apply", "--json", *args], capture_output=True, text=True)
    try:
        res = json.loads(run.stdout)
    except ValueError:
        res = None
    return run.returncode, (res[0] if isinstance(res, list) and len(res) == 1 else {})


def launch(app):
    subprocess.run(["open", "-g", "-a", app])
    for _ in range(40):
        if pids_of(app) and find(app):
            return True
        time.sleep(0.25)
    return False


def front():
    return sh("lsappinfo", "info", "-only", "name", sh("lsappinfo", "front"))


def main():
    app = next((a for a in CANDIDATES if not pids_of(a)), None)
    if app is None:
        check("a test app that is not running", False, "all of %s are running" % CANDIDATES)
        return
    print("test app: %s" % app)
    try:
        check("test app launches and is listed", launch(app))
        item = find(app)[0]
        check("ordinary app is not protected", not item.get("protected"), str(item.get("protected")))
        check("item carries its bundle path", "/System/Applications/%s.app" % app in json.dumps(item), "")

        code, r = apply("--dry-run", "%s=quit" % item["id"])
        check("dry run would quit", code == 0 and r.get("outcome") == "would_run", "exit %d %s" % (code, r))
        check("dry run leaves it running", bool(pids_of(app)))

        code, r = apply("%s=quit" % item["id"])
        check("quit is done", code == 0 and r.get("outcome") == "done", "exit %d %s" % (code, r))
        check("no process of the app left", not pids_of(app), str(pids_of(app)))

        check("relaunch for the restart test", launch(app))
        before, before_front = pids_of(app), front()
        code, r = apply("%s=restart" % find(app)[0]["id"])
        time.sleep(1)
        after = pids_of(app)
        check("restart is done", code == 0 and r.get("outcome") == "done", "exit %d %s" % (code, r))
        check("running again under a new pid", bool(after) and not set(after) & set(before),
              "before %s, after %s" % (before, after))
        check("frontmost app unchanged", front() == before_front, "%s -> %s" % (before_front, front()))
    finally:
        if pids_of(app):
            subprocess.run(["osascript", "-e", 'quit app "%s"' % app], capture_output=True)

    listing = items()
    for title in ("Dock", "loginwindow", "Finder"):
        found = [i for i in listing if i["kind"] == "app" and i["title"] == title]
        if not found:
            continue
        marker = sh("pgrep", "-x", title)
        check("%s is protected" % title, found[0].get("protected") == "not_ours", str(found[0].get("protected")))
        code, r = apply("--dry-run", "%s=quit" % found[0]["id"])
        check("%s quit refused (dry run)" % title, code == 1 and r.get("reason") == "not_ours", "exit %d %s" % (code, r))
        check("%s untouched" % title, sh("pgrep", "-x", title) == marker)
    system_library = [i for i in listing if i["kind"] == "app" and "/System/Library/" in json.dumps(i)]
    check("every /System/Library app is protected",
          bool(system_library) and all(i.get("protected") for i in system_library), "%d apps" % len(system_library))
    ordinary = [i for i in listing if i["kind"] == "app" and '"/Applications/' in json.dumps(i)]
    wrong = [i["title"] for i in ordinary if i.get("protected") == "not_ours"]
    check("no /Applications app is marked not_ours", bool(ordinary) and not wrong, "%d apps, wrong %s" % (len(ordinary), wrong))

    spawns = []
    for base, _, files in os.walk(os.path.join(ROOT, "src")):
        for name in files:
            if name.endswith(".rs") and "Command::new" in open(os.path.join(base, name)).read():
                spawns.append(name)
    check("no subprocess in src", not spawns, ", ".join(spawns) or "none")


if __name__ == "__main__":
    main()
    print("\n%d failed" % len(FAILS) if FAILS else "\nall passed")
    sys.exit(1 if FAILS else 0)
