use std::ffi::OsString;
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use neon_core::config::{HardwareTier, TargetOs};

use crate::hardware::HardwareProfile;
use crate::platform::InstallPaths;
use crate::provision::resolve_tool;
use crate::ui;

const BENCH_FRAMES_LIMIT: u64 = 30;
const MAX_STDERR_BYTES: usize = 8 * 1024;
const MAX_ALLOWED_DROPS: u64 = 3;

#[derive(Debug, Clone)]
pub struct CalibrationResult {
    pub chosen_tier: HardwareTier,
    pub used_live_benchmark: bool,
    pub summary_detail: String,
}

pub fn run_calibration(paths: &InstallPaths, hw: &HardwareProfile) -> CalibrationResult {
    let temp_dir = std::env::temp_dir().join(format!("neon-cal-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&temp_dir);
    let shader_cache_dir = paths.config_dir.join("cache").join("shaders");
    let _ = std::fs::create_dir_all(&shader_cache_dir);
    let sample_path = temp_dir.join("pattern_720p.mkv");

    let ffmpeg_bin = resolve_tool(&paths.root_dir, "ffmpeg");
    ui::status_live("Calibration", "generating 720p test clip...");
    let ffmpeg_res = generate_test_pattern(&ffmpeg_bin, &sample_path);

    let mut measured_any = false;
    let mut chosen: Option<HardwareTier> = None;
    let mut measurements: Vec<String> = Vec::new();
    let mut last_skip_reason: Option<String> = None;

    if ffmpeg_res.is_ok() && sample_path.is_file() {
        let gpu_api = match TargetOs::current() {
            TargetOs::Windows => "d3d11",
            TargetOs::Linux | TargetOs::MacOs => "vulkan",
        };
        let sep = if cfg!(target_os = "windows") {
            ";"
        } else {
            ":"
        };

        let mut balanced_ms: Option<f64> = None;

        for tier in [
            HardwareTier::Lite,
            HardwareTier::Balanced,
            HardwareTier::High,
        ] {
            if tier == HardwareTier::High {
                let fast_balanced = balanced_ms.is_some_and(|ms| ms < 6.5);
                if !fast_balanced && hw.heuristic_tier() != HardwareTier::High {
                    continue;
                }
            }

            let Some(shaders) = tier_benchmark_shaders(&paths.config_dir, tier) else {
                continue;
            };
            let shader_arg = shaders.join(sep);
            let result_path = temp_dir.join(format!("cal-{}.txt", tier.as_str()));
            let script_path = temp_dir.join(format!("bench-{}.lua", tier.as_str()));
            ui::status_live("Calibration", &format!("testing {}...", tier.as_str()));
            match benchmark_mpv(
                &paths.mpv_bin,
                &sample_path,
                gpu_api,
                &shader_arg,
                &shader_cache_dir,
                &script_path,
                &result_path,
            ) {
                Ok(ms_per_frame) => {
                    measured_any = true;
                    measurements.push(format!("{} {:.1}ms", tier.as_str(), ms_per_frame));
                    if tier == HardwareTier::Balanced {
                        balanced_ms = Some(ms_per_frame);
                    }
                    if ms_per_frame < 12.0 {
                        chosen = Some(tier);
                    }
                }
                Err(reason) => {
                    last_skip_reason = Some(format!("{}: {reason}", tier.as_str()));
                }
            }
        }
    } else if let Err(reason) = ffmpeg_res {
        last_skip_reason = Some(format!("ffmpeg: {reason}"));
    }

    let _ = std::fs::remove_dir_all(&temp_dir);
    ui::clear_live();

    match chosen {
        Some(tier) => CalibrationResult {
            chosen_tier: tier,
            used_live_benchmark: true,
            summary_detail: measurements.join(", "),
        },
        None if measured_any => CalibrationResult {
            chosen_tier: HardwareTier::Lite,
            used_live_benchmark: true,
            summary_detail: measurements.join(", "),
        },
        None => {
            let reason = last_skip_reason
                .map(|r| format!("; {r}"))
                .unwrap_or_default();
            CalibrationResult {
                chosen_tier: hw.heuristic_tier(),
                used_live_benchmark: false,
                summary_detail: format!("heuristic for {}{reason}", hw.gpu_name),
            }
        }
    }
}

fn bounded_status(cmd: &mut Command) -> Result<(), String> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| e.to_string())?;
    let stderr_handle = child.stderr.take().map(|mut pipe| {
        std::thread::spawn(move || {
            let mut captured = Vec::new();
            let mut buf = [0u8; 1024];
            loop {
                match pipe.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if captured.len() < MAX_STDERR_BYTES {
                            let rem = MAX_STDERR_BYTES - captured.len();
                            captured.extend_from_slice(&buf[..n.min(rem)]);
                        }
                    }
                }
            }
            captured
        })
    });

    let start = Instant::now();
    let mut timed_out = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Some(st),
            Ok(None) => {
                if start.elapsed() >= Duration::from_secs(30) {
                    timed_out = true;
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };

    let stderr_bytes = stderr_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();
    let first_err = String::from_utf8_lossy(&stderr_bytes)
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(str::to_string);

    if timed_out {
        return Err("timed out".into());
    }
    match status {
        Some(st) if st.success() => Ok(()),
        Some(st) => Err(first_err.unwrap_or_else(|| format!("exited with {st}"))),
        None => Err(first_err.unwrap_or_else(|| "process failed".into())),
    }
}

