use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use neon_core::config::{HardwareTier, TargetOs};
use neon_core::workload::{ProbeEvidence, ProbeVerdict, SampleDepth, Workload, WorkloadMode};

use crate::hardware::HardwareProfile;
use crate::platform::InstallPaths;
use crate::provision::resolve_tool;
use crate::ui;

const SAMPLE_DURATION_SECS: u64 = 6;
const BENCH_WARMUP_FRAMES: u64 = 30;
const BENCH_LAST_SAMPLE_FRAME: u64 = 90;
const MIN_BENCH_SAMPLES: u64 = 40;
const MAX_BENCH_SAMPLES: u64 = BENCH_LAST_SAMPLE_FRAME - BENCH_WARMUP_FRAMES;
const REJECT_SAMPLES: u64 = 12;
const REJECT_MARGIN: f64 = 1.15;
const PHASE_STARTUP_TIMEOUT: Duration = Duration::from_secs(12);
const CINEMA_SHADER_STARTUP_TIMEOUT: Duration = Duration::from_secs(30);
const PHASE_PLAYBACK_TIMEOUT: Duration = Duration::from_secs(12);
const NORMAL: [u64; 2] = [SOURCE_WIDTH, SOURCE_HEIGHT];
const COMPACT: [u64; 2] = [854, 480];
const SOURCE_WIDTH: u64 = 1280;
const SOURCE_HEIGHT: u64 = 720;
const MIN_BENCH_WIDTH: u64 = SOURCE_WIDTH * 13 / 10 + 1;
const MIN_BENCH_HEIGHT: u64 = SOURCE_HEIGHT * 13 / 10 + 1;
const CINEMA_BUDGET_MS: f64 = 1000.0 / 24.0;
const HIGH_MAX_MS: f64 = CINEMA_BUDGET_MS * 0.70;
const BALANCED_MAX_MS: f64 = CINEMA_BUDGET_MS * 0.75;
const HIGH_P95_MS: f64 = CINEMA_BUDGET_MS * 0.82;
const BALANCED_P95_MS: f64 = CINEMA_BUDGET_MS * 0.90;
const MAX_BENCH_DROPS: u64 = 1;
const CALIBRATION_TIMEOUT: Duration = Duration::from_secs(60);
const SAMPLE_TIMEOUT: Duration = Duration::from_secs(15);
const SUPPLEMENT_MIN_TIME: Duration = Duration::from_secs(18);
const SUPPLEMENT_MAX_TIME: Duration = Duration::from_secs(20);
const FINISH_RESERVE: Duration = Duration::from_secs(1);
static CANCELLED: AtomicBool = AtomicBool::new(false);
static CANCEL_SIGNAL: AtomicI32 = AtomicI32::new(0);

#[cfg(unix)]
struct InterruptGuard(Vec<(libc::c_int, libc::sigaction)>);

#[cfg(unix)]
extern "C" fn interrupt(signal: libc::c_int) {
    CANCEL_SIGNAL.store(signal, Ordering::Relaxed);
    CANCELLED.store(true, Ordering::Relaxed);
}

#[cfg(unix)]
impl InterruptGuard {
    fn install() -> std::io::Result<Self> {
        CANCELLED.store(false, Ordering::Relaxed);
        CANCEL_SIGNAL.store(0, Ordering::Relaxed);
        let mut guard = Self(Vec::new());
        for signal in [libc::SIGINT, libc::SIGTERM] {
            // SAFETY: Zero is valid for the sigaction storage before initialization.
            let mut action: libc::sigaction = unsafe { std::mem::zeroed() };
            action.sa_sigaction = interrupt as *const () as usize;
            // SAFETY: The mask is writable sigset_t storage.
            unsafe { libc::sigemptyset(&raw mut action.sa_mask) };
            let mut previous = std::mem::MaybeUninit::uninit();
            // SAFETY: Both sigaction pointers are valid for the duration of the call.
            if unsafe { libc::sigaction(signal, &raw const action, previous.as_mut_ptr()) } != 0 {
                return Err(std::io::Error::last_os_error());
            }
            // SAFETY: Successful sigaction initialized the previous handler.
            guard.0.push((signal, unsafe { previous.assume_init() }));
        }
        Ok(guard)
    }
}

#[cfg(unix)]
impl Drop for InterruptGuard {
    fn drop(&mut self) {
        for (signal, previous) in self.0.iter().rev() {
            // SAFETY: Restores the handler returned by sigaction.
            unsafe { libc::sigaction(*signal, &raw const *previous, std::ptr::null_mut()) };
        }
    }
}

#[cfg(windows)]
struct InterruptGuard;

