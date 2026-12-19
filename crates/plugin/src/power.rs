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
    // SAFETY: status is a fully initialized repr(C) SYSTEM_POWER_STATUS out-param.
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

#[cfg(any(target_os = "linux", test))]
#[derive(Debug, Clone, PartialEq, Eq)]
struct PowerSupplyEntry {
    kind: String,
    online: Option<bool>,
    status: Option<String>,
}

#[cfg(any(target_os = "linux", test))]
fn classify_linux_power(entries: &[PowerSupplyEntry]) -> PowerSource {
    let mut saw_mains = false;
    let mut battery_status: Option<&str> = None;
    for entry in entries {
        match entry.kind.trim() {
            "Mains" => {
                saw_mains = true;
                if entry.online == Some(true) {
                    return PowerSource::Ac;
                }
            }
            "Battery" if battery_status.is_none() => {
                battery_status = entry.status.as_deref().map(str::trim);
            }
            _ => {}
        }
    }
    if saw_mains {
        return PowerSource::Battery;
    }
    match battery_status {
        Some("Discharging") => PowerSource::Battery,
        Some("Charging" | "Full" | "Not charging") | None => PowerSource::Ac,
        Some(_) => PowerSource::Unknown,
    }
}

#[cfg(target_os = "linux")]
fn linux_power_source() -> PowerSource {
    let Ok(entries) = std::fs::read_dir("/sys/class/power_supply") else {
        return PowerSource::Unknown;
    };
    let supplies: Vec<PowerSupplyEntry> = entries
        .flatten()
        .map(|entry| {
            let path = entry.path();
            PowerSupplyEntry {
                kind: std::fs::read_to_string(path.join("type")).unwrap_or_default(),
                online: std::fs::read_to_string(path.join("online"))
                    .ok()
                    .map(|v| v.trim() == "1"),
                status: std::fs::read_to_string(path.join("status")).ok(),
            }
        })
        .collect();
    classify_linux_power(&supplies)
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

#[cfg(any(target_os = "macos", test))]
fn parse_pmset_batt(text: &str) -> PowerSource {
    if text.contains("Battery Power") {
        PowerSource::Battery
    } else if text.contains("AC Power") {
        PowerSource::Ac
    } else {
        PowerSource::Unknown
    }
}

#[cfg(target_os = "macos")]
fn run_command_timeout(
    program: &str,
    args: &[&str],
    timeout: std::time::Duration,
) -> Option<String> {
    use std::io::Read;
    use std::process::{Command, Stdio};

    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stdout.read_to_end(&mut buf);
        buf
    });
    let deadline = std::time::Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
            Err(_) => break None,
        }
    };
    let bytes = reader.join().ok()?;
    if status.is_some_and(|s| s.success()) {
        Some(String::from_utf8_lossy(&bytes).into_owned())
    } else {
        None
    }
}

#[cfg(target_os = "macos")]
fn macos_power_source() -> PowerSource {
    match run_command_timeout("pmset", &["-g", "batt"], std::time::Duration::from_secs(2)) {
        Some(text) => parse_pmset_batt(&text),
        None => PowerSource::Unknown,
    }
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

    fn entry(kind: &str, online: Option<bool>, status: Option<&str>) -> PowerSupplyEntry {
        PowerSupplyEntry {
            kind: kind.to_string(),
            online,
            status: status.map(str::to_string),
        }
    }

    #[test]
    fn linux_power_without_mains_uses_battery_status() {
        assert_eq!(classify_linux_power(&[]), PowerSource::Ac);
        assert_eq!(
            classify_linux_power(&[entry("Battery", None, Some("Discharging"))]),
            PowerSource::Battery
        );
        assert_eq!(
            classify_linux_power(&[entry("Battery", None, Some("Charging"))]),
            PowerSource::Ac
        );
        assert_eq!(
            classify_linux_power(&[entry("Battery", None, Some("Unknown"))]),
            PowerSource::Unknown
        );
        assert_eq!(
            classify_linux_power(&[
                entry("Mains", Some(false), None),
                entry("Battery", None, Some("Charging")),
            ]),
            PowerSource::Battery
        );
        assert_eq!(
            classify_linux_power(&[entry("Mains", Some(true), None)]),
            PowerSource::Ac
        );
        assert_eq!(
            classify_linux_power(&[entry("USB", Some(true), None)]),
            PowerSource::Ac
        );
    }

    #[test]
    fn pmset_output_parses_battery_and_ac() {
        assert_eq!(
            parse_pmset_batt("Now drawing from 'Battery Power'"),
            PowerSource::Battery
        );
        assert_eq!(
            parse_pmset_batt("Now drawing from 'AC Power'"),
            PowerSource::Ac
        );
        assert_eq!(parse_pmset_batt(""), PowerSource::Unknown);
    }

    #[test]
    fn probes_return_sensible_values() {
        let ram = probe_total_ram_mib();
        assert!(ram >= 512);
        let _ = probe_power_source();
    }
}
