#!/usr/bin/env python3
"""U1 check: compare `ramster snapshot --json` with ps, zprint, vm_stat and top
taken at the same moment, and with a child process whose argv, cwd and
listening port are known. Exits 1 if any check fails.
"""
import json
import os
import re
import socket
import subprocess
import sys
import tempfile
import time

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
BIN = os.path.join(ROOT, "target", "release", "ramster")
FAILS = []


def sh(*cmd):
    return subprocess.run(cmd, capture_output=True, text=True, errors="replace").stdout


def check(name, ok, detail):
    print("%s  %-34s %s" % ("PASS" if ok else "FAIL", name, detail))
    if not ok:
        FAILS.append(name)


def within(a, b, pct):
    return b != 0 and abs(a - b) / b * 100 <= pct


def to_bytes(text):
    m = re.match(r"([\d.]+)([BKMGT]?)", text)
    scale = {"": 1, "B": 1, "K": 1 << 10, "M": 1 << 20, "G": 1 << 30, "T": 1 << 40}
    return float(m.group(1)) * scale[m.group(2)] if m else 0.0


def main():
    tmp = os.path.realpath(tempfile.mkdtemp(prefix="ramster-check-"))
    probe = socket.socket()
    probe.bind(("127.0.0.1", 0))
    port = probe.getsockname()[1]
    probe.close()
    argv = [sys.executable, "-m", "http.server", str(port), "--bind", "127.0.0.1"]
    child = subprocess.Popen(argv, cwd=tmp, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    try:
        for _ in range(50):
            with socket.socket() as s:
                if s.connect_ex(("127.0.0.1", port)) == 0:
                    break
            time.sleep(0.1)

        t0 = time.time()
        run = subprocess.run([BIN, "snapshot", "--json"], capture_output=True, text=True)
        elapsed = time.time() - t0
        ps_rows = [l.split(None, 1) for l in sh("ps", "-axo", "pid=,tty=").splitlines()]
        zrow = [l.split() for l in sh("zprint", "-L", "data.kalloc.1024").splitlines()
                if l.startswith("data.kalloc.1024 ")]
        vm = sh("vm_stat")
        top = sh("top", "-l", "1", "-stats", "pid,mem")
        lstart = sh("env", "LC_ALL=C", "ps", "-o", "lstart=", "-p", str(child.pid)).strip()
        ps_args = sh("ps", "-ww", "-o", "args=", "-p", str(child.pid)).strip()

        check("exit code and JSON", run.returncode == 0, "exit %d" % run.returncode)
        try:
            snap = json.loads(run.stdout)
        except ValueError as e:
            check("valid JSON", False, str(e))
            return
        check("runtime under 500 ms", elapsed < 0.5, "%.0f ms" % (elapsed * 1000))

        procs = {p["pid"]: p for p in snap["procs"]}
        ps_pids = {int(r[0]) for r in ps_rows if r}
        check("process count vs ps", abs(len(procs) - len(ps_pids)) <= 5,
              "snapshot %d, ps %d" % (len(procs), len(ps_pids)))
        missing = len(ps_pids - set(procs))
        check("ps pids present", missing <= 5, "%d of %d missing" % (missing, len(ps_pids)))
        check("launchd has parent 0", procs.get(1, {}).get("ppid") == 0, "pid 1 ppid %r" % procs.get(1, {}).get("ppid"))
        root_parents = sum(1 for p in procs.values() if p["uid"] == 0 and p["pid"] > 1 and p["ppid"] >= 1)
        check("root processes have parents", root_parents > 50, "%d root-owned with a parent" % root_parents)

        zone = next((z for z in snap["zones"] if z["name"] == "data.kalloc.1024"), None)
        ref = int(zrow[0][6]) if zrow else 0
        check("data.kalloc.1024 vs zprint", zone is not None and within(zone["in_use"], ref, 0.1),
              "snapshot %s, zprint %d" % (zone and zone["in_use"], ref))
        check("zone elem size", zone is not None and zone["elem_size"] == 1024, str(zone and zone["elem_size"]))

        page = int(re.search(r"page size of (\d+)", vm).group(1))
        wired = int(re.search(r"Pages wired down:\s+(\d+)", vm).group(1)) * page
        check("wired vs vm_stat", within(snap["host"]["wired"], wired, 3),
              "snapshot %.2f GB, vm_stat %.2f GB" % (snap["host"]["wired"] / 2**30, wired / 2**30))
        memsize = int(sh("sysctl", "-n", "hw.memsize"))
        check("ram vs hw.memsize", snap["host"]["ram"] == memsize, "%d vs %d" % (snap["host"]["ram"], memsize))
        swap = re.search(r"used = ([\d.]+)M", sh("sysctl", "-n", "vm.swapusage"))
        check("swap used vs sysctl", within(snap["host"]["swap_used"], float(swap.group(1)) * 2**20, 5),
              "snapshot %.0f MB, sysctl %s MB" % (snap["host"]["swap_used"] / 2**20, swap.group(1)))
        boot = int(re.search(r"sec = (\d+)", sh("sysctl", "-n", "kern.boottime")).group(1))
        check("boot time", snap["host"]["boot_time"] == boot, "%d vs %d" % (snap["host"]["boot_time"], boot))

        uid = os.getuid()
        own = {pid: p["own"] for pid, p in procs.items() if p["own"]}
        check("own processes are mine", all(procs[pid]["uid"] == uid for pid in own),
              "%d own records" % len(own))
        mem = {}
        seen = False
        for line in top.splitlines():
            if line.startswith("PID"):
                seen = True
            elif seen:
                f = line.split()
                if len(f) >= 2 and f[0].rstrip("*-+").isdigit():
                    mem[int(f[0].rstrip("*-+"))] = to_bytes(f[1])
        both = [pid for pid in own if pid in mem]
        ours = sum(own[pid]["footprint"] for pid in both)
        theirs = sum(mem[pid] for pid in both)
        check("own footprint sum vs top", within(ours, theirs, 10),
              "snapshot %.1f GB, top %.1f GB over %d pids" % (ours / 2**30, theirs / 2**30, len(both)))
        big = sorted(both, key=lambda pid: -mem[pid])[:5]
        worst = max((abs(own[pid]["footprint"] - mem[pid]) / mem[pid] * 100 for pid in big), default=100)
        check("five largest within 15%", worst <= 15, "worst %.1f%%" % worst)

        tty = {int(r[0]): r[1].strip() for r in ps_rows if len(r) == 2}
        wrong = [pid for pid in own if pid in tty
                 and (own[pid]["tty"] or "??") != tty[pid]]
        check("tty vs ps", len(wrong) <= 2, "%d mismatches of %d" % (len(wrong), len(own)))

        c = own.get(child.pid)
        check("child found", c is not None, "pid %d" % child.pid)
        if c:
            # Homebrew's python launcher re-execs into Python.app and rewrites argv[0],
            # so argv[0] is compared with what the kernel reports through ps.
            check("child argv after argv[0]", c["args"][1:] == argv[1:], repr(c["args"][1:]))
            check("child argv vs ps", " ".join(c["args"]) == ps_args, ps_args[-60:])
            check("child cwd", c["cwd"] == tmp, repr(c["cwd"]))
            check("child port", port in c["listen_ports"], "want %d, got %r" % (port, c["listen_ports"]))
            ref_start = time.mktime(time.strptime(lstart, "%a %b %d %H:%M:%S %Y"))
            check("child start time", abs(c["start"] - ref_start) <= 2, "%d vs %d" % (c["start"], ref_start))
            check("child parent is this script", procs[child.pid]["ppid"] == os.getpid(),
                  "ppid %d" % procs[child.pid]["ppid"])
    finally:
        child.terminate()
        child.wait()
        os.rmdir(tmp)

    spawns = []
    for base, _, files in os.walk(os.path.join(ROOT, "src")):
        for name in files:
            if name.endswith(".rs") and "Command::new" in open(os.path.join(base, name)).read():
                spawns.append(os.path.relpath(os.path.join(base, name), ROOT))
    check("no subprocess in src", not spawns, ", ".join(spawns) or "none")

    print("\n%d failed" % len(FAILS) if FAILS else "\nall passed")
    sys.exit(1 if FAILS else 0)


if __name__ == "__main__":
    main()