#[cfg(windows)]
extern "system" fn interrupt(event: u32) -> i32 {
    if event == 0 || event == 1 || event == 2 {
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
        CANCEL_SIGNAL.store(0, Ordering::Relaxed);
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

fn cancelled_outcome() -> CalibrationOutcome {
    #[cfg(unix)]
    if CANCEL_SIGNAL.load(Ordering::Relaxed) == libc::SIGTERM {
        return CalibrationOutcome::Terminated;
    }
    CalibrationOutcome::Cancelled
}

#[derive(Debug, Clone)]
pub enum CalibrationOutcome {
    Completed(CalibrationResult),
    Cancelled,
    TimedOut,
    Incomplete(String),
    #[cfg_attr(not(unix), allow(dead_code))]
    Terminated,
}

#[derive(Debug, Clone)]
pub struct CalibrationResult {
    pub battery: bool,
    pub profile: Option<neon_core::workload::Workload>,
    pub chosen_tier: HardwareTier,
    pub used_live_benchmark: bool,
    pub summary_detail: String,
    pub cinema_inconclusive: bool,
    pub fast_inconclusive: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct BenchmarkSample {
    ms_per_frame: f64,
    p95_ms: f64,
    drops: u64,
    decoder_drops: u64,
    paced: bool,
}

#[derive(Debug, Clone, Copy, Default, clap::ValueEnum)]
pub enum CalibrationWorkload {
    #[default]
    Standard,
    #[value(name = "native-1080p")]
    Native1080p,
    #[value(name = "anime-upscale-1080p")]
    AnimeUpscale1080p,
    #[value(name = "cinema-upscale-1080p")]
    CinemaUpscale1080p,
    #[value(name = "downscale-4k")]
    Downscale4k,
    #[value(name = "anime-upscale-720p")]
    AnimeUpscale720p,
    #[value(name = "cinema-upscale-720p")]
    CinemaUpscale720p,
    #[value(name = "chroma-upscale-720p")]
    ChromaUpscale720p,
    #[value(name = "sd-anime-upscale")]
    SdAnimeUpscale,
}

#[derive(Debug, Clone, Copy, Default, clap::ValueEnum)]
pub enum CalibrationBitDepth {
    #[default]
    #[value(name = "8")]
    Eight,
    #[value(name = "10")]
    Ten,
}

impl CalibrationBitDepth {
    pub fn depth(self) -> SampleDepth {
        match self {
            Self::Eight => SampleDepth::Eight,
            Self::Ten => SampleDepth::Ten,
        }
    }
}

impl CalibrationWorkload {
    pub fn mode(self) -> WorkloadMode {
        match self {
            Self::Standard => WorkloadMode::StandardChroma,
            Self::Native1080p => WorkloadMode::Native1080p,
            Self::AnimeUpscale1080p => WorkloadMode::AnimeUpscale1080p,
            Self::CinemaUpscale1080p => WorkloadMode::CinemaUpscale1080p,
            Self::Downscale4k => WorkloadMode::Downscale4k,
            Self::AnimeUpscale720p => WorkloadMode::AnimeUpscale720p,
            Self::CinemaUpscale720p => WorkloadMode::CinemaUpscale720p,
            Self::ChromaUpscale720p => WorkloadMode::ChromaUpscale720p,
            Self::SdAnimeUpscale => WorkloadMode::SdAnimeUpscale,
        }
    }
}

pub fn run_calibration(
    paths: &InstallPaths,
    hw: &HardwareProfile,
    mode: WorkloadMode,
    depth: SampleDepth,
    allow_supplemental: bool,
) -> Result<CalibrationOutcome, String> {
    if mode.is_base() && depth != SampleDepth::Eight {
        return Err(
            "Run standard 8-bit calibration first; select a targeted workload for 10-bit SDR."
                .into(),
        );
    }
    let _interrupt = InterruptGuard::install()
        .map_err(|e| format!("Could not enable calibration cancellation: {e}"))?;
    let deadline = Instant::now() + CALIBRATION_TIMEOUT;
    let heuristic = hw.heuristic_tier();
    let pins = benchmark_shader_pins();
    let balanced_shaders =
        tier_benchmark_shaders_with_pins(&paths.config_dir, HardwareTier::Balanced, mode, &pins);
    let high_shaders =
        tier_benchmark_shaders_with_pins(&paths.config_dir, HardwareTier::High, mode, &pins);
    if balanced_shaders.is_none() {
        return Ok(CalibrationOutcome::Incomplete(
            "Benchmark shaders missing or unverified: Balanced chain required. Run neon repair."
                .into(),
        ));
    }
    if high_shaders.is_none() {
        ui::phase_info(
            "Calibration",
            "High shader chain missing or unverified; measuring Balanced and Lite only.",
        );
    }
    let temp_dir = create_calibration_dir()?;
    let _cleanup = crate::Cleanup(temp_dir.clone());
    let shader_cache_dir = temp_dir.join("shader-cache");
    std::fs::create_dir(&shader_cache_dir)
        .map_err(|e| format!("Cannot create benchmark cache: {e}"))?;
    let fingerprint = Workload::fingerprint_for(&paths.config_dir, mode)
        .ok_or("Cannot read benchmark shaders")?;
    let persistent_cache = crate::calibration_cache::CalibrationCache::for_run(
        paths,
        hw,
        mode,
        depth,
        &fingerprint,
        deadline,
    );
    if let Some(cache) = persistent_cache.as_ref() {
        match cache.restore(&shader_cache_dir) {
            Ok(true) => ui::phase_info("Shader cache", "Restored matching calibration-only cache"),
            Ok(false) => {}
            Err(_) => {
                std::fs::remove_dir_all(&shader_cache_dir)
                    .and_then(|()| std::fs::create_dir(&shader_cache_dir))
                    .map_err(|error| format!("Could not reset benchmark cache: {error}"))?;
                ui::phase_warn(
                    "Shader cache",
                    "Cache unavailable; using an empty session cache",
                );
            }
        }
    }
    let sample_path = temp_dir.join("pattern.mkv");
    let primary_source = mode.source();

    let ffmpeg_bin = resolve_tool(&paths.root_dir, "ffmpeg");
    if mode.is_base() {
        ui::subtitle(
            "Adaptive chroma test · up to 60 seconds. Each tier and frame rate runs in a fresh test window.",
        );
    } else {
        ui::subtitle(&format!(
            "{} · {} · fullscreen GPU test, up to 60 seconds. The measured display size is required in playback.",
            mode.label(),
            depth.label()
        ));
    }
    ui::subtitle(
        "Esc in any test window, closing it, or Ctrl+C here cancels all measurements. Existing settings stay unchanged.",
    );
    ui::status_live("Calibration", "generating sample...");
    let sample_deadline = deadline.min(Instant::now() + SAMPLE_TIMEOUT);
    match generate_test_pattern(
        &ffmpeg_bin,
        &sample_path,
        sample_deadline,
        primary_source,
        depth,
    ) {
        ChildOutcome::Cancelled => return Ok(cancelled_outcome()),
        ChildOutcome::TimedOut => return Ok(CalibrationOutcome::TimedOut),
        ChildOutcome::Success if valid_sample(&sample_path) => {}
        _ => {
            ui::clear_live();
            return Ok(CalibrationOutcome::Incomplete(format!(
                "Sample generation failed for {} (FFmpeg {} encoder required).",
                depth.label(),
                sample_encoder(depth)
            )));
        }
    }
    if CANCELLED.load(Ordering::Relaxed) {
        return Ok(cancelled_outcome());
    }

    ui::status_live("Calibration", "measuring playback...");
    let power = crate::power_source::probe_power_source();
    let run = |source| {
        benchmark_mpv(
            &paths.mpv_bin,
            &sample_path,
            TargetOs::current(),
            &balanced_shaders,
            &high_shaders,
            &shader_cache_dir,
            &temp_dir.join("bench-session.lua"),
            &temp_dir.join("cal-session.txt"),
            deadline,
            source,
            mode,
            depth,
        )
    };
    let mut source = primary_source;
    let mut result = run(source);
    if mode.is_base()
        && let Err(BenchReject::Window(w, h, true)) = &result
        && *w > COMPACT[0] * 13 / 10
        && *h > COMPACT[1] * 13 / 10
        && (*w < MIN_BENCH_WIDTH || *h < MIN_BENCH_HEIGHT)
    {
        ui::status_live("Calibration", "measuring a smaller sample...");
        source = COMPACT;
        match generate_test_pattern(
            &ffmpeg_bin,
            &sample_path,
            deadline.min(Instant::now() + SAMPLE_TIMEOUT),
            source,
            depth,
        ) {
            ChildOutcome::Cancelled => return Ok(cancelled_outcome()),
            ChildOutcome::TimedOut => return Ok(CalibrationOutcome::TimedOut),
            ChildOutcome::Success if valid_sample(&sample_path) => result = run(source),
            _ => {
                return Ok(CalibrationOutcome::Incomplete(
                    "Small sample unavailable".into(),
                ));
            }
        }
    }
    let outcome = match result {
        Ok(outcome) => outcome,
        Err(BenchReject::Aborted) => return Ok(cancelled_outcome()),
        Err(BenchReject::TimedOut) => {
            return Ok(CalibrationOutcome::Incomplete(
                "Lite · 24 fps test exceeded its time budget; no baseline was measured".into(),
            ));
        }
        Err(BenchReject::Incomplete(reason) | BenchReject::Insufficient(reason)) => {
            return Ok(CalibrationOutcome::Incomplete(reason));
        }
        Err(BenchReject::Window(width, height, _)) if !mode.is_base() => {
            return Ok(CalibrationOutcome::Incomplete(format!(
                "Measured image {width}×{height} does not match {} workload. Use an appropriate display or run standard calibration.",
                mode.label()
            )));
        }
        Err(BenchReject::Window(width, height, stable)) => SessionOutcome {
            window_mismatch: Some((width, height)),
            window_unstable: !stable,
            ..SessionOutcome::default()
        },
        Err(BenchReject::StartFailed) => SessionOutcome {
            note: Some("mpv failed to start benchmark".to_string()),
            ..SessionOutcome::default()
        },
        Err(BenchReject::Invalid) => SessionOutcome {
            note: Some("benchmark data invalid".to_string()),
            ..SessionOutcome::default()
        },
    };
    if CANCELLED.load(Ordering::Relaxed) {
        return Ok(cancelled_outcome());
    }
    if crate::power_source::probe_power_source() != power
        || neon_core::workload::Workload::fingerprint_for(&paths.config_dir, mode).as_ref()
            != Some(&fingerprint)
    {
        return Ok(CalibrationOutcome::Incomplete(
            "Power or shaders changed during calibration".into(),
        ));
    }
    if outcome.shader_failed && outcome.high.is_none() && outcome.balanced.is_none() {
        return Ok(CalibrationOutcome::Incomplete(
            "Shader passes could not be confirmed; previous recommendation kept".into(),
        ));
    }
    if outcome.lite.is_some_and(|sample| !lite_sustained(&sample)) {
        return Ok(CalibrationOutcome::Incomplete(
            "Even the Lite baseline missed the 24 fps deadline; verify decoder, display and power conditions before recalibrating. Previous recommendation kept.".into(),
        ));
    }
    ui::clear_live();

    let (mut chosen_tier, mut used_live_benchmark) = select_calibrated_tier(
        outcome.high.as_ref(),
        outcome.balanced.as_ref(),
        outcome.lite.as_ref(),
        outcome.shader_failed,
        heuristic,
    );
    if !used_live_benchmark
        && outcome.cinema_inconclusive
        && outcome.lite.is_some_and(|s| lite_sustained(&s))
    {
        chosen_tier = HardwareTier::Lite;
        used_live_benchmark = true;
    }
    let summary_detail = format_summary_detail(
        used_live_benchmark,
        outcome.high.as_ref(),
        outcome.balanced.as_ref(),
        outcome.lite.as_ref(),
        &hw.gpu_name,
        outcome.window_mismatch,
        outcome.window_unstable,
        outcome.note.as_deref(),
        outcome.shader_failed,
    );
    let mut profile = workload_record(&outcome, mode, depth, source, &fingerprint, hw, chosen_tier);
    if mode.is_base() && used_live_benchmark {
        if !allow_supplemental {
            ui::phase_info(
                "Calibration",
                "Legacy settings store only a tier. Review neon config migrate to save measured workload limits.",
            );
        } else if source == NORMAL
            && chosen_tier > HardwareTier::Lite
            && !outcome.cinema_inconclusive
            && outcome.geometry.is_some_and(|(w, h)| {
                WorkloadMode::Native1080p.geometry_matches([1920, 1080], [w, h])
            })
            && let Some(base) = profile.as_mut()
        {
            let context = SupplementalBench {
                paths,
                hw,
                ffmpeg_bin: &ffmpeg_bin,
                temp_dir: &temp_dir,
                shader_cache_dir: &shader_cache_dir,
                heuristic,
                pins: &pins,
            };
            for (candidate, sample, generate, command) in [(
                WorkloadMode::Native1080p,
                temp_dir.join("native1080p.mkv"),
                true,
                "neon calibrate --workload native-1080p",
            )] {
                if CANCELLED.load(Ordering::Relaxed) {
                    return Ok(cancelled_outcome());
                }
                let Some(phase_deadline) = supplement_deadline(Instant::now(), deadline) else {
                    ui::phase_info(
                        "Not measured",
                        &format!("{} · time budget. Run {command}", candidate.label()),
                    );
                    continue;
                };
                ui::status_live(
                    "Calibration",
                    &format!("measuring {}...", candidate.label()),
                );
                let measured = context.measure(candidate, &sample, generate, phase_deadline);
                ui::clear_live();
                match measured {
                    Ok(record) => {
                        let summary = record.summary();
                        match base.merge_measurement(record) {
                            Ok(()) => ui::phase_info("Measured", &summary),
                            Err(reason) => ui::phase_warn(
                                "Not measured",
                                &format!("{} · {reason}. Run {command}", candidate.label()),
                            ),
                        }
                    }
                    Err(BenchReject::Aborted) => return Ok(cancelled_outcome()),
                    Err(reason) => ui::phase_warn(
                        "Not measured",
                        &format!(
                            "{} · {}. Run {command}",
                            candidate.label(),
                            supplement_failure(&reason)
                        ),
                    ),
                }
            }
        }
    }
    if CANCELLED.load(Ordering::Relaxed) {
        return Ok(cancelled_outcome());
    }
    if crate::power_source::probe_power_source() != power
        || Workload::fingerprint_for(&paths.config_dir, mode).as_ref() != Some(&fingerprint)
    {
        return Ok(CalibrationOutcome::Incomplete(
            "Power or shaders changed during calibration".into(),
        ));
    }

    if used_live_benchmark
        && !outcome.cinema_inconclusive
        && !outcome.fast_inconclusive
        && !outcome.shader_failed
        && let Some(cache) = persistent_cache
        && cache.still_matches(paths, hw, mode, depth, &fingerprint, deadline)
    {
        // Persist only a completed comparison (including a genuine measured
        // rejection), never a killed or cancelled process's partial cache.
        match cache.save(&shader_cache_dir) {
            Ok(true) => ui::phase_info("Shader cache", "Saved matching calibration-only cache"),
            Ok(false) => {}
            Err(_) => ui::phase_warn("Shader cache", "Could not safely save the cache"),
        }
    }

    if CANCELLED.load(Ordering::Relaxed) {
        return Ok(cancelled_outcome());
    }
    Ok(CalibrationOutcome::Completed(CalibrationResult {
        battery: power == neon_core::governor::PowerSource::Battery,
        profile,
        chosen_tier,
        used_live_benchmark,
        summary_detail,
        cinema_inconclusive: outcome.cinema_inconclusive,
        fast_inconclusive: outcome.fast_inconclusive,
    }))
}

pub(crate) fn retain_verified_rates(
    fresh: &mut Workload,
    prior: &Workload,
    cinema_inconclusive: bool,
    fast_inconclusive: bool,
) -> bool {
    if prior.invalid_base
        || fresh.mode != prior.mode
        || fresh.bit_depth != prior.bit_depth
        || fresh.source != prior.source
        || fresh.width != prior.width
        || fresh.height != prior.height
        || fresh.api != prior.api
        || fresh.gpu != prior.gpu
        || fresh.driver != prior.driver
        || fresh.gpu.as_deref().is_none_or(|gpu| {
            gpu.trim().is_empty() || gpu.to_ascii_lowercase().starts_with("unknown")
        })
        || fresh.shaders != prior.shaders
    {
        return false;
    }
    let mut retained = false;
    if cinema_inconclusive && prior.cinema > fresh.cinema {
        fresh.cinema = prior.cinema;
        fresh.cinema_tight = prior.cinema_tight;
        retained = true;
    }
    if fast_inconclusive
        && prior.fast_qualified == Some(true)
        && prior.fast <= fresh.cinema
        && (prior.fast > fresh.fast || fresh.fast_qualified != Some(true))
    {
        fresh.fast = prior.fast;
        fresh.fast_qualified = Some(true);
        retained = true;
    }
    retained
}

fn workload_record(
    outcome: &SessionOutcome,
    mode: WorkloadMode,
    depth: SampleDepth,
    source: [u64; 2],
    fingerprint: &str,
    hw: &HardwareProfile,
    chosen_tier: HardwareTier,
) -> Option<Workload> {
    let ((w, h), fast) = outcome.geometry.zip(outcome.fast)?;
    Some(Workload {
        matrix_version: u8::from(!mode.is_base()),
        mode,
        bit_depth: depth,
        additional: Vec::new(),
        matrix_issue: None,
        invalid_base: false,
        latest_attempt: Some(outcome.evidence.clone()),
        source,
        cinema: chosen_tier,
        shaders: fingerprint.to_owned(),
        fast: fast.min(chosen_tier),
        cinema_tight: chosen_tier == HardwareTier::Balanced
            && outcome
                .balanced
                .is_some_and(|sample| !balanced_headroom(&sample)),
        fast_qualified: Some(outcome.fast_qualified),
        width: u32::try_from(w).ok()?,
        height: u32::try_from(h).ok()?,
        api: gpu_api(TargetOs::current()).into(),
        gpu: Some(hw.gpu_name.clone()),
        driver: hw.gpu_driver.clone(),
    })
}

fn supplement_deadline(now: Instant, total_deadline: Instant) -> Option<Instant> {
    (total_deadline.saturating_duration_since(now) >= SUPPLEMENT_MIN_TIME)
        .then_some(total_deadline.checked_sub(FINISH_RESERVE)?)
        .map(|deadline| (now + SUPPLEMENT_MAX_TIME).min(deadline))
}

fn supplement_failure(reason: &BenchReject) -> String {
    match reason {
        BenchReject::TimedOut => "time budget expired".into(),
        BenchReject::Window(w, h, _) => format!("image {w}×{h} did not match this workload"),
        BenchReject::StartFailed => "mpv could not start".into(),
        BenchReject::Incomplete(reason) | BenchReject::Insufficient(reason) => reason.clone(),
        BenchReject::Invalid => "benchmark data invalid".into(),
        BenchReject::Aborted => "cancelled".into(),
    }
}

struct SupplementalBench<'a> {
    paths: &'a InstallPaths,
    hw: &'a HardwareProfile,
    ffmpeg_bin: &'a Path,
    temp_dir: &'a Path,
    shader_cache_dir: &'a Path,
    heuristic: HardwareTier,
    pins: &'a neon_core::shader_assets::ShaderPins,
}

impl SupplementalBench<'_> {
    fn measure(
        &self,
        mode: WorkloadMode,
        sample: &Path,
        generate: bool,
        deadline: Instant,
    ) -> Result<Workload, BenchReject> {
        let source = mode.source();
        let fingerprint = Workload::fingerprint_for(&self.paths.config_dir, mode)
            .ok_or_else(|| BenchReject::Incomplete("benchmark shaders unavailable".into()))?;
        let balanced = tier_benchmark_shaders_with_pins(
            &self.paths.config_dir,
            HardwareTier::Balanced,
            mode,
            self.pins,
        );
        if balanced.is_none() {
            return Err(BenchReject::Incomplete(
                "Balanced shader chain missing or unverified".into(),
            ));
        }
        let high = tier_benchmark_shaders_with_pins(
            &self.paths.config_dir,
            HardwareTier::High,
            mode,
            self.pins,
        );
        if high.is_none() {
            ui::phase_info(
                mode.label(),
                "High shader chain missing or unverified; measuring Balanced and Lite only.",
            );
        }
        if generate {
            match generate_test_pattern(
                self.ffmpeg_bin,
                sample,
                deadline.min(Instant::now() + SAMPLE_TIMEOUT),
                source,
                SampleDepth::Eight,
            ) {
                ChildOutcome::Success if valid_sample(sample) => {}
                ChildOutcome::Cancelled => return Err(BenchReject::Aborted),
                ChildOutcome::TimedOut => return Err(BenchReject::TimedOut),
                _ => return Err(BenchReject::Incomplete("sample generation failed".into())),
            }
        } else if !valid_sample(sample) {
            return Err(BenchReject::Incomplete("sample unavailable".into()));
        }
        let outcome = benchmark_mpv(
            &self.paths.mpv_bin,
            sample,
            TargetOs::current(),
            &balanced,
            &high,
            self.shader_cache_dir,
            &self.temp_dir.join("bench-session.lua"),
            &self.temp_dir.join("cal-session.txt"),
            deadline,
            source,
            mode,
            SampleDepth::Eight,
        )?;
        if CANCELLED.load(Ordering::Relaxed) {
            return Err(BenchReject::Aborted);
        }
        if Workload::fingerprint_for(&self.paths.config_dir, mode).as_ref() != Some(&fingerprint) {
            return Err(BenchReject::Incomplete(
                "shaders changed during measurement".into(),
            ));
        }
        if outcome.cinema_inconclusive || outcome.fast_inconclusive {
            return Err(BenchReject::Insufficient(
                outcome
                    .note
                    .unwrap_or_else(|| "workload comparison incomplete".into()),
            ));
        }
        if outcome.lite.is_none_or(|sample| !lite_sustained(&sample)) {
            return Err(BenchReject::Incomplete(
                "Lite baseline missed the 24 fps deadline or was unavailable".into(),
            ));
        }
        let (tier, used) = select_calibrated_tier(
            outcome.high.as_ref(),
            outcome.balanced.as_ref(),
            outcome.lite.as_ref(),
            outcome.shader_failed,
            self.heuristic,
        );
        if !used {
            return Err(BenchReject::Incomplete(
                "shader passes could not be confirmed".into(),
            ));
        }
        ui::detail(&format!(
            "{}: {}",
            mode.label(),
            format_summary_detail(
                used,
                outcome.high.as_ref(),
                outcome.balanced.as_ref(),
                outcome.lite.as_ref(),
                &self.hw.gpu_name,
                outcome.window_mismatch,
                outcome.window_unstable,
                outcome.note.as_deref(),
                outcome.shader_failed,
            )
        ));
        workload_record(
            &outcome,
            mode,
            SampleDepth::Eight,
            source,
            &fingerprint,
            self.hw,
            tier,
        )
        .ok_or_else(|| BenchReject::Incomplete("both frame rates must be measured".into()))
    }
}

fn create_calibration_dir() -> Result<PathBuf, String> {
    let base = std::env::temp_dir();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_nanos());
    for attempt in 0..100 {
        let dir = base.join(format!("neon-cal-{}-{nanos}-{attempt}", std::process::id()));
        match std::fs::create_dir(&dir) {
            Ok(()) => return Ok(dir),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(format!("Could not create calibration directory: {e}")),
        }
    }
    Err("Could not create calibration directory: name collision".to_string())
}

