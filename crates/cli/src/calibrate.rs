use std::ffi::OsString;
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use neon_core::config::{HardwareTier, TargetOs};

use crate::hardware::HardwareProfile;
use crate::platform::InstallPaths;
use crate::provision::resolve_tool;

const BENCH_FRAMES_LIMIT: u64 = 110;
const BENCH_MARKER: &str = "NEON_CAL";

const BENCH_SCRIPT_TEMPLATE: &str = r#"local msg = require "mp.msg"
local start_frame = nil
local start_time = nil
local last_frame = nil
local last_time = nil
local done = false

local function finish(frames, elapsed_ms)
    if done then
        return
    end
    done = true
    msg.error(string.format("NEON_CAL %d %.6f", frames, elapsed_ms))
    mp.commandv("quit")
end

mp.observe_property("estimated-frame-number", "number", function(_, val)
    if done or val == nil then
        return
    end
    local now = mp.get_time()
    last_frame = val
    last_time = now
    if not start_frame then
        if val >= 10 then
            start_frame = val
            start_time = now
        end
        return
    end
    local delta = val - start_frame
    if delta >= 60 then
        finish(delta, (now - start_time) * 1000.0)
    end
end)

mp.register_event("end-file", function()
    if not done and start_frame and last_frame and last_time then
        local delta = last_frame - start_frame
        if delta >= 20 then
            finish(delta, (last_time - start_time) * 1000.0)
        end
    end
end)
"#;

#[derive(Debug, Clone)]
pub struct CalibrationResult {
    pub chosen_tier: HardwareTier,
    pub used_live_benchmark: bool,
    pub measurements: Vec<(HardwareTier, f64)>,
}

pub fn run_calibration(paths: &InstallPaths, hw: &HardwareProfile) -> CalibrationResult {
    let temp_dir = std::env::temp_dir().join(format!("neon-cal-{}", std::process::id()));
    let shader_cache_dir = temp_dir.join("shader-cache");
    let _ = std::fs::create_dir_all(&shader_cache_dir);
    let sample_path = temp_dir.join("pattern_720p10.mkv");
    let script_path = temp_dir.join("bench.lua");
    let script_ok = std::fs::write(&script_path, BENCH_SCRIPT_TEMPLATE).is_ok();

    let ffmpeg_bin = resolve_tool(&paths.root_dir, "ffmpeg");
    println!("  generating calibration sample...");
    let _ = std::io::stdout().flush();
    let ffmpeg_ok = generate_test_pattern(&ffmpeg_bin, &sample_path);
    let mut measurements = Vec::new();
    let mut chosen: Option<HardwareTier> = None;

    if ffmpeg_ok && script_ok && sample_path.is_file() {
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
            print!("  benchmarking {:<10}", tier.as_str());
            let _ = std::io::stdout().flush();
            if let Some(ms_per_frame) = benchmark_mpv(
                &paths.mpv_bin,
                &sample_path,
                gpu_api,
                &shader_arg,
                &shader_cache_dir,
                &script_path,
            ) {
                println!("{ms_per_frame:.2} ms/frame");
                measurements.push((tier, ms_per_frame));
                if chosen.is_none() && ms_per_frame < 12.0 {
                    chosen = Some(tier);
                }
            } else {
                println!("skipped");
            }
        }
    }

    let _ = std::fs::remove_dir_all(&temp_dir);

    match chosen {
        Some(tier) => CalibrationResult {
            chosen_tier: tier,
            used_live_benchmark: true,
            measurements,
        },
        None if !measurements.is_empty() => CalibrationResult {
            chosen_tier: HardwareTier::Lite,
            used_live_benchmark: true,
            measurements,
        },
        None => CalibrationResult {
            chosen_tier: hw.heuristic_tier(),
            used_live_benchmark: false,
            measurements,
        },
    }
}

fn run_bounded(cmd: &mut Command, capture_stderr: bool) -> Option<String> {
    cmd.stdin(Stdio::null()).stdout(Stdio::null());
    if capture_stderr {
        cmd.stderr(Stdio::piped());
    } else {
        cmd.stderr(Stdio::null());
    }
    let mut child = cmd.spawn().ok()?;
    let reader = child.stderr.take().map(|mut stderr| {
        std::thread::spawn(move || {
            let mut buf = String::new();
            let _ = stderr.by_ref().take(64 * 1024).read_to_string(&mut buf);
            buf
        })
    });
    let start = Instant::now();
    let success = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.success(),
            Ok(None) if start.elapsed() < Duration::from_secs(30) => {
                std::thread::sleep(Duration::from_millis(10));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break false;
            }
        }
    };
    let captured = match reader {
        Some(handle) => handle.join().ok()?,
        None => String::new(),
    };
    success.then_some(captured)
}

