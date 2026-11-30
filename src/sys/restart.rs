//! Asking macOS to restart: the `kAERestart` Apple event to the system
//! process, loginwindow, as Apple's QA1134 describes. Signatures and
//! constants follow the macOS 26.5 SDK headers `AEDataModel.h`, `AEMach.h`,
//! `AERegistry.h`, `AppleEvents.h`, `MacTypes.h` and `Processes.h`.

use std::ffi::{c_long, c_void};
use std::mem::{offset_of, size_of};
use std::ptr;

/// `AEDesc`; `AEDataModel.h` packs it to 2 bytes.
#[repr(C, packed(2))]
struct AeDesc {
    descriptor_type: u32,
    data_handle: *mut c_void,
}

const _: () = assert!(size_of::<AeDesc>() == 12);
const _: () = assert!(offset_of!(AeDesc, data_handle) == 4);

impl AeDesc {
    /// `typeNull` with no data, as `AEInitializeDesc` leaves one.
    const NULL: AeDesc = AeDesc {
        descriptor_type: u32::from_be_bytes(*b"null"),
        data_handle: ptr::null_mut(),
    };
}

/// `ProcessSerialNumber` from `MacTypes.h`.
#[repr(C)]
struct ProcessSerialNumber {
    high: u32,
    low: u32,
}

#[link(name = "CoreServices", kind = "framework")]
unsafe extern "C" {
    fn AECreateDesc(type_code: u32, data: *const c_void, size: c_long, result: *mut AeDesc) -> i16;
    fn AECreateAppleEvent(
        class: u32,
        id: u32,
        target: *const AeDesc,
        return_id: i16,
        transaction_id: i32,
        result: *mut AeDesc,
    ) -> i16;
    fn AESendMessage(event: *const AeDesc, reply: *mut AeDesc, mode: i32, timeout: c_long) -> i32;
    fn AEDisposeDesc(desc: *mut AeDesc) -> i16;
}

const TYPE_PROCESS_SERIAL_NUMBER: u32 = u32::from_be_bytes(*b"psn ");
const CORE_EVENT_CLASS: u32 = u32::from_be_bytes(*b"aevt");
/// `kAERestart`: restart, asking every app to quit first. Not
/// `kAEShowRestartDialog` (`rrst`), which only shows the dialog.
const RESTART: u32 = u32::from_be_bytes(*b"rest");
/// `kSystemProcess` in `Processes.h`: loginwindow.
const SYSTEM_PROCESS: u32 = 1;
const AUTO_GENERATE_RETURN_ID: i16 = -1;
const ANY_TRANSACTION_ID: i32 = 0;
const NO_REPLY: i32 = 0x1;
const DEFAULT_TIMEOUT: c_long = -1;

/// A descriptor this code made, disposed of when dropped.
struct Owned(AeDesc);

impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: `self.0` is a descriptor a create call filled, disposed of
        // once, here.
        unsafe { AEDisposeDesc(&mut self.0) };
    }
}

/// Asks loginwindow to restart the Mac as the Apple menu's Restart does
/// once its dialog is confirmed: macOS asks every app to quit, and an app
/// may refuse, which stops the restart. Returns once the request is sent,
/// not when the restart happens; the error is the Apple Event Manager's
/// when the request could not be sent.
pub fn restart() -> Result<(), i32> {
    let loginwindow = ProcessSerialNumber {
        high: 0,
        low: SYSTEM_PROCESS,
    };
    let mut target = AeDesc::NULL;
    // SAFETY: `loginwindow` holds the `size` bytes the call is told of, and
    // `target` is a place for the descriptor it fills.
    let rc = unsafe {
        AECreateDesc(
            TYPE_PROCESS_SERIAL_NUMBER,
            (&raw const loginwindow).cast(),
            size_of::<ProcessSerialNumber>() as c_long,
            &mut target,
        )
    };
    if rc != 0 {
        return Err(rc.into());
    }
    let target = Owned(target);
    let mut event = AeDesc::NULL;
    // SAFETY: `target` is the descriptor made just above, and `event` a
    // place for the event the call fills.
    let rc = unsafe {
        AECreateAppleEvent(
            CORE_EVENT_CLASS,
            RESTART,
            &target.0,
            AUTO_GENERATE_RETURN_ID,
            ANY_TRANSACTION_ID,
            &mut event,
        )
    };
    if rc != 0 {
        return Err(rc.into());
    }
    let event = Owned(event);
    // SAFETY: `event` is the Apple event made just above; with no reply
    // asked for, a null reply is allowed.
    let rc = unsafe { AESendMessage(&event.0, ptr::null_mut(), NO_REPLY, DEFAULT_TIMEOUT) };
    match rc {
        0 => Ok(()),
        rc => Err(rc),
    }
}
