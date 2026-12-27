pub use crate::power_source::probe_power_source;

pub fn probe_total_ram_mib() -> u64 {
    #[cfg(target_os = "windows")]
    {
        win_memory_mib().0
    }
    #[cfg(target_os = "linux")]
    {
        linux_total_ram_mib()
    }
    #[cfg(target_os = "macos")]
    {
        crate::power_source::macos_total_ram_mib().unwrap_or(8192)
    }
    #[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
    {
        8192
    }
}

#[cfg(target_os = "windows")]
fn win_memory_mib() -> (u64, Option<u64>) {
    #[repr(C)]
    struct MemoryStatusEx {
        dw_length: u32,
        dw_memory_load: u32,
        ull_total_phys: u64,
        ull_avail_phys: u64,
        ull_total_page_file: u64,
        ull_avail_page_file: u64,
        ull_total_virtual: u64,
        ull_avail_virtual: u64,
        ull_avail_extended_virtual: u64,
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GlobalMemoryStatusEx(lp_buffer: *mut MemoryStatusEx) -> i32;
    }
    let mut mem = MemoryStatusEx {
        dw_length: core::mem::size_of::<MemoryStatusEx>() as u32,
        dw_memory_load: 0,
        ull_total_phys: 0,
        ull_avail_phys: 0,
        ull_total_page_file: 0,
        ull_avail_page_file: 0,
        ull_total_virtual: 0,
        ull_avail_virtual: 0,
        ull_avail_extended_virtual: 0,
    };
    // SAFETY: mem is a fully initialized repr(C) MEMORYSTATUSEX with dw_length set, as Win32 requires.
    let ok = unsafe { GlobalMemoryStatusEx(&mut mem) };
    if ok != 0 && mem.ull_total_phys > 0 {
        (mem.ull_total_phys >> 20, Some(mem.ull_avail_phys >> 20))
    } else {
        (8192, None)
    }
}

pub fn available_mib() -> Option<u64> {
    #[cfg(target_os = "windows")]
    {
        win_memory_mib().1
    }
    #[cfg(target_os = "linux")]
    {
        std::fs::read_to_string("/proc/meminfo")
            .ok()?
            .lines()
            .find_map(|line| {
                line.strip_prefix("MemAvailable:")?
                    .split_whitespace()
                    .next()?
                    .parse::<u64>()
                    .ok()
                    .map(|kb| kb / 1024)
            })
    }
    #[cfg(target_os = "macos")]
    {
        macos_available_mib()
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    {
        None
    }
}

#[cfg(any(target_os = "macos", test))]
fn available_mib_from_pages(
    free: u32,
    inactive: u32,
    page_size: u64,
    total_mib: u64,
) -> Option<u64> {
    if !page_size.is_power_of_two() || !(4096..=65536).contains(&page_size) || total_mib == 0 {
        return None;
    }
    // XNU includes speculative pages in free_count. Inactive pages are a reclaimable
    // estimate; CacheController uses only a small fraction of the result.
    let mib = (u64::from(free) + u64::from(inactive)).checked_mul(page_size)? >> 20;
    (mib <= total_mib).then_some(mib)
}

#[cfg(target_os = "macos")]
fn macos_available_mib() -> Option<u64> {
    unsafe extern "C" {
        fn host_page_size(
            host: libc::host_t,
            page_size: *mut libc::vm_size_t,
        ) -> libc::kern_return_t;
        fn mach_port_deallocate(
            task: libc::mach_port_t,
            name: libc::mach_port_t,
        ) -> libc::kern_return_t;
    }
    let total_mib = crate::power_source::macos_total_ram_mib()?;
    // SAFETY: mach_host_self returns a send right owned by this task.
    #[allow(deprecated)]
    let host = unsafe { libc::mach_host_self() };
    if host == 0 {
        return None;
    }
    // SAFETY: vm_statistics64 consists of integer counters; all-zero bits are valid.
    let mut stats: libc::vm_statistics64 = unsafe { std::mem::zeroed() };
    let mut count = libc::HOST_VM_INFO64_COUNT;
    let mut page_size = 0;
    // SAFETY: both output buffers and the host send right remain valid throughout the calls.
    let (page_status, vm_status) = unsafe {
        (
            host_page_size(host, &mut page_size),
            libc::host_statistics64(
                host,
                libc::HOST_VM_INFO64,
                (&mut stats as *mut libc::vm_statistics64).cast(),
                &mut count,
            ),
        )
    };
    // SAFETY: release exactly the send right obtained above, in the current task.
    // libc exposes its deprecated Mach accessor; using it avoids another dependency.
    #[allow(deprecated)]
    let release_status = unsafe { mach_port_deallocate(libc::mach_task_self(), host) };
    let minimum_count = (std::mem::offset_of!(libc::vm_statistics64, inactive_count)
        + std::mem::size_of::<libc::natural_t>())
        / std::mem::size_of::<libc::integer_t>();
    if page_status != libc::KERN_SUCCESS
        || vm_status != libc::KERN_SUCCESS
        || release_status != libc::KERN_SUCCESS
        || count < minimum_count as u32
    {
        return None;
    }
    available_mib_from_pages(
        stats.free_count,
        stats.inactive_count,
        page_size as u64,
        total_mib,
    )
}

#[cfg(target_os = "linux")]
fn linux_total_ram_mib() -> u64 {
    let Ok(text) = std::fs::read_to_string("/proc/meminfo") else {
        return 8192;
    };
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("MemTotal:")
            && let Some(kb_str) = rest.split_whitespace().next()
            && let Ok(kb) = kb_str.parse::<u64>()
        {
            return (kb / 1024).max(1024);
        }
    }
    8192
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn macos_memory_estimate_counts_free_and_inactive_pages_once() {
        assert_eq!(available_mib_from_pages(1024, 2048, 4096, 8192), Some(12));
        assert_eq!(available_mib_from_pages(1024, 2048, 16384, 8192), Some(48));
        assert_eq!(available_mib_from_pages(0, 0, 16384, 8192), Some(0));
        assert_eq!(available_mib_from_pages(100, 100, 0, 8192), None);
        assert_eq!(
            available_mib_from_pages(u32::MAX, u32::MAX, 16384, 8192),
            None
        );
    }

    #[test]
    fn probes_return_sensible_values() {
        let ram = probe_total_ram_mib();
        assert!(ram >= 512);
        let _ = probe_power_source();
    }
}
