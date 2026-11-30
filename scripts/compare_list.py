#!/usr/bin/env python3
"""U2 check: compare `ramster list --json` with the Python reference
(`ram.py report`) run back to back. Exits 1 if any check fails.

The reference prints text, so this parses the three sections it prints:
Claude sessions, dev units outside sessions, and apps.
"""
import json
import os
import re
import subprocess
import sys
import tempfile
import time

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
BIN = os.path.join(ROOT, "target", "release", "ramster")
REFERENCE = os.path.expanduser("~/.claude/skills/ram-cleanup/scripts/ram.py")
KIND_ORDER = ["agent_session", "dev_server", "daemon", "other", "app", "system"]
MB = 1 << 20
FAILS = []
# Rules that match nothing, so the comparison does not depend on the user's config.
NEUTRAL = tempfile.NamedTemporaryFile("w", suffix=".toml", prefix="ramster-compare-", delete=False)
NEUTRAL.write("daemon_max_cpu_pct = 0.0\ndev_server_min_age_hours = 1000000\nagent_idle_days = 1000000\n"
              "messenger_min_gb = 1000000.0\nmessengers = []\nkeep = []\nclean = []\n")
NEUTRAL.close()
ENV = dict(os.environ, RAMSTER_CONFIG=NEUTRAL.name)


def check(name, ok, detail):
    print("%s  %-36s %s" % ("PASS" if ok else "FAIL", name, detail))
    if not ok:
        FAILS.append(name)


def close(ours_bytes, ref_mb):
    diff = abs(ours_bytes / MB - ref_mb)
    return diff <= 30 or diff <= ref_mb * 0.05


def parse_reference(text):
    sessions, devs, apps, current, leak_gb = {}, {}, {}, None, None
    section = None
    for line in text.splitlines():
        if line.startswith("== "):
            section = ("sessions" if "Claude 세션 " in line and "밖" not in line else
                       "devs" if "세션 밖" in line else
                       "apps" if line.startswith("== 앱") else None)
            continue
        m = re.search(r"data\.kalloc\.1024 \(\d+개\) ([\d.]+)", line)
        if m:
            leak_gb = float(m.group(1))
        if section in ("sessions", "devs"):
            m = re.match(r"^  (\d+)@(\d+)\s.*?\s(\d+) MB\s", line)
            if m:
                pid, mb = int(m.group(1)), int(m.group(3))
                (sessions if section == "sessions" else devs)[pid] = mb
                if "현재 세션" in line and section == "sessions":
                    current = pid
        elif section == "apps":
            m = re.match(r"^\s+(\d+) MB\s+(.+?)\s+(\d+) procs", line)
            if m:
                apps[m.group(2).strip()] = int(m.group(1))
    return sessions, devs, apps, current, leak_gb


def root_pid(item):
    m = re.match(r"^tree:(\d+)@\d+$", item["id"])
    return int(m.group(1)) if m else None


def norm(value):
    return (value or "").lower().replace("_", "")


def sample():
    ref = subprocess.Popen([sys.executable, REFERENCE, "report"], stdout=subprocess.PIPE, text=True)
    t0 = time.time()
    run = subprocess.run([BIN, "list", "--json"], capture_output=True, text=True, env=ENV)
    elapsed = time.time() - t0
    return run, elapsed, ref.communicate()[0]


def off_units(inv, ref_text):
    """Units whose footprint differs from the reference by more than the tolerance."""
    sessions, devs, apps, _, _ = parse_reference(ref_text)
    by_root = {root_pid(i): i for i in inv["items"] if root_pid(i) is not None}
    by_app = {i["title"]: i for i in inv["items"] if i["kind"] == "app"}
    off = set()
    for pid, mb in list(sessions.items()) + list(devs.items()):
        if pid in by_root and not close(by_root[pid]["footprint"], mb):
            off.add("tree:%d" % pid)
    for name, mb in sorted(apps.items(), key=lambda kv: -kv[1])[:10]:
        if name in by_app and not close(by_app[name]["footprint"], mb):
            off.add("app:%s" % name)
    return off


