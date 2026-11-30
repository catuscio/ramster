#!/usr/bin/env python3
"""Check `ramster reboot`, `ramster restore`, and the cmux actions, by dry run only.

Nothing here can restart the Mac: `reboot()` below is the only place that runs
the reboot command and it always passes --dry-run. The cmux actions are run
with `apply --dry-run` and the cmux tab tree is compared before and after.
Exits 1 if any check fails.
"""
import json
import os
import re
import subprocess
import sys
import time

from _common import (BIN, alive, check, config_text, free_port, item_of, items, orphan, ramster,
                     run_checks, temp_dir, wait_port)

AGENT = os.path.expanduser("~/Library/LaunchAgents/ramster.restore.plist")
CMUX = "/Applications/cmux.app/Contents/Resources/bin/cmux"


def reboot(env, *args, stdin=subprocess.DEVNULL):
    """Run `ramster reboot --dry-run args`. Every reboot this script runs goes through here."""
    return subprocess.run([BIN, "reboot", "--dry-run", *args], capture_output=True, text=True,
                          env=env, stdin=stdin)


def listing(folder):
    return sorted(os.listdir(folder)) if os.path.isdir(folder) else []


def main():
    work = temp_dir("ramster-check-reboot-")
    config = os.path.join(work, "config.toml")
    state = os.path.join(work, "state")
    env = dict(os.environ, RAMSTER_CONFIG=config, RAMSTER_STATE_DIR=state)

    def write(**overrides):
        with open(config, "w") as fh:
            fh.write(config_text(**overrides))

    write()
    port = free_port()
    server = orphan([sys.executable, "-m", "http.server", str(port), "--bind", "127.0.0.1"], cwd=work)
    wait_port(port, True)
    mine = item_of(server, env=env)
    check("test server is an item with a key", bool(mine) and bool(mine.get("key")), str(mine and mine.get("key")))
    agent_before = os.path.exists(AGENT)

    # without a terminal, a restart needs --yes; the refusal covers the dry run too
    state_before = listing(state)
    run = reboot(env)
    check("no terminal and no --yes is refused", run.returncode == 2 and "--yes" in run.stderr,
          "exit %d %s" % (run.returncode, run.stderr.strip()[:90]))
    check("the refusal writes nothing", listing(state) == state_before and os.path.exists(AGENT) == agent_before)

    # by the rules: only this script's server is on the clean list
    write(clean=[mine["key"]])
    chosen = [i["id"] for i in items(env=env) if i["preselected"] != "keep"]
    check("only the test server is preselected", chosen == [mine["id"]], str(chosen))
    state_before = listing(state)
    run = reboot(env, "--yes")
    out = run.stdout
    check("dry run exits 0", run.returncode == 0, "exit %d %s" % (run.returncode, run.stderr.strip()[:90]))
    check("it names the test server among the choices", mine["id"] in out and "kill" in out)
    match = re.search(r"^\{\n.*?^\}", out, re.S | re.M)
    plan = json.loads(match.group(0)) if match else {}
    check("it prints the restore state", {"apps", "servers", "cleaned", "unresumed"} <= set(plan), str(sorted(plan)))
    servers = json.dumps(plan.get("servers", []))
    cleaned = json.dumps(plan.get("cleaned", []))
    check("a cleaned server is not started again",
          str(port) not in servers and any(text in cleaned for text in (mine["key"], mine["id"], str(port))),
          "cleaned %d, servers %d" % (len(plan.get("cleaned", [])), len(plan.get("servers", []))))
    system_apps = [a for a in plan.get("apps", []) if "/System/Library/" in json.dumps(a)]
    check("no system app is reopened", not system_apps, str(system_apps[:2]))
    check("it prints the launch agent", "<key>Label</key>" in out and "RunAtLoad" in out and "restore" in out)
    check("it says nothing was done", "dry run" in out.lower())
    check("the dry run writes nothing", listing(state) == state_before and os.path.exists(AGENT) == agent_before,
          "state dir %s" % listing(state))
    check("the test server is still running", alive(server))

    # a server that is kept is recorded to start again
    write()
    run = reboot(env, "--yes")
    match = re.search(r"^\{\n.*?^\}", run.stdout, re.S | re.M)
    plan = json.loads(match.group(0)) if match else {}
    check("a kept server is recorded to start again", str(port) in json.dumps(plan.get("servers", [])),
          "%d servers" % len(plan.get("servers", [])))

    # restore, dry run, on states this script writes
    now = int(time.time())
    boot = int(re.search(r"sec = (\d+)", subprocess.run(["sysctl", "-n", "kern.boottime"], capture_output=True, text=True).stdout).group(1))
    base = dict(plan, status="pending")
    for label, written, want in (
        ("a state from this boot does nothing", now - 60, None),
        ("a state older than a day does nothing", boot - 3 * 86400, None),
    ):
        path = os.path.join(work, "restore.json")
        with open(path, "w") as fh:
            json.dump(dict(base, written_at=written, boot=written - 1000), fh)
        before = open(path).read()
        run = ramster("restore", "--dry-run", "--state", path, env=env)
        check(label, run.returncode == 0 and open(path).read() == before and os.path.exists(AGENT) == agent_before,
              "exit %d %s" % (run.returncode, (run.stdout + run.stderr).strip()[:80]))
    run = ramster("restore", "--dry-run", "--cancel", "--state", path, env=env)
    check("restore --cancel has a dry run", run.returncode == 0 and open(path).read() == before,
          "exit %d %s" % (run.returncode, (run.stdout + run.stderr).strip()[:80]))

    # cmux actions, dry run, on a real idle session: the tab tree must not change
    sessions = [i for i in items(env=env) if i["kind"] == "agent_session" and not i.get("protected") and i.get("cmux")]
    if sessions and os.path.exists(CMUX):
        target = sessions[-1]
        root = int(re.match(r"tree:(\d+)@", target["id"]).group(1))
        tree = lambda: subprocess.run([CMUX, "tree", "--all"], capture_output=True, text=True).stdout
        before = tree()
        for action, word in (("hibernate", "agent-hibernation hibernate"), ("close", "close-surface")):
            run = ramster("apply", "--dry-run", "%s=%s" % (target["id"], action), env=env)
            check("%s dry run prints the cmux command" % action, run.returncode == 0 and word in run.stdout,
                  "exit %d" % run.returncode)
        check("the cmux tab tree is unchanged", bool(before) and tree() == before, "%d lines" % len(before.splitlines()))
        check("the session is still running", alive(root))
    else:
        print("      (no idle cmux session to dry-run against; skipped)")

    run = reboot(env, "--yes", "--help")
    check("a help flag only prints help", run.returncode == 0 and run.stdout.startswith("ramster reboot:")
          and os.path.exists(AGENT) == agent_before, "exit %d" % run.returncode)


if __name__ == "__main__":
    run_checks(main)
