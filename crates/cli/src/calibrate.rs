use std::ffi::OsString;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use neon_core::config::{HardwareTier, TargetOs};

use crate::hardware::HardwareProfile;
use crate::platform::InstallPaths;
use crate::provision::resolve_tool;
use crate::ui;

const BENCH_FRAMES_LIMIT: u64 = 220;

#[derive(Debug, Clone)]
pub struct CalibrationResult {
    pub chosen_tier: HardwareTier,
    pub used_live_benchmark: bool,
}

pub fn run_calibration(paths: &InstallPaths, hw: &HardwareProfile) -> CalibrationResult {
    let temp_dir = std::env::temp_dir().join(format!("neon-cal-{}", std::process::id()));
    let shader_cache_dir = temp_dir.join("shader-cache");
    let _ = std::fs::create_dir_all(&shader_cache_dir);
    let sample_path = temp_dir.join("pattern_720p.mkv");

    let ffmpeg_bin = resolve_tool(&paths.root_dir, "ffmpeg");
    ui::info("generating calibration sample...");
    let ffmpeg_ok = generate_test_pattern(&ffmpeg_bin, &sample_path);
    let mut measured_any = false;
    let mut chosen: Option<HardwareTier> = None;

    if ffmpeg_ok && sample_path.is_file() {
        let gpu_api = match TargetOs::current() {
            TargetOs::Windows => "d3d11",
            TargetOs::Linux | TargetOs::MacOs => "vulkan",
        };
        let sep = if cfg!(target_os = "windows") {
            ";"
        } else {
            ":"
        };

        for tier in [
            HardwareTier::High,
            HardwareTier::Balanced,
            HardwareTier::Lite,
        ] {
            // Skip any shader-backed tier whose required GLSL files are not present on disk.
            let Some(shaders) = tier_benchmark_shaders(&paths.config_dir, tier) else {
                continue;
            };
            let shader_arg = shaders.join(sep);
            let result_path = temp_dir.join(format!("cal-{}.txt", tier.as_str()));
            let script_path = temp_dir.join(format!("bench-{}.lua", tier.as_str()));
            if let Some(ms_per_frame) = benchmark_mpv(
                &paths.mpv_bin,
                &sample_path,
                gpu_api,
                &shader_arg,
                &shader_cache_dir,
                &script_path,
                &result_path,
            ) {
                ui::ok(&format!(
                    "{:<10} {:>5.2} ms/frame",
                    tier.as_str(),
                    ms_per_frame
                ));
                measured_any = true;
                if chosen.is_none() && ms_per_frame < 12.0 {
                    chosen = Some(tier);
                }
            } else {
                ui::info(&format!("{:<10} skipped", tier.as_str()));
            }
        }
    }

    let _ = std::fs::remove_dir_all(&temp_dir);

    match chosen {
        Some(tier) => CalibrationResult {
            chosen_tier: tier,
            used_live_benchmark: true,
        },
        None if measured_any => CalibrationResult {
            chosen_tier: HardwareTier::Lite,
            used_live_benchmark: true,
        },
        None => CalibrationResult {
            chosen_tier: hw.heuristic_tier(),
            used_live_benchmark: false,
        },
    }
}

fn bounded_status(cmd: &mut Command) -> bool {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let Ok(mut child) = cmd.spawn() else {
        return false;
    };
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(30) {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) => std::thread::sleep(Duration::from_millis(10)),
            Err(_) => break,
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    false
}

