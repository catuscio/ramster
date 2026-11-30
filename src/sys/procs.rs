use std::collections::HashMap;
use std::ffi::{CStr, c_char, c_int};
use std::mem::{MaybeUninit, offset_of, size_of};
use std::path::PathBuf;
use std::ptr;

use crate::model::{Bytes, OwnProc, Pid, Proc, ProcKey, StartTime};

use super::{c_path, c_text, sysctl_value};

const NODEV: libc::dev_t = -1;
const SZOMB: c_char = 5;
const PROC_PIDFDSOCKETINFO: c_int = 3;
const SOCKINFO_TCP: c_int = 2;
const TSI_S_LISTEN: c_int = 1;

pub fn read() -> HashMap<Pid, Proc> {
    // SAFETY: getuid(2) cannot fail and touches no memory of ours.
    let uid = unsafe { libc::getuid() };
    let mut own = OwnReader::new();
    kinfo_all()
        .iter()
        .map(|k| {
            let proc = Proc {
                pid: Pid(k.p_pid),
                ppid: Pid(k.e_ppid),
                uid: k.e_ucred_uid,
                comm: c_text(&k.p_comm),
                path: pid_path(k.p_pid),
                own: (k.e_ucred_uid == uid && k.p_stat != SZOMB)
                    .then(|| own.read(k))
                    .flatten(),
            };
            (proc.pid, proc)
        })
        .collect()
}

/// Whether `key` still names a live process: same pid, same start time, not a zombie.
pub fn running(key: ProcKey) -> bool {
    kinfo(key.pid.0).is_some_and(|k| k.p_stat != SZOMB && start(&k) == key.start)
}

/// Our live processes and the executable each runs, without the rest a
/// snapshot reads.
pub fn executables() -> Vec<(ProcKey, PathBuf)> {
    // SAFETY: getuid(2) cannot fail and touches no memory of ours.
    let uid = unsafe { libc::getuid() };
    kinfo_all()
        .iter()
        .filter(|k| k.e_ucred_uid == uid && k.p_stat != SZOMB)
        .filter_map(|k| {
            let key = ProcKey {
                pid: Pid(k.p_pid),
                start: start(k),
            };
            Some((key, pid_path(k.p_pid)?))
        })
        .collect()
}

fn kinfo(pid: c_int) -> Option<KinfoProc> {
    let mut mib = [libc::CTL_KERN, libc::KERN_PROC, libc::KERN_PROC_PID, pid];
    let mut out = MaybeUninit::<KinfoProc>::zeroed();
    let mut size = size_of::<KinfoProc>();
    // SAFETY: `mib` holds the 4 names passed, `out` has room for the `size`
    // bytes the call is told of, and no new value is passed.
    let rc = unsafe {
        libc::sysctl(
            mib.as_mut_ptr(),
            4,
            out.as_mut_ptr().cast(),
            &mut size,
            ptr::null_mut(),
            0,
        )
    };
    if rc != 0 || size != size_of::<KinfoProc>() {
        return None;
    }
    // SAFETY: the kernel wrote all of `out`, checked just above, and a
    // `KinfoProc` is integers only, so any bytes are a valid one.
    Some(unsafe { out.assume_init() })
}

fn start(k: &KinfoProc) -> StartTime {
    StartTime(k.p_starttime.tv_sec as u64)
}

/// The process table as `ps` reads it, zombies included; libproc's per-pid calls refuse zombies.
fn kinfo_all() -> Vec<KinfoProc> {
    let mut mib = [libc::CTL_KERN, libc::KERN_PROC, libc::KERN_PROC_ALL];
    loop {
        let mut size = 0;
        // SAFETY: `mib` holds the 3 names passed; a null buffer asks only for
        // the size, written to `size`.
        let rc = unsafe {
            libc::sysctl(
                mib.as_mut_ptr(),
                3,
                ptr::null_mut(),
                &mut size,
                ptr::null_mut(),
                0,
            )
        };
        assert!(rc == 0, "sysctl kern.proc.all size failed");
        let mut procs = Vec::<KinfoProc>::with_capacity(size / size_of::<KinfoProc>() + 32);
        let mut size = procs.capacity() * size_of::<KinfoProc>();
        // SAFETY: `procs` has room for the `size` bytes the call is told of.
        let rc = unsafe {
            libc::sysctl(
                mib.as_mut_ptr(),
                3,
                procs.as_mut_ptr().cast(),
                &mut size,
                ptr::null_mut(),
                0,
            )
        };
        if rc == 0 {
            // SAFETY: the kernel wrote `size` bytes, no more than the room it
            // was given, and a `KinfoProc` is integers only, so each whole
            // one written is valid.
            unsafe { procs.set_len(size / size_of::<KinfoProc>()) };
            return procs;
        }
        let err = std::io::Error::last_os_error();
        assert!(
            err.raw_os_error() == Some(libc::ENOMEM),
            "sysctl kern.proc.all failed: {err}"
        );
    }
}

