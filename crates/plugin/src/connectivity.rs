#[cfg(windows)]
use windows_sys::Win32::Networking::WinSock::NL_NETWORK_CONNECTIVITY_HINT;

#[cfg(windows)]
type Probe = unsafe extern "system" fn(*mut NL_NETWORK_CONNECTIVITY_HINT) -> u32;

#[cfg(windows)]
static CONNECTIVITY_PROBE: std::sync::OnceLock<Option<Probe>> = std::sync::OnceLock::new();

#[cfg(all(test, windows))]
static RESOLVE_COUNT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

#[cfg(windows)]
fn resolve_probe() -> Option<Probe> {
    use windows_sys::Win32::Foundation::FreeLibrary;
    use windows_sys::Win32::System::LibraryLoader::{
        GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_PIN, GetModuleHandleExW,
        GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
    };

    #[cfg(test)]
    RESOLVE_COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);

    // Resolve the optional export only once; older Windows can still load Neon.
    let dll = unsafe {
        LoadLibraryExW(
            windows_sys::w!("iphlpapi.dll"),
            std::ptr::null_mut(),
            LOAD_LIBRARY_SEARCH_SYSTEM32,
        )
    };
    if dll.is_null() {
        return None;
    }
    // SAFETY: the System32 export uses the documented ABI. Pin its providing
    // system module for host lifetime before releasing our LoadLibrary reference.
    // The cached pointer remains valid even across plugin unload; repeated
    // plugin loads do not retain a fresh loader reference.
    unsafe {
        let result = GetProcAddress(dll, c"GetNetworkConnectivityHint".as_ptr().cast()).and_then(
            |address| {
                let mut pinned = std::ptr::null_mut();
                (GetModuleHandleExW(
                    GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_PIN,
                    address as *const () as *const u16,
                    &mut pinned,
                ) != 0)
                    .then(|| std::mem::transmute::<_, Probe>(address))
            },
        );
        FreeLibrary(dll);
        result
    }
}

#[cfg(windows)]
fn probe() -> Option<NL_NETWORK_CONNECTIVITY_HINT> {
    let probe = (*CONNECTIVITY_PROBE.get_or_init(resolve_probe))?;
    let mut info = NL_NETWORK_CONNECTIVITY_HINT::default();
    // SAFETY: resolution pins the system module; this initialized storage is
    // the output structure required by the export.
    (unsafe { probe(&mut info) } == 0).then_some(info)
}

#[cfg(windows)]
fn is_constrained(
    info: windows_sys::Win32::Networking::WinSock::NL_NETWORK_CONNECTIVITY_HINT,
) -> bool {
    use windows_sys::Win32::Networking::WinSock::{
        NetworkConnectivityCostHintFixed, NetworkConnectivityCostHintVariable,
    };
    info.ApproachingDataLimit != 0
        || info.OverDataLimit != 0
        || info.Roaming != 0
        || info.ConnectivityCost == NetworkConnectivityCostHintFixed
        || info.ConnectivityCost == NetworkConnectivityCostHintVariable
}

#[cfg(windows)]
pub fn constrained() -> bool {
    probe().is_some_and(is_constrained)
}

#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;
    use windows_sys::Win32::Networking::WinSock::{
        NL_NETWORK_CONNECTIVITY_HINT, NetworkConnectivityCostHintFixed,
        NetworkConnectivityCostHintUnrestricted, NetworkConnectivityCostHintVariable,
    };

    #[test]
    fn optional_connectivity_api_is_resolved_once_across_repeated_probes() {
        for _ in 0..4 {
            let _ = probe();
        }
        assert!(CONNECTIVITY_PROBE.get().is_some());
        assert_eq!(RESOLVE_COUNT.load(std::sync::atomic::Ordering::Relaxed), 1);
    }

    #[test]
    fn every_nonzero_win32_boolean_means_constrained() {
        let unrestricted = NL_NETWORK_CONNECTIVITY_HINT {
            ConnectivityCost: NetworkConnectivityCostHintUnrestricted,
            ..Default::default()
        };
        assert!(!is_constrained(unrestricted));
        for flag in 1..=u8::MAX {
            assert!(is_constrained(NL_NETWORK_CONNECTIVITY_HINT {
                ApproachingDataLimit: flag,
                ..unrestricted
            }));
            assert!(is_constrained(NL_NETWORK_CONNECTIVITY_HINT {
                OverDataLimit: flag,
                ..unrestricted
            }));
            assert!(is_constrained(NL_NETWORK_CONNECTIVITY_HINT {
                Roaming: flag,
                ..unrestricted
            }));
        }
        for cost in [
            NetworkConnectivityCostHintFixed,
            NetworkConnectivityCostHintVariable,
        ] {
            assert!(is_constrained(NL_NETWORK_CONNECTIVITY_HINT {
                ConnectivityCost: cost,
                ..unrestricted
            }));
        }
    }
}

#[cfg(not(windows))]
pub fn constrained() -> bool {
    false
}

#[cfg(windows)]
pub fn hint() -> &'static str {
    use windows_sys::Win32::Networking::WinSock::{
        NetworkConnectivityLevelHintInternetAccess, NetworkConnectivityLevelHintNone,
    };
    let Some(info) = probe() else {
        return "unknown";
    };
    if info.ConnectivityLevel == NetworkConnectivityLevelHintNone {
        "down"
    } else if info.ConnectivityLevel == NetworkConnectivityLevelHintInternetAccess {
        "up"
    } else {
        "unknown"
    }
}

#[cfg(target_os = "linux")]
fn route_hint(data: &str) -> &'static str {
    let mut lines = data.lines();
    if !lines
        .next()
        .is_some_and(|header| header.starts_with("Iface") && header.contains("Destination"))
    {
        return "unknown";
    }
    for line in lines {
        let mut fields = line.split_ascii_whitespace();
        let Some(interface) = fields.next() else {
            return "unknown";
        };
        let Some(dest) = fields.next() else {
            return "unknown";
        };
        let Some(flags) = fields.nth(1).and_then(|s| u32::from_str_radix(s, 16).ok()) else {
            return "unknown";
        };
        if interface != "lo"
            && dest == "00000000"
            && flags & 1 != 0
            && fields.nth(3) == Some("00000000")
        {
            return "up";
        }
    }
    "down"
}

#[cfg(target_os = "linux")]
pub fn hint() -> &'static str {
    std::fs::read_to_string("/proc/net/route").map_or("unknown", |routes| route_hint(&routes))
}

#[cfg(not(any(windows, target_os = "linux")))]
pub fn hint() -> &'static str {
    "unknown"
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    #[test]
    fn only_active_default_routes_count() {
        let header = "Iface Destination Gateway Flags RefCnt Use Metric Mask\n";
        assert_eq!(route_hint(""), "unknown");
        assert_eq!(route_hint(header), "down");
        assert_eq!(
            route_hint(&format!(
                "{header}eth0 00000000 00000000 0003 0 0 20 00000000"
            )),
            "up"
        );
        assert_eq!(
            route_hint(&format!(
                "{header}eth0 00000000 00000000 0000 0 0 20 00000000"
            )),
            "down"
        );
        assert_eq!(
            route_hint(&format!(
                "{header}eth0 00000000 00000000 0001 0 0 20 00000080"
            )),
            "down"
        );
    }
}
