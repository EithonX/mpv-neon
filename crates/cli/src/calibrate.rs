use std::ffi::OsString;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use neon_core::config::{HardwareTier, TargetOs};

use crate::hardware::HardwareProfile;
use crate::platform::InstallPaths;
use crate::provision::resolve_tool;
use crate::ui;

const BENCH_WARMUP_FRAMES: u64 = 30;
const BENCH_LAST_SAMPLE_FRAME: u64 = 90;
const MIN_BENCH_SAMPLES: u64 = 20;
const BENCH_WIDTH: u64 = 1920;
const BENCH_HEIGHT: u64 = 1080;
const HIGH_MAX_MS: f64 = 18.0;
const BALANCED_MAX_MS: f64 = 26.0;
const HIGH_PROBE_MAX_MS: f64 = 14.0;
const MAX_BENCH_DROPS: u64 = 3;
const CALIBRATION_TIMEOUT: Duration = Duration::from_secs(60);
const SAMPLE_TIMEOUT: Duration = Duration::from_secs(15);
static CANCELLED: AtomicBool = AtomicBool::new(false);

#[cfg(unix)]
struct InterruptGuard(libc::sigaction);

#[cfg(unix)]
extern "C" fn interrupt(_: libc::c_int) {
    CANCELLED.store(true, Ordering::Relaxed);
}

#[cfg(unix)]
impl InterruptGuard {
    fn install() -> std::io::Result<Self> {
        CANCELLED.store(false, Ordering::Relaxed);
        // SAFETY: Zero is valid for the sigaction storage before initialization.
        let mut action: libc::sigaction = unsafe { std::mem::zeroed() };
        action.sa_sigaction = interrupt as *const () as usize;
        // SAFETY: The mask is writable sigset_t storage.
        unsafe { libc::sigemptyset(&raw mut action.sa_mask) };
        let mut previous = std::mem::MaybeUninit::uninit();
        // SAFETY: Both sigaction pointers are valid for the duration of the call.
        if unsafe { libc::sigaction(libc::SIGINT, &raw const action, previous.as_mut_ptr()) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: Successful sigaction initialized the previous handler.
        Ok(Self(unsafe { previous.assume_init() }))
    }
}

#[cfg(unix)]
impl Drop for InterruptGuard {
    fn drop(&mut self) {
        // SAFETY: Restores the handler returned by sigaction.
        unsafe { libc::sigaction(libc::SIGINT, &raw const self.0, std::ptr::null_mut()) };
    }
}

#[cfg(windows)]
struct InterruptGuard;

#[cfg(windows)]
extern "system" fn interrupt(event: u32) -> i32 {
    if event == 0 || event == 1 {
        CANCELLED.store(true, Ordering::Relaxed);
        1
    } else {
        0
    }
}

#[cfg(windows)]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn SetConsoleCtrlHandler(handler: extern "system" fn(u32) -> i32, add: i32) -> i32;
}

#[cfg(windows)]
impl InterruptGuard {
    fn install() -> std::io::Result<Self> {
        CANCELLED.store(false, Ordering::Relaxed);
        // SAFETY: The handler has the required ABI and static lifetime.
        if unsafe { SetConsoleCtrlHandler(interrupt, 1) } == 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(Self)
    }
}

#[cfg(windows)]
impl Drop for InterruptGuard {
    fn drop(&mut self) {
        // SAFETY: Removes the same handler registered during installation.
        unsafe { SetConsoleCtrlHandler(interrupt, 0) };
    }
}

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

