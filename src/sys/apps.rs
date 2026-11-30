//! Quitting and opening apps the way the Dock does: AppKit's
//! `NSRunningApplication` through the Objective-C runtime, and LaunchServices.
//! Signatures follow the macOS 26.5 SDK headers `NSRunningApplication.h` and
//! `LSOpen.h`.

use std::ffi::{c_char, c_void};
use std::mem::{offset_of, size_of, transmute};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::ptr;

use crate::model::ProcKey;

use super::procs::running;

type Id = *mut c_void;
type Sel = *const c_void;
type CFTypeRef = *const c_void;

#[link(name = "objc")]
unsafe extern "C" {
    fn sel_registerName(name: *const c_char) -> Sel;
    /// Called only through a pointer cast to each method's own signature.
    fn objc_msgSend();
    fn objc_autoreleasePoolPush() -> *mut c_void;
    fn objc_autoreleasePoolPop(pool: *mut c_void);
}

#[link(name = "AppKit", kind = "framework")]
unsafe extern "C" {
    /// The class object, as clang references it for `[NSRunningApplication …]`.
    #[link_name = "OBJC_CLASS_$_NSRunningApplication"]
    static RUNNING_APPLICATION: c_void;
}

#[link(name = "CoreServices", kind = "framework")]
unsafe extern "C" {
    fn LSOpenFromURLSpec(spec: *const LaunchUrlSpec, launched: *mut CFTypeRef) -> i32;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFURLCreateFromFileSystemRepresentation(
        alloc: CFTypeRef,
        path: *const u8,
        len: isize,
        is_dir: u8,
    ) -> CFTypeRef;
    fn CFRelease(object: CFTypeRef);
}

/// `LSLaunchURLSpec`; `LSOpen.h` packs it to 2 bytes.
#[repr(C, packed(2))]
struct LaunchUrlSpec {
    app_url: CFTypeRef,
    item_urls: CFTypeRef,
    pass_thru_params: *const c_void,
    launch_flags: u32,
    async_ref_con: *mut c_void,
}

const _: () = assert!(size_of::<LaunchUrlSpec>() == 36);
const _: () = assert!(offset_of!(LaunchUrlSpec, launch_flags) == 24);
const _: () = assert!(offset_of!(LaunchUrlSpec, async_ref_con) == 28);

const LAUNCH_DONT_ADD_TO_RECENTS: u32 = 0x0000_0100;
const LAUNCH_DONT_SWITCH: u32 = 0x0000_0200;
const LAUNCH_ASYNC: u32 = 0x0001_0000;

/// Sends `main` the request to quit that the Dock's Quit sends, so the app
/// can save its work or ask to; sent only while `key` still names the
/// process, as `signal` does. Returns whether the request went out: no when
/// the process is gone or is not an app the system launched.
#[must_use = "an app whose quit request did not go out is still running"]
pub fn quit_app(main: ProcKey) -> bool {
    if !running(main) {
        return false;
    }
    // SAFETY: `objc_msgSend` is called only through a pointer typed as the
    // receiving method's own signature, as each is in NSRunningApplication.h.
    // BOOL comes back as one signed byte, which fits both its arm64 (`bool`)
    // and its x86_64 (`signed char`) form.
    let (with_pid, terminate) = unsafe {
        let with_pid: unsafe extern "C" fn(Id, Sel, libc::pid_t) -> Id =
            transmute(objc_msgSend as unsafe extern "C" fn());
        let terminate: unsafe extern "C" fn(Id, Sel) -> i8 =
            transmute(objc_msgSend as unsafe extern "C" fn());
        (with_pid, terminate)
    };
    // SAFETY: both names are NUL-terminated C strings; the runtime copies them.
    let (by_pid, quit) = unsafe {
        (
            sel_registerName(c"runningApplicationWithProcessIdentifier:".as_ptr()),
            sel_registerName(c"terminate".as_ptr()),
        )
    };
    let class = (&raw const RUNNING_APPLICATION).cast_mut();
    // SAFETY: pushing a pool has no precondition; it is popped below.
    let pool = unsafe { objc_autoreleasePoolPush() };
    // SAFETY: `class` is the NSRunningApplication class object, which
    // answers this class method with an autoreleased instance or nil.
    let app = unsafe { with_pid(class, by_pid, main.pid.0) };
    // SAFETY: `app` is not nil, checked first, and the pool keeps it alive.
    let sent = !app.is_null() && unsafe { terminate(app, quit) } != 0;
    // SAFETY: `pool` is the one pushed above, popped once; it releases `app`.
    unsafe { objc_autoreleasePoolPop(pool) };
    sent
}

/// Opens the app at `bundle` without bringing it to the front or adding it
/// to Recents, and returns once it starts launching. Returns whether
/// LaunchServices took the request.
#[must_use = "an app LaunchServices did not take is not opening"]
pub fn open_app(bundle: &Path) -> bool {
    let path = bundle.as_os_str().as_bytes();
    // SAFETY: `path` holds the `path.len()` bytes the call is told of; a null
    // allocator is the default one.
    let url = unsafe {
        CFURLCreateFromFileSystemRepresentation(ptr::null(), path.as_ptr(), path.len() as isize, 1)
    };
    if url.is_null() {
        return false;
    }
    let spec = LaunchUrlSpec {
        app_url: url,
        item_urls: ptr::null(),
        pass_thru_params: ptr::null(),
        launch_flags: LAUNCH_DONT_SWITCH | LAUNCH_DONT_ADD_TO_RECENTS | LAUNCH_ASYNC,
        async_ref_con: ptr::null_mut(),
    };
    // SAFETY: `spec` has the layout `LSOpen.h` declares, asserted above, and
    // holds a live URL; a null `launched` asks for no URL back.
    let status = unsafe { LSOpenFromURLSpec(&spec, ptr::null_mut()) };
    // SAFETY: `url` came from a Create call, checked not null, released once.
    unsafe { CFRelease(url) };
    status == 0
}
