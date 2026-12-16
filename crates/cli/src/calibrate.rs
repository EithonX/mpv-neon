use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use neon_core::config::{HardwareTier, TargetOs};

use crate::hardware::HardwareProfile;
use crate::platform::InstallPaths;
use crate::provision::resolve_tool;

#[derive(Debug, Clone)]
pub struct CalibrationResult {
    pub chosen_tier: HardwareTier,
    pub used_live_benchmark: bool,
    pub measurements: Vec<(HardwareTier, f64)>,
}

pub fn run_calibration(paths: &InstallPaths, hw: &HardwareProfile) -> CalibrationResult {
    let temp_dir = std::env::temp_dir().join(format!("neon-cal-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&temp_dir);
    let sample_path = temp_dir.join("pattern_1080p10.mkv");

    let ffmpeg_bin = resolve_tool(&paths.root_dir, "ffmpeg");
    let ffmpeg_ok = generate_test_pattern(&ffmpeg_bin, &sample_path);
    let mut measurements = Vec::new();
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
            if let Some(ms_per_frame) =
                benchmark_mpv(&paths.mpv_bin, &sample_path, gpu_api, &shader_arg)
            {
                measurements.push((tier, ms_per_frame));
                if chosen.is_none() && ms_per_frame < 12.0 {
                    chosen = Some(tier);
                }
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

fn bounded_status(cmd: &mut Command) -> bool {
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
                "testsrc2=size=1920x1080:rate=60:duration=1.5",
                "-pix_fmt",
                "yuv420p10le",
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

fn benchmark_mpv(mpv_bin: &Path, sample: &Path, gpu_api: &str, shaders: &str) -> Option<f64> {
    let mut cmd = Command::new(mpv_bin);
    cmd.args([
        "--no-config",
        "--vo=gpu-next",
        &format!("--gpu-api={gpu_api}"),
        "--untimed",
        "--frames=60",
        "--ao=null",
        "--no-audio",
        "--idle=no",
        "--msg-level=all=error",
    ]);
    if !shaders.is_empty() {
        cmd.arg(format!("--glsl-shaders={shaders}"));
    }
    cmd.arg(sample);

    let start = Instant::now();
    let success = bounded_status(&mut cmd);
    let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
    if success && elapsed_ms > 1.0 {
        Some(elapsed_ms / 60.0)
    } else {
        None
    }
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
}
