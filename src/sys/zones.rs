use std::ffi::c_char;
use std::mem::size_of;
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
    let zones = unsafe {
        let names = slice::from_raw_parts(names, names_count as usize);
        let info = slice::from_raw_parts(info, info_count as usize);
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
    unsafe {
        let task = task_self();
        libc::vm_deallocate(
            task,
            names as usize,
            names_count as usize * size_of::<ZoneName>(),
        );
        libc::vm_deallocate(
            task,
            info as usize,
            info_count as usize * size_of::<ZoneInfo>(),
        );
    }
    zones
}
