use std::ffi::OsString;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use neon_core::config::{HardwareTier, TargetOs};

use crate::hardware::HardwareProfile;
use crate::platform::InstallPaths;
use crate::provision::resolve_tool;
use crate::ui;

const BENCH_FRAMES_LIMIT: u64 = 150;
const MIN_BENCH_SAMPLES: u64 = 20;
const BENCH_WIDTH: u64 = 1920;
const BENCH_HEIGHT: u64 = 1080;
const HIGH_MAX_MS: f64 = 18.0;
const BALANCED_MAX_MS: f64 = 26.0;
const HIGH_PROBE_MAX_MS: f64 = 14.0;
const MAX_BENCH_DROPS: u64 = 3;

#[derive(Debug, Clone)]
pub struct CalibrationResult {
    pub chosen_tier: HardwareTier,
    pub used_live_benchmark: bool,
    pub summary_detail: String,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct BenchmarkSample {
    ms_per_frame: f64,
    drops: u64,
}

pub fn run_calibration(paths: &InstallPaths, hw: &HardwareProfile) -> CalibrationResult {
    let temp_dir = std::env::temp_dir().join(format!("neon-cal-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&temp_dir);
    let shader_cache_dir = paths.config_dir.join("cache").join("shaders");
    let _ = std::fs::create_dir_all(&shader_cache_dir);
    let sample_path = temp_dir.join("pattern_720p.mkv");

    let ffmpeg_bin = resolve_tool(&paths.root_dir, "ffmpeg");
    ui::status_live("Calibration", "generating sample...");
    let ffmpeg_ok = generate_test_pattern(&ffmpeg_bin, &sample_path);
    let heuristic = hw.heuristic_tier();

    let mut balanced_sample: Option<BenchmarkSample> = None;
    let mut high_sample: Option<BenchmarkSample> = None;
    let mut lite_sample: Option<BenchmarkSample> = None;

    let mut window_mismatch: Option<(u64, u64)> = None;
    if ffmpeg_ok && sample_path.is_file() {
        let sep = if cfg!(target_os = "windows") {
            ";"
        } else {
            ":"
        };
        let mut preferred_api: Option<&str> = None;
        let balanced = run_tier_benchmark(
            paths,
            &sample_path,
            sep,
            &temp_dir,
            &shader_cache_dir,
            HardwareTier::Balanced,
            &mut preferred_api,
        );
        balanced_sample = balanced.sample;
        window_mismatch = window_mismatch.or(balanced.window_mismatch);

        if should_benchmark_high(balanced_sample.as_ref(), heuristic) {
            let high = run_tier_benchmark(
                paths,
                &sample_path,
                sep,
                &temp_dir,
                &shader_cache_dir,
                HardwareTier::High,
                &mut preferred_api,
            );
            high_sample = high.sample;
            window_mismatch = window_mismatch.or(high.window_mismatch);
        }

        let lite = run_tier_benchmark(
            paths,
            &sample_path,
            sep,
            &temp_dir,
            &shader_cache_dir,
            HardwareTier::Lite,
            &mut preferred_api,
        );
        lite_sample = lite.sample;
        window_mismatch = window_mismatch.or(lite.window_mismatch);
    }

    let _ = std::fs::remove_dir_all(&temp_dir);
    ui::clear_live();

    let (chosen_tier, used_live_benchmark) = select_calibrated_tier(
        high_sample.as_ref(),
        balanced_sample.as_ref(),
        lite_sample.as_ref(),
        heuristic,
    );
    let summary_detail = format_summary_detail(
        used_live_benchmark,
        high_sample.as_ref(),
        balanced_sample.as_ref(),
        lite_sample.as_ref(),
        &hw.gpu_name,
        window_mismatch,
    );
    CalibrationResult {
        chosen_tier,
        used_live_benchmark,
        summary_detail,
    }
}

fn format_summary_detail(
    used_live_benchmark: bool,
    high: Option<&BenchmarkSample>,
    balanced: Option<&BenchmarkSample>,
    lite: Option<&BenchmarkSample>,
    gpu_name: &str,
    window_mismatch: Option<(u64, u64)>,
) -> String {
    let window_note = window_mismatch
        .map(|(w, h)| format!("benchmark window {w}x{h}, need {BENCH_WIDTH}x{BENCH_HEIGHT}"));
    if !used_live_benchmark {
        return match window_note {
            Some(note) => format!("heuristic for {gpu_name} ({note})"),
            None => format!("heuristic for {gpu_name}"),
        };
    }
    let mut parts = Vec::new();
    for (label, sample) in [("high", high), ("balanced", balanced), ("lite", lite)] {
        if let Some(s) = sample {
            parts.push(format!("{label} {:.1}ms", s.ms_per_frame));
        }
    }
    if let Some(note) = window_note {
        parts.push(note);
    }
    parts.join(", ")
}

fn gpu_api_candidates(os: TargetOs) -> &'static [&'static str] {
    match os {
        TargetOs::Windows => &["d3d11", "vulkan", "opengl"],
        TargetOs::Linux | TargetOs::MacOs => &["vulkan", "opengl"],
    }
}

#[derive(Debug, Default)]
struct TierOutcome {
    sample: Option<BenchmarkSample>,
    window_mismatch: Option<(u64, u64)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BenchReject {
    Invalid,
    Window(u64, u64),
}

fn run_tier_benchmark(
    paths: &InstallPaths,
    sample_path: &Path,
    sep: &str,
    temp_dir: &Path,
    shader_cache_dir: &Path,
    tier: HardwareTier,
    preferred_api: &mut Option<&str>,
) -> TierOutcome {
    let Some(shaders) = tier_benchmark_shaders(&paths.config_dir, tier) else {
        return TierOutcome::default();
    };
    let shader_arg = shaders.join(sep);
    let result_path = temp_dir.join(format!("cal-{}.txt", tier.as_str()));
    let script_path = temp_dir.join(format!("bench-{}.lua", tier.as_str()));
    ui::status_live("Calibration", &format!("benchmarking {}...", tier.as_str()));
    let candidates = gpu_api_candidates(TargetOs::current());
    let mut ordered: Vec<&str> = Vec::with_capacity(candidates.len());
    if let Some(preferred) = *preferred_api
        && candidates.contains(&preferred)
    {
        ordered.push(preferred);
    }
    for api in candidates {
        if !ordered.contains(api) {
            ordered.push(api);
        }
    }
    let mut outcome = TierOutcome::default();
    for gpu_api in ordered {
        match benchmark_mpv(
            &paths.mpv_bin,
            sample_path,
            gpu_api,
            &shader_arg,
            shader_cache_dir,
            &script_path,
            &result_path,
        ) {
            Ok(sample) => {
                *preferred_api = Some(gpu_api);
                outcome.sample = Some(sample);
                return outcome;
            }
            Err(BenchReject::Window(w, h)) => {
                outcome.window_mismatch = outcome.window_mismatch.or(Some((w, h)));
            }
            Err(BenchReject::Invalid) => {}
        }
    }
    outcome
}

fn bounded_status(cmd: &mut Command) -> bool {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let Ok(mut child) = cmd.spawn() else {
        return false;
    };
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(60) {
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
                "testsrc2=size=1280x720:rate=24:duration=6.0",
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
local samples = {{}}
local wrote = false
local baseline_drops = nil
local last_frame = -1
local win_w = 0
local win_h = 0
local window_stable = 1

local function write_result()
    if wrote then
        return
    end
    wrote = true
    local med_ms = 0
    if #samples > 0 then
        table.sort(samples)
        local n = #samples
        med_ms = samples[math.ceil(n / 2)]
        if n % 2 == 0 then
            med_ms = (samples[n / 2] + samples[n / 2 + 1]) / 2.0
        end
    end
    local drops = mp.get_property_number("frame-drop-count", 0)
    if baseline_drops then
        drops = math.max(0, drops - baseline_drops)
    end
    if win_w == 0 then
        win_w = mp.get_property_number("osd-width", 0)
        win_h = mp.get_property_number("osd-height", 0)
    end
    local vo = mp.get_property("current-vo", "")
    local api = mp.get_property("gpu-api", "")
    local f = io.open(out_path, "w")
    if f then
        f:write(string.format("%.6f %d %d %d %d %s %s %d\n", med_ms, drops, #samples, win_w, win_h, vo, api, window_stable))
        f:close()
    end
    mp.commandv("quit")
end

mp.observe_property("estimated-frame-number", "number", function(_, frame)
    if wrote or not frame then
        return
    end
    if frame >= 60 and baseline_drops == nil then
        baseline_drops = mp.get_property_number("frame-drop-count", 0)
        win_w = mp.get_property_number("osd-width", 0)
        win_h = mp.get_property_number("osd-height", 0)
    end
    if frame >= 60 and frame <= 132 and frame ~= last_frame then
        last_frame = frame
        if mp.get_property_number("osd-width", 0) ~= win_w
            or mp.get_property_number("osd-height", 0) ~= win_h then
            window_stable = 0
        end
        local vp = mp.get_property_native("vo-passes")
        if vp and vp.fresh and #vp.fresh > 0 then
            local total_ns = 0
            for _, pass in ipairs(vp.fresh) do
                local t = pass.last
                if not t or t <= 0 then
                    t = pass.avg or 0
                end
                total_ns = total_ns + t
            end
            if total_ns > 0 then
                samples[#samples + 1] = total_ns / 1e6
            end
        end
    elseif frame > 132 then
        write_result()
    end
end)

mp.register_event("end-file", write_result)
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
        OsString::from("--hwdec=auto-safe"),
        OsString::from("--border=no"),
        OsString::from("--force-window=yes"),
        OsString::from("--hidpi-window-scale=no"),
        OsString::from("--window-scale=1.0"),
        OsString::from("--geometry=1920x1080"),
        OsString::from("--untimed=yes"),
        OsString::from("--video-sync=desync"),
        OsString::from("--title=Neon GPU Calibration"),
        OsString::from("--gpu-shader-cache=yes"),
        cache_arg,
        OsString::from("--audio=no"),
        OsString::from("--idle=no"),
        OsString::from(format!("--frames={BENCH_FRAMES_LIMIT}")),
        OsString::from("--msg-level=all=error"),
        script_arg,
    ];
    match gpu_api {
        "vulkan" => args.push(OsString::from("--vulkan-swap-mode=immediate")),
        "opengl" => args.push(OsString::from("--opengl-swapinterval=0")),
        "d3d11" => args.push(OsString::from("--d3d11-sync-interval=0")),
        _ => {}
    }
    if !shaders.is_empty() {
        args.push(OsString::from(format!("--glsl-shaders={shaders}")));
    }
    args.push(sample.as_os_str().to_os_string());
    args
}

fn parse_benchmark_result(raw: &str, gpu_api: &str) -> Result<BenchmarkSample, BenchReject> {
    let line = raw.lines().next().ok_or(BenchReject::Invalid)?.trim();
    let parts: Vec<&str> = line.split_whitespace().collect();
    if parts.len() != 8 {
        return Err(BenchReject::Invalid);
    }
    let ms_per_frame = parts[0].parse::<f64>().map_err(|_| BenchReject::Invalid)?;
    let drops = parts[1].parse::<u64>().map_err(|_| BenchReject::Invalid)?;
    let samples = parts[2].parse::<u64>().map_err(|_| BenchReject::Invalid)?;
    let width = parts[3].parse::<u64>().map_err(|_| BenchReject::Invalid)?;
    let height = parts[4].parse::<u64>().map_err(|_| BenchReject::Invalid)?;
    if width != BENCH_WIDTH || height != BENCH_HEIGHT || parts[7] != "1" {
        return Err(BenchReject::Window(width, height));
    }
    if samples < MIN_BENCH_SAMPLES
        || !ms_per_frame.is_finite()
        || ms_per_frame <= 0.0
        || parts[5] != "gpu-next"
        || parts[6] != gpu_api
    {
        return Err(BenchReject::Invalid);
    }
    Ok(BenchmarkSample {
        ms_per_frame,
        drops,
    })
}

fn should_benchmark_high(balanced: Option<&BenchmarkSample>, heuristic: HardwareTier) -> bool {
    heuristic == HardwareTier::High || balanced.is_some_and(|s| s.ms_per_frame < HIGH_PROBE_MAX_MS)
}

fn tier_accepted(tier: HardwareTier, sample: &BenchmarkSample) -> bool {
    match tier {
        HardwareTier::High => sample.ms_per_frame < HIGH_MAX_MS && sample.drops <= MAX_BENCH_DROPS,
        HardwareTier::Balanced => {
            sample.ms_per_frame < BALANCED_MAX_MS && sample.drops <= MAX_BENCH_DROPS
        }
        HardwareTier::Lite | HardwareTier::Purist => true,
    }
}

fn select_calibrated_tier(
    high: Option<&BenchmarkSample>,
    balanced: Option<&BenchmarkSample>,
    lite: Option<&BenchmarkSample>,
    heuristic: HardwareTier,
) -> (HardwareTier, bool) {
    if high.is_some_and(|s| tier_accepted(HardwareTier::High, s)) {
        return (HardwareTier::High, true);
    }
    if balanced.is_some_and(|s| tier_accepted(HardwareTier::Balanced, s)) {
        return (HardwareTier::Balanced, true);
    }
    if high.is_some() || balanced.is_some() {
        return (HardwareTier::Lite, true);
    }
    let _ = lite;
    (heuristic, false)
}

fn benchmark_mpv(
    mpv_bin: &Path,
    sample: &Path,
    gpu_api: &str,
    shaders: &str,
    shader_cache_dir: &Path,
    script_path: &Path,
    result_path: &Path,
) -> Result<BenchmarkSample, BenchReject> {
    let _ = std::fs::remove_file(result_path);
    std::fs::write(script_path, build_bench_lua(result_path)).map_err(|_| BenchReject::Invalid)?;
    let args = build_mpv_benchmark_args(sample, gpu_api, shaders, shader_cache_dir, script_path);
    let mut cmd = Command::new(mpv_bin);
    cmd.args(&args);
    if !bounded_status(&mut cmd) {
        return Err(BenchReject::Invalid);
    }
    let raw = std::fs::read_to_string(result_path).map_err(|_| BenchReject::Invalid)?;
    parse_benchmark_result(&raw, gpu_api)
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
    fn builds_uncapped_mpv_benchmark_args_per_gpu_api() {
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
            "--hwdec=auto-safe",
            "--border=no",
            "--force-window=yes",
            "--window-scale=1.0",
            "--untimed=yes",
            "--video-sync=desync",
            "--vulkan-swap-mode=immediate",
            "--hidpi-window-scale=no",
            "--geometry=1920x1080",
            "--title=Neon GPU Calibration",
            "--gpu-shader-cache=yes",
            "--audio=no",
            "--idle=no",
            "--frames=150",
        ] {
            assert!(
                args_with_shaders.contains(&expected.to_string()),
                "missing flag {expected}"
            );
        }
        for forbidden in [
            "--hwdec=no",
            "--video-sync=display-desync",
            "--d3d11-sync-interval=0",
            "--opengl-swapinterval=0",
        ] {
            assert!(
                !args_with_shaders.contains(&forbidden.to_string()),
                "unexpected flag {forbidden} for vulkan"
            );
        }
        assert_eq!(
            gpu_api_candidates(TargetOs::Windows),
            ["d3d11", "vulkan", "opengl"]
        );
        assert_eq!(gpu_api_candidates(TargetOs::Linux), ["vulkan", "opengl"]);
        assert_eq!(gpu_api_candidates(TargetOs::MacOs), ["vulkan", "opengl"]);
        let lua = build_bench_lua(Path::new("/tmp/cal.txt"));
        assert!(lua.contains("baseline_drops"));
        assert!(lua.contains("frame >= 60"));
        assert!(lua.contains("current-vo"));
        assert!(lua.contains("osd-width"));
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
        assert!(args_lite.contains(&"--hwdec=auto-safe".to_string()));
        assert!(args_lite.contains(&"--d3d11-sync-interval=0".to_string()));
        let args_gl: Vec<String> = build_mpv_benchmark_args(sample, "opengl", "", cache, script)
            .into_iter()
            .map(|s| s.to_string_lossy().into_owned())
            .collect();
        assert!(args_gl.contains(&"--opengl-swapinterval=0".to_string()));
    }

    #[test]
    fn parses_median_results_and_enforces_24fps_tier_thresholds() {
        let sample =
            parse_benchmark_result("16.500000 1 40 1920 1080 gpu-next vulkan 1\n", "vulkan")
                .unwrap();
        assert!((sample.ms_per_frame - 16.5).abs() < 1e-6);
        assert_eq!(sample.drops, 1);

        for raw in [
            "",
            "0.0 0 40 1920 1080 gpu-next vulkan 1\n",
            "-5.0 0 40 1920 1080 gpu-next vulkan 1\n",
            "NaN 0 40 1920 1080 gpu-next vulkan 1\n",
            "12.0\n",
            "12.0 0 19 1920 1080 gpu-next vulkan 1\n",
            "12.0 0 40 1920 1080 gpu vulkan 1\n",
            "12.0 0 40 1920 1080 gpu-next opengl 1\n",
        ] {
            assert_eq!(
                parse_benchmark_result(raw, "vulkan"),
                Err(BenchReject::Invalid),
                "{raw}"
            );
        }
        assert_eq!(
            parse_benchmark_result("12.0 0 40 1280 720 gpu-next vulkan 1\n", "vulkan"),
            Err(BenchReject::Window(1280, 720))
        );
        assert_eq!(
            parse_benchmark_result("12.0 0 40 1920 1080 gpu-next vulkan 0\n", "vulkan"),
            Err(BenchReject::Window(1920, 1080))
        );

        let fast = BenchmarkSample {
            ms_per_frame: 12.0,
            drops: 0,
        };
        let mid = BenchmarkSample {
            ms_per_frame: 22.0,
            drops: 2,
        };
        let drop_heavy = BenchmarkSample {
            ms_per_frame: 15.0,
            drops: 4,
        };
        let slow = BenchmarkSample {
            ms_per_frame: 30.0,
            drops: 0,
        };
        let lite = BenchmarkSample {
            ms_per_frame: 5.0,
            drops: 0,
        };

        assert!(should_benchmark_high(Some(&fast), HardwareTier::Balanced));
        assert!(!should_benchmark_high(Some(&mid), HardwareTier::Balanced));
        assert!(should_benchmark_high(Some(&mid), HardwareTier::High));

        assert_eq!(
            select_calibrated_tier(Some(&fast), Some(&fast), Some(&lite), HardwareTier::High),
            (HardwareTier::High, true)
        );
        assert_eq!(
            select_calibrated_tier(None, Some(&mid), Some(&lite), HardwareTier::Balanced),
            (HardwareTier::Balanced, true)
        );
        assert_eq!(
            select_calibrated_tier(
                Some(&drop_heavy),
                Some(&drop_heavy),
                Some(&lite),
                HardwareTier::Balanced
            ),
            (HardwareTier::Lite, true)
        );
        assert_eq!(
            select_calibrated_tier(None, Some(&slow), Some(&lite), HardwareTier::Balanced),
            (HardwareTier::Lite, true)
        );
        assert_eq!(
            select_calibrated_tier(None, None, None, HardwareTier::Balanced),
            (HardwareTier::Balanced, false)
        );
        assert_eq!(
            format_summary_detail(
                true,
                None,
                Some(&BenchmarkSample {
                    ms_per_frame: 49.6,
                    drops: 2,
                }),
                Some(&BenchmarkSample {
                    ms_per_frame: 3.6,
                    drops: 0,
                }),
                "Intel Iris Xe",
                None,
            ),
            "balanced 49.6ms, lite 3.6ms"
        );
        assert_eq!(
            format_summary_detail(
                false,
                None,
                None,
                None,
                "Intel(R) Iris(R) Xe Graphics",
                None
            ),
            "heuristic for Intel(R) Iris(R) Xe Graphics"
        );
        assert_eq!(
            format_summary_detail(false, None, None, None, "GPU", Some((1280, 720))),
            "heuristic for GPU (benchmark window 1280x720, need 1920x1080)"
        );
    }

    #[test]
    fn missing_shader_benchmarks_fall_back_to_heuristic_instead_of_lite() {
        let lite_only = BenchmarkSample {
            ms_per_frame: 4.0,
            drops: 0,
        };
        assert_eq!(
            select_calibrated_tier(None, None, Some(&lite_only), HardwareTier::High),
            (HardwareTier::High, false)
        );
        let slow_balanced = BenchmarkSample {
            ms_per_frame: 35.0,
            drops: 5,
        };
        assert_eq!(
            select_calibrated_tier(
                None,
                Some(&slow_balanced),
                Some(&lite_only),
                HardwareTier::High
            ),
            (HardwareTier::Lite, true)
        );
    }
}
