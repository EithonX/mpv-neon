use std::process::Command;
use std::time::Duration;

use neon_core::config::{HardwareTier, TargetOs};
use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
pub struct HardwareProfile {
    pub os: String,
    pub arch: String,
    pub avx2: bool,
    pub ram_mib: Option<u64>,
    pub gpu_name: String,
    pub gpus: Vec<String>,
    pub gpu_vram_mib: Option<u64>,
    pub display_gpu_known: bool,
    pub gpu_driver: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct GpuInfo {
    name: String,
    vram_mib: Option<u64>,
    display: bool,
    driver: Option<String>,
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
        let infos = probe_gpus();
        let (gpu_name, gpus, gpu_vram_mib, display_gpu_known, gpu_driver) =
            summarize_gpus(&infos, &os);
        Self {
            os,
            arch,
            avx2,
            ram_mib,
            gpu_name,
            gpus,
            gpu_vram_mib,
            display_gpu_known,
            gpu_driver,
        }
    }

    pub fn heuristic_tier(&self) -> HardwareTier {
        let names: Vec<String> = if self.gpus.is_empty() {
            self.gpu_name
                .split(", ")
                .map(str::to_string)
                .filter(|name| !name.is_empty())
                .collect()
        } else {
            self.gpus.clone()
        };
        let mut tier = if names.len() <= 1 {
            gpu_tier(&normalize_gpu_name(&self.gpu_name))
        } else {
            let strongest = names
                .iter()
                .map(|name| gpu_tier(&normalize_gpu_name(name)))
                .max_by_key(|tier| tier_rank(*tier))
                .unwrap_or(HardwareTier::Lite);
            let display_tier = if self.display_gpu_known {
                gpu_tier(&normalize_gpu_name(&self.gpu_name))
            } else {
                HardwareTier::Lite
            };
            if display_tier == strongest {
                strongest
            } else {
                let capped = cap_tier(strongest, HardwareTier::Balanced);
                if tier_rank(display_tier) > tier_rank(capped) {
                    display_tier
                } else {
                    capped
                }
            }
        };
        if tier == HardwareTier::High && self.ram_mib.is_none_or(|ram| ram < 12 * 1024) {
            tier = HardwareTier::Balanced;
        }
        if let Some(vram) = self.gpu_vram_mib
            && is_discrete_gpu(&normalize_gpu_name(&self.gpu_name))
        {
            if vram < 2048 {
                tier = cap_tier(tier, HardwareTier::Lite);
            } else if vram < 3584 {
                tier = cap_tier(tier, HardwareTier::Balanced);
            }
        }
        tier
    }
}

fn tier_rank(tier: HardwareTier) -> u8 {
    match tier {
        HardwareTier::Purist => 0,
        HardwareTier::Lite => 1,
        HardwareTier::Balanced => 2,
        HardwareTier::High => 3,
    }
}

fn cap_tier(tier: HardwareTier, cap: HardwareTier) -> HardwareTier {
    if tier_rank(tier) > tier_rank(cap) {
        cap
    } else {
        tier
    }
}

fn model_number(gpu: &str, marker: &str) -> Option<u32> {
    let rest = gpu.split(marker).nth(1)?;
    let digits: String = rest
        .trim_start()
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    digits.parse().ok()
}

fn is_discrete_gpu(gpu: &str) -> bool {
    gpu.contains("rtx")
        || gpu.contains("gtx")
        || gpu.contains("radeon rx")
        || gpu.contains(" rx ")
        || gpu.contains("radeon pro")
        || gpu.contains("arc a")
        || gpu.contains("arc b")
        || gpu.contains("quadro")
}

