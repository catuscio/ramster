//! Alerts and notices for the person at the console, through
//! CoreFoundation's `CFUserNotification`, which a process without a window
//! of its own can show. Signatures follow the macOS 26.5 SDK header
//! `CFUserNotification.h`.

use std::ffi::{CString, c_ulong};
use std::ptr;
use std::time::Duration;

use super::owned::{CFTypeRef, Cf};

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFUserNotificationDisplayAlert(
        timeout: f64,
        flags: c_ulong,
        icon_url: CFTypeRef,
        sound_url: CFTypeRef,
        localization_url: CFTypeRef,
        header: CFTypeRef,
        message: CFTypeRef,
        default_button: CFTypeRef,
        alternate_button: CFTypeRef,
        other_button: CFTypeRef,
        response: *mut c_ulong,
    ) -> i32;
    fn CFUserNotificationDisplayNotice(
        timeout: f64,
        flags: c_ulong,
        icon_url: CFTypeRef,
        sound_url: CFTypeRef,
        localization_url: CFTypeRef,
        header: CFTypeRef,
        message: CFTypeRef,
        default_button: CFTypeRef,
    ) -> i32;
}

const NOTE_LEVEL: c_ulong = 1;
const CAUTION_LEVEL: c_ulong = 2;
const DEFAULT_RESPONSE: c_ulong = 0;
const ALTERNATE_RESPONSE: c_ulong = 1;
/// What the header calls the cancel response: the alert timed out.
const TIMED_OUT: c_ulong = 3;
/// The button bits of a response; the rest are check boxes.
const BUTTON: c_ulong = 0x3;

/// What the person did with an alert.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    Default,
    Alternate,
    /// Nobody pressed a button before the timeout.
    TimedOut,
}

/// A CFString holding `text`; `None` when it holds a NUL.
fn string(text: &str) -> Option<Cf> {
    Cf::string(&CString::new(text).ok()?)
}

/// Shows a caution alert with two buttons and waits for a press, or for
/// `timeout` to pass. `None` when it could not be shown, as with no one
/// logged in at the console.
pub fn alert(
    header: &str,
    message: &str,
    default: &str,
    alternate: &str,
    timeout: Duration,
) -> Option<Answer> {
    let texts = [header, message, default, alternate].map(string);
    let [Some(header), Some(message), Some(default), Some(alternate)] = texts else {
        return None;
    };
    let mut response: c_ulong = 0;
    // SAFETY: the four strings are live CFStrings, null URLs ask for the
    // defaults, a null other button leaves it out, and `response` is a
    // place for the flags the call writes.
    let rc = unsafe {
        CFUserNotificationDisplayAlert(
            timeout.as_secs_f64(),
            CAUTION_LEVEL,
            ptr::null(),
            ptr::null(),
            ptr::null(),
            header.get(),
            message.get(),
            default.get(),
            alternate.get(),
            ptr::null(),
            &mut response,
        )
    };
    match (rc, response & BUTTON) {
        (0, DEFAULT_RESPONSE) => Some(Answer::Default),
        (0, ALTERNATE_RESPONSE) => Some(Answer::Alternate),
        (0, TIMED_OUT) => Some(Answer::TimedOut),
        _ => None,
    }
}

/// Posts a notice with an OK button that stays until it is dismissed, and
/// returns without waiting for it. Whether it could be posted.
#[must_use = "a notice that was not posted told no one"]
pub fn notice(header: &str, message: &str) -> bool {
    let texts = [header, message, "OK"].map(string);
    let [Some(header), Some(message), Some(ok)] = texts else {
        return false;
    };
    // SAFETY: the three strings are live CFStrings and null URLs ask for
    // the defaults; a timeout of 0 never times out.
    let rc = unsafe {
        CFUserNotificationDisplayNotice(
            0.0,
            NOTE_LEVEL,
            ptr::null(),
            ptr::null(),
            ptr::null(),
            header.get(),
            message.get(),
            ok.get(),
        )
    };
    rc == 0
}
