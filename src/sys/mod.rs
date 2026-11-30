//! The calls into the kernel and the system frameworks: the one module
//! where the compiler lets `unsafe` code in.
#![allow(unsafe_code)]

mod alert;
mod apps;
mod gpu;
mod host;
mod kill;
mod owned;
mod procs;
mod restart;
mod zones;

pub use alert::{Answer, alert, notice};
pub use apps::{open_app, quit_app};
pub use kill::{Signal, signal};
pub use procs::{executables, running};
pub use restart::restart;

use std::ffi::{CStr, c_char, c_int};
use std::mem::{MaybeUninit, size_of};
use std::path::PathBuf;
use std::ptr;
use std::time::{SystemTime, UNIX_EPOCH};

use libc::{kern_return_t, mach_port_t};

use crate::model::{Pid, Snapshot};

pub fn snapshot() -> Snapshot {
    let host = HostPort::new();
    Snapshot {
        taken_at_ms: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64),
        home: std::env::home_dir().unwrap_or_default(),
        me: Pid(std::process::id() as i32),
        procs: procs::read(),
        host: host::read(host.0),
        zones: zones::read(host.0),
    }
}

unsafe extern "C" {
    static mach_task_self_: mach_port_t;
    fn mach_host_self() -> mach_port_t;
    fn mach_port_deallocate(task: mach_port_t, name: mach_port_t) -> kern_return_t;
}

/// `mach_host_self` adds a send-right reference on every call; dropping this releases it.
struct HostPort(mach_port_t);

impl HostPort {
    fn new() -> Self {
        // SAFETY: `mach_host_self` takes nothing and returns a send right to
        // this host's port, which `drop` releases.
        Self(unsafe { mach_host_self() })
    }
}

impl Drop for HostPort {
    fn drop(&mut self) {
        // SAFETY: `self.0` is the send right `new` got, released once, here.
        unsafe { mach_port_deallocate(task_self(), self.0) };
    }
}

fn task_self() -> mach_port_t {
    // SAFETY: libSystem sets `mach_task_self_` before `main` and never
    // writes it again, so this is a plain read of a port name.
    unsafe { mach_task_self_ }
}

fn c_text(chars: &[c_char]) -> String {
    let bytes: Vec<u8> = chars
        .iter()
        .take_while(|&&c| c != 0)
        .map(|&c| c as u8)
        .collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

fn c_path(chars: &[c_char]) -> Option<PathBuf> {
    let text = c_text(chars);
    (!text.is_empty()).then(|| PathBuf::from(text))
}

/// A value a sysctl fills byte for byte.
///
/// # Safety
///
/// Every pattern of `size_of::<Self>()` bytes must be a valid value: an
/// integer, or a `repr(C)` struct of integers as the kernel's headers
/// declare it.
unsafe trait SysctlValue {}

// SAFETY: an integer has no invalid bit pattern.
unsafe impl SysctlValue for u64 {}
// SAFETY: an integer has no invalid bit pattern.
unsafe impl SysctlValue for c_int {}
// SAFETY: `struct xsw_usage` in `<sys/sysctl.h>` is integers only.
unsafe impl SysctlValue for libc::xsw_usage {}
// SAFETY: `struct timeval` in `<sys/_types/_timeval.h>` is two integers.
unsafe impl SysctlValue for libc::timeval {}

/// The named sysctl's value, which must be a `T`; a wrong size panics.
fn sysctl_value<T: SysctlValue>(name: &CStr) -> T {
    let mut out = MaybeUninit::<T>::zeroed();
    let mut size = size_of::<T>();
    // SAFETY: `name` is NUL-terminated, `out` has room for the `size` bytes
    // the call is told of, and no new value is passed.
    let rc = unsafe {
        libc::sysctlbyname(
            name.as_ptr(),
            out.as_mut_ptr().cast(),
            &mut size,
            ptr::null_mut(),
            0,
        )
    };
    assert!(rc == 0 && size == size_of::<T>(), "sysctl {name:?} failed");
    // SAFETY: `out` started zeroed and the kernel wrote all of its bytes,
    // checked just above; `T: SysctlValue` makes any such bytes a `T`.
    unsafe { out.assume_init() }
}
