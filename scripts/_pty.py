"""Drive a terminal program through a pseudo-terminal. Shared by the check scripts."""
import fcntl
import os
import pty
import re
import select
import signal
import struct
import termios
import time

ANSI = re.compile(rb"\x1b\[[0-9;?]*[ -/]*[@-~]|\x1b[()][0-9A-B]|\x1b[=>78]")
LEAVE_ALT_SCREEN = b"\x1b[?1049l"


def drive(binary, env, keys, rows=45, cols=150, limit=30):
    """Run `binary` in a pty, send `keys` (bytes, pause) in order, return (exit code, output)."""
    pid, fd = pty.fork()
    if pid == 0:
        os.execve(binary, [binary], env)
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
