use crate::model::ProcKey;

use super::procs::running;

#[derive(Clone, Copy, Debug)]
pub enum Signal {
    Term,
    Kill,
}

/// kill(2) for one process, sent only while `key` still names it, so a reused
/// pid is skipped. A pid of 0 or below would address a group or every process,
/// so it is never sent. Returns whether the signal went out.
#[must_use = "a signal that did not go out ended nothing"]
pub fn signal(key: ProcKey, sig: Signal) -> bool {
    let sig = match sig {
        Signal::Term => libc::SIGTERM,
        Signal::Kill => libc::SIGKILL,
    };
    if key.pid.0 <= 0 || !running(key) {
        return false;
    }
    // SAFETY: kill(2) reads no memory of ours; the pid is above 0, checked
    // just before, so it names one process and not a group.
    let rc = unsafe { libc::kill(key.pid.0, sig) };
    rc == 0
}