fn valid_sample(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_file() && metadata.len() > 0)
}

#[allow(clippy::too_many_arguments)]
fn format_summary_detail(
    used_live_benchmark: bool,
    high: Option<&BenchmarkSample>,
    balanced: Option<&BenchmarkSample>,
    lite: Option<&BenchmarkSample>,
    gpu_name: &str,
    window_mismatch: Option<(u64, u64)>,
    window_unstable: bool,
    note: Option<&str>,
    shader_failed: bool,
) -> String {
    let window_note = window_mismatch.map(|(w, h)| {
        if window_unstable && w >= MIN_BENCH_WIDTH && h >= MIN_BENCH_HEIGHT {
            "benchmark window resized during test".to_string()
        } else {
            format!("benchmark window {w}x{h}, need at least {MIN_BENCH_WIDTH}x{MIN_BENCH_HEIGHT}")
        }
    });
    if !used_live_benchmark {
        let detail = window_note.or_else(|| note.map(str::to_string));
        return match detail {
            Some(detail) => format!("No measurement for {gpu_name} ({detail})"),
            None => format!("No measurement for {gpu_name}"),
        };
    }
    let mut parts = Vec::new();
    for (tier, sample) in [
        (HardwareTier::High, high),
        (HardwareTier::Balanced, balanced),
        (HardwareTier::Lite, lite),
    ] {
        if let Some(sample) = sample {
            parts.push(format!(
                "{}: {}",
                tier.as_str(),
                describe_sample(tier, sample)
            ));
        }
    }
    if high.is_some_and(|s| tier_accepted(HardwareTier::High, s))
        && !balanced.is_some_and(|s| tier_accepted(HardwareTier::Balanced, s))
    {
        parts.push("High not selected: its Balanced downgrade was not qualified".into());
    }
    if shader_failed {
        parts.push("shader failed".to_string());
    }
    if let Some(note) = window_note.or_else(|| note.map(str::to_string)) {
        parts.push(note);
    }
    parts.join(", ")
}

fn gpu_api(os: TargetOs) -> &'static str {
    match os {
        TargetOs::Windows => "d3d11",
        TargetOs::Linux | TargetOs::MacOs => "vulkan",
    }
}

