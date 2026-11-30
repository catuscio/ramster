use std::ffi::{c_char, c_void};
use std::ptr;

use crate::model::Bytes;

use super::owned::{CFTypeRef, Cf, Io};

const K_CF_NUMBER_SINT64_TYPE: isize = 4;

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOServiceMatching(name: *const c_char) -> CFTypeRef;
    fn IOServiceGetMatchingServices(main_port: u32, matching: CFTypeRef, iter: *mut u32) -> i32;
    fn IOIteratorNext(iter: u32) -> u32;
    fn IORegistryEntryCreateCFProperty(
        entry: u32,
        key: CFTypeRef,
        alloc: CFTypeRef,
        options: u32,
    ) -> CFTypeRef;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFGetTypeID(object: CFTypeRef) -> usize;
    fn CFDictionaryGetTypeID() -> usize;
    fn CFDictionaryGetValue(dict: CFTypeRef, key: CFTypeRef) -> CFTypeRef;
    fn CFNumberGetTypeID() -> usize;
    fn CFNumberGetValue(number: CFTypeRef, kind: isize, out: *mut c_void) -> u8;
}

/// Sum of "Alloc system memory" across IOAccelerator services, as `ioreg -c IOAccelerator` shows it.
pub fn alloc_system_memory() -> Option<Bytes> {
    let stats_key = Cf::string(c"PerformanceStatistics")?;
    let alloc_key = Cf::string(c"Alloc system memory")?;
    let mut iter = 0;
    // SAFETY: the class name is NUL-terminated; the matching dictionary
    // `IOServiceMatching` returns is consumed by the call, null or not, and
    // `iter` is a place for the iterator. Port 0 is the default main port.
    let kr = unsafe {
        IOServiceGetMatchingServices(0, IOServiceMatching(c"IOAccelerator".as_ptr()), &mut iter)
    };
    if kr != 0 {
        return None;
    }
    // SAFETY: on success the call hands this code the iterator to release.
    let iter = unsafe { Io::new(iter) }?;
    let mut total = None;
    // SAFETY: `iter` is a live iterator; each object it hands over is this
    // code's to release, and 0 ends it.
    while let Some(entry) = unsafe { Io::new(IOIteratorNext(iter.get())) } {
        if let Some(n) = entry_alloc(&entry, &stats_key, &alloc_key) {
            total = Some(total.unwrap_or(0) + n);
        }
    }
    total.map(Bytes)
}

fn entry_alloc(entry: &Io, stats_key: &Cf, alloc_key: &Cf) -> Option<u64> {
    // SAFETY: `entry` is a live registry entry and `stats_key` a live
    // CFString; the result is a copy this code owns, or null.
    let stats = unsafe {
        Cf::new(IORegistryEntryCreateCFProperty(
            entry.get(),
            stats_key.get(),
            ptr::null(),
            0,
        ))
    }?;
    // SAFETY: `stats` is a live CF object; both calls only read.
    let is_dict = unsafe { CFGetTypeID(stats.get()) == CFDictionaryGetTypeID() };
    if !is_dict {
        return None;
    }
    // SAFETY: `stats` is a CFDictionary, checked just above, and `alloc_key`
    // a live CFString; the value is borrowed from the dictionary.
    let number = unsafe { CFDictionaryGetValue(stats.get(), alloc_key.get()) };
    // SAFETY: `number` is a live, non-null CF object, checked first.
    if number.is_null() || unsafe { CFGetTypeID(number) != CFNumberGetTypeID() } {
        return None;
    }
    let mut value: i64 = 0;
    // SAFETY: `number` is a CFNumber, checked just above, and `value` is the
    // 8 bytes that `kCFNumberSInt64Type` writes.
    let ok = unsafe { CFNumberGetValue(number, K_CF_NUMBER_SINT64_TYPE, (&raw mut value).cast()) };
    (ok != 0).then_some(value as u64)
}