/// `struct kinfo_proc` from `<sys/sysctl.h>`, keeping only the fields read here.
#[repr(C)]
struct KinfoProc {
    p_starttime: libc::timeval,
    _gap0: [u8; 20],
    p_stat: c_char,
    _gap0b: [u8; 3],
    p_pid: c_int,
    _gap1: [u8; 199],
    p_comm: [c_char; 17],
    _gap2: [u8; 160],
    e_ucred_uid: libc::uid_t,
    _gap3: [u8; 136],
    e_ppid: c_int,
    _gap4: [u8; 8],
    e_tdev: libc::dev_t,
    _gap5: [u8; 72],
}

const _: () = assert!(size_of::<KinfoProc>() == 648);
const _: () = assert!(offset_of!(KinfoProc, p_stat) == 36);
const _: () = assert!(offset_of!(KinfoProc, p_pid) == 40);
const _: () = assert!(offset_of!(KinfoProc, p_comm) == 243);
const _: () = assert!(offset_of!(KinfoProc, e_ucred_uid) == 420);
const _: () = assert!(offset_of!(KinfoProc, e_ppid) == 560);
const _: () = assert!(offset_of!(KinfoProc, e_tdev) == 572);

fn pid_path(pid: c_int) -> Option<PathBuf> {
    let mut buf = [0 as c_char; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: `buf` has room for the `buf.len()` bytes the call is told of.
    let n = unsafe { libc::proc_pidpath(pid, buf.as_mut_ptr().cast(), buf.len() as u32) };
    if n <= 0 {
        return None;
    }
    c_path(&buf[..n as usize])
}

#[repr(C)]
struct Timebase {
    numer: u32,
    denom: u32,
}

unsafe extern "C" {
    fn mach_timebase_info(info: *mut Timebase) -> libc::kern_return_t;
    fn devname_r(dev: libc::dev_t, kind: libc::mode_t, buf: *mut c_char, len: c_int)
    -> *mut c_char;
}

struct OwnReader {
    timebase: Timebase,
    procargs: Vec<u8>,
    ttys: HashMap<libc::dev_t, Option<String>>,
}

impl OwnReader {
    fn new() -> Self {
        let mut timebase = Timebase { numer: 1, denom: 1 };
        // SAFETY: `timebase` is a place for the two integers the call writes.
        unsafe { mach_timebase_info(&mut timebase) };
        let argmax: c_int = sysctl_value(c"kern.argmax");
        Self {
            timebase,
            procargs: vec![0; argmax as usize],
            ttys: HashMap::new(),
        }
    }

    fn read(&mut self, k: &KinfoProc) -> Option<OwnProc> {
        let pid = k.p_pid;
        let usage = rusage(pid)?;
        Some(OwnProc {
            start: start(k),
            tty: (k.e_tdev != NODEV)
                .then(|| self.tty_name(k.e_tdev))
                .flatten(),
            args: self.args(pid),
            cwd: cwd(pid),
            footprint: Bytes(usage.ri_phys_footprint),
            cpu_time_ns: self.mach_to_ns(usage.ri_user_time + usage.ri_system_time),
            listen_ports: listen_ports(pid),
        })
    }

    fn mach_to_ns(&self, ticks: u64) -> u64 {
        (ticks as u128 * self.timebase.numer as u128 / self.timebase.denom as u128) as u64
    }

    fn tty_name(&mut self, dev: libc::dev_t) -> Option<String> {
        self.ttys
            .entry(dev)
            .or_insert_with(|| {
                let mut buf = [0 as c_char; 64];
                // SAFETY: `buf` has room for the `buf.len()` bytes the call
                // is told of.
                let name =
                    unsafe { devname_r(dev, libc::S_IFCHR, buf.as_mut_ptr(), buf.len() as c_int) };
                if name.is_null() {
                    return None;
                }
                // SAFETY: a non-null result points at the NUL-terminated name
                // devname_r wrote into `buf`, which outlives this read.
                let name = unsafe { CStr::from_ptr(name) };
                Some(name.to_string_lossy().into_owned())
            })
            .clone()
    }

    fn args(&mut self, pid: c_int) -> Vec<String> {
        let mut mib = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid];
        let mut size = self.procargs.len();
        // SAFETY: `mib` holds the 3 names passed, `procargs` has room for the
        // `size` bytes the call is told of, and no new value is passed.
        let rc = unsafe {
            libc::sysctl(
                mib.as_mut_ptr(),
                3,
                self.procargs.as_mut_ptr().cast(),
                &mut size,
                ptr::null_mut(),
                0,
            )
        };
        if rc != 0 {
            return Vec::new();
        }
        parse_procargs(&self.procargs[..size])
    }
}

