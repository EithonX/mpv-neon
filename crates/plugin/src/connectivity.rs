#[cfg(windows)]
fn probe() -> Option<windows_sys::Win32::Networking::WinSock::NL_NETWORK_CONNECTIVITY_HINT> {
    use windows_sys::Win32::Foundation::FreeLibrary;
    use windows_sys::Win32::Networking::WinSock::NL_NETWORK_CONNECTIVITY_HINT;
    use windows_sys::Win32::System::LibraryLoader::{
        GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
    };
    type Probe = unsafe extern "system" fn(*mut NL_NETWORK_CONNECTIVITY_HINT) -> u32;

    // Resolve the optional API on demand so pre-2004 Windows can load the plugin.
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
    let mut info = NL_NETWORK_CONNECTIVITY_HINT::default();
    // SAFETY: the system export has the documented Probe ABI. The module stays loaded through the call.
    let success = unsafe {
        let result = GetProcAddress(dll, c"GetNetworkConnectivityHint".as_ptr().cast())
            .is_some_and(|address| {
                let probe: Probe = std::mem::transmute(address);
                probe(&mut info) == 0
            });
        FreeLibrary(dll);
        result
    };
    success.then_some(info)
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
