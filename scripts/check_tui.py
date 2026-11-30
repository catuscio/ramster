#!/usr/bin/env python3
"""U4 check: drive the `ramster` TUI through a pseudo-terminal.

Targets are detached Python processes this script starts, found in the TUI by
a unique token on their command line. The only real row touched is the current
session's, which must refuse any change. Exits 1 if any check fails.

The TUI runs every chosen row when `y` is pressed, including rows the rules
preselected. So every run here uses a config whose rules match nothing, and
the script refuses to open the TUI if anything is preselected anyway.
"""
import re
import uuid

import _pty
from _common import (BIN, alive, check, items, neutral_env, nothing_preselected, orphan, ramster, run_checks,
                     tagged_sleeper, wait_item)
from _pty import LEAVE_ALT_SCREEN, after_tui

ENV = neutral_env(TERM="xterm-256color")


def listed(pid):
    return wait_item(pid, ENV) is not None


def drive(keys):
    return _pty.drive(BIN, ENV, keys)


def main():
    if not nothing_preselected(ENV):
        return

    # 1. filter to a test process, select it, confirm, and it ends
    token = "ramster-check-" + uuid.uuid4().hex[:10]
    target = orphan(tagged_sleeper(token))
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
    target = orphan(tagged_sleeper(token))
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
    mine = [i for i in items(ENV) if i["kind"] == "agent_session" and i.get("protected") == "current_session"]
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
    piped = ramster(env=ENV).stdout
    plain = ramster("list", env=ENV).stdout
    heads = lambda t: [re.sub(r"[\d.]+[KMG]?", "#", l) for l in t.splitlines() if l and not l.startswith(" ")][:8]
    check("piped output is the list", piped.startswith("RAM ") and heads(piped)[1:] == heads(plain)[1:],
          "%s" % heads(piped)[:3])


if __name__ == "__main__":
    run_checks(main)