fn rusage(pid: c_int) -> Option<libc::rusage_info_v2> {
    let mut out = MaybeUninit::<libc::rusage_info_v2>::zeroed();
    // SAFETY: `out` has room for the `rusage_info_v2` the flavor asks for.
    let rc = unsafe { libc::proc_pid_rusage(pid, libc::RUSAGE_INFO_V2, out.as_mut_ptr().cast()) };
    if rc != 0 {
        return None;
    }
    // SAFETY: `out` started zeroed and holds only integers, so the bytes the
    // kernel left are a valid `rusage_info_v2`.
    Some(unsafe { out.assume_init() })
}

fn cwd(pid: c_int) -> Option<PathBuf> {
    let mut out = MaybeUninit::<libc::proc_vnodepathinfo>::zeroed();
    let size = size_of::<libc::proc_vnodepathinfo>() as c_int;
    // SAFETY: `out` has room for the `size` bytes the call is told of.
    let n = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDVNODEPATHINFO,
            0,
            out.as_mut_ptr().cast(),
            size,
        )
    };
    if n != size {
        return None;
    }
    // SAFETY: the kernel wrote all `size` bytes, checked just above, and a
    // `proc_vnodepathinfo` is integers and byte arrays only.
    let info = unsafe { out.assume_init() };
    c_path(info.pvi_cdir.vip_path.as_flattened())
}

/// `KERN_PROCARGS2` layout: native-endian `argc`, the exec path, NUL padding,
/// then `argc` NUL-terminated arguments, then the environment.
fn parse_procargs(buf: &[u8]) -> Vec<String> {
    let Some((argc, rest)) = buf.split_first_chunk::<4>() else {
        return Vec::new();
    };
    let argc = i32::from_ne_bytes(*argc).max(0) as usize;
    let after_exec = rest.iter().position(|&b| b == 0).unwrap_or(rest.len());
    let rest = &rest[after_exec..];
    let mut rest = &rest[rest.iter().position(|&b| b != 0).unwrap_or(rest.len())..];
    let mut args = Vec::new();
    while args.len() < argc {
        let Some(end) = rest.iter().position(|&b| b == 0) else {
            break;
        };
        args.push(String::from_utf8_lossy(&rest[..end]).into_owned());
        rest = &rest[end + 1..];
    }
    args
}

