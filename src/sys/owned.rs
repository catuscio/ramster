//! Objects of the system frameworks that this code holds a reference to,
//! each released once when dropped.

use std::ffi::{CStr, c_char, c_void};
use std::ptr;

pub type CFTypeRef = *const c_void;

const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFStringCreateWithCString(alloc: CFTypeRef, text: *const c_char, encoding: u32)
    -> CFTypeRef;
    fn CFRelease(object: CFTypeRef);
}

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOObjectRelease(object: u32) -> i32;
}

/// A CoreFoundation object this code created or copied, released on drop.
pub struct Cf(CFTypeRef);

impl Cf {
    /// `None` for null.
    ///
    /// # Safety
    ///
    /// `object` is null or an object this code owns one reference to, as a
    /// Create or Copy call returns it, and nothing else releases it.
    pub unsafe fn new(object: CFTypeRef) -> Option<Self> {
        (!object.is_null()).then_some(Self(object))
    }

    /// A CFString holding `text`; `None` when `text` is not UTF-8.
    pub fn string(text: &CStr) -> Option<Self> {
        // SAFETY: `text` is a NUL-terminated C string; bytes that are not
        // UTF-8 make the call return null. A null allocator is the default
        // one, and the string comes back owned, as `new` needs.
        unsafe {
            Self::new(CFStringCreateWithCString(
                ptr::null(),
                text.as_ptr(),
                K_CF_STRING_ENCODING_UTF8,
            ))
        }
    }

    pub fn get(&self) -> CFTypeRef {
        self.0
    }
}

impl Drop for Cf {
    fn drop(&mut self) {
        // SAFETY: `new` let in only a non-null object this code owns one
        // reference to, released once, here.
        unsafe { CFRelease(self.0) };
    }
}

/// An IOKit object this code was handed, such as a service or an iterator,
/// released on drop.
pub struct Io(u32);

impl Io {
    /// `None` for 0, which names no object.
    ///
    /// # Safety
    ///
    /// `object` is 0 or an object this code owns one reference to, and
    /// nothing else releases it.
    pub unsafe fn new(object: u32) -> Option<Self> {
        (object != 0).then_some(Self(object))
    }

    pub fn get(&self) -> u32 {
        self.0
    }
}

impl Drop for Io {
    fn drop(&mut self) {
        // SAFETY: `new` let in only a non-zero object this code owns one
        // reference to, released once, here.
        unsafe { IOObjectRelease(self.0) };
    }
}
