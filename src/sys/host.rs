use std::mem::MaybeUninit;

use libc::{kern_return_t, mach_port_t, vm_size_t};

use crate::model::{Bytes, Host};

use super::{gpu, sysctl_value};

unsafe extern "C" {
    fn host_page_size(host: mach_port_t, size: *mut vm_size_t) -> kern_return_t;
}

pub fn read(host: mach_port_t) -> Host {
    let page = page_size(host);
    let vm = vm_stats(host);
    let swap: libc::xsw_usage = sysctl_value(c"vm.swapusage");
    let boot: libc::timeval = sysctl_value(c"kern.boottime");
    Host {
        ram: Bytes(sysctl_value(c"hw.memsize")),
        wired: Bytes(vm.wire_count as u64 * page),
        compressed: Bytes(vm.compressor_page_count as u64 * page),
        free: Bytes(vm.free_count as u64 * page),
        swap_used: Bytes(swap.xsu_used),
        swap_total: Bytes(swap.xsu_total),
        boot_time: boot.tv_sec as u64,
        gpu_alloc: gpu::alloc_system_memory(),
    }
}

fn page_size(host: mach_port_t) -> u64 {
    let mut size: vm_size_t = 0;
    // SAFETY: `host` is a host port and `size` a place for the page size.
    let kr = unsafe { host_page_size(host, &mut size) };
    assert!(kr == libc::KERN_SUCCESS, "host_page_size failed: {kr}");
    size as u64
}

fn vm_stats(host: mach_port_t) -> libc::vm_statistics64 {
    let mut out = MaybeUninit::<libc::vm_statistics64>::zeroed();
    let mut count = libc::HOST_VM_INFO64_COUNT;
    // SAFETY: `out` has room for `vm_statistics64`, the `count` integers the
    // call is told of for `HOST_VM_INFO64`.
    let kr = unsafe {
        libc::host_statistics64(
            host,
            libc::HOST_VM_INFO64,
            out.as_mut_ptr().cast(),
            &mut count,
        )
    };
    assert!(kr == libc::KERN_SUCCESS, "host_statistics64 failed: {kr}");
    // SAFETY: `out` started zeroed and holds only integers, so any bytes the
    // kernel left are a valid `vm_statistics64`.
    unsafe { out.assume_init() }
}
