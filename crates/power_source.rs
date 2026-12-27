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
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MacPowerEvidence {
    Ac,
    Battery,
    Offline,
    Unknown,
}

#[cfg(any(target_os = "macos", test))]
fn macos_power_evidence(present: Option<bool>, state: Option<&str>) -> MacPowerEvidence {
    match (present, state) {
        (Some(false), _) | (Some(true), Some("Off Line")) => MacPowerEvidence::Offline,
        (Some(true), Some("AC Power")) => MacPowerEvidence::Ac,
        (Some(true), Some("Battery Power")) => MacPowerEvidence::Battery,
        _ => MacPowerEvidence::Unknown,
    }
}

#[cfg(any(target_os = "macos", test))]
fn classify_macos_power(provider: Option<&str>, states: &[MacPowerEvidence]) -> PowerSource {
    match provider {
        Some("Battery Power" | "UPS Power") => PowerSource::Battery,
        Some("AC Power")
            if states.contains(&MacPowerEvidence::Ac)
                && states.iter().all(|state| {
                    matches!(state, MacPowerEvidence::Ac | MacPowerEvidence::Offline)
                }) =>
        {
            PowerSource::Ac
        }
        _ => PowerSource::Unknown,
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use super::{MacPowerEvidence, PowerSource, classify_macos_power, macos_power_evidence};
    use std::ffi::{CStr, c_char, c_void};

    type CfRef = *const c_void;
    const UTF8: u32 = 0x0800_0100;

    #[link(name = "IOKit", kind = "framework")]
    unsafe extern "C" {
        fn IOPSCopyPowerSourcesInfo() -> CfRef;
        fn IOPSCopyPowerSourcesList(snapshot: CfRef) -> CfRef;
        fn IOPSGetPowerSourceDescription(snapshot: CfRef, source: CfRef) -> CfRef;
        fn IOPSGetProvidingPowerSourceType(snapshot: CfRef) -> CfRef;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFRelease(value: CfRef);
        fn CFGetTypeID(value: CfRef) -> usize;
        fn CFStringGetTypeID() -> usize;
        fn CFBooleanGetTypeID() -> usize;
        fn CFArrayGetTypeID() -> usize;
        fn CFDictionaryGetTypeID() -> usize;
        fn CFStringCreateWithCString(
            allocator: CfRef,
            string: *const c_char,
            encoding: u32,
        ) -> CfRef;
        fn CFStringGetCString(value: CfRef, buffer: *mut c_char, size: isize, encoding: u32) -> u8;
        fn CFBooleanGetValue(value: CfRef) -> u8;
        fn CFArrayGetCount(array: CfRef) -> isize;
        fn CFArrayGetValueAtIndex(array: CfRef, index: isize) -> CfRef;
        fn CFDictionaryGetValue(dictionary: CfRef, key: CfRef) -> CfRef;
    }

    struct OwnedCf(CfRef);

    impl OwnedCf {
        fn from_copy(value: CfRef) -> Option<Self> {
            (!value.is_null()).then(|| Self(value))
        }

        fn key(name: &CStr) -> Option<Self> {
            // SAFETY: name is NUL terminated and lives until the copying call returns.
            Self::from_copy(unsafe {
                CFStringCreateWithCString(std::ptr::null(), name.as_ptr(), UTF8)
            })
        }
    }

    impl Drop for OwnedCf {
        fn drop(&mut self) {
            // SAFETY: only non-null Copy/Create results are owned.
            unsafe { CFRelease(self.0) }
        }
    }

    fn string_value(value: CfRef) -> Option<String> {
        if value.is_null() {
            return None;
        }
        let mut buffer = [0_u8; 64];
        // SAFETY: value belongs to a live snapshot or dictionary. Type and buffer
        // bounds are checked before interpreting the NUL-terminated result.
        let ok = unsafe {
            CFGetTypeID(value) == CFStringGetTypeID()
                && CFStringGetCString(
                    value,
                    buffer.as_mut_ptr().cast(),
                    buffer.len() as isize,
                    UTF8,
                ) != 0
        };
        if !ok {
            return None;
        }
        let end = buffer.iter().position(|byte| *byte == 0)?;
        std::str::from_utf8(&buffer[..end]).ok().map(str::to_owned)
    }

    fn boolean_value(value: CfRef) -> Option<bool> {
        if value.is_null() {
            return None;
        }
        // SAFETY: value is borrowed from the live dictionary.
        unsafe {
            (CFGetTypeID(value) == CFBooleanGetTypeID()).then(|| CFBooleanGetValue(value) != 0)
        }
    }

    fn source_evidence(
        snapshot: CfRef,
        source: CfRef,
        present_key: CfRef,
        state_key: CfRef,
    ) -> MacPowerEvidence {
        if source.is_null() {
            return MacPowerEvidence::Unknown;
        }
        // SAFETY: snapshot and source are live, source was returned by its list.
        // The dictionary and its Get results are borrowed and must not be released.
        unsafe {
            let dictionary = IOPSGetPowerSourceDescription(snapshot, source);
            if dictionary.is_null() || CFGetTypeID(dictionary) != CFDictionaryGetTypeID() {
                return MacPowerEvidence::Unknown;
            }
            let present = boolean_value(CFDictionaryGetValue(dictionary, present_key));
            let state = string_value(CFDictionaryGetValue(dictionary, state_key));
            macos_power_evidence(present, state.as_deref())
        }
    }

    pub(super) fn power_source() -> PowerSource {
        // SAFETY: Copy APIs return owned references or null; Get APIs borrow.
        let Some(snapshot) = OwnedCf::from_copy(unsafe { IOPSCopyPowerSourcesInfo() }) else {
            return PowerSource::Unknown;
        };
        let provider = string_value(unsafe { IOPSGetProvidingPowerSourceType(snapshot.0) });
        if provider.as_deref() != Some("AC Power") {
            return classify_macos_power(provider.as_deref(), &[]);
        }
        // Apple's implementation can return AC after a notification error and
        // an empty snapshot after an IPC failure. Require independent AC evidence.
        let Some(list) = OwnedCf::from_copy(unsafe { IOPSCopyPowerSourcesList(snapshot.0) }) else {
            return PowerSource::Unknown;
        };
        let (Some(present_key), Some(state_key)) = (
            OwnedCf::key(c"Is Present"),
            OwnedCf::key(c"Power Source State"),
        ) else {
            return PowerSource::Unknown;
        };
        let count = unsafe {
            if CFGetTypeID(list.0) != CFArrayGetTypeID() {
                return PowerSource::Unknown;
            }
            CFArrayGetCount(list.0)
        };
        if !(1..=128).contains(&count) {
            return PowerSource::Unknown;
        }
        let states: Vec<_> = (0..count)
            .map(|index| {
                // SAFETY: index is within the live immutable array's count.
                let source = unsafe { CFArrayGetValueAtIndex(list.0, index) };
                source_evidence(snapshot.0, source, present_key.0, state_key.0)
            })
            .collect();
        classify_macos_power(provider.as_deref(), &states)
    }
}

#[cfg(target_os = "macos")]
fn macos_power_source() -> PowerSource {
    macos::power_source()
}

#[cfg(any(target_os = "macos", test))]
fn ram_mib_from_sysctl(status: i32, size: usize, bytes: u64) -> Option<u64> {
    (status == 0 && size == std::mem::size_of::<u64>() && bytes > 0)
        .then(|| (bytes >> 20).max(1024))
}

#[cfg(target_os = "macos")]
pub fn macos_total_ram_mib() -> Option<u64> {
    let mut bytes = 0_u64;
    let mut size = std::mem::size_of_val(&bytes);
    // SAFETY: hw.memsize is a read-only uint64_t sysctl. The buffer and its size
    // are initialized, valid and exclusively borrowed until the syscall returns.
    let status = unsafe {
        libc::sysctlbyname(
            c"hw.memsize".as_ptr(),
            (&mut bytes as *mut u64).cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    ram_mib_from_sysctl(status, size, bytes)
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
    fn macos_power_requires_corroborated_ac_and_treats_ups_as_limited() {
        use MacPowerEvidence::*;
        assert_eq!(
            classify_macos_power(Some("Battery Power"), &[]),
            PowerSource::Battery
        );
        assert_eq!(
            classify_macos_power(Some("UPS Power"), &[Ac]),
            PowerSource::Battery
        );
        assert_eq!(
            classify_macos_power(Some("AC Power"), &[Ac]),
            PowerSource::Ac
        );
        assert_eq!(
            classify_macos_power(Some("AC Power"), &[Ac, Offline]),
            PowerSource::Ac
        );
        for states in [
            vec![],
            vec![Offline],
            vec![Unknown],
            vec![Ac, Unknown],
            vec![Ac, Battery],
        ] {
            assert_eq!(
                classify_macos_power(Some("AC Power"), &states),
                PowerSource::Unknown
            );
        }
        assert_eq!(classify_macos_power(None, &[Ac]), PowerSource::Unknown);
        assert_eq!(
            classify_macos_power(Some("unknown"), &[Ac]),
            PowerSource::Unknown
        );
        assert_eq!(
            macos_power_evidence(Some(true), Some("Battery Power")),
            Battery
        );
        assert_eq!(macos_power_evidence(Some(true), Some("AC Power")), Ac);
        assert_eq!(macos_power_evidence(Some(false), Some("AC Power")), Offline);
        assert_eq!(macos_power_evidence(Some(true), Some("Off Line")), Offline);
        assert_eq!(macos_power_evidence(None, Some("AC Power")), Unknown);
        assert_eq!(macos_power_evidence(Some(true), None), Unknown);
    }

    #[test]
    fn macos_ram_requires_success_exact_size_and_positive_value() {
        assert_eq!(
            ram_mib_from_sysctl(0, 8, 16 * 1024 * 1024 * 1024),
            Some(16384)
        );
        assert_eq!(ram_mib_from_sysctl(-1, 8, 16 * 1024 * 1024 * 1024), None);
        assert_eq!(ram_mib_from_sysctl(0, 4, 16 * 1024 * 1024 * 1024), None);
        assert_eq!(ram_mib_from_sysctl(0, 8, 0), None);
    }
}
