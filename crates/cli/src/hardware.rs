use std::process::Command;

use neon_core::config::{HardwareTier, TargetOs};
use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
pub struct HardwareProfile {
    pub os: String,
    pub arch: String,
    pub avx2: bool,
    pub ram_mib: u64,
    pub gpu_name: String,
}

impl HardwareProfile {
    pub fn detect() -> Self {
        let os = match TargetOs::current() {
            TargetOs::Windows => "windows",
            TargetOs::Linux => "linux",
            TargetOs::MacOs => "macos",
        }
        .to_string();

        let arch = std::env::consts::ARCH.to_string();
        let avx2 = detect_avx2();
        let ram_mib = probe_ram_mib();
        let gpu_name = probe_gpu_name();

        Self {
            os,
            arch,
            avx2,
            ram_mib,
            gpu_name,
        }
    }

    pub fn heuristic_tier(&self) -> HardwareTier {
        let gpu = normalize_gpu_name(&self.gpu_name);
        let is_high = gpu.contains("rtx")
            || gpu.contains("rx 6")
            || gpu.contains("rx 7")
            || gpu.contains("rx 8")
            || gpu.contains("rx 9")
            || gpu.contains("arc a7")
            || gpu.contains("arc b5")
            || gpu.contains("apple m1 pro")
            || gpu.contains("apple m1 max")
            || gpu.contains("apple m2 pro")
            || gpu.contains("apple m2 max")
            || gpu.contains("apple m3")
            || gpu.contains("apple m4")
            || gpu.contains("apple m5");

        if is_high && self.ram_mib >= 12 * 1024 {
            return HardwareTier::High;
        }

        let is_balanced = gpu.contains("iris xe")
            || gpu.contains("radeon graphics")
            || gpu.contains("radeon 780m")
            || gpu.contains("radeon 880m")
            || gpu.contains("radeon 890m")
            || gpu.contains("arc 140v")
            || gpu.contains("gtx 16")
            || gpu.contains("gtx 106")
            || gpu.contains("gtx 107")
            || gpu.contains("gtx 108")
            || gpu.contains("apple m1")
            || gpu.contains("apple m2");

        if is_balanced {
            HardwareTier::Balanced
        } else {
            HardwareTier::Lite
        }
    }
}

pub fn normalize_gpu_name(raw: &str) -> String {
    let cleaned = raw
        .to_ascii_lowercase()
        .replace("(r)", "")
        .replace("(tm)", "")
        .replace("(c)", "");
    cleaned.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn detect_avx2() -> bool {
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    {
        std::arch::is_x86_feature_detected!("avx2")
            && std::arch::is_x86_feature_detected!("bmi1")
            && std::arch::is_x86_feature_detected!("bmi2")
            && std::arch::is_x86_feature_detected!("f16c")
            && std::arch::is_x86_feature_detected!("fma")
            && std::arch::is_x86_feature_detected!("lzcnt")
            && std::arch::is_x86_feature_detected!("movbe")
            && std::arch::is_x86_feature_detected!("popcnt")
            && std::arch::is_x86_feature_detected!("sse4.2")
    }
    #[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
    {
        false
    }
}

fn probe_ram_mib() -> u64 {
    #[cfg(target_os = "windows")]
    {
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
        if unsafe { GlobalMemoryStatusEx(&mut mem) } != 0 && mem.ull_total_phys > 0 {
            return mem.ull_total_phys / (1024 * 1024);
        }
        8192
    }
    #[cfg(target_os = "linux")]
    {
        if let Ok(text) = std::fs::read_to_string("/proc/meminfo") {
            for line in text.lines() {
                if let Some(rest) = line.strip_prefix("MemTotal:")
                    && let Some(kb) = rest
                        .split_whitespace()
                        .next()
                        .and_then(|s| s.parse::<u64>().ok())
                {
                    return (kb / 1024).max(1024);
                }
            }
        }
        8192
    }
    #[cfg(target_os = "macos")]
    {
        Command::new("sysctl")
            .args(["-n", "hw.memsize"])
            .output()
            .ok()
            .and_then(|o| {
                String::from_utf8_lossy(&o.stdout)
                    .trim()
                    .parse::<u64>()
                    .ok()
            })
            .map(|b| (b / (1024 * 1024)).max(1024))
            .unwrap_or(8192)
    }
    #[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
    {
        8192
    }
}

fn probe_gpu_name() -> String {
    #[cfg(target_os = "windows")]
    {
        if let Ok(out) = Command::new("powershell")
            .args([
                "-NoProfile",
                "-Command",
                "(Get-CimInstance Win32_VideoController | Select-Object -ExpandProperty Name) -join ', '",
            ])
            .output()
        {
            let name = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !name.is_empty() {
                return name;
            }
        }
        "Unknown Windows GPU".to_string()
    }
    #[cfg(target_os = "linux")]
    {
        if let Ok(out) = Command::new("lspci").output() {
            let text = String::from_utf8_lossy(&out.stdout);
            let mut first_gpu: Option<String> = None;
            for line in text.lines() {
                if (line.contains("VGA") || line.contains("3D controller"))
                    && let Some((_, rhs)) = line.split_once(": ")
                {
                    let name = rhs.trim().to_string();
                    let low = name.to_ascii_lowercase();
                    if low.contains("nvidia")
                        || low.contains("rtx")
                        || low.contains("gtx")
                        || low.contains("rx ")
                    {
                        return name;
                    }
                    if first_gpu.is_none() {
                        first_gpu = Some(name);
                    }
                }
            }
            if let Some(name) = first_gpu {
                return name;
            }
        }
        if let Ok(entries) = std::fs::read_dir("/sys/class/drm") {
            for entry in entries.flatten() {
                let vendor = entry.path().join("device/vendor");
                if let Ok(v) = std::fs::read_to_string(vendor) {
                    return match v.trim() {
                        "0x10de" => "NVIDIA GPU".to_string(),
                        "0x1002" => "AMD Radeon GPU".to_string(),
                        "0x8086" => "Intel GPU".to_string(),
                        other => format!("DRM GPU ({other})"),
                    };
                }
            }
        }
        "Unknown Linux GPU".to_string()
    }
    #[cfg(target_os = "macos")]
    {
        if let Ok(out) = Command::new("system_profiler")
            .args(["SPDisplaysDataType"])
            .output()
        {
            let text = String::from_utf8_lossy(&out.stdout);
            for line in text.lines() {
                if let Some((_, rhs)) = line.split_once("Chipset Model:") {
                    return rhs.trim().to_string();
                }
            }
        }
        "Apple Silicon GPU".to_string()
    }
    #[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
    {
        "Unknown GPU".to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile(gpu_name: &str, ram_mib: u64) -> HardwareProfile {
        HardwareProfile {
            os: "windows".to_string(),
            arch: "x86_64".to_string(),
            avx2: true,
            ram_mib,
            gpu_name: gpu_name.to_string(),
        }
    }

    #[test]
    fn normalizes_trademark_tags_in_gpu_heuristic() {
        assert_eq!(
            profile("Intel(R) Iris(R) Xe Graphics", 7886).heuristic_tier(),
            HardwareTier::Balanced
        );
        assert_eq!(
            profile("NVIDIA GeForce RTX 4060", 16384).heuristic_tier(),
            HardwareTier::High
        );
        assert_eq!(
            profile("Intel(R) UHD Graphics 620", 8192).heuristic_tier(),
            HardwareTier::Lite
        );
    }
}