pub fn run_calibration(
    paths: &InstallPaths,
    hw: &HardwareProfile,
) -> Result<Option<CalibrationResult>, String> {
    let _interrupt = InterruptGuard::install()
        .map_err(|e| format!("Could not enable calibration cancellation: {e}"))?;
    let deadline = Instant::now() + CALIBRATION_TIMEOUT;
    let temp_dir = std::env::temp_dir().join(format!("neon-cal-{}", std::process::id()));
    std::fs::create_dir(&temp_dir)
        .map_err(|e| format!("Could not create calibration directory: {e}"))?;
    let _cleanup = crate::Cleanup(temp_dir.clone());
    let shader_cache_dir = paths.config_dir.join("cache").join("shaders");
    let _ = std::fs::create_dir_all(&shader_cache_dir);
    let sample_path = temp_dir.join("pattern_720p.mkv");

    let ffmpeg_bin = resolve_tool(&paths.root_dir, "ffmpeg");
    ui::subtitle("GPU test: up to 60 seconds. A 1920x1080 window will run uncapped.");
    ui::subtitle("The desktop may stutter. Press Esc in the test window or Ctrl+C here to cancel.");
    ui::status_live("Calibration", "generating sample...");
    let ffmpeg_ok = generate_test_pattern(
        &ffmpeg_bin,
        &sample_path,
        deadline.min(Instant::now() + SAMPLE_TIMEOUT),
    );
    if CANCELLED.load(Ordering::Relaxed) {
        return Ok(None);
    }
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
        let outcome = run_benchmark_session(
            paths,
            &sample_path,
            sep,
            &temp_dir,
            &shader_cache_dir,
            heuristic,
            deadline,
        );
        let Some(outcome) = outcome else {
            return Ok(None);
        };
        balanced_sample = outcome.balanced;
        high_sample = outcome.high;
        lite_sample = outcome.lite;
        window_mismatch = outcome.window_mismatch;
        for (label, sample) in [
            ("balanced", balanced_sample),
            ("high", high_sample),
            ("lite", lite_sample),
        ] {
            if let Some(sample) = sample {
                ui::detail(&format!("{label} {:.1} ms/frame", sample.ms_per_frame));
            }
        }
    }

    if CANCELLED.load(Ordering::Relaxed) {
        return Ok(None);
    }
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
    Ok(Some(CalibrationResult {
        chosen_tier,
        used_live_benchmark,
        summary_detail,
    }))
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