fn gpu_tier(gpu: &str) -> HardwareTier {
    if gpu.contains("radeon pro") {
        return HardwareTier::Balanced;
    }
    if gpu.contains("apple m") {
        if gpu.contains("pro")
            || gpu.contains("max")
            || gpu.contains("ultra")
            || gpu.contains("apple m3")
            || gpu.contains("apple m4")
            || gpu.contains("apple m5")
        {
            return HardwareTier::High;
        }
        return HardwareTier::Balanced;
    }
    if let Some(model) = model_number(gpu, "rtx") {
        return if model <= 3050 {
            HardwareTier::Balanced
        } else {
            HardwareTier::High
        };
    }
    if let Some(model) = model_number(gpu, "rx") {
        return match model {
            6700..=6950 | 7700..=7900 | 9070 => HardwareTier::High,
            6600..=6650 | 7600 | 9060 => HardwareTier::Balanced,
            _ => HardwareTier::Lite,
        };
    }
    if gpu.contains("arc a750")
        || gpu.contains("arc a770")
        || gpu.contains("arc b570")
        || gpu.contains("arc b580")
    {
        return HardwareTier::High;
    }
    let balanced = gpu.contains("iris xe")
        || gpu.contains("radeon graphics")
        || gpu.contains("radeon 680m")
        || gpu.contains("radeon 780m")
        || gpu.contains("radeon 880m")
        || gpu.contains("radeon 890m")
        || gpu.contains("arc 130v")
        || gpu.contains("arc 140v")
        || gpu.contains("arc 140t")
        || gpu.contains("arc graphics")
        || gpu.contains("arc a380")
        || gpu.contains("arc a580")
        || gpu.contains("gtx 165")
        || gpu.contains("gtx 166")
        || gpu.contains("gtx 106")
        || gpu.contains("gtx 107")
        || gpu.contains("gtx 108");
    if balanced {
        HardwareTier::Balanced
    } else {
        HardwareTier::Lite
    }
}

fn summarize_gpus(
    infos: &[GpuInfo],
    os: &str,
) -> (String, Vec<String>, Option<u64>, bool, Option<String>) {
    if infos.is_empty() {
        let unknown = match os {
            "windows" => "Unknown Windows GPU",
            "macos" => "Unknown Mac GPU",
            _ => "Unknown Linux GPU",
        };
        return (unknown.to_string(), Vec::new(), None, false, None);
    }
    let gpus: Vec<String> = infos.iter().map(|info| info.name.clone()).collect();
    if infos.len() == 1 {
        return (
            infos[0].name.clone(),
            gpus,
            infos[0].vram_mib,
            true,
            infos[0].driver.clone(),
        );
    }
    if let Some(display) = infos.iter().find(|info| info.display) {
        return (
            display.name.clone(),
            gpus,
            display.vram_mib,
            true,
            display.driver.clone(),
        );
    }
    (gpus.join(", "), gpus, None, false, None)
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

fn probe_output(program: &str, args: &[&str], timeout: Duration) -> Option<String> {
    let mut cmd = Command::new(program);
    cmd.args(args);
    let out = crate::proc::run_output_timeout(&mut cmd, timeout).ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}

#[cfg(any(target_os = "linux", test))]
fn parse_meminfo_mib(text: &str) -> Option<u64> {
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("MemTotal:")
            && let Some(kb) = rest
                .split_whitespace()
                .next()
                .and_then(|s| s.parse::<u64>().ok())
            && kb > 0
        {
            return Some((kb / 1024).max(1024));
        }
    }
    None
}

fn probe_ram_mib() -> Option<u64> {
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
        // SAFETY: mem is a fully initialized repr(C) MEMORYSTATUSEX with dw_length set, as Win32 requires.
        if unsafe { GlobalMemoryStatusEx(&mut mem) } != 0 && mem.ull_total_phys > 0 {
            return Some(mem.ull_total_phys / (1024 * 1024));
        }
        None
    }
    #[cfg(target_os = "linux")]
    {
        std::fs::read_to_string("/proc/meminfo")
            .ok()
            .and_then(|text| parse_meminfo_mib(&text))
    }
    #[cfg(target_os = "macos")]
    {
        probe_output("sysctl", &["-n", "hw.memsize"], Duration::from_secs(3))
            .and_then(|text| text.trim().parse::<u64>().ok())
            .filter(|bytes| *bytes > 0)
            .map(|bytes| (bytes / (1024 * 1024)).max(1024))
    }
    #[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
    {
        None
    }
}

#[cfg(any(target_os = "windows", test))]
fn parse_windows_gpus(text: &str) -> Vec<GpuInfo> {
    text.lines()
        .filter_map(|line| {
            let mut parts = line.split('|');
            let name = parts.next()?.trim();
            if name.is_empty() {
                return None;
            }
            let vram_mib = parts
                .next()
                .and_then(|raw| raw.trim().parse::<u64>().ok())
                .filter(|bytes| *bytes > 0)
                .map(|bytes| (bytes / (1024 * 1024)).min(4096));
            let display = parts
                .next()
                .and_then(|raw| raw.trim().parse::<u64>().ok())
                .is_some_and(|width| width > 0);
            let driver = parts
                .next()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            Some(GpuInfo {
                name: name.to_string(),
                vram_mib,
                display,
                driver,
            })
        })
        .collect()
}

