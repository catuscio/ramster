use std::ffi::{CStr, c_char, c_void};
use std::ptr;

use crate::model::Bytes;

type CFTypeRef = *const c_void;
type IoObject = u32;

const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
const K_CF_NUMBER_SINT64_TYPE: isize = 4;

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOServiceMatching(name: *const c_char) -> CFTypeRef;
    fn IOServiceGetMatchingServices(
        main_port: u32,
        matching: CFTypeRef,
        iter: *mut IoObject,
    ) -> i32;
    fn IOIteratorNext(iter: IoObject) -> IoObject;
    fn IOObjectRelease(object: IoObject) -> i32;
    fn IORegistryEntryCreateCFProperty(
        entry: IoObject,
        key: CFTypeRef,
        alloc: CFTypeRef,
        options: u32,
    ) -> CFTypeRef;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFStringCreateWithCString(alloc: CFTypeRef, text: *const c_char, encoding: u32)
    -> CFTypeRef;
    fn CFGetTypeID(object: CFTypeRef) -> usize;
    fn CFDictionaryGetTypeID() -> usize;
    fn CFDictionaryGetValue(dict: CFTypeRef, key: CFTypeRef) -> CFTypeRef;
    fn CFNumberGetTypeID() -> usize;
    fn CFNumberGetValue(number: CFTypeRef, kind: isize, out: *mut c_void) -> u8;
    fn CFRelease(object: CFTypeRef);
}

/// A CoreFoundation object this code created or copied, released on drop.
struct Owned(CFTypeRef);

impl Owned {
    fn string(text: &CStr) -> Option<Self> {
        let s = unsafe {
            CFStringCreateWithCString(ptr::null(), text.as_ptr(), K_CF_STRING_ENCODING_UTF8)
        };
        (!s.is_null()).then_some(Self(s))
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        unsafe { CFRelease(self.0) };
    }
}

/// Sum of "Alloc system memory" across IOAccelerator services, as `ioreg -c IOAccelerator` shows it.
pub fn alloc_system_memory() -> Option<Bytes> {
    let stats_key = Owned::string(c"PerformanceStatistics")?;
    let alloc_key = Owned::string(c"Alloc system memory")?;
    let mut iter: IoObject = 0;
    let kr = unsafe {
        IOServiceGetMatchingServices(0, IOServiceMatching(c"IOAccelerator".as_ptr()), &mut iter)
    };
    if kr != 0 {
        return None;
    }
    let mut total = None;
    loop {
        let entry = unsafe { IOIteratorNext(iter) };
        if entry == 0 {
            break;
        }
        if let Some(n) = entry_alloc(entry, &stats_key, &alloc_key) {
            total = Some(total.unwrap_or(0) + n);
        }
        unsafe { IOObjectRelease(entry) };
    }
    unsafe { IOObjectRelease(iter) };
    total.map(Bytes)
}

fn entry_alloc(entry: IoObject, stats_key: &Owned, alloc_key: &Owned) -> Option<u64> {
    let stats = unsafe { IORegistryEntryCreateCFProperty(entry, stats_key.0, ptr::null(), 0) };
    if stats.is_null() {
        return None;
    }
    let stats = Owned(stats);
    unsafe {
        if CFGetTypeID(stats.0) != CFDictionaryGetTypeID() {
            return None;
        }
        let number = CFDictionaryGetValue(stats.0, alloc_key.0);
        if number.is_null() || CFGetTypeID(number) != CFNumberGetTypeID() {
            return None;
        }
        let mut value: i64 = 0;
        let ok = CFNumberGetValue(number, K_CF_NUMBER_SINT64_TYPE, (&raw mut value).cast());
        (ok != 0).then_some(value as u64)
    }
}