fn generate_test_pattern(ffmpeg_bin: &Path, out: &Path) -> Result<(), String> {
    bounded_status(
        Command::new(ffmpeg_bin)
            .args([
                "-y",
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=1280x720:rate=24:duration=2.0",
                "-pix_fmt",
                "yuv420p",
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
            ])
            .arg(out),
    )
}

fn tier_benchmark_shaders(config_dir: &Path, tier: HardwareTier) -> Option<Vec<String>> {
    let candidates: &[&str] = match tier {
        HardwareTier::High => &["shaders/CfL_Prediction.glsl", "shaders/ArtCNN_C4F32.glsl"],
        HardwareTier::Balanced => &[
            "shaders/CfL_Prediction_Lite.glsl",
            "shaders/ArtCNN_C4F16.glsl",
        ],
        HardwareTier::Lite | HardwareTier::Purist => return Some(Vec::new()),
    };

    let mut resolved = Vec::with_capacity(candidates.len());
    for rel in candidates {
        let p = config_dir.join(rel);
        if !p.is_file() {
            return None;
        }
        resolved.push(p.to_string_lossy().into_owned());
    }
    Some(resolved)
}

fn build_bench_lua(result_path: &Path) -> String {
    let path_str = result_path.to_string_lossy();
    format!(
        r#"local out_path = [=[{path_str}]=]
local wrote = false

local function sample_and_quit()
    if wrote then
        return
    end
    wrote = true
    local passes = mp.get_property_native("vo-passes")
    local total_ns = 0
    if type(passes) == "table" and type(passes.fresh) == "table" then
        for _, p in ipairs(passes.fresh) do
            if type(p) == "table" and type(p.avg) == "number" and p.avg > 0 then
                total_ns = total_ns + p.avg
            end
        end
    end
    local ms = total_ns / 1000000.0
    local drops = mp.get_property_number("frame-drop-count", 0) or 0
    local f = io.open(out_path, "w")
    if f then
        f:write(string.format("%.6f %d\n", ms, drops))
        f:close()
    end
    mp.commandv("quit")
end

mp.observe_property("estimated-frame-number", "number", function(_, val)
    if not wrote and val ~= nil and val >= 18 then
        sample_and_quit()
    end
end)

mp.register_event("end-file", function()
    sample_and_quit()
end)
"#
    )
}

fn build_mpv_benchmark_args(
    sample: &Path,
    gpu_api: &str,
    shaders: &str,
    shader_cache_dir: &Path,
    script_path: &Path,
) -> Vec<OsString> {
    let mut cache_arg = OsString::from("--gpu-shader-cache-dir=");
    cache_arg.push(shader_cache_dir.as_os_str());
    let mut script_arg = OsString::from("--script=");
    script_arg.push(script_path.as_os_str());

    let mut args = vec![
        OsString::from("--no-config"),
        OsString::from("--vo=gpu-next"),
        OsString::from(format!("--gpu-api={gpu_api}")),
        OsString::from("--hwdec=no"),
        OsString::from("--no-border"),
        OsString::from("--hidpi-window-scale=no"),
        OsString::from("--geometry=1920x1080"),
        OsString::from("--title=Neon GPU Calibration"),
        OsString::from("--gpu-shader-cache=yes"),
        cache_arg,
        OsString::from("--audio=no"),
        OsString::from("--idle=no"),
        OsString::from(format!("--frames={BENCH_FRAMES_LIMIT}")),
        OsString::from("--msg-level=all=error"),
        script_arg,
    ];
    if !shaders.is_empty() {
        args.push(OsString::from(format!("--glsl-shaders={shaders}")));
    }
    args.push(sample.as_os_str().to_os_string());
    args
}

fn parse_benchmark_result(raw: &str) -> Option<f64> {
    let line = raw.lines().next()?.trim();
    let mut parts = line.split_whitespace();
    let ms = parts.next()?.parse::<f64>().ok()?;
    let drops = parts.next()?.parse::<u64>().ok()?;
    if !ms.is_finite() || ms <= 0.0 || drops > MAX_ALLOWED_DROPS {
        return None;
    }
    Some(ms)
}