#[derive(Debug, Default, PartialEq)]
struct SessionOutcome {
    balanced: Option<BenchmarkSample>,
    high: Option<BenchmarkSample>,
    lite: Option<BenchmarkSample>,
    geometry: Option<(u64, u64)>,
    fast: Option<HardwareTier>,
    fast_qualified: bool,
    window_mismatch: Option<(u64, u64)>,
    window_unstable: bool,
    shader_failed: bool,
    note: Option<String>,
    cinema_inconclusive: bool,
    fast_inconclusive: bool,
    evidence: ProbeEvidence,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum BenchReject {
    Invalid,
    StartFailed,
    Window(u64, u64, bool),
    Aborted,
    TimedOut,
    Incomplete(String),
    Insufficient(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ChildOutcome {
    Success,
    Failed,
    SpawnFailed,
    TimedOut,
    Cancelled,
}

fn bounded_child(cmd: &mut Command, deadline: Instant, cancelled: &AtomicBool) -> ChildOutcome {
    if cancelled.load(Ordering::Relaxed) {
        return ChildOutcome::Cancelled;
    }
    if Instant::now() >= deadline {
        return ChildOutcome::TimedOut;
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let Ok(mut child) = crate::proc::BoundedChild::spawn(cmd) else {
        return ChildOutcome::SpawnFailed;
    };
    loop {
        if cancelled.load(Ordering::Relaxed) {
            return ChildOutcome::Cancelled;
        }
        if Instant::now() >= deadline {
            return ChildOutcome::TimedOut;
        }
        match child.exited() {
            Ok(true) => {
                return if child.finish().is_ok_and(|status| status.success()) {
                    ChildOutcome::Success
                } else {
                    ChildOutcome::Failed
                };
            }
            Ok(false) => std::thread::sleep(Duration::from_millis(10)),
            Err(_) => {
                return ChildOutcome::Failed;
            }
        }
    }
}

fn sample_encoder(depth: SampleDepth) -> &'static str {
    match depth {
        SampleDepth::Eight => "libx264",
        SampleDepth::Ten => "libx265",
    }
}

fn sample_args([w, h]: [u64; 2], depth: SampleDepth) -> Vec<String> {
    let mut args = [
        "-nostdin",
        "-y",
        "-v",
        "error",
        "-f",
        "lavfi",
        "-i",
        &format!("testsrc2=size={w}x{h}:rate=24:duration={SAMPLE_DURATION_SECS}"),
        "-an",
        "-sn",
        "-dn",
        "-pix_fmt",
        match depth {
            SampleDepth::Eight => "yuv420p",
            SampleDepth::Ten => "yuv420p10le",
        },
        "-vf",
        "setparams=color_primaries=bt709:color_trc=bt709:colorspace=bt709",
        "-color_primaries",
        "bt709",
        "-color_trc",
        "bt709",
        "-colorspace",
        "bt709",
        "-c:v",
        sample_encoder(depth),
        "-preset",
        "ultrafast",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect::<Vec<_>>();
    if depth == SampleDepth::Ten {
        args.extend(["-x265-params", "pools=4:frame-threads=2:log-level=error:colorprim=bt709:transfer=bt709:colormatrix=bt709"].map(str::to_owned));
    }
    args
}

fn generate_test_pattern(
    ffmpeg_bin: &Path,
    out: &Path,
    deadline: Instant,
    source: [u64; 2],
    depth: SampleDepth,
) -> ChildOutcome {
    let mut cmd = Command::new(ffmpeg_bin);
    cmd.args(sample_args(source, depth)).arg(out);
    bounded_child(&mut cmd, deadline, &CANCELLED)
}

#[cfg(test)]
fn tier_benchmark_shaders(config_dir: &Path, tier: HardwareTier) -> Option<Vec<String>> {
    tier_benchmark_shaders_with_pins(
        config_dir,
        tier,
        WorkloadMode::Standard,
        &neon_core::shader_assets::ShaderPins::embedded(),
    )
}

#[cfg(test)]
static TEST_SHADER_PINS: std::sync::OnceLock<neon_core::shader_assets::ShaderPins> =
    std::sync::OnceLock::new();

#[cfg(all(test, unix))]
pub(crate) fn set_test_shader_pins(pins: neon_core::shader_assets::ShaderPins) {
    TEST_SHADER_PINS
        .set(pins)
        .expect("test pins initialized once");
}

fn benchmark_shader_pins() -> neon_core::shader_assets::ShaderPins {
    #[cfg(test)]
    if let Some(pins) = TEST_SHADER_PINS.get() {
        return pins.clone();
    }
    neon_core::shader_assets::ShaderPins::embedded()
}

fn tier_benchmark_shaders_with_pins(
    config_dir: &Path,
    tier: HardwareTier,
    mode: WorkloadMode,
    pins: &neon_core::shader_assets::ShaderPins,
) -> Option<Vec<String>> {
    use neon_core::shader_assets::ShaderStatus;
    let candidates = mode.shader_chain(tier);
    let mut resolved = Vec::with_capacity(candidates.len());
    for rel in candidates {
        let path = config_dir.join("shaders").join(rel);
        crate::atomic::validate_destination_ancestors(config_dir, &path).ok()?;
        let reader = crate::atomic::open_regular_read(&path).ok()?;
        if pins.verify(&format!("~~/shaders/{rel}"), reader) != ShaderStatus::Verified {
            return None;
        }
        resolved.push(path.to_str()?.to_string());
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

fn lua_shader_list(shaders: &Option<Vec<String>>) -> String {
    match shaders {
        Some(paths) => format!(
            "{{ {} }}",
            paths
                .iter()
                .map(|path| lua_long_string(path))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        None => "nil".to_string(),
    }
}

#[allow(clippy::too_many_arguments)]
fn build_phase_lua(
    result_path: &Path,
    tier: HardwareTier,
    shaders: &Option<Vec<String>>,
    fps: u64,
    [w, h]: [u64; 2],
    mode: WorkloadMode,
    depth: SampleDepth,
) -> String {
    let formats = depth
        .renderer_formats()
        .iter()
        .map(|name| format!("[ {} ]=true", lua_long_string(name)))
        .collect::<Vec<_>>()
        .join(", ");
    let header = format!(
        "local source_width,source_height={w},{h}\nlocal renderer_formats = {{ {formats} }}\nlocal sample_duration = {SAMPLE_DURATION_SECS}\nlocal workload_mode = {}\nlocal out_path = {}\nlocal warmup = {BENCH_WARMUP_FRAMES}\nlocal last_sample = {BENCH_LAST_SAMPLE_FRAME}\nlocal min_samples = {MIN_BENCH_SAMPLES}\nlocal reject_samples = {REJECT_SAMPLES}\nlocal reject_ms = {:.9}\nlocal phase_tier = {}\nlocal phase_fps = {fps}\nlocal phase_shaders = {}\n",
        lua_long_string(match mode {
            WorkloadMode::Standard => "standard",
            WorkloadMode::StandardChroma => "standard-chroma",
            WorkloadMode::Native1080p => "native",
            WorkloadMode::AnimeUpscale1080p
            | WorkloadMode::AnimeUpscale720p
            | WorkloadMode::SdAnimeUpscale => "anime",
            WorkloadMode::CinemaUpscale1080p | WorkloadMode::CinemaUpscale720p => "cinema",
            WorkloadMode::ChromaUpscale720p => "chroma",
            WorkloadMode::Downscale4k => "downscale",
        }),
        lua_long_string(&result_path.to_string_lossy()),
        1000. / fps as f64 * REJECT_MARGIN,
        lua_long_string(tier.as_str()),
        lua_shader_list(shaders),
    );
    header + include_str!("calibration_probe.lua")
}

fn build_mpv_benchmark_args(
    sample: &Path,
    os: TargetOs,
    shader_cache_dir: &Path,
    script_path: &Path,
) -> Vec<OsString> {
    let mut cache_arg = OsString::from("--gpu-shader-cache-dir=");
    cache_arg.push(shader_cache_dir.as_os_str());
    let mut script_arg = OsString::from("--script=");
    script_arg.push(script_path.as_os_str());
    let (gpu_context, hwdec) = match os {
        TargetOs::Windows => ("d3d11", "d3d11va,vulkan,auto-safe"),
        TargetOs::Linux => ("auto", "vaapi,vulkan,auto-safe"),
        TargetOs::MacOs => ("auto", "videotoolbox,auto-safe"),
    };

    let mut args = vec![
        OsString::from("--no-config"),
        OsString::from("--vo=gpu-next"),
        OsString::from(format!("--gpu-api={}", gpu_api(os))),
        OsString::from(format!("--gpu-context={gpu_context}")),
        OsString::from(format!("--hwdec={hwdec}")),
        OsString::from("--scale=ewa_lanczossharp"),
        OsString::from("--cscale=ewa_lanczossharp"),
        OsString::from("--dscale=hermite"),
        OsString::from("--linear-downscaling=yes"),
        OsString::from("--dither=fruit"),
        OsString::from("--deband=no"),
        OsString::from("--border=yes"),
        OsString::from("--fullscreen=no"),
        OsString::from("--auto-window-resize=no"),
        OsString::from("--keepaspect-window=no"),
        OsString::from("--cursor-autohide=no"),
        OsString::from("--ontop=no"),
        OsString::from("--osc=no"),
        OsString::from("--force-window=yes"),
        OsString::from("--hidpi-window-scale=no"),
        OsString::from("--window-scale=1.0"),
        OsString::from("--geometry=1920x1080"),
        OsString::from("--pause=yes"),
        OsString::from("--input-default-bindings=no"),
        OsString::from("--terminal=no"),
        OsString::from("--title=Neon GPU Calibration"),
        OsString::from("--gpu-shader-cache=yes"),
        cache_arg,
        OsString::from("--audio=no"),
        OsString::from("--idle=no"),
        OsString::from("--loop-file=no"),
        OsString::from("--msg-level=all=error"),
        script_arg,
    ];
    if os != TargetOs::Windows {
        args.push(OsString::from("--focus-on=never"));
    }
    if os == TargetOs::Windows {
        args.push(OsString::from("--d3d11-output-format=rgb10_a2"));
    }
    args.push(sample.as_os_str().to_os_string());
    args
}

#[cfg(test)]
fn parse_benchmark_result(raw: &str, expected_api: &str) -> Result<SessionOutcome, BenchReject> {
    parse_session(raw, expected_api, NORMAL)
}
#[cfg(test)]
fn parse_session(
    raw: &str,
    expected_api: &str,
    source: [u64; 2],
) -> Result<SessionOutcome, BenchReject> {
    parse_session_for(raw, expected_api, source, WorkloadMode::Standard)
}
#[cfg(test)]
fn parse_session_for(
    raw: &str,
    expected_api: &str,
    source: [u64; 2],
    mode: WorkloadMode,
) -> Result<SessionOutcome, BenchReject> {
    let normalized = raw.replace("\r\n", "\n");
    let mut fps = 24;
    let mut rows = Vec::new();
    for line in normalized
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
    {
        if line == "fast" {
            if fps == 60 {
                return Err(BenchReject::Invalid);
            }
            fps = 60;
            continue;
        }
        let parts: Vec<_> = line.split_whitespace().collect();
        let expanded = if parts.len() == 16 {
            format!("{line} {}", parts[1])
        } else {
            line.to_string()
        };
        let row = parse_phase_row(&expanded, expected_api, source, mode, fps)?;
        if rows
            .iter()
            .any(|(rate, prior): &(u64, PhaseRow)| *rate == fps && prior.tier == row.tier)
        {
            return Err(BenchReject::Invalid);
        }
        rows.push((fps, row));
    }
    let high_available = rows
        .iter()
        .any(|(fps, row)| *fps == 24 && row.tier == HardwareTier::High);
    measure_session(
        |tier, fps| {
            rows.iter()
                .find(|(rate, row)| *rate == fps && row.tier == tier)
                .map(|(_, row)| *row)
                .ok_or_else(|| {
                    if fps == 60 {
                        BenchReject::Insufficient("fixture phase missing".into())
                    } else {
                        BenchReject::Invalid
                    }
                })
        },
        high_available,
    )
}
#[derive(Debug, Clone, Copy)]
struct PhaseRow {
    tier: HardwareTier,
    sample: BenchmarkSample,
    geometry: (u64, u64),
    pass_count: u64,
    shader_error: bool,
    observations: u64,
    min_ms: f64,
}

fn parse_phase_row(
    raw: &str,
    expected_api: &str,
    source: [u64; 2],
    mode: WorkloadMode,
    fps: u64,
) -> Result<PhaseRow, BenchReject> {
    let line = raw.trim();
    if line.contains('\n') || line.contains('\r') {
        return Err(BenchReject::Invalid);
    }
    if line == "aborted" {
        return Err(BenchReject::Aborted);
    }
    if line == "discontinuity" {
        return Err(BenchReject::Incomplete(
            "Unexpected playback restart or seek".into(),
        ));
    }
    if line == "format" {
        return Err(BenchReject::Incomplete(
            "Renderer pixel format or SDR color does not match the workload".into(),
        ));
    }
    if let Some(reason) = line.strip_prefix("unmeasured ") {
        return Err(BenchReject::Insufficient(reason.into()));
    }
    let parts: Vec<&str> = line.split_whitespace().collect();
    if parts.first() == Some(&"window") {
        if parts.len() != 4 {
            return Err(BenchReject::Invalid);
        }
        let width = parts[1].parse::<u64>().map_err(|_| BenchReject::Invalid)?;
        let height = parts[2].parse::<u64>().map_err(|_| BenchReject::Invalid)?;
        let stable = match parts[3] {
            "0" => false,
            "1" => true,
            _ => return Err(BenchReject::Invalid),
        };
        return Err(BenchReject::Window(width, height, stable));
    }
    if parts.len() != 17 || !matches!(fps, 24 | 60) {
        return Err(BenchReject::Invalid);
    }
    let tier = match parts[0] {
        "balanced" => HardwareTier::Balanced,
        "high" => HardwareTier::High,
        "lite" => HardwareTier::Lite,
        _ => return Err(BenchReject::Invalid),
    };
    let rank = match tier {
        HardwareTier::Balanced => 0,
        HardwareTier::High => 1,
        _ => 2,
    };
    let ms_per_frame = parts[1].parse::<f64>().map_err(|_| BenchReject::Invalid)?;
    let p95_ms = parts[13].parse::<f64>().map_err(|_| BenchReject::Invalid)?;
    let decoder_drops = parts[14].parse::<u64>().map_err(|_| BenchReject::Invalid)?;
    let paced = match parts[15] {
        "0" => false,
        "1" => true,
        _ => return Err(BenchReject::Invalid),
    };
    if !p95_ms.is_finite() || p95_ms < ms_per_frame {
        return Err(BenchReject::Invalid);
    }
    let drops = parts[2].parse::<u64>().map_err(|_| BenchReject::Invalid)?;
    let samples = parts[3].parse::<u64>().map_err(|_| BenchReject::Invalid)?;
    let width = parts[4].parse::<u64>().map_err(|_| BenchReject::Invalid)?;
    let height = parts[5].parse::<u64>().map_err(|_| BenchReject::Invalid)?;
    let stable = match parts[8] {
        "0" => false,
        "1" => true,
        _ => return Err(BenchReject::Invalid),
    };
    if width > 32768 || height > 32768 {
        return Err(BenchReject::Invalid);
    }
    if !mode.geometry_matches(source, [width, height]) || !stable {
        return Err(BenchReject::Window(width, height, stable));
    }
    let source_width = parts[9].parse::<u64>().map_err(|_| BenchReject::Invalid)?;
    let source_height = parts[10].parse::<u64>().map_err(|_| BenchReject::Invalid)?;
    let pass_count = parts[11].parse::<u64>().map_err(|_| BenchReject::Invalid)?;
    let shader_error = match parts[12] {
        "0" => false,
        "1" => true,
        _ => return Err(BenchReject::Invalid),
    };
    let min_ms = parts[16].parse::<f64>().map_err(|_| BenchReject::Invalid)?;
    if !min_ms.is_finite() || min_ms <= 0. || min_ms > ms_per_frame {
        return Err(BenchReject::Invalid);
    }
    if samples < MIN_BENCH_SAMPLES
        && (samples < REJECT_SAMPLES
            || min_ms < 1000. / fps as f64 * REJECT_MARGIN - 0.000001
            || shader_error)
    {
        return Err(BenchReject::Invalid);
    }
    if samples > MAX_BENCH_SAMPLES
        || !ms_per_frame.is_finite()
        || ms_per_frame <= 0.0
        || parts[6] != "gpu-next"
        || parts[7] != expected_api
        || source_width != source[0]
        || source_height != source[1]
        || pass_count == 0
    {
        return Err(BenchReject::Invalid);
    }
    if rank == 2 && shader_error {
        return Err(BenchReject::Invalid);
    }
    Ok(PhaseRow {
        tier,
        sample: BenchmarkSample {
            ms_per_frame,
            p95_ms,
            drops,
            decoder_drops,
            paced,
        },
        geometry: (width, height),
        pass_count,
        shader_error,
        observations: samples,
        min_ms,
    })
}

fn tier_limits(tier: HardwareTier) -> Option<(f64, f64)> {
    match tier {
        HardwareTier::High => Some((HIGH_MAX_MS, HIGH_P95_MS)),
        HardwareTier::Balanced => Some((BALANCED_MAX_MS, BALANCED_P95_MS)),
        HardwareTier::Lite | HardwareTier::Purist => None,
    }
}

fn healthy(sample: &BenchmarkSample, max_drops: u64) -> bool {
    sample.paced && sample.decoder_drops == 0 && sample.drops <= max_drops
}

fn sustained_at(sample: &BenchmarkSample, budget: f64, max_drops: u64) -> bool {
    sample.ms_per_frame < budget && sample.p95_ms < budget && healthy(sample, max_drops)
}

fn balanced_headroom(sample: &BenchmarkSample) -> bool {
    sample.ms_per_frame < BALANCED_MAX_MS
        && sample.p95_ms < BALANCED_P95_MS
        && healthy(sample, MAX_BENCH_DROPS)
}

fn tier_accepted(tier: HardwareTier, sample: &BenchmarkSample) -> bool {
    match tier {
        HardwareTier::High => {
            sample.ms_per_frame < HIGH_MAX_MS
                && sample.p95_ms < HIGH_P95_MS
                && healthy(sample, MAX_BENCH_DROPS)
        }
        HardwareTier::Balanced => {
            balanced_headroom(sample) || sustained_at(sample, CINEMA_BUDGET_MS, 0)
        }
        HardwareTier::Lite | HardwareTier::Purist => lite_sustained(sample),
    }
}

fn describe_sample(tier: HardwareTier, sample: &BenchmarkSample) -> String {
    let mut result = format!(
        "{:.1} ms median · {:.1} ms p95 · {} drops",
        sample.ms_per_frame, sample.p95_ms, sample.drops
    );
    if sample.decoder_drops > 0 {
        result.push_str(&format!(" · {} decoder drops", sample.decoder_drops));
    }
    if !sample.paced {
        result.push_str(" · playback pacing failed");
    }
    if tier == HardwareTier::Balanced && tier_accepted(tier, sample) && !balanced_headroom(sample) {
        result.push_str(" · qualifies at 24 fps (tight margin)");
        return result;
    }
    if let Some((median, tail)) = tier_limits(tier) {
        let mut reasons = Vec::new();
        if sample.ms_per_frame >= median {
            reasons.push(format!("median ≥ {median:.1} ms"));
        }
        if sample.p95_ms >= tail {
            reasons.push(format!("p95 ≥ {tail:.1} ms"));
        }
        if sample.drops > MAX_BENCH_DROPS {
            reasons.push(format!("drops > {MAX_BENCH_DROPS}"));
        }
        if sample.decoder_drops > 0 {
            reasons.push("decoder drops".into());
        }
        if !sample.paced {
            reasons.push("pacing failed".into());
        }
        if reasons.is_empty() {
            result.push_str(" · qualifies at 24 fps");
        } else {
            result.push_str(&format!(" · rejected ({})", reasons.join(", ")));
        }
    } else if !lite_sustained(sample) {
        result.push_str(" · 24 fps deadline not met");
    }
    result
}

fn lite_sustained(sample: &BenchmarkSample) -> bool {
    sustained_at(sample, CINEMA_BUDGET_MS, MAX_BENCH_DROPS)
}

fn select_calibrated_tier(
    high: Option<&BenchmarkSample>,
    balanced: Option<&BenchmarkSample>,
    lite: Option<&BenchmarkSample>,
    _shader_failed: bool,
    heuristic: HardwareTier,
) -> (HardwareTier, bool) {
    if balanced.is_some_and(|s| tier_accepted(HardwareTier::Balanced, s)) {
        if high.is_some_and(|s| tier_accepted(HardwareTier::High, s)) {
            return (HardwareTier::High, true);
        }
        return (HardwareTier::Balanced, true);
    }
    if (high.is_some() || balanced.is_some()) && lite.is_some_and(lite_sustained) {
        return (HardwareTier::Lite, true);
    }
    (heuristic, false)
}

fn same_geometry(row: &PhaseRow, geometry: (u64, u64)) -> Result<(), BenchReject> {
    if row.geometry != geometry {
        return Err(BenchReject::Window(row.geometry.0, row.geometry.1, false));
    }
    Ok(())
}

fn fast_accepted(tier: HardwareTier, sample: &BenchmarkSample) -> bool {
    let headroom = sample.p95_ms < 14. && sample.ms_per_frame < 11. && healthy(sample, 0);
    match tier {
        HardwareTier::High => headroom,
        HardwareTier::Balanced => headroom || sustained_at(sample, 1000. / 60., 0),
        _ => sustained_at(sample, 1000. / 60., 0),
    }
}

fn optional_phase(
    measure: &mut impl FnMut(HardwareTier, u64) -> Result<PhaseRow, BenchReject>,
    tier: HardwareTier,
    fps: u64,
    geometry: (u64, u64),
    notes: &mut Vec<String>,
) -> Result<Option<PhaseRow>, BenchReject> {
    match measure(tier, fps) {
        Ok(row) => {
            same_geometry(&row, geometry)?;
            if row.tier != tier {
                return Err(BenchReject::Invalid);
            }
            Ok(Some(row))
        }
        Err(reason @ (BenchReject::TimedOut | BenchReject::Insufficient(_))) => {
            notes.push(format!(
                "{} · {fps} fps not measured ({})",
                tier.as_str(),
                supplement_failure(&reason)
            ));
            Ok(None)
        }
        Err(reason) => Err(reason),
    }
}

fn measure_session(
    mut measure: impl FnMut(HardwareTier, u64) -> Result<PhaseRow, BenchReject>,
    high_available: bool,
) -> Result<SessionOutcome, BenchReject> {
    let mut evidence = ProbeEvidence::default();
    let mut base_passes = [None, None];
    let mut outcome = measure_session_inner(
        |tier, fps| {
            let result = measure(tier, fps);
            let cadence = usize::from(fps == 60);
            let slot = match tier {
                HardwareTier::Lite | HardwareTier::Purist => 0,
                HardwareTier::Balanced => 1,
                HardwareTier::High => 2,
            };
            let verdict = match &result {
                Ok(row) => {
                    if slot == 0 {
                        base_passes[cadence] = Some(row.pass_count);
                    }
                    if row.shader_error
                        || slot != 0 && base_passes[cadence].is_none_or(|n| row.pass_count <= n)
                    {
                        ProbeVerdict::ShaderUnconfirmed
                    } else if if fps == 24 {
                        tier_accepted(tier, &row.sample)
                    } else {
                        fast_accepted(tier, &row.sample)
                    } {
                        ProbeVerdict::Qualified
                    } else {
                        ProbeVerdict::Rejected
                    }
                }
                Err(BenchReject::Insufficient(reason))
                    if reason.contains("timed out")
                        && (reason.starts_with("starting mpv")
                            || reason.starts_with("opening sample")
                            || reason.starts_with("waiting for")) =>
                {
                    ProbeVerdict::StartupTimeout
                }
                Err(BenchReject::Insufficient(reason)) if reason.contains("timed out") => {
                    ProbeVerdict::PlaybackTimeout
                }
                Err(BenchReject::Insufficient(reason)) if reason.contains("shader") => {
                    ProbeVerdict::ShaderUnconfirmed
                }
                Err(BenchReject::TimedOut) => ProbeVerdict::BudgetExpired,
                Err(_) => ProbeVerdict::Inconclusive,
            };
            if cadence == 0 {
                evidence.cinema[slot] = verdict;
            } else {
                evidence.fast[slot] = verdict;
            }
            result
        },
        high_available,
    )?;
    outcome.evidence = evidence;
    Ok(outcome)
}

fn measure_session_inner(
    mut measure: impl FnMut(HardwareTier, u64) -> Result<PhaseRow, BenchReject>,
    high_available: bool,
) -> Result<SessionOutcome, BenchReject> {
    let baseline = measure(HardwareTier::Lite, 24)?;
    if baseline.tier != HardwareTier::Lite || baseline.shader_error {
        return Err(BenchReject::Invalid);
    }
    let geometry = baseline.geometry;
    let mut outcome = SessionOutcome {
        lite: Some(baseline.sample),
        geometry: Some(geometry),
        ..SessionOutcome::default()
    };
    if !lite_sustained(&baseline.sample) {
        return Ok(outcome);
    }
    let mut notes = Vec::new();
    let mut cinema = HardwareTier::Lite;
    // Never let an unmeasured upper tier invalidate a genuinely measured baseline.
    match optional_phase(
        &mut measure,
        HardwareTier::Balanced,
        24,
        geometry,
        &mut notes,
    )? {
        None => outcome.cinema_inconclusive = true,
        Some(row) => {
            if row.shader_error || row.pass_count <= baseline.pass_count {
                return Err(BenchReject::Incomplete(
                    "Shader passes could not be confirmed for Balanced".into(),
                ));
            }
            outcome.balanced = Some(row.sample);
            if tier_accepted(HardwareTier::Balanced, &row.sample) {
                cinema = HardwareTier::Balanced;
                if high_available {
                    match optional_phase(
                        &mut measure,
                        HardwareTier::High,
                        24,
                        geometry,
                        &mut notes,
                    )? {
                        None => outcome.cinema_inconclusive = true,
                        Some(high)
                            if high.shader_error || high.pass_count <= baseline.pass_count =>
                        {
                            outcome.shader_failed = true;
                            outcome.cinema_inconclusive = true;
                            notes.push("high · 24 fps shader passes unconfirmed".into());
                        }
                        Some(high) => {
                            outcome.high = Some(high.sample);
                            if tier_accepted(HardwareTier::High, &high.sample) {
                                cinema = HardwareTier::High;
                            }
                        }
                    }
                }
            }
        }
    }
    // At higher cadence the proven 24 fps tier is the ceiling, not an obligation to test it.
    outcome.fast = Some(HardwareTier::Lite);
    match optional_phase(&mut measure, HardwareTier::Lite, 60, geometry, &mut notes)? {
        None => outcome.fast_inconclusive = true,
        Some(fast) => {
            if fast.shader_error {
                return Err(BenchReject::Invalid);
            }
            outcome.fast_qualified = fast_accepted(HardwareTier::Lite, &fast.sample);
            if outcome.fast_qualified && cinema >= HardwareTier::Balanced {
                match optional_phase(
                    &mut measure,
                    HardwareTier::Balanced,
                    60,
                    geometry,
                    &mut notes,
                )? {
                    None => outcome.fast_inconclusive = true,
                    Some(row) => {
                        if row.shader_error || row.pass_count <= fast.pass_count {
                            return Err(BenchReject::Incomplete(
                                "Shader passes could not be confirmed for Balanced at 60 fps"
                                    .into(),
                            ));
                        }
                        if fast_accepted(HardwareTier::Balanced, &row.sample) {
                            outcome.fast = Some(HardwareTier::Balanced);
                            if cinema == HardwareTier::High {
                                match optional_phase(
                                    &mut measure,
                                    HardwareTier::High,
                                    60,
                                    geometry,
                                    &mut notes,
                                )? {
                                    None => outcome.fast_inconclusive = true,
                                    Some(high)
                                        if high.shader_error
                                            || high.pass_count <= fast.pass_count =>
                                    {
                                        outcome.fast_inconclusive = true;
                                        notes
                                            .push("high · 60 fps shader passes unconfirmed".into());
                                    }
                                    Some(high)
                                        if fast_accepted(HardwareTier::High, &high.sample) =>
                                    {
                                        outcome.fast = Some(HardwareTier::High)
                                    }
                                    Some(_) => {}
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    if outcome.cinema_inconclusive && outcome.fast_qualified && outcome.fast == Some(cinema) {
        outcome.fast_inconclusive = true;
    }
    outcome.note = (!notes.is_empty()).then(|| notes.join("; "));
    Ok(outcome)
}

#[allow(clippy::too_many_arguments)]
fn benchmark_mpv(
    mpv_bin: &Path,
    sample: &Path,
    os: TargetOs,
    balanced_shaders: &Option<Vec<String>>,
    high_shaders: &Option<Vec<String>>,
    shader_cache_dir: &Path,
    script_path: &Path,
    result_path: &Path,
    deadline: Instant,
    source: [u64; 2],
    mode: WorkloadMode,
    depth: SampleDepth,
) -> Result<SessionOutcome, BenchReject> {
    let lite = Some(Vec::new());
    let finish = deadline.checked_sub(FINISH_RESERVE).unwrap_or(deadline);
    measure_session(
        |tier, fps| {
            if CANCELLED.load(Ordering::Relaxed) {
                return Err(BenchReject::Aborted);
            }
            if finish <= Instant::now() {
                return Err(BenchReject::TimedOut);
            }
            let shaders = match tier {
                HardwareTier::Lite => &lite,
                HardwareTier::Balanced => balanced_shaders,
                HardwareTier::High => high_shaders,
                _ => return Err(BenchReject::Invalid),
            };
            if shaders.is_none() {
                return Err(BenchReject::Invalid);
            }
            ui::status_live(
                "Calibration",
                &format!("starting {} · {fps} fps...", tier.as_str()),
            );
            let row = benchmark_phase(
                mpv_bin,
                sample,
                os,
                tier,
                shaders,
                fps,
                shader_cache_dir,
                script_path,
                result_path,
                finish,
                source,
                mode,
                depth,
            )?;
            ui::phase_info(
                &format!("{} · {fps} fps", tier.as_str()),
                &format!(
                    "{:.1} ms median · {:.1} ms p95 · {} drops · {} · {} observations{}",
                    row.sample.ms_per_frame,
                    row.sample.p95_ms,
                    row.sample.drops,
                    ui::frame_budget(row.sample.p95_ms, 1000. / fps as f64),
                    row.observations,
                    if row.shader_error {
                        " · shader evidence unconfirmed".into()
                    } else if row.observations < MIN_BENCH_SAMPLES {
                        format!(" · consistently over budget (fastest {:.1} ms)", row.min_ms)
                    } else {
                        String::new()
                    }
                ),
            );
            Ok(row)
        },
        high_shaders.is_some(),
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PhaseProgress {
    Process,
    Loading,
    Renderer,
    StartingPlayback,
    Warming,
    Sampling,
}

impl PhaseProgress {
    fn read(path: &Path) -> Option<Self> {
        match std::fs::read_to_string(path).ok()?.trim() {
            "loading" => Some(Self::Loading),
            "renderer" => Some(Self::Renderer),
            "starting-playback" => Some(Self::StartingPlayback),
            "warming" => Some(Self::Warming),
            "sampling" => Some(Self::Sampling),
            _ => None,
        }
    }

    fn playback_started(self) -> bool {
        matches!(self, Self::Warming | Self::Sampling)
    }

    fn label(self) -> &'static str {
        match self {
            Self::Process => "starting mpv",
            Self::Loading => "opening sample",
            Self::Renderer => "waiting for first rendered frame / shaders",
            Self::StartingPlayback => "waiting for prepared playback to advance",
            Self::Warming => "warming up playback",
            Self::Sampling => "measuring rendered frames",
        }
    }
}

fn phase_startup_timeout(tier: HardwareTier, fps: u64) -> Duration {
    // Budget cold shader compilation separately, prioritizing the cinema tier
    // to be tested first. Later phases reuse the session's shader cache.
    if fps == 24 && tier != HardwareTier::Lite {
        CINEMA_SHADER_STARTUP_TIMEOUT
    } else {
        PHASE_STARTUP_TIMEOUT
    }
}

fn benchmark_child(
    cmd: &mut Command,
    progress_path: &Path,
    tier: HardwareTier,
    fps: u64,
    deadline: Instant,
) -> Result<ChildOutcome, BenchReject> {
    if CANCELLED.load(Ordering::Relaxed) {
        return Err(BenchReject::Aborted);
    }
    let started = Instant::now();
    if started >= deadline {
        return Err(BenchReject::TimedOut);
    }
    let startup_limit = started + phase_startup_timeout(tier, fps);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut child = crate::proc::BoundedChild::spawn(cmd).map_err(|_| BenchReject::StartFailed)?;
    let mut progress = PhaseProgress::Process;
    let mut playback_started = None;
    loop {
        if CANCELLED.load(Ordering::Relaxed) {
            return Err(BenchReject::Aborted);
        }
        // Check process exit before the clock: a completed successful sample
        // should not be lost merely because the polling tick crossed a limit.
        match child.exited() {
            Ok(true) => {
                return Ok(if child.finish().is_ok_and(|status| status.success()) {
                    ChildOutcome::Success
                } else {
                    ChildOutcome::Failed
                });
            }
            Ok(false) => {}
            Err(_) => return Ok(ChildOutcome::Failed),
        }
        let now = Instant::now();
        if let Some(next) = PhaseProgress::read(progress_path)
            && next != progress
        {
            if next.playback_started() && playback_started.is_none() {
                playback_started = Some(now);
                let startup = now.saturating_duration_since(started);
                if startup >= Duration::from_secs(2) {
                    ui::phase_info(
                        "Renderer ready",
                        &format!(
                            "{} · {fps} fps · {:.1}s startup (excluded from render timings)",
                            tier.as_str(),
                            startup.as_secs_f64()
                        ),
                    );
                }
            }
            progress = next;
            ui::status_live(
                "Calibration",
                &format!("{} · {fps} fps · {}...", tier.as_str(), progress.label()),
            );
        }
        let stage_limit =
            playback_started.map_or(startup_limit, |time| time + PHASE_PLAYBACK_TIMEOUT);
        if now >= deadline || now >= stage_limit {
            let elapsed = now.saturating_duration_since(playback_started.unwrap_or(started));
            return Err(BenchReject::Insufficient(format!(
                "{} timed out after {:.1}s{}",
                progress.label(),
                elapsed.as_secs_f64(),
                if now >= deadline {
                    " (overall time budget)"
                } else {
                    ""
                }
            )));
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[allow(clippy::too_many_arguments)]
fn benchmark_phase(
    mpv_bin: &Path,
    sample: &Path,
    os: TargetOs,
    tier: HardwareTier,
    shaders: &Option<Vec<String>>,
    fps: u64,
    shader_cache_dir: &Path,
    script_path: &Path,
    result_path: &Path,
    deadline: Instant,
    source: [u64; 2],
    mode: WorkloadMode,
    depth: SampleDepth,
) -> Result<PhaseRow, BenchReject> {
    let mut progress_path = result_path.as_os_str().to_os_string();
    progress_path.push(".progress");
    let progress_path = PathBuf::from(progress_path);
    let mut diagnostic_path = result_path.as_os_str().to_os_string();
    diagnostic_path.push(".diagnostic");
    let diagnostic_path = PathBuf::from(diagnostic_path);
    for path in [result_path, &progress_path, &diagnostic_path] {
        match std::fs::remove_file(path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => {
                return Err(BenchReject::Incomplete(
                    "benchmark result or progress file could not be cleared".to_string(),
                ));
            }
        }
    }
    std::fs::write(
        script_path,
        build_phase_lua(result_path, tier, shaders, fps, source, mode, depth),
    )
    .map_err(|_| BenchReject::Incomplete("benchmark script could not be written".to_string()))?;
    let mut args = build_mpv_benchmark_args(sample, os, shader_cache_dir, script_path);
    if mode != WorkloadMode::Standard {
        let fullscreen = args
            .iter_mut()
            .find(|arg| *arg == "--fullscreen=no")
            .ok_or(BenchReject::Invalid)?;
        *fullscreen = "--fullscreen=yes".into();
    }
    // A fresh process receives its exact chain before opening the video. Inserting
    // one literal path at a time avoids platform-specific list delimiters in filenames.
    for shader in shaders.as_ref().ok_or(BenchReject::Invalid)? {
        args.insert(
            args.len() - 1,
            OsString::from(format!("--glsl-shaders-append={shader}")),
        );
    }
    if mode == WorkloadMode::Downscale4k && tier == HardwareTier::High {
        let linear = args
            .iter_mut()
            .find(|arg| *arg == "--linear-downscaling=yes")
            .ok_or(BenchReject::Invalid)?;
        *linear = "--linear-downscaling=no".into();
    }
    if fps == 60 {
        args.insert(args.len() - 1, OsString::from("--speed=2.5"));
    }
    let mut cmd = Command::new(mpv_bin);
    cmd.args(&args);
    let child_outcome = benchmark_child(&mut cmd, &progress_path, tier, fps, deadline);
    // Never use log output as timing qualification. The bounded messages explain
    // a stall or startup cost without allowing arbitrary renderer warnings to fail it.
    if let Ok(diagnostics) = crate::atomic::read_regular_text(&diagnostic_path, 4096) {
        for line in diagnostics.lines().take(16) {
            ui::phase_info("Renderer", line);
        }
    }
    let child_outcome = child_outcome?;
    if CANCELLED.load(Ordering::Relaxed) {
        return Err(BenchReject::Aborted);
    }
    match child_outcome {
        ChildOutcome::Cancelled => return Err(BenchReject::Aborted),
        ChildOutcome::TimedOut => return Err(BenchReject::TimedOut),
        ChildOutcome::SpawnFailed => return Err(BenchReject::StartFailed),
        ChildOutcome::Success | ChildOutcome::Failed => {}
    }
    let raw = match std::fs::read_to_string(result_path) {
        Ok(raw) => raw,
        Err(_) if child_outcome == ChildOutcome::Success => {
            return Err(BenchReject::Aborted);
        }
        Err(_) => return Err(BenchReject::StartFailed),
    };
    match raw.trim() {
        "aborted" => return Err(BenchReject::Aborted),
        "" | "started" if child_outcome == ChildOutcome::Success => {
            return Err(BenchReject::Aborted);
        }
        "" | "started" => {
            return Err(BenchReject::Incomplete(
                "benchmark stopped before it finished".to_string(),
            ));
        }
        _ => {}
    }
    if child_outcome != ChildOutcome::Success {
        return Err(BenchReject::Incomplete(
            "benchmark stopped before it finished".to_string(),
        ));
    }
    let row = parse_phase_row(&raw, gpu_api(os), source, mode, fps)?;
    if row.tier != tier {
        return Err(BenchReject::Invalid);
    }
    Ok(row)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn measured_row(tier: HardwareTier, ms: f64, observations: u64) -> PhaseRow {
        PhaseRow {
            tier,
            sample: BenchmarkSample {
                ms_per_frame: ms,
                p95_ms: ms,
                drops: 0,
                decoder_drops: 0,
                paced: true,
            },
            geometry: (1920, 1080),
            pass_count: if tier == HardwareTier::Lite { 3 } else { 9 },
            shader_error: false,
            observations,
            min_ms: ms,
        }
    }

    #[test]
    fn adaptive_order_never_runs_overloaded_lower_tiers_at_higher_rates() {
        let mut calls = Vec::new();
        let outcome = measure_session(
            |tier, fps| {
                calls.push((tier, fps));
                Ok(measured_row(
                    tier,
                    if tier == HardwareTier::Lite { 4. } else { 65. },
                    if tier == HardwareTier::Lite { 40 } else { 12 },
                ))
            },
            true,
        )
        .unwrap();
        assert_eq!(
            calls,
            [
                (HardwareTier::Lite, 24),
                (HardwareTier::Balanced, 24),
                (HardwareTier::Lite, 60)
            ]
        );
        assert_eq!(outcome.fast, Some(HardwareTier::Lite));
        assert!(outcome.fast_qualified);
        assert!(!outcome.cinema_inconclusive);
        assert_eq!(
            outcome.evidence.cinema,
            [
                ProbeVerdict::Qualified,
                ProbeVerdict::Rejected,
                ProbeVerdict::Unmeasured
            ]
        );
        assert_eq!(
            outcome.evidence.fast,
            [
                ProbeVerdict::Qualified,
                ProbeVerdict::Unmeasured,
                ProbeVerdict::Unmeasured
            ]
        );
        assert_eq!(
            select_calibrated_tier(
                outcome.high.as_ref(),
                outcome.balanced.as_ref(),
                outcome.lite.as_ref(),
                outcome.shader_failed,
                HardwareTier::High
            ),
            (HardwareTier::Lite, true)
        );
    }

    #[test]
    fn tight_cinema_is_not_downgraded_by_the_fast_comparison() {
        let mut calls = Vec::new();
        let outcome = measure_session(
            |tier, fps| {
                calls.push((tier, fps));
                Ok(measured_row(
                    tier,
                    if tier == HardwareTier::Lite { 4. } else { 40. },
                    if fps == 60 && tier != HardwareTier::Lite {
                        12
                    } else {
                        40
                    },
                ))
            },
            true,
        )
        .unwrap();
        assert_eq!(
            calls,
            [
                (HardwareTier::Lite, 24),
                (HardwareTier::Balanced, 24),
                (HardwareTier::High, 24),
                (HardwareTier::Lite, 60),
                (HardwareTier::Balanced, 60)
            ]
        );
        assert_eq!(outcome.fast, Some(HardwareTier::Lite));
        assert!(outcome.fast_qualified);
        assert!(tier_accepted(
            HardwareTier::Balanced,
            &outcome.balanced.unwrap()
        ));
    }

    #[test]
    fn unmeasured_upper_tier_preserves_a_proven_baseline_and_never_claims_fast_success() {
        let mut calls = Vec::new();
        let outcome = measure_session(
            |tier, fps| {
                calls.push((tier, fps));
                if tier == HardwareTier::Lite && fps == 24 {
                    Ok(measured_row(tier, 4., 40))
                } else {
                    Err(BenchReject::TimedOut)
                }
            },
            true,
        )
        .unwrap();
        assert_eq!(
            calls,
            [
                (HardwareTier::Lite, 24),
                (HardwareTier::Balanced, 24),
                (HardwareTier::Lite, 60)
            ]
        );
        assert!(outcome.cinema_inconclusive && outcome.fast_inconclusive);
        assert!(outcome.lite.is_some() && outcome.balanced.is_none());
        assert!(!outcome.fast_qualified);
        assert!(outcome.note.unwrap().contains("not measured"));
    }

    #[test]
    fn startup_and_playback_timeouts_are_distinct_from_measured_rejection() {
        let outcome = measure_session(
            |tier, fps| {
                if tier == HardwareTier::Balanced {
                    Err(BenchReject::Insufficient(
                        "waiting for first rendered frame / shaders timed out after 30s".into(),
                    ))
                } else if fps == 60 {
                    Err(BenchReject::Insufficient(
                        "measuring rendered frames timed out after 12s".into(),
                    ))
                } else {
                    Ok(measured_row(tier, 5., 40))
                }
            },
            true,
        )
        .unwrap();
        assert_eq!(
            outcome.evidence.cinema,
            [
                ProbeVerdict::Qualified,
                ProbeVerdict::StartupTimeout,
                ProbeVerdict::Unmeasured
            ]
        );
        assert_eq!(
            outcome.evidence.fast,
            [
                ProbeVerdict::PlaybackTimeout,
                ProbeVerdict::Unmeasured,
                ProbeVerdict::Unmeasured
            ]
        );
        assert!(outcome.cinema_inconclusive && outcome.fast_inconclusive);
    }

    #[test]
    fn healthy_tiers_qualify_independently_and_cancellation_is_fatal() {
        let mut calls = Vec::new();
        let outcome = measure_session(
            |tier, fps| {
                calls.push((tier, fps));
                Ok(measured_row(tier, 5., 40))
            },
            true,
        )
        .unwrap();
        assert_eq!(
            calls,
            [
                (HardwareTier::Lite, 24),
                (HardwareTier::Balanced, 24),
                (HardwareTier::High, 24),
                (HardwareTier::Lite, 60),
                (HardwareTier::Balanced, 60),
                (HardwareTier::High, 60)
            ]
        );
        assert_eq!(outcome.fast, Some(HardwareTier::High));
        assert!(outcome.fast_qualified);
        let rejected = measure_session(
            |tier, _| {
                if tier == HardwareTier::Lite {
                    Ok(measured_row(tier, 4., 40))
                } else {
                    Err(BenchReject::Aborted)
                }
            },
            true,
        );
        assert_eq!(rejected, Err(BenchReject::Aborted));
    }

    #[test]
    fn short_sample_can_only_prove_consistent_overload_not_qualification() {
        let line = |minimum| {
            format!("balanced 53 0 12 1920 1080 gpu-next vulkan 1 1280 720 9 0 53 0 1 {minimum}")
        };
        assert!(parse_phase_row(&line(53.), "vulkan", NORMAL, WorkloadMode::Standard, 24).is_ok());
        assert!(parse_phase_row(&line(40.), "vulkan", NORMAL, WorkloadMode::Standard, 24).is_err());
        assert!(parse_phase_row(&line(54.), "vulkan", NORMAL, WorkloadMode::Standard, 24).is_err());
        let invalid = line(53.).replace("9 0 53", "9 1 53");
        assert!(parse_phase_row(&invalid, "vulkan", NORMAL, WorkloadMode::Standard, 24).is_err());
        let too_few = line(53.).replace("0 12 1920", "0 11 1920");
        assert!(parse_phase_row(&too_few, "vulkan", NORMAL, WorkloadMode::Standard, 24).is_err());
    }

    #[test]
    fn prior_evidence_is_only_retained_for_matching_hardware_and_inconclusive_rates() {
        let profile = |cinema, fast, fast_qualified| Workload {
            matrix_version: 0,
            mode: WorkloadMode::Standard,
            bit_depth: SampleDepth::Eight,
            additional: vec![],
            matrix_issue: None,
            invalid_base: false,
            latest_attempt: None,
            source: NORMAL,
            cinema,
            fast,
            cinema_tight: false,
            fast_qualified: Some(fast_qualified),
            width: 1920,
            height: 1080,
            api: "vulkan".into(),
            shaders: "fixture".into(),
            gpu: Some("gpu".into()),
            driver: Some("driver".into()),
        };
        let prior = profile(HardwareTier::High, HardwareTier::Balanced, true);
        let mut fresh = profile(HardwareTier::Lite, HardwareTier::Lite, false);
        assert!(retain_verified_rates(&mut fresh, &prior, true, true));
        assert_eq!(fresh.cinema, HardwareTier::High);
        assert_eq!(fresh.fast, HardwareTier::Balanced);
        let mut measured = profile(HardwareTier::Lite, HardwareTier::Lite, false);
        assert!(!retain_verified_rates(&mut measured, &prior, false, true));
        assert_eq!(measured.cinema, HardwareTier::Lite);
        measured.driver = Some("different".into());
        assert!(!retain_verified_rates(&mut measured, &prior, true, true));
    }

    #[test]
    fn cinema_shaders_receive_separate_startup_budget_before_playback() {
        assert_eq!(
            phase_startup_timeout(HardwareTier::Balanced, 24),
            Duration::from_secs(30)
        );
        assert_eq!(
            phase_startup_timeout(HardwareTier::High, 24),
            Duration::from_secs(30)
        );
        assert_eq!(
            phase_startup_timeout(HardwareTier::Lite, 24),
            Duration::from_secs(12)
        );
        assert_eq!(
            phase_startup_timeout(HardwareTier::Balanced, 60),
            Duration::from_secs(12)
        );
        assert!(PhaseProgress::Warming.playback_started());
        assert!(PhaseProgress::Sampling.playback_started());
        assert!(!PhaseProgress::Renderer.playback_started());
        assert!(!PhaseProgress::StartingPlayback.playback_started());
    }

    #[cfg(unix)]
    #[test]
    fn stuck_phase_reports_latest_stage_and_obeys_outer_budget() {
        let dir = create_calibration_dir().unwrap();
        let _cleanup = crate::Cleanup(dir.clone());
        let marker = dir.join("progress");
        for (stage, expected) in [
            ("renderer", "waiting for first rendered frame / shaders"),
            (
                "starting-playback",
                "waiting for prepared playback to advance",
            ),
            ("sampling", "measuring rendered frames"),
        ] {
            let start = Instant::now();
            let mut cmd = Command::new("sh");
            cmd.args([
                "-c",
                r#"printf '%s\n' "$1" > "$2"; exec sleep 30"#,
                "sh",
                stage,
            ])
            .arg(&marker);
            let result = benchmark_child(
                &mut cmd,
                &marker,
                HardwareTier::Balanced,
                24,
                start + Duration::from_millis(200),
            );
            assert!(
                matches!(result, Err(BenchReject::Insufficient(reason)) if reason.contains(expected) && reason.contains("overall time budget"))
            );
            assert!(start.elapsed() < Duration::from_secs(2));
            std::fs::remove_file(&marker).unwrap();
        }
    }

    #[test]
    fn optional_measurement_deadline_reserves_time_and_never_extends_total_budget() {
        let now = Instant::now();
        assert!(supplement_deadline(now, now + Duration::from_secs(17)).is_none());
        assert_eq!(
            supplement_deadline(now, now + Duration::from_secs(18)),
            Some(now + Duration::from_secs(17))
        );
        assert_eq!(
            supplement_deadline(now, now + Duration::from_secs(50)),
            Some(now + Duration::from_secs(20))
        );
        assert_eq!(
            supplement_failure(&BenchReject::TimedOut),
            "time budget expired"
        );
    }

    fn pins_for_fixture(dir: &Path) -> neon_core::shader_assets::ShaderPins {
        let mut manifest =
            neon_core::manifest::Manifest::from_json_str(include_str!("../../../manifest.json"))
                .unwrap();
        use sha2::{Digest, Sha256};
        for asset in &mut manifest.assets {
            if let Ok(bytes) = std::fs::read(dir.join(&asset.dest)) {
                asset.sha256 = hex::encode(Sha256::digest(bytes));
            }
        }
        neon_core::shader_assets::ShaderPins::from_manifest(&manifest)
    }

    #[cfg(unix)]
    #[test]
    fn optional_probe_timeout_produces_no_measurement() {
        use std::os::unix::fs::PermissionsExt;
        let dir = create_calibration_dir().unwrap();
        let _cleanup = crate::Cleanup(dir.clone());
        let shaders = dir.join("shaders");
        std::fs::create_dir(&shaders).unwrap();
        for name in ["CfL_Prediction_Lite.glsl", "CfL_Prediction.glsl"] {
            std::fs::write(shaders.join(name), "//!HOOK CHROMA\n").unwrap();
        }
        let mpv = dir.join("mpv");
        std::fs::write(
            &mpv,
            "#!/bin/sh\necho $$ > \"$(dirname \"$0\")/started\"\nexec sleep 30\n",
        )
        .unwrap();
        std::fs::set_permissions(&mpv, std::fs::Permissions::from_mode(0o700)).unwrap();
        let paths = InstallPaths {
            mpv_bin: mpv,
            ..InstallPaths::resolve(Some(&dir))
        };
        let hw = HardwareProfile {
            os: "linux".into(),
            arch: "test".into(),
            avx2: false,
            ram_mib: None,
            gpu_name: "fixture".into(),
            gpus: vec![],
            gpu_vram_mib: None,
            display_gpu_known: false,
            gpu_driver: None,
        };
        let pins = pins_for_fixture(&dir);
        let context = SupplementalBench {
            paths: &paths,
            hw: &hw,
            ffmpeg_bin: Path::new("unused"),
            temp_dir: &dir,
            shader_cache_dir: &dir,
            heuristic: HardwareTier::Lite,
            pins: &pins,
        };
        let sample = dir.join("pattern.mkv");
        std::fs::write(&sample, b"fixture").unwrap();
        let start = Instant::now();
        assert!(matches!(
            context.measure(
                WorkloadMode::ChromaUpscale720p,
                &sample,
                false,
                start + Duration::from_millis(1500)
            ),
            Err(BenchReject::Insufficient(reason)) if reason.contains("starting mpv timed out") && reason.contains("overall time budget")
        ));
        assert!(start.elapsed() < Duration::from_secs(3));
        assert!(
            dir.join("started").is_file(),
            "test must reach a real stalled benchmark child"
        );
        assert!(!dir.join("cal-session.txt").exists());
    }

    #[test]
    fn sample_codec_and_depth_are_explicit_and_probe_accepts_only_matching_surface() {
        let eight = sample_args([1280, 720], SampleDepth::Eight);
        let ten = sample_args([1280, 720], SampleDepth::Ten);
        assert!(eight.windows(2).any(|v| v == ["-c:v", "libx264"]));
        assert!(eight.windows(2).any(|v| v == ["-pix_fmt", "yuv420p"]));
        assert!(ten.windows(2).any(|v| v == ["-c:v", "libx265"]));
        assert!(ten.windows(2).any(|v| v == ["-pix_fmt", "yuv420p10le"]));
        for args in [&eight, &ten] {
            assert!(args.windows(2).any(|v| v == ["-color_trc", "bt709"]));
            assert!(!args.iter().any(|v| v == "mpeg4"));
        }
        let script = build_phase_lua(
            Path::new("result"),
            HardwareTier::Balanced,
            &Some(vec!["cfl".into()]),
            24,
            [1280, 720],
            WorkloadMode::ChromaUpscale720p,
            SampleDepth::Ten,
        );
        assert!(script.contains("local renderer_formats = { [ [=[yuv420p10]=] ]=true"));
        assert!(script.contains("[ [=[p010]=] ]=true"));
        assert!(!script.contains("[ [=[nv12]=] ]=true"));
        assert!(script.contains("local workload_mode = [=[chroma]=]"));
    }

    #[test]
    fn high_requires_measured_balanced_downgrade_path() {
        let healthy = BenchmarkSample {
            ms_per_frame: 8.,
            p95_ms: 9.,
            drops: 0,
            decoder_drops: 0,
            paced: true,
        };
        let failed = BenchmarkSample {
            drops: 4,
            ..healthy
        };
        assert_eq!(
            select_calibrated_tier(
                Some(&healthy),
                Some(&failed),
                Some(&healthy),
                false,
                HardwareTier::High
            ),
            (HardwareTier::Lite, true)
        );
        let raw = "balanced 8 0 60 1920 1080 gpu-next vulkan 1 1280 720 9 0 9 0 1\nhigh 8 0 60 1920 1080 gpu-next vulkan 1 1280 720 10 0 9 0 1\nlite 4 0 60 1920 1080 gpu-next vulkan 1 1280 720 3 0 5 0 1\nfast\nbalanced 8 4 60 1920 1080 gpu-next vulkan 1 1280 720 9 0 9 0 1\nhigh 8 0 60 1920 1080 gpu-next vulkan 1 1280 720 10 0 9 0 1\nlite 4 0 60 1920 1080 gpu-next vulkan 1 1280 720 3 0 5 0 1\n";
        let parsed = parse_benchmark_result(raw, "vulkan").unwrap();
        assert_eq!(parsed.fast, Some(HardwareTier::Lite));
        assert!(parsed.fast_qualified);
    }

    #[test]
    fn targeted_measurements_reject_incomparable_geometry_and_unconfirmed_chain() {
        let downscale = "balanced 8 0 40 1920 1080 gpu-next vulkan 1 3840 2160 8 0 9 0 1\nhigh 10 0 40 1920 1080 gpu-next vulkan 1 3840 2160 12 0 14 0 1\nlite 4 0 40 1920 1080 gpu-next vulkan 1 3840 2160 3 0 5 0 1\n";
        let mode = WorkloadMode::Downscale4k;
        let parsed = parse_session_for(downscale, "vulkan", mode.source(), mode).unwrap();
        assert!(parsed.high.is_some());
        assert!(
            parse_session_for(downscale, "vulkan", mode.source(), WorkloadMode::Standard).is_err()
        );
        let bad_chain = downscale.replace("12 0 14", "12 1 14");
        let parsed = parse_session_for(&bad_chain, "vulkan", mode.source(), mode).unwrap();
        assert!(parsed.shader_failed);
        assert!(parsed.high.is_none());
        let script = build_phase_lua(
            Path::new("result"),
            HardwareTier::High,
            &Some(vec!["ssim".into()]),
            24,
            mode.source(),
            mode,
            SampleDepth::Eight,
        );
        assert!(script.contains("local workload_mode = [=[downscale]=]"));
        assert!(script.contains("SSimDownscaler final pass"));
        assert!(script.contains("SSimDownscaler mean & R"));
        assert!(script.contains("linear-downscaling"));
        let native = WorkloadMode::Native1080p;
        assert!(native.geometry_matches(native.source(), [1920, 1080]));
        assert!(!native.geometry_matches(native.source(), [3840, 2160]));
    }

    #[test]
    fn skips_shader_tiers_when_required_files_are_missing_or_invalid() {
        let dir = std::env::temp_dir().join(format!("neon-cal-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("shaders")).unwrap();

        assert!(tier_benchmark_shaders(&dir, HardwareTier::High).is_none());
        assert!(tier_benchmark_shaders(&dir, HardwareTier::Balanced).is_none());
        assert_eq!(
            tier_benchmark_shaders(&dir, HardwareTier::Lite),
            Some(Vec::new())
        );

        std::fs::write(dir.join("shaders/CfL_Prediction_Lite.glsl"), "").unwrap();
        std::fs::write(dir.join("shaders/ArtCNN_C4F16.glsl"), "//!HOOK LUMA\n").unwrap();
        assert!(tier_benchmark_shaders(&dir, HardwareTier::Balanced).is_none());
        std::fs::write(dir.join("shaders/CfL_Prediction_Lite.glsl"), "// test").unwrap();
        assert!(tier_benchmark_shaders(&dir, HardwareTier::Balanced).is_none());
        std::fs::write(
            dir.join("shaders/CfL_Prediction_Lite.glsl"),
            "//!HOOK CHROMA\n",
        )
        .unwrap();
        assert!(tier_benchmark_shaders(&dir, HardwareTier::Balanced).is_none());
        let pins = pins_for_fixture(&dir);
        assert_eq!(
            tier_benchmark_shaders_with_pins(
                &dir,
                HardwareTier::Balanced,
                WorkloadMode::Standard,
                &pins
            )
            .unwrap()
            .len(),
            2
        );
        std::fs::write(
            dir.join("shaders/CfL_Prediction_Lite.glsl"),
            "//!HOOK changed
",
        )
        .unwrap();
        assert!(
            tier_benchmark_shaders_with_pins(
                &dir,
                HardwareTier::Balanced,
                WorkloadMode::Standard,
                &pins
            )
            .is_none()
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn builds_paced_runtime_benchmark_args_per_platform() {
        let sample = Path::new("/tmp/pattern_720p.mkv");
        let cache = Path::new("/tmp/shader-cache");
        let script = Path::new("/tmp/bench.lua");
        let linux: Vec<String> = build_mpv_benchmark_args(sample, TargetOs::Linux, cache, script)
            .into_iter()
            .map(|s| s.to_string_lossy().into_owned())
            .collect();

        for expected in [
            "--no-config",
            "--vo=gpu-next",
            "--gpu-api=vulkan",
            "--gpu-context=auto",
            "--hwdec=vaapi,vulkan,auto-safe",
            "--scale=ewa_lanczossharp",
            "--cscale=ewa_lanczossharp",
            "--border=yes",
            "--fullscreen=no",
            "--auto-window-resize=no",
            "--keepaspect-window=no",
            "--cursor-autohide=no",
            "--ontop=no",
            "--osc=no",
            "--force-window=yes",
            "--window-scale=1.0",
            "--pause=yes",
            "--input-default-bindings=no",
            "--terminal=no",
            "--focus-on=never",
            "--hidpi-window-scale=no",
            "--geometry=1920x1080",
            "--title=Neon GPU Calibration",
            "--gpu-shader-cache=yes",
            "--audio=no",
            "--idle=no",
            "--loop-file=no",
        ] {
            assert!(linux.contains(&expected.to_string()), "missing {expected}");
        }
        for forbidden in [
            "--hwdec=no",
            "--untimed=yes",
            "--video-sync=desync",
            "--video-sync=display-desync",
            "--d3d11-sync-interval=0",
            "--vulkan-swap-mode=immediate",
            "--opengl-swapinterval=0",
            "--gpu-api=opengl",
        ] {
            assert!(
                !linux.contains(&forbidden.to_string()),
                "unexpected {forbidden}"
            );
        }
        assert_eq!(gpu_api(TargetOs::Windows), "d3d11");
        assert_eq!(gpu_api(TargetOs::Linux), "vulkan");
        assert_eq!(gpu_api(TargetOs::MacOs), "vulkan");
        assert!(linux.contains(&format!("--gpu-shader-cache-dir={}", cache.display())));
        assert!(linux.contains(&format!("--script={}", script.display())));
        assert!(!linux.iter().any(|a| a.starts_with("--glsl-shaders=")));
        assert_eq!(
            linux.last().map(String::as_str),
            Some("/tmp/pattern_720p.mkv")
        );

        let windows: Vec<String> =
            build_mpv_benchmark_args(sample, TargetOs::Windows, cache, script)
                .into_iter()
                .map(|s| s.to_string_lossy().into_owned())
                .collect();
        assert!(windows.contains(&"--gpu-api=d3d11".to_string()));
        assert!(windows.contains(&"--gpu-context=d3d11".to_string()));
        assert!(windows.contains(&"--hwdec=d3d11va,vulkan,auto-safe".to_string()));
        assert!(!windows.contains(&"--d3d11-sync-interval=0".to_string()));
        assert!(!windows.contains(&"--untimed=yes".to_string()));
        assert!(windows.contains(&"--d3d11-output-format=rgb10_a2".to_string()));
        assert!(!windows.contains(&"--focus-on=never".to_string()));

        let macos: Vec<String> = build_mpv_benchmark_args(sample, TargetOs::MacOs, cache, script)
            .into_iter()
            .map(|s| s.to_string_lossy().into_owned())
            .collect();
        assert!(macos.contains(&"--hwdec=videotoolbox,auto-safe".to_string()));
        assert!(!macos.contains(&"--vulkan-swap-mode=immediate".to_string()));
    }

    #[test]
    fn phase_script_has_exact_tier_and_never_seeks_between_workloads() {
        let lua = build_phase_lua(
            Path::new("/tmp/cal.txt"),
            HardwareTier::High,
            &Some(vec![
                "/tmp/a:b/CfL.glsl".into(),
                "/tmp/a;b/ArtCNN.glsl".into(),
            ]),
            60,
            NORMAL,
            WorkloadMode::Standard,
            SampleDepth::Eight,
        );
        assert!(lua.contains("phase_tier = [=[high]=]"));
        assert!(lua.contains("phase_fps = 60"));
        assert!(
            lua.contains("phase_shaders = { [=[/tmp/a:b/CfL.glsl]=], [=[/tmp/a;b/ArtCNN.glsl]=] }")
        );
        assert!(!lua.contains("set_property_native(\"glsl-shaders\""));
        assert!(lua.contains("enable_messages(\"warn\")"));
        assert!(lua.contains("add_periodic_timer(0.008"));
        assert!(lua.contains("frame == last_frame"));
        assert!(!lua.contains("mp.commandv(\"seek\""));
        assert!(lua.contains("(end_pts-began_pts)/(speed*0.95)"));
        assert!(lua.contains("#samples >= min_samples"));
        assert!(lua.contains("min_time >= reject_ms"));
        assert!(lua.contains("max_passes"));
        assert!(lua.contains("neon-cal-quit"));
        assert!(!lua.contains("pass.avg"));
    }

    #[test]
    fn rejects_inactive_artcnn_and_changed_baseline() {
        for (w, h, stable) in [
            (1366, 768, true),
            (1664, 936, true),
            (1920, 936, true),
            (1664, 1080, true),
            (1920, 1078, false),
        ] {
            let raw = format!(
                "balanced 5 0 40 {w} {h} gpu-next vulkan 1 1280 720 9 0 5 0 1\nlite 3 0 40 1920 1080 gpu-next vulkan 1 1280 720 3 0 3 0 1\n"
            );
            assert!(
                matches!(parse_benchmark_result(&raw,"vulkan"),Err(BenchReject::Window(_,_,s)) if s==stable)
            );
        }
    }

    #[test]
    fn interrupted_phase_cannot_qualify_either_frame_rate() {
        let normal = "balanced 8 0 60 1920 1080 gpu-next vulkan 1 1280 720 9 0 9 0 1\nlite 4 0 60 1920 1080 gpu-next vulkan 1 1280 720 3 0 5 0 1\n";
        for raw in [
            "discontinuity".to_string(),
            format!("{normal}fast\ndiscontinuity"),
            "format".to_string(),
            format!("{normal}fast\nformat"),
        ] {
            assert!(matches!(
                parse_benchmark_result(&raw, "vulkan"),
                Err(BenchReject::Incomplete(_))
            ));
        }
    }

    #[test]
    fn slow_tail_blocks_promotion_even_if_median_is_fast() {
        for p95 in ["39", "NaN", "0", "12", "inf"] {
            let raw = format!(
                "high 14 0 40 1920 1080 gpu-next vulkan 1 1280 720 9 0 {p95} 0 1\nlite 4 0 40 1920 1080 gpu-next vulkan 1 1280 720 3 0 5 0 1\n"
            );
            let high = raw.lines().next().unwrap();
            let result = parse_phase_row(
                &format!("{high} 14"),
                "vulkan",
                NORMAL,
                WorkloadMode::Standard,
                24,
            );
            if p95 == "39" {
                assert!(!tier_accepted(HardwareTier::High, &result.unwrap().sample));
            } else {
                assert!(result.is_err());
            }
        }
    }

    #[test]
    fn parses_median_results_and_enforces_24fps_tier_thresholds() {
        let session = parse_benchmark_result(
            "balanced 16.500000 1 40 1920 1080 gpu-next vulkan 1 1280 720 9 0 16.500000 0 1\nlite 4.000000 0 40 1920 1080 gpu-next vulkan 1 1280 720 3 0 4.000000 0 1\n",
            "vulkan",
        )
        .unwrap();
        let sample = session.balanced.unwrap();
        assert!((sample.ms_per_frame - 16.5).abs() < 1e-6);
        assert_eq!(sample.drops, 1);
        assert!(session.lite.is_some());
        assert!(session.high.is_none());
        assert!(!session.shader_failed);

        for raw in [
            "",
            "balanced 0.0 0 40 1920 1080 gpu-next vulkan 1 1280 720 9 0 0.0 0 1\nlite 4.0 0 40 1920 1080 gpu-next vulkan 1 1280 720 3 0 4.0 0 1\n",
            "balanced -5.0 0 40 1920 1080 gpu-next vulkan 1 1280 720 9 0 -5.0 0 1\nlite 4.0 0 40 1920 1080 gpu-next vulkan 1 1280 720 3 0 4.0 0 1\n",
            "balanced NaN 0 40 1920 1080 gpu-next vulkan 1 1280 720 9 0 NaN 0 1\nlite 4.0 0 40 1920 1080 gpu-next vulkan 1 1280 720 3 0 4.0 0 1\n",
            "balanced 12.0\n",
            "balanced 12.0 0 40 1920 1080 gpu-next vulkan 1 1280 720 9 0 12.0 0 1\n",
            "lite 4.0 0 40 1920 1080 gpu-next vulkan 1 1280 720 3 0 4.0 0 1\n",
            "lite 4.0 0 40 1920 1080 gpu-next vulkan 1 1280 720 3 0 4.0 0 1\nlite 4.0 0 40 1920 1080 gpu-next vulkan 1 1280 720 3 0 4.0 0 1\n",
            "balanced 12.0 0 19 1920 1080 gpu-next vulkan 1 1280 720 9 0 12.0 0 1\nlite 4.0 0 40 1920 1080 gpu-next vulkan 1 1280 720 3 0 4.0 0 1\n",
            "balanced 12.0 0 61 1920 1080 gpu-next vulkan 1 1280 720 9 0 12.0 0 1\nlite 4.0 0 40 1920 1080 gpu-next vulkan 1 1280 720 3 0 4.0 0 1\n",
            "balanced 12.0 0 40 1920 1080 gpu vulkan 1 1280 720 9 0 12.0 0 1\nlite 4.0 0 40 1920 1080 gpu-next vulkan 1 1280 720 3 0 4.0 0 1\n",
            "balanced 12.0 0 40 1920 1080 gpu-next opengl 1 1280 720 9 0 12.0 0 1\nlite 4.0 0 40 1920 1080 gpu-next vulkan 1 1280 720 3 0 4.0 0 1\n",
            "balanced 12.0 0 40 1920 1080 gpu-next vulkan 1 640 360 9 0 12.0 0 1\nlite 4.0 0 40 1920 1080 gpu-next vulkan 1 640 360 3 0 4.0 0 1\n",
            "balanced 12.0 0 40 1920 1080 gpu-next vulkan 1 1280 720 0 0 12.0 0 1\nlite 4.0 0 40 1920 1080 gpu-next vulkan 1 1280 720 3 0 4.0 0 1\n",
            "invalid\n",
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
            parse_benchmark_result("window 800 600 1\n", "vulkan"),
            Err(BenchReject::Window(800, 600, true))
        );
        let clamped = parse_benchmark_result(
            "balanced 16.500000 1 40 1920 1009 gpu-next d3d11 1 1280 720 9 0 16.500000 0 1\nlite 4.000000 0 40 1920 1009 gpu-next d3d11 1 1280 720 3 0 4.000000 0 1\n",
            "d3d11",
        )
        .unwrap();
        assert!(clamped.balanced.is_some());
        assert!(clamped.lite.is_some());
        assert_eq!(
            parse_benchmark_result(
                "balanced 12.0 0 40 1920 1080 gpu-next vulkan 0 1280 720 9 0 12.0 0 1\nlite 4.0 0 40 1920 1080 gpu-next vulkan 1 1280 720 3 0 4.0 0 1\n",
                "vulkan"
            ),
            Err(BenchReject::Window(1920, 1080, false))
        );

        let failed = parse_benchmark_result(
            "balanced 4.0 0 40 1920 1080 gpu-next vulkan 1 1280 720 3 1 4.0 0 1\nlite 4.0 0 40 1920 1080 gpu-next vulkan 1 1280 720 3 0 4.0 0 1\n",
            "vulkan",
        );
        assert!(matches!(failed, Err(BenchReject::Incomplete(_))));
        let no_extra_passes = parse_benchmark_result(
            "balanced 5.0 0 40 1920 1080 gpu-next vulkan 1 1280 720 9 0 5.0 0 1\nhigh 4.0 0 40 1920 1080 gpu-next vulkan 1 1280 720 3 0 4.0 0 1\nlite 4.0 0 40 1920 1080 gpu-next vulkan 1 1280 720 3 0 4.0 0 1\n",
            "vulkan",
        )
        .unwrap();
        assert!(no_extra_passes.high.is_none());
        assert!(no_extra_passes.shader_failed);

        let fast = BenchmarkSample {
            ms_per_frame: 12.0,
            p95_ms: 12.0,
            drops: 0,
            decoder_drops: 0,
            paced: true,
        };
        let mid = BenchmarkSample {
            ms_per_frame: 30.0,
            p95_ms: 36.0,
            drops: 1,
            decoder_drops: 0,
            paced: true,
        };
        let drop_heavy = BenchmarkSample {
            ms_per_frame: 15.0,
            p95_ms: 15.0,
            drops: 4,
            decoder_drops: 0,
            paced: true,
        };
        let slow = BenchmarkSample {
            ms_per_frame: 40.0,
            p95_ms: 40.0,
            drops: 0,
            decoder_drops: 0,
            paced: true,
        };
        let lite = BenchmarkSample {
            ms_per_frame: 5.0,
            p95_ms: 5.0,
            drops: 0,
            decoder_drops: 0,
            paced: true,
        };
        assert_eq!(
            select_calibrated_tier(
                Some(&fast),
                Some(&fast),
                Some(&lite),
                false,
                HardwareTier::High
            ),
            (HardwareTier::High, true)
        );
        assert_eq!(
            select_calibrated_tier(None, Some(&mid), Some(&lite), false, HardwareTier::Balanced),
            (HardwareTier::Balanced, true)
        );
        assert_eq!(
            select_calibrated_tier(
                Some(&drop_heavy),
                Some(&drop_heavy),
                Some(&lite),
                false,
                HardwareTier::Balanced
            ),
            (HardwareTier::Lite, true)
        );
        assert_eq!(
            select_calibrated_tier(
                None,
                Some(&slow),
                Some(&lite),
                false,
                HardwareTier::Balanced
            ),
            (HardwareTier::Balanced, true)
        );
        assert_eq!(
            select_calibrated_tier(None, None, Some(&lite), true, HardwareTier::High),
            (HardwareTier::High, false)
        );
        assert_eq!(
            select_calibrated_tier(None, None, None, false, HardwareTier::Balanced),
            (HardwareTier::Balanced, false)
        );
        assert_eq!(
            format_summary_detail(
                true,
                None,
                Some(&BenchmarkSample {
                    ms_per_frame: 49.6,
                    p95_ms: 49.6,
                    drops: 2,
                    decoder_drops: 0,
                    paced: true,
                }),
                Some(&BenchmarkSample {
                    ms_per_frame: 3.6,
                    p95_ms: 3.6,
                    drops: 0,
                    decoder_drops: 0,
                    paced: true,
                }),
                "Intel Iris Xe",
                None,
                false,
                None,
                false,
            ),
            "balanced: 49.6 ms median · 49.6 ms p95 · 2 drops · rejected (median ≥ 31.2 ms, p95 ≥ 37.5 ms, drops > 1), lite: 3.6 ms median · 3.6 ms p95 · 0 drops"
        );
        assert_eq!(
            format_summary_detail(
                false,
                None,
                None,
                None,
                "GPU",
                Some((1920, 1080)),
                true,
                None,
                false,
            ),
            "No measurement for GPU (benchmark window resized during test)"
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
            p95_ms: 4.0,
            drops: 0,
            decoder_drops: 0,
            paced: true,
        };
        assert_eq!(
            select_calibrated_tier(None, None, Some(&lite_only), false, HardwareTier::High),
            (HardwareTier::High, false)
        );
        assert_eq!(
            select_calibrated_tier(None, None, Some(&lite_only), true, HardwareTier::High),
            (HardwareTier::High, false)
        );
        let missed_baseline = BenchmarkSample {
            ms_per_frame: 40.0,
            p95_ms: 50.0,
            drops: 3,
            decoder_drops: 0,
            paced: true,
        };
        assert!(!lite_sustained(&missed_baseline));
        let slow_balanced = BenchmarkSample {
            ms_per_frame: 35.0,
            p95_ms: 35.0,
            drops: 5,
            decoder_drops: 0,
            paced: true,
        };
        assert_eq!(
            select_calibrated_tier(
                None,
                Some(&slow_balanced),
                Some(&missed_baseline),
                false,
                HardwareTier::Balanced
            ),
            (HardwareTier::Balanced, false)
        );
        assert_eq!(
            select_calibrated_tier(
                None,
                Some(&slow_balanced),
                Some(&lite_only),
                false,
                HardwareTier::High
            ),
            (HardwareTier::Lite, true)
        );
    }

    #[cfg(unix)]
    #[test]
    fn bounded_child_times_out_and_reaps() {
        let cancelled = AtomicBool::new(false);
        let started = Instant::now();
        let outcome = bounded_child(
            Command::new("sleep").arg("5"),
            Instant::now() + Duration::from_millis(50),
            &cancelled,
        );
        assert_eq!(outcome, ChildOutcome::TimedOut);
        assert!(started.elapsed() < Duration::from_secs(2));
    }
}

#[cfg(test)]
mod rate_tests {
    use super::*;
    #[test]
    fn x09_cancelled_calibration_never_promotes_incomplete_result() {
        let cancelled = AtomicBool::new(true);
        let outcome = bounded_child(
            &mut Command::new("does-not-matter"),
            Instant::now() + Duration::from_secs(5),
            &cancelled,
        );
        assert_eq!(outcome, ChildOutcome::Cancelled);
        assert!(matches!(cancelled_outcome(), CalibrationOutcome::Cancelled));
    }

    #[test]
    fn compact_sessions_require_real_upscale_and_expected_source() {
        let run = "balanced 5 0 40 1280 680 gpu-next vulkan 1 854 480 9 0 9 0 1\nlite 3 0 40 1280 680 gpu-next vulkan 1 854 480 3 0 4 0 1";
        assert!(parse_session(run, "vulkan", COMPACT).is_ok());
        assert!(parse_session(run, "vulkan", NORMAL).is_err());
        assert!(parse_session(&run.replace("680", "620"), "vulkan", COMPACT).is_err());
    }

    #[test]
    fn tight_balanced_requires_real_pacing_and_no_decoder_or_render_drops() {
        let good = BenchmarkSample {
            ms_per_frame: 40.0,
            p95_ms: 40.5,
            drops: 0,
            decoder_drops: 0,
            paced: true,
        };
        assert!(tier_accepted(HardwareTier::Balanced, &good));
        assert!(!balanced_headroom(&good));
        assert!(!tier_accepted(HardwareTier::High, &good));
        for invalid in [
            BenchmarkSample { drops: 1, ..good },
            BenchmarkSample {
                decoder_drops: 1,
                ..good
            },
            BenchmarkSample {
                paced: false,
                ..good
            },
            BenchmarkSample {
                p95_ms: 42.0,
                ..good
            },
        ] {
            assert!(!tier_accepted(HardwareTier::Balanced, &invalid));
        }
        assert!(describe_sample(HardwareTier::Balanced, &good).contains("tight margin"));
    }

    #[test]
    fn rates_are_independent_and_incomplete_runs_rejected() {
        let run = "balanced 5 0 40 1920 1080 gpu-next vulkan 1 1280 720 9 0 9 0 1\nlite 3 0 40 1920 1080 gpu-next vulkan 1 1280 720 3 0 4 0 1";
        let parse = |fast: &str| parse_benchmark_result(&format!("{run}\nfast\n{fast}"), "vulkan");
        assert_eq!(parse(run).unwrap().fast, Some(HardwareTier::Balanced));
        assert!(parse(run).unwrap().fast_qualified);
        let failed = parse(
            &run.replace("9 0 9 0 1", "9 0 18 0 0")
                .replace("3 0 4 0 1", "3 0 18 0 0"),
        )
        .unwrap();
        assert_eq!(failed.fast, Some(HardwareTier::Lite));
        assert!(!failed.fast_qualified);
        assert!(
            parse_benchmark_result(
                "balanced 5 0 40 1920 1080 gpu-next vulkan 1 1280 720 9 0 9",
                "vulkan"
            )
            .is_err()
        );
        assert_eq!(
            parse(&run.replace("9 0 9", "9 0 18")).unwrap().fast,
            Some(HardwareTier::Lite)
        );
        let incomplete = parse("").unwrap();
        assert!(incomplete.fast_inconclusive && !incomplete.fast_qualified);
        assert!(parse(&run.replace("1920", "1919")).is_err());
    }
}