fn listen_ports(pid: c_int) -> Vec<u16> {
    // SAFETY: a null buffer of 0 bytes asks only for the size needed.
    let needed = unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDLISTFDS, 0, ptr::null_mut(), 0) };
    if needed <= 0 {
        return Vec::new();
    }
    let mut fds =
        Vec::<libc::proc_fdinfo>::with_capacity(needed as usize / size_of::<libc::proc_fdinfo>());
    let bytes = (fds.capacity() * size_of::<libc::proc_fdinfo>()) as c_int;
    // SAFETY: `fds` has room for the `bytes` the call is told of.
    let n = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDLISTFDS,
            0,
            fds.as_mut_ptr().cast(),
            bytes,
        )
    };
    // SAFETY: the kernel wrote `n` bytes, no more than the room it was given,
    // and a `proc_fdinfo` is two integers, so each whole one written is valid.
    unsafe { fds.set_len(n.max(0) as usize / size_of::<libc::proc_fdinfo>()) };
    let mut ports: Vec<u16> = fds
        .iter()
        .filter(|fd| fd.proc_fdtype == libc::PROX_FDTYPE_SOCKET as u32)
        .filter_map(|fd| tcp_listen_port(pid, fd.proc_fd))
        .collect();
    ports.sort_unstable();
    ports.dedup();
    ports
}

fn tcp_listen_port(pid: c_int, fd: c_int) -> Option<u16> {
    let mut out = MaybeUninit::<SocketFdInfo>::zeroed();
    let size = size_of::<SocketFdInfo>() as c_int;
    // SAFETY: `out` has room for the `size` bytes the call is told of.
    let n = unsafe {
        libc::proc_pidfdinfo(pid, fd, PROC_PIDFDSOCKETINFO, out.as_mut_ptr().cast(), size)
    };
    if n != size {
        return None;
    }
    // SAFETY: the kernel wrote all `size` bytes, checked just above, and a
    // `SocketFdInfo` is integers only.
    let info = unsafe { out.assume_init() };
    if info.soi_kind != SOCKINFO_TCP {
        return None;
    }
    // SAFETY: the socket is TCP, checked just above, so the kernel filled the
    // union's `tcp` member, which is integers only.
    let tcp = unsafe { info.soi_proto.tcp };
    (tcp.tcpsi_state == TSI_S_LISTEN).then(|| u16::from_be(tcp.insi_lport as u16))
}

/// `struct socket_fdinfo` from `<sys/proc_info.h>`, keeping only the fields read here.
#[repr(C)]
struct SocketFdInfo {
    _pfi: [u64; 3],
    _soi_head: [u64; 29],
    soi_kind: c_int,
    _rfu_1: u32,
    soi_proto: SocketProto,
}

#[repr(C)]
union SocketProto {
    tcp: TcpSockInfo,
    _largest: [u64; 66],
}

/// `struct tcp_sockinfo`, whose first member is `struct in_sockinfo`.
#[repr(C)]
#[derive(Clone, Copy)]
struct TcpSockInfo {
    _insi_fport: c_int,
    insi_lport: c_int,
    _insi_rest: [u64; 9],
    tcpsi_state: c_int,
}

const _: () = assert!(size_of::<SocketFdInfo>() == 792);
const _: () = assert!(offset_of!(SocketFdInfo, soi_kind) == 24 + 232);
const _: () = assert!(offset_of!(SocketFdInfo, soi_proto) == 24 + 240);
const _: () = assert!(offset_of!(TcpSockInfo, tcpsi_state) == 80);

#[cfg(test)]
mod tests {
    use super::parse_procargs;

    fn buf(argc: i32, body: &[u8]) -> Vec<u8> {
        let mut out = argc.to_ne_bytes().to_vec();
        out.extend_from_slice(body);
        out
    }

    #[test]
    fn reads_argv_after_exec_path_and_padding() {
        let raw = buf(
            3,
            b"/usr/bin/python3\0\0\0\0python3\0-m\0http.server\0PATH=/bin\0HOME=/x\0",
        );
        assert_eq!(parse_procargs(&raw), ["python3", "-m", "http.server"]);
    }

    #[test]
    fn keeps_empty_and_spaced_arguments() {
        let raw = buf(4, b"/bin/echo\0\0echo\0\0a b\0c\0ENV=1\0");
        assert_eq!(parse_procargs(&raw), ["echo", "", "a b", "c"]);
    }

    #[test]
    fn stops_at_truncated_buffer() {
        assert!(parse_procargs(&[1, 0]).is_empty());
        assert_eq!(parse_procargs(&buf(2, b"/bin/sh\0sh\0")), ["sh"]);
    }
}
