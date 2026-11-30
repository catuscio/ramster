#!/usr/bin/env python3
"""U3 check: drive `ramster apply` against processes this script starts.

Every target is a detached Python process (double fork, so it is a child of
launchd and shows up as its own item). Nothing else is signalled: real ids
are only ever passed with --dry-run.
Exits 1 if any check fails.
"""
import sys
import time

from _common import alive, apply, check, children, item_of, items, one, orphan, ramster, run_checks, src_texts

SLEEPER = [sys.executable, "-c", "import time; time.sleep(600)"]
PARENT = [sys.executable, "-c", "import subprocess, time; subprocess.Popen(['/bin/sleep', '600']); time.sleep(600)"]
STUBBORN = [sys.executable, "-c", "import signal, time; signal.signal(signal.SIGTERM, signal.SIG_IGN); time.sleep(600)"]


def item_id(pid):
    return item_of(pid)["id"]


def main():
    # 1. a parent and its child end together
    parent = orphan(PARENT)
    pid_id = item_id(parent)
    time.sleep(0.5)
    kids = children(parent)

    # a dry run names the targets and signals nothing
    code, res = apply("--dry-run", "%s=kill" % pid_id)
    r = one(res)
    check("dry run reports targets", code == 0 and r.get("outcome") == "would_run" and r.get("pids") == [parent] + kids,
          "exit %d %s" % (code, r))
    check("dry run signals nothing", alive(parent) and all(alive(k) for k in kids))

    # a live member of an item is not an item itself: it must not read as "gone"
    member = next(m for i in items() if i["id"] == pid_id for m in i["members"] if m["pid"] != parent)
    code, res = apply("tree:%d@%d=kill" % (member["pid"], member["start"]))
    r = one(res)
    check("member pid is not_an_item, exit 1", code == 1 and r.get("reason") == "not_an_item" and alive(member["pid"]),
          "exit %d %s" % (code, r))

    code, res = apply("--wait", "5", "%s=kill" % pid_id)
    r = one(res)
    check("tree kill is done", code == 0 and r.get("outcome") == "done", "exit %d %s" % (code, r))
    check("parent and child are gone", not alive(parent) and kids and not any(alive(k) for k in kids),
          "child pids %s" % kids)
    check("signalled pids reported root first", (r.get("pids") or [None])[0] == parent, str(r.get("pids")))

    # 2. the same id afterwards
    code, res = apply("%s=kill" % pid_id)
    r = one(res)
    check("ended item is gone, exit 0", code == 0 and r.get("outcome") == "refused" and r.get("reason") == "gone",
          "exit %d %s" % (code, r))

    # 3. right pid, wrong start time
    sleeper = orphan(SLEEPER)
    real = item_id(sleeper)
    pid_part, start = real.split("@")
    code, res = apply("%s@%d=kill" % (pid_part, int(start) + 7))
    r = one(res)
    check("wrong start is stale, exit 1", code == 1 and r.get("reason") == "stale" and alive(sleeper),
          "exit %d %s alive=%s" % (code, r, alive(sleeper)))

    # 4. an action the kind does not allow
    code, res = apply("%s=restart" % real)
    r = one(res)
    check("restart on a process is not_allowed", code == 1 and r.get("reason") == "not_allowed" and alive(sleeper),
          "exit %d %s" % (code, r))

    # 5. keep is a no-op
    code, res = apply("%s=keep" % real)
    r = one(res)
    check("keep is kept, exit 0", code == 0 and r.get("outcome") == "kept" and alive(sleeper), "exit %d %s" % (code, r))

    # 6. usage errors execute nothing, even next to a valid request
    for label, args in (("no requests", []), ("nonsense", ["nonsense"]),
                        ("valid plus malformed", ["%s=kill" % real, "tree:abc=kill"]),
                        ("unknown action", ["%s=explode" % real])):
        run = ramster("apply", *args)
        check("usage error: %s" % label, run.returncode == 2 and alive(sleeper),
              "exit %d alive=%s" % (run.returncode, alive(sleeper)))

    # 7. two requests in one call, results in request order
    second = orphan(SLEEPER)
    second_id = item_id(second)
    code, res = apply("--wait", "5", "%s=kill" % real, "%s=kill" % second_id)
    order = [x.get("id") for x in res or []]
    check("two kills in one call", code == 0 and order == [real, second_id]
          and not alive(sleeper) and not alive(second), "exit %d %s" % (code, order))

    # 8. a process that ignores SIGTERM
    stubborn = orphan(STUBBORN)
    stubborn_id = item_id(stubborn)
    time.sleep(0.5)
    t0 = time.time()
    code, res = apply("--wait", "2", "%s=kill" % stubborn_id)
    waited = time.time() - t0
    r = one(res)
    check("TERM-ignoring process survives", code == 1 and r.get("outcome") == "survived"
          and r.get("pids") == [stubborn] and alive(stubborn), "exit %d %s" % (code, r))
    check("waited about --wait seconds", 1.5 <= waited <= 4.5, "%.1f s" % waited)
    code, res = apply("--wait", "2", "--force", "%s=kill" % stubborn_id)
    r = one(res)
    check("--force ends it", code == 0 and r.get("outcome") == "done" and not alive(stubborn), "exit %d %s" % (code, r))

    # 9. real ids: always --dry-run, so a regression here can never touch a real app or session
    listing = items()
    groups = [i for i in listing if i["id"].startswith("group:")]
    if groups:
        code, res = apply("--dry-run", "%s=kill" % groups[0]["id"])
        r = one(res)
        check("group id refused", code == 1 and r.get("outcome") == "refused"
              and r.get("reason") in ("not_allowed", "not_ours", "current_session"), "exit %d %s" % (code, r))
    apps = [i for i in listing if i["kind"] == "app" and not i.get("protected")]
    if apps:
        code, res = apply("--dry-run", "%s=kill" % apps[0]["id"])
        r = one(res)
        check("kill on an app is not_allowed", code == 1 and r.get("reason") == "not_allowed", "exit %d %s" % (code, r))
    mine = [i for i in listing if i["kind"] == "agent_session" and i.get("protected") == "current_session"]
    if mine:
        for action in ("close", "hibernate"):
            code, res = apply("--dry-run", "%s=%s" % (mine[0]["id"], action))
            r = one(res)
            check("current session refuses %s" % action, code == 1 and r.get("reason") == "current_session",
                  "exit %d %s" % (code, r))
    else:
        check("current session item found", False, "no agent_session marked current_session")

    sources = list(src_texts())
    spawns = [rel for rel, text in sources if "Command::new" in text]
    unsafe = [rel for rel, text in sources if "unsafe" in text and not rel.startswith("src/sys/")]
    check("no subprocess in src", not spawns, ", ".join(spawns) or "none")
    check("unsafe only under src/sys", not unsafe, ", ".join(unsafe) or "none")


if __name__ == "__main__":
    run_checks(main, kill_children=True)
