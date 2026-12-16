use neon_core::governor::PowerSource;

pub fn probe_power_source() -> PowerSource {
    #[cfg(target_os = "windows")]
    {
        win_power_source()
    }
    #[cfg(target_os = "linux")]
    {
        linux_power_source()
    }
    #[cfg(target_os = "macos")]
    {
        macos_power_source()
    }
    #[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
    {
        PowerSource::Unknown
    }
}

pub fn probe_total_ram_mib() -> u64 {
    #[cfg(target_os = "windows")]
    {
        win_total_ram_mib()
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
fn win_power_source() -> PowerSource {
    #[repr(C)]
    struct SystemPowerStatus {
        ac_line_status: u8,
        battery_flag: u8,
        battery_life_percent: u8,
        system_status_flag: u8,
        battery_life_time: u32,
        battery_full_life_time: u32,
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetSystemPowerStatus(lp_system_power_status: *mut SystemPowerStatus) -> i32;
    }
    let mut status = SystemPowerStatus {
        ac_line_status: 255,
        battery_flag: 0,
        battery_life_percent: 255,
        system_status_flag: 0,
        battery_life_time: 0,
        battery_full_life_time: 0,
    };
    let ok = unsafe { GetSystemPowerStatus(&mut status) };
    if ok == 0 {
        return PowerSource::Unknown;
    }
    match status.ac_line_status {
        0 => PowerSource::Battery,
        1 => PowerSource::Ac,
        _ => PowerSource::Unknown,
    }
}

#[cfg(target_os = "windows")]
fn win_total_ram_mib() -> u64 {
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
    let ok = unsafe { GlobalMemoryStatusEx(&mut mem) };
    if ok != 0 && mem.ull_total_phys > 0 {
        mem.ull_total_phys / (1024 * 1024)
    } else {
        8192
    }
}

#[cfg(target_os = "linux")]
fn linux_power_source() -> PowerSource {
    let Ok(entries) = std::fs::read_dir("/sys/class/power_supply") else {
        return PowerSource::Ac;
    };
    let mut saw_mains = false;
    for entry in entries.flatten() {
        let p = entry.path();
        let kind = std::fs::read_to_string(p.join("type")).unwrap_or_default();
        if kind.trim() == "Mains" {
            saw_mains = true;
            if let Ok(online) = std::fs::read_to_string(p.join("online")) {
                if online.trim() == "1" {
                    return PowerSource::Ac;
                }
            }
        }
    }
    if saw_mains {
        PowerSource::Battery
    } else {
        PowerSource::Ac
    }
}

#[cfg(target_os = "linux")]
fn linux_total_ram_mib() -> u64 {
    let Ok(text) = std::fs::read_to_string("/proc/meminfo") else {
        return 8192;
    };
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("MemTotal:") {
            if let Some(kb_str) = rest.split_whitespace().next() {
                if let Ok(kb) = kb_str.parse::<u64>() {
                    return (kb / 1024).max(1024);
                }
            }
        }
    }
    8192
}

#[cfg(target_os = "macos")]
fn macos_power_source() -> PowerSource {
    let Ok(out) = std::process::Command::new("pmset")
        .args(["-g", "batt"])
        .output()
    else {
        return PowerSource::Unknown;
    };
    let text = String::from_utf8_lossy(&out.stdout);
    if text.contains("Battery Power") {
        PowerSource::Battery
    } else if text.contains("AC Power") {
        PowerSource::Ac
    } else {
        PowerSource::Unknown
    }
}

#[cfg(target_os = "macos")]
fn macos_total_ram_mib() -> u64 {
    let Ok(out) = std::process::Command::new("sysctl")
        .args(["-n", "hw.memsize"])
        .output()
    else {
        return 8192;
    };
    let text = String::from_utf8_lossy(&out.stdout);
    text.trim()
        .parse::<u64>()
        .map(|b| (b / (1024 * 1024)).max(1024))
        .unwrap_or(8192)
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
