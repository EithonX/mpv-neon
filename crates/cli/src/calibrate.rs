use std::path::Path;
use std::process::Command;
use std::time::Instant;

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
            let shaders = tier_benchmark_shaders(&paths.config_dir, tier);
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
        None => CalibrationResult {
            chosen_tier: hw.heuristic_tier(),
            used_live_benchmark: false,
            measurements,
        },
    }
}

fn generate_test_pattern(ffmpeg_bin: &Path, out: &Path) -> bool {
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
        .arg(out)
        .status()
        .is_ok_and(|s| s.success())
}

fn tier_benchmark_shaders(config_dir: &Path, tier: HardwareTier) -> Vec<String> {
    let candidates: &[&str] = match tier {
        HardwareTier::High => &["shaders/CfL_Prediction.glsl", "shaders/ArtCNN_C4F32.glsl"],
        HardwareTier::Balanced => &[
            "shaders/CfL_Prediction_Lite.glsl",
            "shaders/ArtCNN_C4F16.glsl",
        ],
        HardwareTier::Lite | HardwareTier::Purist => &[],
    };
    candidates
        .iter()
        .map(|rel| config_dir.join(rel))
        .filter(|p| p.is_file())
        .map(|p| p.to_string_lossy().into_owned())
        .collect()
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
    let status = cmd.status().ok()?;
    let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
    if status.success() && elapsed_ms > 1.0 {
        Some(elapsed_ms / 60.0)
    } else {
        None
    }
}