def main():
    subprocess.run([BIN, "list", "--json"], capture_output=True, env=ENV)  # first launch is slow
    run, elapsed, ref_text = sample()

    check("exit code", run.returncode == 0, "exit %d %s" % (run.returncode, run.stderr.strip()[:80]))
    try:
        inv = json.loads(run.stdout)
    except ValueError as e:
        check("valid JSON", False, str(e))
        sys.exit(1)
    check("runtime under 600 ms", elapsed < 0.6, "%.0f ms" % (elapsed * 1000))

    items = inv["items"]
    sessions, devs, apps, current, leak_gb = parse_reference(ref_text)
    check("reference parsed", bool(sessions) and bool(apps),
          "%d sessions, %d dev units, %d apps" % (len(sessions), len(devs), len(apps)))

    ids = [i["id"] for i in items]
    check("ids unique", len(ids) == len(set(ids)), "%d items" % len(ids))
    check("kinds known", all(i["kind"] in KIND_ORDER for i in items),
          ", ".join(sorted({i["kind"] for i in items})))
    order = [(KIND_ORDER.index(i["kind"]), -i["footprint"]) for i in items if i["kind"] in KIND_ORDER]
    check("sorted by kind then size", order == sorted(order), "")

    by_root = {root_pid(i): i for i in items if root_pid(i) is not None}
    ours_sessions = {root_pid(i) for i in items if i["kind"] == "agent_session"}
    extra = sorted(ours_sessions - set(sessions))  # interactive codex sessions are not in the reference
    check("session roots equal", set(sessions) <= ours_sessions and len(extra) <= 1,
          "reference %d, ours %d, only in ours %s" % (len(sessions), len(ours_sessions), extra))
    missing = [pid for pid in devs if pid not in by_root
               or by_root[pid]["kind"] not in ("dev_server", "daemon", "other")]
    check("dev units present", not missing, "missing roots %s" % missing if missing else "%d units" % len(devs))
    marked = [root_pid(i) for i in items if i["kind"] == "agent_session" and norm(i.get("protected")) == "currentsession"]
    check("current session marked", marked == [current], "reference %s, ours %s" % (current, marked))
    check("system items are protected",
          all(norm(i.get("protected")) in ("notours", "currentsession") for i in items if i["kind"] == "system"),
          "%d system items" % sum(i["kind"] == "system" for i in items))
    check("neutral rules preselect nothing", all(i["preselected"] == "keep" for i in items), "")

    ours_apps = {i["title"]: i["footprint"] for i in items if i["kind"] == "app"}
    top = sorted(apps.items(), key=lambda kv: -kv[1])[:10]
    missing = [name for name, _ in top if name not in ours_apps]
    check("ten largest apps present", not missing, "missing %s" % missing if missing else "")
    # The two programs read memory about a second apart, and a busy unit moves more than
    # the tolerance in that time. A grouping error is off every time; churn is not.
    always_off = off_units(inv, ref_text)
    seen = [sorted(always_off)]
    for _ in range(2):
        if not always_off:
            break
        again, _, again_ref = sample()
        now_off = off_units(json.loads(again.stdout), again_ref)
        seen.append(sorted(now_off))
        always_off &= now_off
    check("footprints vs reference", not always_off,
          "off in every run: %s" % sorted(always_off) if always_off
          else "within 5%% or 30 MB (off per run: %s)" % seen)

    gradle = [i for i in items if "GradleDaemon" in (i.get("title") or "")]
    check("Gradle daemons are daemons", all(i["kind"] == "daemon" for i in gradle), "%d found" % len(gradle))
    served = [i for i in items if i["kind"] in ("dev_server", "other") and i["ports"]]
    check("units with ports are dev servers", all(i["kind"] == "dev_server" for i in served), "%d found" % len(served))

    leak = inv.get("leak")
    if leak_gb and leak_gb >= 1:
        check("leak vs reference", leak is not None and abs(leak["bytes"] / 2**30 - leak_gb) <= 0.03,
              "reference %.2f GB, ours %s" % (leak_gb, leak and "%.2f GB" % (leak["bytes"] / 2**30)))
        days = inv["uptime_secs"] / 86400
        check("leak per day", leak is not None and abs(leak["bytes_per_day"] - leak["bytes"] / days) < MB,
              "%s MB/day" % (leak and leak["bytes_per_day"] // MB))

    text = subprocess.run([BIN, "list"], capture_output=True, text=True, env=ENV).stdout
    check("text header", text.startswith("RAM "), text.splitlines()[0][:70] if text else "empty")

    os.remove(NEUTRAL.name)
    print("\n%d failed" % len(FAILS) if FAILS else "\nall passed")
    sys.exit(1 if FAILS else 0)


if __name__ == "__main__":
    main()
