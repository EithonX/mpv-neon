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

#[cfg(any(target_os = "linux", test))]
#[derive(Debug, Clone, PartialEq, Eq)]
struct PowerSupplyEntry {
    kind: String,
    scope: Option<String>,
    online: Option<bool>,
    status: Option<String>,
    present: Option<bool>,
    readable: bool,
}

#[cfg(any(target_os = "linux", test))]
fn classify_linux_power(entries: &[PowerSupplyEntry], complete: bool) -> PowerSource {
    let mut uncertain = !complete;
    let mut system_supply = false;
    let mut external = 0;
    let mut offline = 0;
    let mut charging = false;
    let mut discharging = false;
    for entry in entries {
        if entry.scope.as_deref().map(str::trim) == Some("Device") {
            continue;
        }
        if !entry.readable {
            uncertain = true;
            continue;
        }
        match entry.kind.trim() {
            "Mains" | "USB" | "USB_DCP" | "USB_CDP" | "USB_ACA" | "USB_C" | "USB_PD"
            | "USB_PD_DRP" | "BrickID" | "Wireless" => {
                system_supply = true;
                external += 1;
                match entry.online {
                    Some(true) => return PowerSource::Ac,
                    Some(false) => offline += 1,
                    None => uncertain = true,
                }
            }
            "Battery" | "UPS" => {
                if entry.present == Some(false) {
                    continue;
                }
                system_supply = true;
                match entry.status.as_deref().map(str::trim) {
                    Some("Discharging") => discharging = true,
                    Some("Charging") => charging = true,
                    _ => {}
                }
            }
            _ => uncertain = true,
        }
    }
    if discharging || (external > 0 && external == offline && !uncertain) {
        PowerSource::Battery
    } else if charging || (!system_supply && !uncertain) {
        PowerSource::Ac
    } else {
        PowerSource::Unknown
    }
}

#[cfg(target_os = "linux")]
fn linux_power_source_at(dir: &std::path::Path) -> PowerSource {
    use std::io::ErrorKind;

    fn read(path: &std::path::Path, field: &str) -> Result<Option<String>, ()> {
        match std::fs::read_to_string(path.join(field)) {
            Ok(value) => Ok(Some(value.trim().to_owned())),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(_) => Err(()),
        }
    }

    let Ok(entries) = std::fs::read_dir(dir) else {
        return PowerSource::Unknown;
    };
    let mut complete = true;
    let mut supplies = Vec::new();
    for entry in entries {
        let Ok(entry) = entry else {
            complete = false;
            continue;
        };
        let path = entry.path();
        let scope = read(&path, "scope");
        let kind = read(&path, "type");
        let readable = scope.as_ref().is_ok_and(|scope| {
            scope
                .as_deref()
                .is_none_or(|scope| matches!(scope, "System" | "Device" | "Unknown"))
        }) && kind.as_ref().is_ok_and(Option::is_some);
        let present = match read(&path, "present") {
            Ok(None) => Some(true),
            Ok(Some(value)) if value == "0" => Some(false),
            Ok(Some(value)) if value == "1" => Some(true),
            _ => None,
        };
        let online = match read(&path, "online").ok().flatten().as_deref() {
            Some("0") => Some(false),
            Some("1" | "2") => Some(true),
            _ => None,
        };
        supplies.push(PowerSupplyEntry {
            kind: kind.ok().flatten().unwrap_or_default(),
            scope: scope.ok().flatten(),
            online,
            status: read(&path, "status").ok().flatten(),
            present,
            readable,
        });
    }
    classify_linux_power(&supplies, complete)
}