#[derive(Debug, Default, PartialEq)]
struct SessionOutcome {
    balanced: Option<BenchmarkSample>,
    high: Option<BenchmarkSample>,
    lite: Option<BenchmarkSample>,
    window_mismatch: Option<(u64, u64)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BenchReject {
    Invalid,
    Window(u64, u64),
    Aborted,
}

fn run_benchmark_session(
    paths: &InstallPaths,
    sample_path: &Path,
    sep: &str,
    temp_dir: &Path,
    shader_cache_dir: &Path,
    heuristic: HardwareTier,
    deadline: Instant,
) -> Option<SessionOutcome> {
    let balanced = tier_benchmark_shaders(&paths.config_dir, HardwareTier::Balanced);
    let high = tier_benchmark_shaders(&paths.config_dir, HardwareTier::High);
    let result_path = temp_dir.join("cal-session.txt");
    let script_path = temp_dir.join("bench-session.lua");
    ui::status_live("Calibration", "benchmarking in one window...");
    let mut outcome = SessionOutcome::default();
    for gpu_api in gpu_api_candidates(TargetOs::current()) {
        if CANCELLED.load(Ordering::Relaxed) {
            return None;
        }
        if Instant::now() >= deadline {
            break;
        }
        match benchmark_mpv(
            &paths.mpv_bin,
            sample_path,
            gpu_api,
            &balanced.as_deref().map(|v| v.join(sep)),
            &high.as_deref().map(|v| v.join(sep)),
            heuristic == HardwareTier::High,
            shader_cache_dir,
            &script_path,
            &result_path,
            deadline,
        ) {
            Ok(session) => return Some(session),
            Err(BenchReject::Window(w, h)) => {
                outcome.window_mismatch = Some((w, h));
                return Some(outcome);
            }
            Err(BenchReject::Aborted) => return None,
            Err(BenchReject::Invalid) if result_path.exists() => break,
            Err(BenchReject::Invalid) => {}
        }
    }
    Some(outcome)
}

fn bounded_status(cmd: &mut Command, deadline: Instant) -> bool {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let Ok(mut child) = cmd.spawn() else {
        return false;
    };
    while !CANCELLED.load(Ordering::Relaxed) && Instant::now() < deadline {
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

fn generate_test_pattern(ffmpeg_bin: &Path, out: &Path, deadline: Instant) -> bool {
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
        deadline,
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

fn lua_long_string(value: &str) -> String {
    let mut equals = "=".to_string();
    while value.contains(&format!("]{equals}]")) {
        equals.push('=');
    }
    format!("[{equals}[{value}]{equals}]")
}

fn build_bench_lua(
    result_path: &Path,
    balanced_shaders: &Option<String>,
    high_shaders: &Option<String>,
    heuristic_high: bool,
) -> String {
    let header = format!(
        "local out_path = {}\nlocal warmup = {}\nlocal last_sample = {}\nlocal probe_max = {}\nlocal heuristic_high = {}\nlocal balanced_shaders = {}\nlocal high_shaders = {}\n",
        lua_long_string(&result_path.to_string_lossy()),
        BENCH_WARMUP_FRAMES,
        BENCH_LAST_SAMPLE_FRAME,
        HIGH_PROBE_MAX_MS,
        heuristic_high,
        balanced_shaders
            .as_deref()
            .map_or_else(|| "nil".to_string(), lua_long_string),
        high_shaders
            .as_deref()
            .map_or_else(|| "nil".to_string(), lua_long_string),
    );
    header
        + r#"local tiers = {}
if balanced_shaders then tiers[#tiers + 1] = { name = "balanced", label = "Balanced", shaders = balanced_shaders } end
local high_tier = nil
if high_shaders then high_tier = { name = "high", label = "High", shaders = high_shaders } end
tiers[#tiers + 1] = { name = "lite", label = "Lite", shaders = "" }
local tier_idx = 0
local current = nil
local samples = {}
local results = {}
local frame_count = 0
local baseline_drops = nil
local win_w = 0
local win_h = 0
local window_stable = 1
local done = false
local overlay = mp.create_osd_overlay("ass-events")

local function show_overlay(label)
    overlay.data = "{\\an5\\fs36\\bord2}Neon calibration: " .. label .. "\\N{\\fs24}GPU benchmark running, desktop may stutter. Esc cancels."
    overlay:update()
end

local function write_all()
    if done then return end
    done = true
    local f = io.open(out_path, "w")
    if f then
        for _, line in ipairs(results) do f:write(line .. "\n") end
        f:close()
    end
    mp.commandv("quit")
end

local function median(values)
    if #values == 0 then return 0 end
    table.sort(values)
    local n = #values
    if n % 2 == 0 then return (values[n / 2] + values[n / 2 + 1]) / 2.0 end
    return values[math.ceil(n / 2)]
end

local start_tier
local function finish_tier()
    local med = median(samples)
    local drops = mp.get_property_number("frame-drop-count", 0)
    if baseline_drops then drops = math.max(0, drops - baseline_drops) end
    results[#results + 1] = string.format("%s %.6f %d %d %d %d %s %s %d",
        current.name, med, drops, #samples, win_w, win_h,
        mp.get_property("current-vo", ""), mp.get_property("gpu-api", ""), window_stable)
    if current.name == "balanced" and high_tier and (heuristic_high or (med > 0 and med < probe_max)) then
        table.insert(tiers, tier_idx + 1, high_tier)
        high_tier = nil
    end
    start_tier()
end

start_tier = function()
    tier_idx = tier_idx + 1
    current = tiers[tier_idx]
    if not current then
        write_all()
        return
    end
    samples = {}
    frame_count = 0
    baseline_drops = nil
    show_overlay(current.label)
    mp.set_property("glsl-shaders", current.shaders)
end

mp.observe_property("estimated-frame-number", "number", function(_, frame)
    if done or not current or not frame then return end
    frame_count = frame_count + 1
    if frame_count == warmup then
        baseline_drops = mp.get_property_number("frame-drop-count", 0)
        win_w = mp.get_property_number("osd-width", 0)
        win_h = mp.get_property_number("osd-height", 0)
    end
    if frame_count >= warmup and frame_count <= last_sample then
        if mp.get_property_number("osd-width", 0) ~= win_w
            or mp.get_property_number("osd-height", 0) ~= win_h then
            window_stable = 0
        end
        local vp = mp.get_property_native("vo-passes")
        if vp and vp.fresh and #vp.fresh > 0 then
            local total_ns = 0
            for _, pass in ipairs(vp.fresh) do
                local t = pass.last
                if not t or t <= 0 then t = pass.avg or 0 end
                total_ns = total_ns + t
            end
            if total_ns > 0 then samples[#samples + 1] = total_ns / 1e6 end
        end
    elseif frame_count > last_sample then
        finish_tier()
    end
end)

local function abort()
    if done then return end
    done = true
    local f = io.open(out_path, "w")
    if f then
        f:write("aborted\n")
        f:close()
    end
    mp.commandv("quit")
end
mp.add_forced_key_binding("ESC", "neon-cal-abort", abort)
mp.add_forced_key_binding("Ctrl+c", "neon-cal-interrupt", abort)
mp.add_forced_key_binding("CLOSE_WIN", "neon-cal-close", abort)

mp.register_event("file-loaded", function()
    if tier_idx == 0 then
        local f = io.open(out_path, "w")
        if f then
            f:write("started\n")
            f:close()
        end
        start_tier()
    end
end)
"#
}

fn build_mpv_benchmark_args(
    sample: &Path,
    gpu_api: &str,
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
        OsString::from("--border=yes"),
        OsString::from("--cursor-autohide=no"),
        OsString::from("--ontop=no"),
        OsString::from("--osc=no"),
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
        OsString::from("--loop-file=inf"),
        OsString::from("--msg-level=all=error"),
        script_arg,
    ];
    if !cfg!(windows) {
        args.push(OsString::from("--focus-on=never"));
    }
    match gpu_api {
        "vulkan" => args.push(OsString::from("--vulkan-swap-mode=immediate")),
        "opengl" => args.push(OsString::from("--opengl-swapinterval=0")),
        "d3d11" => args.push(OsString::from("--d3d11-sync-interval=0")),
        _ => {}
    }
    args.push(sample.as_os_str().to_os_string());
    args
}

fn parse_benchmark_result(raw: &str, gpu_api: &str) -> Result<SessionOutcome, BenchReject> {
    let mut outcome = SessionOutcome::default();
    for line in raw.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if line == "aborted" {
            return Err(BenchReject::Aborted);
        }
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() != 9 {
            return Err(BenchReject::Invalid);
        }
        let ms_per_frame = parts[1].parse::<f64>().map_err(|_| BenchReject::Invalid)?;
        let drops = parts[2].parse::<u64>().map_err(|_| BenchReject::Invalid)?;
        let samples = parts[3].parse::<u64>().map_err(|_| BenchReject::Invalid)?;
        let width = parts[4].parse::<u64>().map_err(|_| BenchReject::Invalid)?;
        let height = parts[5].parse::<u64>().map_err(|_| BenchReject::Invalid)?;
        if width != BENCH_WIDTH || height != BENCH_HEIGHT || parts[8] != "1" {
            return Err(BenchReject::Window(width, height));
        }
        if samples < MIN_BENCH_SAMPLES
            || !ms_per_frame.is_finite()
            || ms_per_frame <= 0.0
            || parts[6] != "gpu-next"
            || parts[7] != gpu_api
        {
            return Err(BenchReject::Invalid);
        }
        let sample = BenchmarkSample {
            ms_per_frame,
            drops,
        };
        let slot = match parts[0] {
            "balanced" => &mut outcome.balanced,
            "high" => &mut outcome.high,
            "lite" => &mut outcome.lite,
            _ => return Err(BenchReject::Invalid),
        };
        if slot.replace(sample).is_some() {
            return Err(BenchReject::Invalid);
        }
    }
    if outcome.lite.is_some() {
        Ok(outcome)
    } else {
        Err(BenchReject::Invalid)
    }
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

#[allow(clippy::too_many_arguments)]
fn benchmark_mpv(
    mpv_bin: &Path,
    sample: &Path,
    gpu_api: &str,
    balanced_shaders: &Option<String>,
    high_shaders: &Option<String>,
    heuristic_high: bool,
    shader_cache_dir: &Path,
    script_path: &Path,
    result_path: &Path,
    deadline: Instant,
) -> Result<SessionOutcome, BenchReject> {
    let _ = std::fs::remove_file(result_path);
    std::fs::write(
        script_path,
        build_bench_lua(result_path, balanced_shaders, high_shaders, heuristic_high),
    )
    .map_err(|_| BenchReject::Invalid)?;
    let args = build_mpv_benchmark_args(sample, gpu_api, shader_cache_dir, script_path);
    let mut cmd = Command::new(mpv_bin);
    cmd.args(&args);
    let completed = bounded_status(&mut cmd, deadline);
    if CANCELLED.load(Ordering::Relaxed) {
        return Err(BenchReject::Aborted);
    }
    let raw = std::fs::read_to_string(result_path).map_err(|_| BenchReject::Invalid)?;
    if raw.trim() == "aborted" {
        return Err(BenchReject::Aborted);
    }
    if !completed {
        return Err(BenchReject::Invalid);
    }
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

        let args_with_shaders: Vec<String> =
            build_mpv_benchmark_args(sample, "vulkan", cache, script)
                .into_iter()
                .map(|s| s.to_string_lossy().into_owned())
                .collect();

        for expected in [
            "--no-config",
            "--vo=gpu-next",
            "--gpu-api=vulkan",
            "--hwdec=auto-safe",
            "--border=yes",
            "--cursor-autohide=no",
            "--ontop=no",
            "--osc=no",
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
            "--loop-file=inf",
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
        let lua = build_bench_lua(
            Path::new("/tmp/cal.txt"),
            &Some("b.glsl".to_string()),
            &Some("h.glsl".to_string()),
            true,
        );
        assert!(lua.contains("baseline_drops"));
        assert!(lua.contains("warmup = 30"));
        assert!(lua.contains("last_sample = 90"));
        assert!(lua.contains("neon-cal-abort"));
        assert!(lua.contains("create_osd_overlay"));
        assert!(lua.contains("current-vo"));
        assert!(lua.contains("osd-width"));
        assert!(args_with_shaders.contains(&format!("--gpu-shader-cache-dir={}", cache.display())));
        assert!(args_with_shaders.contains(&format!("--script={}", script.display())));
        assert!(
            !args_with_shaders
                .iter()
                .any(|a| a.starts_with("--glsl-shaders="))
        );
        assert!(lua.contains("balanced_shaders = [=[b.glsl]=]"));
        assert!(lua.contains("start_tier"));
        assert_eq!(
            args_with_shaders.last().map(String::as_str),
            Some("/tmp/pattern_720p.mkv")
        );

        let args_lite: Vec<String> = build_mpv_benchmark_args(sample, "d3d11", cache, script)
            .into_iter()
            .map(|s| s.to_string_lossy().into_owned())
            .collect();
        assert!(!args_lite.iter().any(|a| a.starts_with("--glsl-shaders=")));
        assert!(args_lite.contains(&"--gpu-api=d3d11".to_string()));
        assert!(args_lite.contains(&"--hwdec=auto-safe".to_string()));
        assert!(args_lite.contains(&"--d3d11-sync-interval=0".to_string()));
        assert!(
            build_mpv_benchmark_args(sample, "opengl", cache, script)
                .iter()
                .any(|s| s.to_string_lossy() == "--opengl-swapinterval=0")
        );
    }

    #[test]
    fn parses_median_results_and_enforces_24fps_tier_thresholds() {
        let session = parse_benchmark_result(
            "balanced 16.500000 1 40 1920 1080 gpu-next vulkan 1\nlite 4.000000 0 40 1920 1080 gpu-next vulkan 1\n",
            "vulkan",
        )
        .unwrap();
        let sample = session.balanced.unwrap();
        assert!((sample.ms_per_frame - 16.5).abs() < 1e-6);
        assert_eq!(sample.drops, 1);
        assert!(session.lite.is_some());
        assert!(session.high.is_none());

        for raw in [
            "",
            "balanced 0.0 0 40 1920 1080 gpu-next vulkan 1\n",
            "balanced -5.0 0 40 1920 1080 gpu-next vulkan 1\n",
            "balanced NaN 0 40 1920 1080 gpu-next vulkan 1\n",
            "balanced 12.0\n",
            "balanced 12.0 0 40 1920 1080 gpu-next vulkan 1\n",
            "lite 4.0 0 40 1920 1080 gpu-next vulkan 1\nlite 4.0 0 40 1920 1080 gpu-next vulkan 1\n",
            "balanced 12.0 0 19 1920 1080 gpu-next vulkan 1\n",
            "balanced 12.0 0 40 1920 1080 gpu vulkan 1\n",
            "balanced 12.0 0 40 1920 1080 gpu-next opengl 1\n",
        ] {
            assert_eq!(
                parse_benchmark_result(raw, "vulkan"),
                Err(BenchReject::Invalid),
                "{raw}"
            );
        }
        assert_eq!(
            parse_benchmark_result("aborted\n", "vulkan"),
            Err(BenchReject::Aborted)
        );
        assert_eq!(
            parse_benchmark_result("balanced 12.0 0 40 1280 720 gpu-next vulkan 1\n", "vulkan"),
            Err(BenchReject::Window(1280, 720))
        );
        assert_eq!(
            parse_benchmark_result("balanced 12.0 0 40 1920 1080 gpu-next vulkan 0\n", "vulkan"),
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
    fn lua_path_delimiter_preserves_path() {
        assert_eq!(lua_long_string("/tmp/cal]=]dir"), "[==[/tmp/cal]=]dir]==]");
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