#[cfg(any(target_os = "linux", test))]
fn parse_lspci_gpus(text: &str, display_ids: &[(String, String)]) -> Vec<GpuInfo> {
    let mut infos = Vec::new();
    for line in text.lines() {
        if !(line.contains("VGA compatible controller")
            || line.contains("3D controller")
            || line.contains("Display controller"))
        {
            continue;
        }
        let Some((_, rhs)) = line.split_once("controller: ") else {
            continue;
        };
        let name = rhs.split(" (rev ").next().unwrap_or(rhs).trim().to_string();
        if name.is_empty() {
            continue;
        }
        let display = display_ids.iter().any(|(vendor, device)| {
            let id = format!("[{vendor}:{device}]");
            line.to_ascii_lowercase().contains(&id)
        });
        infos.push(GpuInfo {
            name,
            vram_mib: None,
            display,
            driver: None,
        });
    }
    infos
}

#[cfg(any(target_os = "linux", test))]
fn parse_nvidia_smi_vram(text: &str) -> Option<u64> {
    text.lines().find_map(|line| {
        line.rsplit(',')
            .next()
            .and_then(|raw| raw.trim().parse::<u64>().ok())
            .filter(|mib| *mib > 0)
    })
}

#[cfg(any(target_os = "macos", test))]
fn parse_macos_gpus(text: &str) -> Vec<GpuInfo> {
    let mut infos = Vec::new();
    for chunk in text.split("Chipset Model:").skip(1) {
        let Some(name) = chunk
            .lines()
            .next()
            .map(str::trim)
            .filter(|n| !n.is_empty())
        else {
            continue;
        };
        let mut vram_mib = None;
        for line in chunk.lines() {
            if let Some((_, rhs)) = line.split_once("VRAM (Total):") {
                let mut parts = rhs.split_whitespace();
                if let (Some(amount), Some(unit)) = (
                    parts.next().and_then(|raw| raw.parse::<u64>().ok()),
                    parts.next(),
                ) {
                    vram_mib = Some(if unit.starts_with("GB") {
                        amount * 1024
                    } else {
                        amount
                    });
                }
            }
        }
        let display = chunk.contains("Main Display: Yes") || chunk.contains("Resolution:");
        infos.push(GpuInfo {
            name: name.to_string(),
            vram_mib,
            display,
            driver: None,
        });
    }
    infos
}