#[cfg(target_os = "linux")]
fn linux_power_source() -> PowerSource {
    linux_power_source_at(std::path::Path::new("/sys/class/power_supply"))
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
pub fn run_command_timeout(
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

#[cfg(test)]
mod tests {
    use super::*;

    fn classify(entries: &[PowerSupplyEntry]) -> PowerSource {
        classify_linux_power(entries, true)
    }

    fn entry(kind: &str, online: Option<bool>, status: Option<&str>) -> PowerSupplyEntry {
        PowerSupplyEntry {
            kind: kind.to_string(),
            scope: None,
            online,
            status: status.map(str::to_string),
            present: Some(true),
            readable: true,
        }
    }

    #[test]
    fn linux_power_without_mains_uses_battery_status() {
        assert_eq!(classify(&[]), PowerSource::Ac);
        assert_eq!(
            classify(&[entry("Battery", None, Some("Discharging"))]),
            PowerSource::Battery
        );
        assert_eq!(
            classify(&[entry("Battery", None, Some("Charging"))]),
            PowerSource::Ac
        );
        assert_eq!(
            classify(&[entry("Battery", None, Some("Unknown"))]),
            PowerSource::Unknown
        );
        assert_eq!(
            classify(&[
                entry("Mains", Some(false), None),
                entry("Battery", None, Some("Charging")),
            ]),
            PowerSource::Battery
        );
        assert_eq!(
            classify(&[entry("Mains", Some(true), None)]),
            PowerSource::Ac
        );
        assert_eq!(classify(&[entry("USB", Some(true), None)]), PowerSource::Ac);
    }

    #[test]
    fn linux_power_does_not_infer_ac_from_unreadable_status_or_first_battery() {
        assert_eq!(
            classify(&[entry("Battery", None, None)]),
            PowerSource::Unknown
        );
        assert_eq!(
            classify(&[entry("Mains", None, None)]),
            PowerSource::Unknown
        );
        assert_eq!(
            classify(&[
                entry("Mains", Some(false), None),
                entry("Battery", None, None)
            ]),
            PowerSource::Battery
        );
        let full = entry("Battery", None, Some("Full"));
        let draining = entry("Battery", None, Some("Discharging"));
        assert_eq!(
            classify(&[full.clone(), draining.clone()]),
            PowerSource::Battery
        );
        assert_eq!(classify(&[draining, full]), PowerSource::Battery);
        assert_eq!(
            classify(&[
                entry("Mains", Some(false), None),
                entry("USB_PD", Some(true), None)
            ]),
            PowerSource::Ac
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn sysfs_scope_programmable_online_and_missing_reads_are_distinct() {
        let dir = std::env::temp_dir().join(format!("neon-power-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(linux_power_source_at(&dir), PowerSource::Unknown);
        std::fs::create_dir(&dir).unwrap();
        assert_eq!(linux_power_source_at(&dir), PowerSource::Ac);
        let supply = |name: &str, fields: &[(&str, &str)]| {
            let path = dir.join(name);
            std::fs::create_dir(&path).unwrap();
            for &(field, value) in fields {
                std::fs::write(path.join(field), value).unwrap();
            }
            path
        };
        supply(
            "peripheral",
            &[
                ("type", "Battery"),
                ("scope", "Device"),
                ("status", "Discharging"),
            ],
        );
        assert_eq!(linux_power_source_at(&dir), PowerSource::Ac);
        let battery = supply(
            "BAT0",
            &[
                ("type", "Battery"),
                ("present", "1"),
                ("status", "Discharging"),
            ],
        );
        let usb = supply(
            "ucsi",
            &[("type", "USB_PD"), ("scope", "System"), ("online", "2")],
        );
        assert_eq!(linux_power_source_at(&dir), PowerSource::Ac);
        std::fs::write(usb.join("online"), "0").unwrap();
        assert_eq!(linux_power_source_at(&dir), PowerSource::Battery);
        std::fs::remove_dir_all(&usb).unwrap();
        std::fs::remove_file(battery.join("status")).unwrap();
        assert_eq!(linux_power_source_at(&dir), PowerSource::Unknown);
        std::fs::write(battery.join("present"), "0").unwrap();
        assert_eq!(linux_power_source_at(&dir), PowerSource::Ac);
        let broken = supply("broken", &[]);
        std::fs::create_dir(broken.join("type")).unwrap();
        assert_eq!(linux_power_source_at(&dir), PowerSource::Unknown);
        std::fs::remove_dir_all(dir).unwrap();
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
}
