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
pub fn signal(key: ProcKey, sig: Signal) -> bool {
    let sig = match sig {
        Signal::Term => libc::SIGTERM,
        Signal::Kill => libc::SIGKILL,
    };
    key.pid.0 > 0 && running(key) && unsafe { libc::kill(key.pid.0, sig) } == 0
}