fn generate_test_pattern(ffmpeg_bin: &Path, out: &Path) -> bool {
    run_bounded(
        Command::new(ffmpeg_bin)
            .args([
                "-y",
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=1280x720:rate=60:duration=2.0",
                "-pix_fmt",
                "yuv420p10le",
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
            ])
            .arg(out),
        false,
    )
    .is_some()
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
        OsString::from("--no-border"),
        OsString::from("--geometry=1920x1080"),
        OsString::from("--gpu-shader-cache=yes"),
        cache_arg,
        OsString::from("--untimed"),
        OsString::from(format!("--frames={BENCH_FRAMES_LIMIT}")),
        OsString::from("--ao=null"),
        OsString::from("--no-audio"),
        OsString::from("--idle=no"),
        OsString::from("--msg-level=all=error"),
        script_arg,
    ];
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

fn parse_benchmark_ms_per_frame(stderr: &str) -> Option<f64> {
    for line in stderr.lines().rev() {
        if let Some((_, rest)) = line.split_once(BENCH_MARKER) {
            let mut parts = rest.split_whitespace();
            let frames = parts.next()?.parse::<u64>().ok()?;
            let elapsed_ms = parts.next()?.parse::<f64>().ok()?;
            return compute_ms_per_frame(elapsed_ms, frames);
        }
    }
    None
}

fn benchmark_mpv(
    mpv_bin: &Path,
    sample: &Path,
    gpu_api: &str,
    shaders: &str,
    shader_cache_dir: &Path,
    script_path: &Path,
) -> Option<f64> {
    let args = build_mpv_benchmark_args(sample, gpu_api, shaders, shader_cache_dir, script_path);
    let mut cmd = Command::new(mpv_bin);
    cmd.args(&args);
    let stderr = run_bounded(&mut cmd, true)?;
    parse_benchmark_ms_per_frame(&stderr)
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
    fn builds_mpv_benchmark_args_with_1080p_surface_and_shader_cache() {
        let sample = Path::new("/tmp/pattern_720p10.mkv");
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

        assert!(args_with_shaders.contains(&"--no-config".to_string()));
        assert!(args_with_shaders.contains(&"--vo=gpu-next".to_string()));
        assert!(args_with_shaders.contains(&"--gpu-api=vulkan".to_string()));
        assert!(args_with_shaders.contains(&"--no-border".to_string()));
        assert!(args_with_shaders.contains(&"--geometry=1920x1080".to_string()));
        assert!(args_with_shaders.contains(&"--gpu-shader-cache=yes".to_string()));
        assert!(args_with_shaders.contains(&format!("--gpu-shader-cache-dir={}", cache.display())));
        assert!(args_with_shaders.contains(&"--untimed".to_string()));
        assert!(args_with_shaders.contains(&format!("--frames={BENCH_FRAMES_LIMIT}")));
        assert!(args_with_shaders.contains(&format!("--script={}", script.display())));
        let expected_shaders = "--glsl-shaders=CfL_Prediction.glsl:ArtCNN_C4F32.glsl".to_string();
        assert!(args_with_shaders.contains(&expected_shaders));
        assert_eq!(
            args_with_shaders.last().map(String::as_str),
            Some("/tmp/pattern_720p10.mkv")
        );

        let args_lite: Vec<String> = build_mpv_benchmark_args(sample, "d3d11", "", cache, script)
            .into_iter()
            .map(|s| s.to_string_lossy().into_owned())
            .collect();
        assert!(!args_lite.iter().any(|a| a.starts_with("--glsl-shaders=")));
        assert!(args_lite.contains(&"--gpu-api=d3d11".to_string()));
    }

    #[test]
    fn parses_steady_state_timing_and_rejects_invalid_samples() {
        let sample_stderr = "[bench] NEON_CAL 60 360.000000\n";
        let ms = parse_benchmark_ms_per_frame(sample_stderr).unwrap();
        assert!((ms - 6.0).abs() < 1e-6);

        let delta_stderr = "[bench] NEON_CAL 62 496.0\n";
        let ms_delta = parse_benchmark_ms_per_frame(delta_stderr).unwrap();
        assert!((ms_delta - 8.0).abs() < 1e-6);

        assert!(parse_benchmark_ms_per_frame("").is_none());
        assert!(parse_benchmark_ms_per_frame("[bench] NEON_CAL 0 120.0\n").is_none());
        assert!(parse_benchmark_ms_per_frame("[bench] NEON_CAL 60 0.0\n").is_none());
        assert!(parse_benchmark_ms_per_frame("[bench] NEON_CAL 60 -5.0\n").is_none());
        assert!(compute_ms_per_frame(f64::NAN, 60).is_none());
    }
}
