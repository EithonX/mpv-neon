pub use crate::power_source::probe_power_source;
#[cfg(target_os = "macos")]
use crate::power_source::run_command_timeout;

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
        macos_total_ram_mib()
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
    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    {
        None
    }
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

#[cfg(target_os = "macos")]
fn macos_total_ram_mib() -> u64 {
    let Some(text) = run_command_timeout(
        "sysctl",
        &["-n", "hw.memsize"],
        std::time::Duration::from_secs(2),
    ) else {
        return 8192;
    };
    text.trim()
        .parse::<u64>()
        .map_or(8192, |b| (b / (1024 * 1024)).max(1024))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probes_return_sensible_values() {
        let ram = probe_total_ram_mib();
        assert!(ram >= 512);
        let _ = probe_power_source();
    }
}
