use std::ffi::c_char;
use std::mem::{offset_of, size_of};
use std::{ptr, slice};

use libc::{kern_return_t, mach_port_t};

use crate::model::Zone;

use super::{c_text, task_self};

/// `mach_zone_name_t` from `<mach_debug/zone_info.h>`.
#[repr(C)]
struct ZoneName {
    name: [c_char; 80],
}

/// `mach_zone_info_t`: `mzi_count` is the number of elements in use.
#[repr(C)]
struct ZoneInfo {
    count: u64,
    _cur_size: u64,
    _max_size: u64,
    elem_size: u64,
    _rest: [u64; 4],
}

const _: () = assert!(size_of::<ZoneName>() == 80);
const _: () = assert!(size_of::<ZoneInfo>() == 64);
const _: () = assert!(offset_of!(ZoneInfo, elem_size) == 24);

unsafe extern "C" {
    fn mach_zone_info(
        host: mach_port_t,
        names: *mut *mut ZoneName,
        names_count: *mut u32,
        info: *mut *mut ZoneInfo,
        info_count: *mut u32,
    ) -> kern_return_t;
}

pub fn read(host: mach_port_t) -> Vec<Zone> {
    let (mut names, mut names_count) = (ptr::null_mut(), 0);
    let (mut info, mut info_count) = (ptr::null_mut(), 0);
    // SAFETY: `host` is a host port; each pair of places gets an array the
    // kernel allocates in this task and the array's length.
    let kr = unsafe {
        mach_zone_info(
            host,
            &mut names,
            &mut names_count,
            &mut info,
            &mut info_count,
        )
    };
    if kr != libc::KERN_SUCCESS {
        return Vec::new();
    }
    let zones = if names.is_null() || info.is_null() {
        Vec::new()
    } else {
        // SAFETY: on success the kernel left `names_count` names at `names`,
        // checked not null, mapped until `release` below.
        let names = unsafe { slice::from_raw_parts(names, names_count as usize) };
        // SAFETY: the same holds for `info_count` infos at `info`.
        let info = unsafe { slice::from_raw_parts(info, info_count as usize) };
        names
            .iter()
            .zip(info)
            .map(|(n, i)| Zone {
                name: c_text(&n.name),
                elem_size: i.elem_size,
                in_use: i.count,
            })
            .collect()
    };
    release(names, names_count);
    release(info, info_count);
    zones
}

/// Gives back an array of `count` values the kernel allocated in this task;
/// a null one was never allocated.
fn release<T>(array: *mut T, count: u32) {
    if array.is_null() {
        return;
    }
    // SAFETY: `array` starts `count` values the kernel mapped into this task,
    // unmapped once, here, after the slices over them are gone.
    unsafe { libc::vm_deallocate(task_self(), array as usize, count as usize * size_of::<T>()) };
}