fn generate_test_pattern(ffmpeg_bin: &Path, out: &Path) -> bool {
    bounded_status(
        Command::new(ffmpeg_bin)
            .args([
                "-y",
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=1280x720:rate=60:duration=4.0",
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
local start_frame = nil
local start_time = nil
local last_frame = nil
local last_time = nil
local last_vo_avg_ms = nil
local wrote = false

local function sample_vo_passes()
    local passes = mp.get_property_native("vo-passes")
    if type(passes) ~= "table" or type(passes.fresh) ~= "table" then
        return nil
    end
    local total_ns = 0
    for _, p in ipairs(passes.fresh) do
        if type(p) == "table" and type(p.avg) == "number" and p.avg > 0 then
            total_ns = total_ns + p.avg
        end
    end
    if total_ns > 0 then
        local ms = total_ns / 1000000.0
        last_vo_avg_ms = ms
        return ms
    end
    return nil
end

local function write_result(frames, elapsed_ms)
    if wrote then
        return
    end
    wrote = true
    local f = io.open(out_path, "w")
    if f then
        f:write(string.format("%d %.6f\n", frames, elapsed_ms))
        f:close()
    end
    mp.commandv("quit")
end

mp.observe_property("estimated-frame-number", "number", function(_, val)
    if wrote or val == nil then
        return
    end
    local now = mp.get_time()
    last_frame = val
    last_time = now
    sample_vo_passes()
    if not start_frame then
        if val >= 5 then
            start_frame = val
            start_time = now
        end
        return
    end
    local delta = val - start_frame
    if delta >= 60 then
        write_result(delta, (now - start_time) * 1000.0)
    end
end)

mp.register_event("end-file", function()
    if wrote then
        return
    end
    if start_frame and last_frame and last_time then
        local delta = last_frame - start_frame
        if delta >= 15 then
            write_result(delta, (last_time - start_time) * 1000.0)
            return
        end
    end
    local avg_ms = sample_vo_passes() or last_vo_avg_ms
    if avg_ms and avg_ms > 0 then
        write_result(1, avg_ms)
    end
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
        OsString::from("--untimed=yes"),
        OsString::from("--video-sync=display-desync"),
        OsString::from("--audio=no"),
        OsString::from("--idle=no"),
        OsString::from(format!("--frames={BENCH_FRAMES_LIMIT}")),
        OsString::from("--msg-level=all=error"),
        script_arg,
    ];
    if gpu_api == "d3d11" {
        args.push(OsString::from("--d3d11-sync-interval=0"));
    } else if gpu_api == "vulkan" {
        args.push(OsString::from("--vulkan-swap-mode=immediate"));
    }
    if !shaders.is_empty() {
        args.push(OsString::from(format!("--glsl-shaders={shaders}")));
    }
    args.push(sample.as_os_str().to_os_string());
    args
}

fn compute_ms_per_frame(elapsed_ms: f64, frames: u64) -> Option<f64> {
    if frames == 0 || !elapsed_ms.is_finite() || elapsed_ms <= 0.0 {
        return None;
    }
    Some(elapsed_ms / frames as f64)
}

fn parse_benchmark_result(raw: &str) -> Option<f64> {
    let line = raw.lines().next()?.trim();
    let mut parts = line.split_whitespace();
    let frames = parts.next()?.parse::<u64>().ok()?;
    let elapsed_ms = parts.next()?.parse::<f64>().ok()?;
    compute_ms_per_frame(elapsed_ms, frames)
}

fn benchmark_mpv(
    mpv_bin: &Path,
    sample: &Path,
    gpu_api: &str,
    shaders: &str,
    shader_cache_dir: &Path,
    script_path: &Path,
    result_path: &Path,
) -> Option<f64> {
    let _ = std::fs::remove_file(result_path);
    std::fs::write(script_path, build_bench_lua(result_path)).ok()?;
    let args = build_mpv_benchmark_args(sample, gpu_api, shaders, shader_cache_dir, script_path);
    let mut cmd = Command::new(mpv_bin);
    cmd.args(&args);
    if !bounded_status(&mut cmd) {
        return None;
    }
    let raw = std::fs::read_to_string(result_path).ok()?;
    parse_benchmark_result(&raw)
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
    fn builds_mpv_benchmark_args_with_uncapped_1080p_flags() {
        let sample = Path::new("/tmp/pattern_720p.mkv");
        let cache = Path::new("/tmp/shader-cache");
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
            "--untimed=yes",
            "--video-sync=display-desync",
            "--vulkan-swap-mode=immediate",
            "--audio=no",
            "--idle=no",
        ] {
            assert!(
                args_with_shaders.contains(&expected.to_string()),
                "missing flag {expected}"
            );
        }
        assert!(!args_with_shaders.contains(&"--d3d11-sync-interval=0".to_string()));
        assert!(!args_with_shaders.contains(&"--opengl-swapinterval=0".to_string()));
        assert!(args_with_shaders.contains(&format!("--gpu-shader-cache-dir={}", cache.display())));
        assert!(args_with_shaders.contains(&format!("--frames={BENCH_FRAMES_LIMIT}")));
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
        assert!(args_lite.contains(&"--d3d11-sync-interval=0".to_string()));
        assert!(!args_lite.contains(&"--vulkan-swap-mode=immediate".to_string()));
        assert!(!args_lite.contains(&"--opengl-swapinterval=0".to_string()));
    }

    #[test]
    fn parses_benchmark_result_and_rejects_invalid_values() {
        let ms = parse_benchmark_result("60 360.000000\n").unwrap();
        assert!((ms - 6.0).abs() < 1e-6);

        let ms_delta = parse_benchmark_result("62 496.0\n").unwrap();
        assert!((ms_delta - 8.0).abs() < 1e-6);

        assert!(parse_benchmark_result("").is_none());
        assert!(parse_benchmark_result("0 120.0\n").is_none());
        assert!(parse_benchmark_result("60 0.0\n").is_none());
        assert!(parse_benchmark_result("60 -5.0\n").is_none());
        assert!(compute_ms_per_frame(f64::NAN, 60).is_none());

        let ms_fallback = parse_benchmark_result("1 4.250000\n").unwrap();
        assert!((ms_fallback - 4.25).abs() < 1e-6);

        let lua = build_bench_lua(Path::new("/tmp/cal.txt"));
        assert!(lua.contains("val >= 5"));
        assert!(lua.contains("delta >= 60"));
        assert!(lua.contains("vo-passes"));
        assert!(lua.contains("write_result(1, avg_ms)"));
        assert_eq!(BENCH_FRAMES_LIMIT, 220);
    }
}