fn probe_gpus() -> Vec<GpuInfo> {
    #[cfg(target_os = "windows")]
    {
        let script = "Get-CimInstance Win32_VideoController | ForEach-Object { \"$($_.Name)|$($_.AdapterRAM)|$($_.CurrentHorizontalResolution)|$($_.DriverVersion)\" }";
        if let Some(text) = probe_output(
            "powershell",
            &["-NoProfile", "-NonInteractive", "-Command", script],
            Duration::from_secs(8),
        ) {
            let infos = parse_windows_gpus(&text);
            if !infos.is_empty() {
                return infos;
            }
        }
        Vec::new()
    }
    #[cfg(target_os = "linux")]
    {
        let mut display_ids: Vec<(String, String)> = Vec::new();
        let mut amd_vram: Option<u64> = None;
        if let Ok(entries) = std::fs::read_dir("/sys/class/drm") {
            for entry in entries.flatten() {
                let path = entry.path();
                let file_name = entry.file_name().to_string_lossy().into_owned();
                if file_name.contains('-')
                    && std::fs::read_to_string(path.join("status"))
                        .is_ok_and(|status| status.trim() == "connected")
                {
                    let vendor = std::fs::read_to_string(path.join("device/vendor"))
                        .map(|raw| raw.trim().trim_start_matches("0x").to_ascii_lowercase());
                    let device = std::fs::read_to_string(path.join("device/device"))
                        .map(|raw| raw.trim().trim_start_matches("0x").to_ascii_lowercase());
                    if let (Ok(vendor), Ok(device)) = (vendor, device) {
                        display_ids.push((vendor, device));
                    }
                }
                if amd_vram.is_none()
                    && let Ok(raw) =
                        std::fs::read_to_string(path.join("device/mem_info_vram_total"))
                    && let Ok(bytes) = raw.trim().parse::<u64>()
                    && bytes > 0
                {
                    amd_vram = Some(bytes / (1024 * 1024));
                }
            }
        }
        let mut infos = probe_output("lspci", &["-nn"], Duration::from_secs(5))
            .map(|text| parse_lspci_gpus(&text, &display_ids))
            .unwrap_or_default();
        if infos.is_empty()
            && let Ok(entries) = std::fs::read_dir("/sys/class/drm")
        {
            let mut seen: Vec<String> = Vec::new();
            for entry in entries.flatten() {
                if let Ok(vendor) = std::fs::read_to_string(entry.path().join("device/vendor")) {
                    let name = match vendor.trim() {
                        "0x10de" => "NVIDIA GPU",
                        "0x1002" => "AMD Radeon GPU",
                        "0x8086" => "Intel GPU",
                        _ => continue,
                    };
                    if !seen.iter().any(|seen_name| seen_name == name) {
                        seen.push(name.to_string());
                        infos.push(GpuInfo {
                            name: name.to_string(),
                            vram_mib: None,
                            display: false,
                            driver: None,
                        });
                    }
                }
            }
        }
        let nvidia_count = infos
            .iter()
            .filter(|info| normalize_gpu_name(&info.name).contains("nvidia"))
            .count();
        if nvidia_count == 1
            && let Some(text) = probe_output(
                "nvidia-smi",
                &[
                    "--query-gpu=name,memory.total",
                    "--format=csv,noheader,nounits",
                ],
                Duration::from_secs(5),
            )
            && let Some(vram) = parse_nvidia_smi_vram(&text)
            && let Some(info) = infos
                .iter_mut()
                .find(|info| normalize_gpu_name(&info.name).contains("nvidia"))
        {
            info.vram_mib = Some(vram);
        }
        let amd_count = infos
            .iter()
            .filter(|info| {
                let name = normalize_gpu_name(&info.name);
                name.contains("amd") || name.contains("radeon")
            })
            .count();
        if amd_count == 1
            && let Some(vram) = amd_vram
            && let Some(info) = infos.iter_mut().find(|info| {
                let name = normalize_gpu_name(&info.name);
                name.contains("amd") || name.contains("radeon")
            })
        {
            info.vram_mib = Some(vram);
        }
        infos
    }
    #[cfg(target_os = "macos")]
    {
        probe_output(
            "system_profiler",
            &["SPDisplaysDataType"],
            Duration::from_secs(8),
        )
        .map(|text| parse_macos_gpus(&text))
        .unwrap_or_default()
    }
    #[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
    {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile(gpu_name: &str, ram_mib: Option<u64>) -> HardwareProfile {
        HardwareProfile {
            os: "windows".to_string(),
            arch: "x86_64".to_string(),
            avx2: true,
            ram_mib,
            gpu_name: gpu_name.to_string(),
            gpus: vec![gpu_name.to_string()],
            gpu_vram_mib: None,
            display_gpu_known: true,
            gpu_driver: None,
        }
    }

    #[test]
    fn normalizes_trademark_tags_in_gpu_heuristic() {
        assert_eq!(
            profile("Intel(R) Iris(R) Xe Graphics", Some(7886)).heuristic_tier(),
            HardwareTier::Balanced
        );
        assert_eq!(
            profile("NVIDIA GeForce RTX 4060", Some(16384)).heuristic_tier(),
            HardwareTier::High
        );
        assert_eq!(
            profile("Intel(R) UHD Graphics 620", Some(8192)).heuristic_tier(),
            HardwareTier::Lite
        );
        assert_eq!(
            profile("AMD Radeon RX 6400", Some(16384)).heuristic_tier(),
            HardwareTier::Lite
        );
        assert_eq!(
            profile("AMD Radeon Pro 5500M", Some(16384)).heuristic_tier(),
            HardwareTier::Balanced
        );
    }

    #[test]
    fn hybrid_unknown_display_caps_and_known_display_wins() {
        let mut hybrid = profile("Intel UHD Graphics, NVIDIA GeForce RTX 4060", Some(16384));
        hybrid.gpus = vec![
            "Intel UHD Graphics".to_string(),
            "NVIDIA GeForce RTX 4060".to_string(),
        ];
        hybrid.display_gpu_known = false;
        assert_eq!(hybrid.heuristic_tier(), HardwareTier::Balanced);
        hybrid.display_gpu_known = true;
        hybrid.gpu_name = "NVIDIA GeForce RTX 4060".to_string();
        assert_eq!(hybrid.heuristic_tier(), HardwareTier::High);
        hybrid.gpu_name = "Intel UHD Graphics".to_string();
        assert_eq!(hybrid.heuristic_tier(), HardwareTier::Balanced);
    }

    #[test]
    fn unknown_ram_and_low_vram_cap_the_tier() {
        assert_eq!(
            profile("NVIDIA GeForce RTX 4060", None).heuristic_tier(),
            HardwareTier::Balanced
        );
        let mut low_vram = profile("NVIDIA GeForce RTX 4060", Some(16384));
        low_vram.gpu_vram_mib = Some(3072);
        assert_eq!(low_vram.heuristic_tier(), HardwareTier::Balanced);
        low_vram.gpu_vram_mib = Some(1024);
        assert_eq!(low_vram.heuristic_tier(), HardwareTier::Lite);
        let mut integrated = profile("Intel Iris Xe Graphics", Some(16384));
        integrated.gpu_vram_mib = Some(1024);
        assert_eq!(integrated.heuristic_tier(), HardwareTier::Balanced);
        assert_eq!(
            parse_meminfo_mib("MemTotal:       16384000 kB\n"),
            Some(16000)
        );
        assert_eq!(parse_meminfo_mib("MemFree: 1 kB\n"), None);
    }

    #[test]
    fn parses_platform_gpu_probes_with_display_and_vram() {
        let windows = parse_windows_gpus(
            "Intel UHD Graphics|1073741824||31.0.101.4000\nNVIDIA GeForce RTX 4060|4293918720|1920|551.86\n",
        );
        assert_eq!(windows.len(), 2);
        assert!(windows[1].display);
        assert_eq!(windows[1].vram_mib, Some(4095));
        assert_eq!(windows[1].driver.as_deref(), Some("551.86"));
        let (name, _, vram, known, driver) = summarize_gpus(&windows, "windows");
        assert_eq!(name, "NVIDIA GeForce RTX 4060");
        assert_eq!(vram, Some(4095));
        assert!(known);
        assert_eq!(driver.as_deref(), Some("551.86"));

        let linux = parse_lspci_gpus(
            "00:02.0 VGA compatible controller: Intel Corporation UHD Graphics [8086:9a60]\n01:00.0 3D controller: NVIDIA Corporation GA106 [GeForce RTX 3060] [10de:2504] (rev a1)\n",
            &[("8086".to_string(), "9a60".to_string())],
        );
        assert_eq!(linux.len(), 2);
        assert!(linux[0].display);
        assert!(!linux[1].display);
        assert_eq!(
            parse_nvidia_smi_vram("NVIDIA GeForce RTX 3060, 12288\n"),
            Some(12288)
        );

        let mac = parse_macos_gpus(
            "Graphics/Displays:\n\n    Intel UHD Graphics 630:\n      Chipset Model: Intel UHD Graphics 630\n      VRAM (Dynamic, Max): 1536 MB\n      Displays:\n        Color LCD:\n          Resolution: 3072 x 1920\n          Main Display: Yes\n    AMD Radeon Pro 5500M:\n      Chipset Model: AMD Radeon Pro 5500M\n      VRAM (Total): 8 GB\n",
        );
        assert_eq!(mac.len(), 2);
        assert!(mac[0].display);
        assert_eq!(mac[0].vram_mib, None);
        assert_eq!(mac[1].vram_mib, Some(8192));
        let mut intel_mac = profile("Intel UHD Graphics 630", Some(16384));
        intel_mac.gpus = vec![
            "Intel UHD Graphics 630".to_string(),
            "AMD Radeon Pro 5500M".to_string(),
        ];
        assert_eq!(intel_mac.heuristic_tier(), HardwareTier::Balanced);
        intel_mac.display_gpu_known = false;
        intel_mac.gpu_name = "Intel UHD Graphics 630, AMD Radeon Pro 5500M".to_string();
        assert_eq!(intel_mac.heuristic_tier(), HardwareTier::Balanced);
    }
}