fn benchmark_mpv(
    mpv_bin: &Path,
    sample: &Path,
    gpu_api: &str,
    shaders: &str,
    shader_cache_dir: &Path,
    script_path: &Path,
    result_path: &Path,
) -> Result<f64, String> {
    let _ = std::fs::remove_file(result_path);
    std::fs::write(script_path, build_bench_lua(result_path))
        .map_err(|e| format!("write bench script: {e}"))?;
    let args = build_mpv_benchmark_args(sample, gpu_api, shaders, shader_cache_dir, script_path);
    let mut cmd = Command::new(mpv_bin);
    cmd.args(&args);
    bounded_status(&mut cmd)?;
    let raw = std::fs::read_to_string(result_path)
        .map_err(|_| "no benchmark output produced".to_string())?;
    parse_benchmark_result(&raw)
        .ok_or_else(|| "invalid GPU pass timing or excessive frame drops".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skips_shader_tiers_when_required_files_are_missing() {
        let dir = std::env::temp_dir().join(format!("neon-cal-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("shaders")).unwrap();

        assert!(tier_benchmark_shaders(&dir, HardwareTier::High).is_none());
        assert!(tier_benchmark_shaders(&dir, HardwareTier::Balanced).is_none());
        assert_eq!(
            tier_benchmark_shaders(&dir, HardwareTier::Lite),
            Some(Vec::new())
        );

        std::fs::write(dir.join("shaders/CfL_Prediction_Lite.glsl"), "// test").unwrap();
        assert!(tier_benchmark_shaders(&dir, HardwareTier::Balanced).is_none());
        std::fs::write(dir.join("shaders/ArtCNN_C4F16.glsl"), "// test").unwrap();
        assert_eq!(
            tier_benchmark_shaders(&dir, HardwareTier::Balanced)
                .unwrap()
                .len(),
            2
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn builds_mpv_benchmark_args_with_paced_1080p_flags() {
        let sample = Path::new("/tmp/pattern_720p.mkv");
        let cache = Path::new("/tmp/config/cache/shaders");
        let script = Path::new("/tmp/bench.lua");

        let args_with_shaders: Vec<String> = build_mpv_benchmark_args(
            sample,
            "vulkan",
            "CfL_Prediction.glsl:ArtCNN_C4F32.glsl",
            cache,
            script,
        )
        .into_iter()
        .map(|s| s.to_string_lossy().into_owned())
        .collect();

        for expected in [
            "--no-config",
            "--vo=gpu-next",
            "--gpu-api=vulkan",
            "--hwdec=no",
            "--no-border",
            "--hidpi-window-scale=no",
            "--geometry=1920x1080",
            "--title=Neon GPU Calibration",
            "--gpu-shader-cache=yes",
            "--audio=no",
            "--idle=no",
            "--frames=30",
        ] {
            assert!(
                args_with_shaders.contains(&expected.to_string()),
                "missing flag {expected}"
            );
        }
        for forbidden in [
            "--untimed=yes",
            "--video-sync=display-desync",
            "--d3d11-sync-interval=0",
            "--vulkan-swap-mode=immediate",
            "--opengl-swapinterval=0",
        ] {
            assert!(
                !args_with_shaders.contains(&forbidden.to_string()),
                "unexpected uncapped flag {forbidden}"
            );
        }
        assert!(args_with_shaders.contains(&format!("--gpu-shader-cache-dir={}", cache.display())));
        assert!(args_with_shaders.contains(&format!("--script={}", script.display())));
        let expected_shaders = "--glsl-shaders=CfL_Prediction.glsl:ArtCNN_C4F32.glsl".to_string();
        assert!(args_with_shaders.contains(&expected_shaders));
        assert_eq!(
            args_with_shaders.last().map(String::as_str),
            Some("/tmp/pattern_720p.mkv")
        );

        let args_lite: Vec<String> = build_mpv_benchmark_args(sample, "d3d11", "", cache, script)
            .into_iter()
            .map(|s| s.to_string_lossy().into_owned())
            .collect();
        assert!(!args_lite.iter().any(|a| a.starts_with("--glsl-shaders=")));
        assert!(args_lite.contains(&"--gpu-api=d3d11".to_string()));
        assert!(!args_lite.contains(&"--d3d11-sync-interval=0".to_string()));
        assert!(!args_lite.contains(&"--untimed=yes".to_string()));
    }

    #[test]
    fn parses_benchmark_result_and_rejects_invalid_values() {
        let ms = parse_benchmark_result("6.400000 0\n").unwrap();
        assert!((ms - 6.4).abs() < 1e-6);

        let ms_ok_drops = parse_benchmark_result("9.250000 3\n").unwrap();
        assert!((ms_ok_drops - 9.25).abs() < 1e-6);

        assert!(parse_benchmark_result("6.400000 5\n").is_none());
        assert!(parse_benchmark_result("6.400000 4\n").is_none());
        assert!(parse_benchmark_result("0.0 0\n").is_none());
        assert!(parse_benchmark_result("-2.5 0\n").is_none());
        assert!(parse_benchmark_result("NaN 0\n").is_none());
        assert!(parse_benchmark_result("inf 0\n").is_none());
        assert!(parse_benchmark_result("").is_none());

        let lua = build_bench_lua(Path::new("/tmp/cal.txt"));
        assert!(lua.contains("val >= 18"));
        assert!(lua.contains("vo-passes"));
        assert!(lua.contains("frame-drop-count"));
        assert_eq!(BENCH_FRAMES_LIMIT, 30);
    }
}
