use std::path::{Path, PathBuf};

use neon_core::config::{DebandMode, HardwareTier, ShaderMode};
use neon_core::quality::{
    self, ContentKind, MediaSignals, QualityPlan, VideoMetrics, safe_shader_input,
};
use neon_core::skip::Chapter;

use crate::mpv_abi::MpvHandle;
use crate::state::PictureMedia;
use crate::subs_ctrl::parse_track_list;

#[derive(Default)]
pub struct PlaybackPressure {
    decoder: Option<i64>,
    renderer: Option<i64>,
}

impl PlaybackPressure {
    pub fn sample(&mut self, mpv: &MpvHandle, network: bool, delayed: bool) -> &'static str {
        let renderer = mpv.get_property_i64("frame-drop-count");
        let decoder = mpv.get_property_i64("decoder-frame-drop-count");
        let speed = mpv.get_property_f64("speed").unwrap_or(1.);
        let low = network
            && mpv
                .get_property_f64("demuxer-cache-duration")
                .is_none_or(|s| s < speed * 1.5 || !s.is_finite());
        let status = self.classify(renderer, decoder, low, delayed);
        if status == "Rendering" {
            let fps = frame_rate(mpv);
            if let Some(cost) = render_ms(mpv)
                && fps > 0.
                && cost * fps * speed < 650.
            {
                return "Timing";
            }
        }
        status
    }

    fn classify(
        &mut self,
        renderer: Option<i64>,
        decoder: Option<i64>,
        low: bool,
        delayed: bool,
    ) -> &'static str {
        let previous = (self.renderer, self.decoder);
        self.renderer = renderer;
        self.decoder = decoder;
        if delayed {
            return "Settling";
        }
        if low {
            return "Buffer low";
        }
        let ((Some(r0), Some(d0)), Some(r), Some(d)) = (previous, renderer, decoder) else {
            return "Unknown";
        };
        if r < r0 || d < d0 || r < 0 || d < 0 {
            return "Settling";
        }
        if d > d0 {
            return "Decoding";
        }
        if r > r0 { "Rendering" } else { "Stable" }
    }
}

pub fn has_headroom(mpv: &MpvHandle) -> bool {
    let fps = frame_rate(mpv);
    let speed = mpv.get_property_f64("speed").unwrap_or_default();
    fps > 0. && speed > 0. && render_ms(mpv).is_some_and(|cost| cost * fps * speed < 500.)
}

fn render_ms(mpv: &MpvHandle) -> Option<f64> {
    let passes = mpv.get_property_json("vo-passes")?;
    let list = passes.get("fresh")?.as_array()?;
    if list.is_empty() {
        return None;
    }
    let mut total = 0_i64;
    for pass in list {
        let avg = pass.get("avg")?.as_i64()?;
        if avg <= 0 {
            return None;
        }
        total = total.checked_add(avg)?;
    }
    Some(total as f64 / 1e6)
}

pub fn image_size(mpv: &MpvHandle) -> [u32; 2] {
    let dimensions = mpv.get_property_json("osd-dimensions");
    let axis = |size: &str, lo: &str, hi: &str| -> u32 {
        let Some(d) = dimensions.as_ref() else {
            return 0;
        };
        let measure = || {
            d[size]
                .as_i64()?
                .checked_sub(d[lo].as_i64()?)?
                .checked_sub(d[hi].as_i64()?)
        };
        measure()
            .and_then(|n| u32::try_from(n).ok())
            .unwrap_or_default()
    };
    [axis("w", "ml", "mr"), axis("h", "mt", "mb")]
}

pub fn picture_media(mpv: &MpvHandle) -> PictureMedia {
    if mpv.get_property_string("vid").as_deref() == Some("no") {
        PictureMedia::None
    } else if mpv.get_property_flag("current-tracks/video/albumart") == Some(true) {
        PictureMedia::Artwork
    } else if mpv.get_property_flag("current-tracks/video/image") == Some(true) {
        PictureMedia::Still
    } else if mpv.get_property_i64("vid").is_some_and(|id| id > 0) || !source_size(mpv).contains(&0)
    {
        PictureMedia::Moving
    } else {
        PictureMedia::Unknown
    }
}

pub fn collect_media_info(mpv: &MpvHandle) -> (MediaSignals, VideoMetrics) {
    let (_, audio_langs, subs) = parse_track_list(mpv);
    let sub_codecs = subs.into_iter().map(|s| s.codec).collect();
    let chapter_titles = parse_chapters(mpv)
        .unwrap_or_default()
        .into_iter()
        .map(|c| c.title)
        .collect();
    let filename = mpv.get_property_string("filename").unwrap_or_default();
    let duration_secs = mpv.get_property_f64("duration").unwrap_or(0.0);
    let fps = mpv
        .get_property_f64("container-fps")
        .filter(|fps| fps.is_finite() && *fps > 0.)
        .unwrap_or_else(|| frame_rate(mpv));

    let signals = MediaSignals {
        audio_langs,
        sub_codecs,
        chapter_titles,
        filename,
        duration_secs,
        fps,
    };

    let [display_w, display_h] = image_size(mpv);
    let [video_w, video_h] = source_size(mpv);
    let metrics = VideoMetrics {
        video_w,
        video_h,
        display_w,
        display_h,
        fps,
        file_size_bytes: neon_core::nonneg_i64_to_u64(
            mpv.get_property_i64("file-size").unwrap_or(0),
        ),
        duration_secs,
        video_bitrate_bps: mpv.get_property_f64("video-bitrate").unwrap_or(0.0),
        codec: mpv.get_property_string("video-codec").unwrap_or_default(),
        pixel_format: pick_pixel_format(
            mpv.get_property_string("video-params/hw-pixelformat"),
            mpv.get_property_string("video-params/pixelformat"),
        ),
    };

    (signals, metrics)
}

pub fn frame_rate(mpv: &MpvHandle) -> f64 {
    pick_fps(
        mpv.get_property_f64("container-fps"),
        mpv.get_property_f64("estimated-vf-fps"),
    )
}

fn pick_fps(container_fps: Option<f64>, estimated_fps: Option<f64>) -> f64 {
    [container_fps, estimated_fps]
        .into_iter()
        .flatten()
        .filter(|fps| fps.is_finite() && *fps > 0.0)
        .fold(0., f64::max)
}

pub fn effective_rotation(mpv: &MpvHandle) -> i64 {
    mpv.get_property_i64("video-params/rotate")
        .or_else(|| mpv.get_property_i64("video-rotate"))
        .unwrap_or_default()
}

pub fn source_size(mpv: &MpvHandle) -> [u32; 2] {
    let dimension =
        |key| neon_core::nonneg_i64_to_u32(mpv.get_property_i64(key).unwrap_or_default());
    let mut size = [dimension("video-params/w"), dimension("video-params/h")];
    if effective_rotation(mpv).rem_euclid(180) == 90 {
        size.swap(0, 1);
    }
    size
}

pub fn observed_renderer_source_size(mpv: &MpvHandle) -> Option<[u32; 2]> {
    let dimension =
        |name| neon_core::nonneg_i64_to_u32(mpv.get_property_i64(name).unwrap_or_default());
    let mut size = [
        dimension("video-out-params/w"),
        dimension("video-out-params/h"),
    ];
    if size.contains(&0) {
        return None;
    }
    if mpv
        .get_property_i64("video-out-params/rotate")
        .unwrap_or_else(|| effective_rotation(mpv))
        .rem_euclid(180)
        == 90
    {
        size.swap(0, 1);
    }
    Some(size)
}

pub fn renderer_source_size(mpv: &MpvHandle) -> [u32; 2] {
    observed_renderer_source_size(mpv).unwrap_or_else(|| source_size(mpv))
}

pub fn observed_renderer_pixel_format(mpv: &MpvHandle) -> String {
    pick_pixel_format(
        mpv.get_property_string("video-out-params/hw-pixelformat"),
        mpv.get_property_string("video-out-params/pixelformat"),
    )
}

fn renderer_pixel_format(mpv: &MpvHandle) -> String {
    let format = observed_renderer_pixel_format(mpv);
    if format.is_empty() {
        pick_pixel_format(
            mpv.get_property_string("video-params/hw-pixelformat"),
            mpv.get_property_string("video-params/pixelformat"),
        )
    } else {
        format
    }
}

#[derive(Debug, PartialEq)]
pub struct QualityInputs {
    image: [u32; 2],
    source: [u32; 2],
    observed_source: Option<[u32; 2]>,
    rotation: i64,
    output_rotation: Option<i64>,
    media: PictureMedia,
    shader_control: bool,
    adapter: Option<String>,
    software_renderer: Option<bool>,
    format: String,
    observed_format: String,
    gamma: Option<String>,
    primaries: Option<String>,
    output_gamma: Option<String>,
    output_primaries: Option<String>,
    decoder: Option<String>,
    display_hz: Option<String>,
    renderer: Option<String>,
    api: Option<String>,
    cadence: u8,
}

impl QualityInputs {
    pub fn read(mpv: &MpvHandle, workload_hz: Option<f64>) -> Self {
        let api = mpv.get_property_string("gpu-api");
        Self {
            image: image_size(mpv),
            source: renderer_source_size(mpv),
            observed_source: observed_renderer_source_size(mpv),
            rotation: effective_rotation(mpv),
            output_rotation: mpv.get_property_i64("video-out-params/rotate"),
            media: picture_media(mpv),
            shader_control: mpv.automatic_allowed("glsl-shaders"),
            adapter: api
                .as_deref()
                .and_then(adapter_selector)
                .and_then(|key| mpv.get_property_string(key)),
            software_renderer: mpv.get_property_flag("gpu-sw"),
            format: renderer_pixel_format(mpv),
            observed_format: observed_renderer_pixel_format(mpv),
            gamma: mpv.get_property_string("video-params/gamma"),
            primaries: mpv.get_property_string("video-params/primaries"),
            output_gamma: mpv.get_property_string("video-out-params/gamma"),
            output_primaries: mpv.get_property_string("video-out-params/primaries"),
            decoder: mpv.get_property_string("hwdec-current"),
            display_hz: mpv.get_property_string("display-fps"),
            renderer: mpv.get_property_string("current-vo"),
            api,
            cadence: match workload_hz {
                Some(hz) if (1.0..=24.05).contains(&hz) => 1,
                Some(hz) if (24.05..=25.).contains(&hz) => 2,
                Some(hz) if (25.0..=60.05).contains(&hz) => 3,
                _ => 0,
            },
        }
    }
}

fn pick_pixel_format(hw_pixel_format: Option<String>, pixel_format: Option<String>) -> String {
    [hw_pixel_format, pixel_format]
        .into_iter()
        .flatten()
        .find(|format| !format.trim().is_empty())
        .unwrap_or_default()
}

fn known_color(value: Option<&str>) -> Option<&str> {
    value.filter(|value| !matches!(*value, "" | "unknown" | "auto" | "unspecified"))
}

fn shader_color_support(gamma: Option<&str>, primaries: Option<&str>) -> Option<bool> {
    let gamma = known_color(gamma);
    let primaries = known_color(primaries);
    if gamma.is_some_and(|g| !safe_shader_input(g, "bt.709", 0, false))
        || primaries.is_some_and(|p| !safe_shader_input("srgb", p, 0, false))
    {
        Some(false)
    } else if gamma.is_some() && primaries.is_some() {
        Some(true)
    } else {
        None
    }
}

fn renderer_color_support(mpv: &MpvHandle) -> Option<bool> {
    let source = shader_color_support(
        mpv.get_property_string("video-params/gamma").as_deref(),
        mpv.get_property_string("video-params/primaries").as_deref(),
    );
    let output = shader_color_support(
        mpv.get_property_string("video-out-params/gamma").as_deref(),
        mpv.get_property_string("video-out-params/primaries")
            .as_deref(),
    );
    match (source, output) {
        (Some(false), _) | (_, Some(false)) => Some(false),
        (Some(true), Some(true)) => Some(true),
        _ => None,
    }
}

fn adapter_selector(api: &str) -> Option<&'static str> {
    match api {
        "vulkan" => Some("vulkan-device"),
        "d3d11" => Some("d3d11-adapter"),
        _ => None,
    }
}

pub fn calibration_renderer_matches(
    mpv: &MpvHandle,
    profile: &neon_core::workload::Workload,
) -> bool {
    if mpv.get_property_string("gpu-api").as_deref() != Some(profile.api.as_str())
        || renderer_color_support(mpv) != Some(true)
        || !matches!(
            mpv.get_property_string("video-out-params/gamma").as_deref(),
            Some("bt.1886" | "bt.709")
        )
        || mpv
            .get_property_string("video-out-params/primaries")
            .as_deref()
            != Some("bt.709")
    {
        return false;
    }
    let Some(selector) = adapter_selector(&profile.api) else {
        return false;
    };
    // Calibration runs without user configuration and cannot attest a different explicit adapter selection.
    mpv.get_property_string(selector)
        .is_none_or(|value| value.trim().is_empty() || value == "auto")
        && mpv.get_property_flag("gpu-sw") != Some(true)
}

#[cfg(test)]
pub fn build_plan(
    mpv: &MpvHandle,
    config_dir: Option<&Path>,
    tier: HardwareTier,
    shader_mode: ShaderMode,
    deband_mode: DebandMode,
    manual_deband: Option<bool>,
) -> QualityPlan {
    build_plan_with_assets(
        mpv,
        tier,
        shader_mode,
        deband_mode,
        manual_deband,
        |shader| config_dir.is_some_and(|dir| resolve_shader_path(dir, shader).is_file()),
    )
}

pub fn optional_shader_work(mpv: &MpvHandle, shader_mode: ShaderMode) -> Option<bool> {
    match picture_media(mpv) {
        PictureMedia::None | PictureMedia::Still | PictureMedia::Artwork => return Some(false),
        PictureMedia::Unknown => return None,
        PictureMedia::Moving => {}
    }
    if shader_mode == ShaderMode::Purist
        || effective_rotation(mpv).rem_euclid(180) != 0
        || mpv
            .get_property_i64("video-out-params/rotate")
            .is_some_and(|r| r.rem_euclid(180) != 0)
        || renderer_color_support(mpv) == Some(false)
    {
        return Some(false);
    }
    let (signals, mut metrics) = collect_media_info(mpv);
    [metrics.video_w, metrics.video_h] = renderer_source_size(mpv);
    metrics.pixel_format = renderer_pixel_format(mpv);
    if metrics.video_w == 0
        || metrics.video_h == 0
        || metrics.display_w == 0
        || metrics.display_h == 0
        || metrics.pixel_format.is_empty()
    {
        return None;
    }
    let has_geometry_work = !quality::build_quality_plan(
        HardwareTier::High,
        shader_mode,
        DebandMode::Off,
        None,
        &signals,
        &metrics,
        |_| true,
    )
    .shaders
    .is_empty();
    if !has_geometry_work {
        Some(false)
    } else {
        renderer_color_support(mpv)
    }
}

pub(crate) fn build_plan_with_assets(
    mpv: &MpvHandle,
    tier: HardwareTier,
    shader_mode: ShaderMode,
    deband_mode: DebandMode,
    manual_deband: Option<bool>,
    shader_exists: impl Fn(&str) -> bool,
) -> QualityPlan {
    let (signals, mut metrics) = collect_media_info(mpv);
    let media = picture_media(mpv);
    let effective_bpp = (media == PictureMedia::Moving)
        .then(|| quality::compute_effective_bpp(&metrics))
        .flatten();
    [metrics.video_w, metrics.video_h] = renderer_source_size(mpv);
    metrics.pixel_format = renderer_pixel_format(mpv);
    let gamma = mpv
        .get_property_string("video-params/gamma")
        .unwrap_or_default();
    let primaries = mpv
        .get_property_string("video-params/primaries")
        .unwrap_or_default();
    let rotation = effective_rotation(mpv);
    let still = mpv.get_property_flag("current-tracks/video/image") == Some(true);
    let out_gamma = mpv.get_property_string("video-out-params/gamma");
    let out_primaries = mpv.get_property_string("video-out-params/primaries");
    let safe_input = media == PictureMedia::Moving
        && safe_shader_input(&gamma, &primaries, rotation, still)
        && safe_shader_input(
            out_gamma.as_deref().unwrap_or(&gamma),
            out_primaries.as_deref().unwrap_or(&primaries),
            mpv.get_property_i64("video-out-params/rotate")
                .unwrap_or(rotation),
            still,
        )
        && !metrics.pixel_format.is_empty()
        && metrics.video_w > 0
        && metrics.video_h > 0
        && metrics.display_w > 0
        && metrics.display_h > 0;
    let qualified = safe_input && mpv.automatic_allowed("glsl-shaders");
    let mut plan = quality::build_quality_plan(
        tier,
        shader_mode,
        deband_mode,
        manual_deband,
        &signals,
        &metrics,
        |shader| qualified && shader_exists(shader),
    );
    plan.effective_bpp = effective_bpp;
    if media != PictureMedia::Moving {
        plan.content_kind = ContentKind::Unknown;
    }
    if !safe_input {
        plan.scale = "spline36";
        plan.cscale = "spline36";
    }
    plan
}

pub fn apply_plan_to_mpv(mpv: &MpvHandle, plan: &QualityPlan) {
    let sep = if cfg!(target_os = "windows") {
        ";"
    } else {
        ":"
    };
    let joined = plan.shaders.join(sep);
    let manage_shader_chain = mpv.automatic_allowed("glsl-shaders");
    mpv.set_automatic("glsl-shaders", &joined);
    mpv.set_automatic("scale", plan.scale);
    mpv.set_automatic("cscale", plan.cscale);
    mpv.set_automatic("dscale", plan.dscale);
    if manage_shader_chain {
        let observed = mpv.get_property_string("glsl-shaders");
        if observed.as_deref() == Some(joined.as_str()) {
            mpv.set_automatic(
                "linear-downscaling",
                if plan.linear_downscaling { "yes" } else { "no" },
            );
        } else if observed.as_deref() == Some("") {
            mpv.set_automatic("linear-downscaling", "yes");
        }
    }
    mpv.set_automatic("deband", if plan.deband { "yes" } else { "no" });
}

pub fn smooth_pans_configured(mpv: &MpvHandle) -> Option<bool> {
    Some(
        mpv.get_property_flag("interpolation")?
            && mpv.get_property_string("video-sync")? == "display-resample"
            && mpv.get_property_string("tscale")? == "oversample",
    )
}

pub fn configure_smooth_pans(mpv: &MpvHandle, enabled: bool) -> Result<(), &'static str> {
    if !enabled {
        if !mpv.restore_initial_properties_checked(&["interpolation", "tscale", "video-sync"], true)
        {
            return Err("Smooth pans restoration incomplete");
        }
        return match mpv.get_property_flag("interpolation") {
            Some(false) => Ok(()),
            Some(true) => Err("Smooth pans controlled by custom settings"),
            None => Err("Smooth pans unavailable"),
        };
    }
    let targets = [
        ("video-sync", "display-resample"),
        ("tscale", "oversample"),
        ("interpolation", "yes"),
    ];
    let mut previous = Vec::new();
    for (name, target) in targets {
        let Some(value) = mpv.get_property_string(name) else {
            return Err("Smooth pans unavailable");
        };
        if value != target && !mpv.automatic_allowed(name) {
            return Err("Smooth pans controlled by custom settings");
        }
        previous.push((name, target, value));
    }
    let mut writes = Vec::new();
    for (name, target, old) in previous {
        if old == target {
            continue;
        }
        let rc = mpv.set_property_string(name, target);
        let observed = mpv.get_property_string(name);
        if rc >= 0 && observed.as_deref() == Some(target) {
            writes.push((name, target.to_owned(), old));
        } else {
            let mut restored =
                observed.is_some() && (rc >= 0 || observed.as_deref() == Some(old.as_str()));
            if rc >= 0
                && let Some(actual) = observed
                && actual != old
            {
                writes.push((name, actual, old));
            }
            for (name, applied, old) in writes.into_iter().rev() {
                if mpv.get_property_string(name).as_deref() != Some(applied.as_str())
                    || !mpv.automatic_allowed(name)
                    || mpv.set_property_string(name, &old) < 0
                    || mpv.get_property_string(name).as_deref() != Some(old.as_str())
                {
                    restored = false;
                }
            }
            return Err(if restored {
                "Smooth pans change not applied"
            } else {
                "Smooth pans restoration incomplete"
            });
        }
    }
    Ok(())
}

pub fn observed_pass(name: &str, passes: &serde_json::Value) -> bool {
    let Some(fresh) = passes.get("fresh").and_then(serde_json::Value::as_array) else {
        return false;
    };
    let seen = |label: &str| {
        fresh.iter().any(|pass| {
            pass["last"].as_i64().is_some_and(|ns| ns > 0)
                && pass["desc"].as_str().is_some_and(|s| s.contains(label))
        })
    };
    match name {
        "ArtCNN_C4F16.glsl" => seen("ArtCNN C4F16 (Depth-To-Space)"),
        "ArtCNN_C4F32.glsl" => seen("ArtCNN C4F32 (Depth-To-Space)"),
        "CfL_Prediction.glsl" | "CfL_Prediction_Lite.glsl" => {
            seen("Chroma From Luma Prediction (Upscaling Chroma)")
        }
        "SSimDownscaler.glsl" => seen("SSimDownscaler final pass"),
        "FSRCNNX_x2_8-0-4-1.glsl" => {
            seen("sub-band residuals 2") && seen("sub-pixel convolution 1") && seen("aggregation")
        }
        _ => false,
    }
}

pub fn filter_evidence(
    dir: Option<&Path>,
    asset: Option<&str>,
    chain: Option<&[String]>,
    bypass: bool,
    mode: ShaderMode,
) -> (&'static str, &'static str) {
    if bypass {
        return ("inactive", "compare_requested");
    }
    let Some(name) = asset else {
        return (
            "inactive",
            if mode == ShaderMode::Purist {
                "purist"
            } else {
                "not_selected"
            },
        );
    };
    let Some(observed) = chain else {
        return ("unknown", "readback_unavailable");
    };
    let expected = format!("~~/shaders/{name}");
    if observed.iter().any(|entry| {
        entry == &expected
            || dir
                .is_some_and(|d| resolve_shader_path(d, entry) == resolve_shader_path(d, &expected))
    }) {
        ("configured", "execution_unverified")
    } else {
        ("missing", "readback_mismatch")
    }
}

pub fn resolve_shader_path(config_dir: &Path, mpv_path: &str) -> PathBuf {
    if let Some(rest) = mpv_path.strip_prefix("~~/") {
        config_dir.join(rest)
    } else {
        PathBuf::from(mpv_path)
    }
}

pub fn parse_chapters(mpv: &MpvHandle) -> Option<Vec<Chapter>> {
    let val = mpv.get_property_json("chapter-list")?;
    let arr = val.as_array()?;
    arr.iter()
        .map(|chapter| {
            Some(Chapter {
                title: chapter
                    .get("title")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                start_secs: chapter.get("time")?.as_f64().filter(|n| n.is_finite())?,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mpv_abi::test_support::MockMpv;
    use neon_core::quality::ContentKind;

    #[test]
    fn only_recent_timed_model_passes_are_evidence() {
        use serde_json::json;
        let passes = json!({"fresh":[
            {"last":128,"desc":"user shader: ArtCNN C4F32 (Depth-To-Space)"},
            {"last":1,"desc":"ArtCNN C4F16 DN (Depth-To-Space)"},
            {"last":0,"desc":"Chroma From Luma Prediction (Upscaling Chroma)"},
            {"last":8,"desc":"aggregation"}],
            "redraw":[{"last":1,"desc":"SSimDownscaler final pass"}]});
        assert!(observed_pass("ArtCNN_C4F32.glsl", &passes));
        for name in [
            "ArtCNN_C4F16.glsl",
            "CfL_Prediction.glsl",
            "FSRCNNX_x2_8-0-4-1.glsl",
            "SSimDownscaler.glsl",
        ] {
            assert!(!observed_pass(name, &passes));
        }
    }

    #[test]
    fn same_filename_in_another_directory_does_not_confirm_the_shader() {
        let dir = Path::new("config");
        let status = |chain: Option<&[String]>| {
            filter_evidence(Some(dir), Some("x.glsl"), chain, false, ShaderMode::Auto)
        };
        assert_eq!(status(Some(&["owner/x.glsl".into()])).0, "missing");
        assert_eq!(
            status(Some(&["~~/shaders/x.glsl".into()])),
            ("configured", "execution_unverified")
        );
        assert_eq!(status(None).0, "unknown");
    }

    #[test]
    fn cover_art_never_infers_motion_bitrate_from_audio_file() {
        use crate::mpv_abi::test_support::MockMpv;
        let mut mock = MockMpv::new(&[
            ("vid", "1"),
            ("current-tracks/video/albumart", "yes"),
            ("current-tracks/video/image", "yes"),
            ("filename", "Album S01E01.mp3"),
            ("duration", "20"),
            ("file-size", "1000000"),
            ("container-fps", "1"),
            ("video-params/w", "320"),
            ("video-params/h", "240"),
            ("video-params/pixelformat", "rgb24"),
        ]);
        let plan = build_plan(
            mock.handle(),
            None,
            HardwareTier::High,
            ShaderMode::Auto,
            DebandMode::Off,
            None,
        );
        assert_eq!(picture_media(mock.handle()), PictureMedia::Artwork);
        assert_eq!(plan.effective_bpp, None);
        assert_eq!(plan.content_kind, ContentKind::Unknown);
        mock.set_prop("current-tracks/video/albumart", "no");
        assert_eq!(picture_media(mock.handle()), PictureMedia::Still);
        mock.set_prop("current-tracks/video/image", "no");
        assert_eq!(picture_media(mock.handle()), PictureMedia::Moving);
        let motion = build_plan(
            mock.handle(),
            None,
            HardwareTier::High,
            ShaderMode::Auto,
            DebandMode::Off,
            None,
        );
        assert!(motion.effective_bpp.is_some());
        mock.set_prop("vid", "no");
        assert_eq!(picture_media(mock.handle()), PictureMedia::None);
    }

    #[test]
    fn measured_pressure_distinguishes_decoder_and_supply() {
        let mut p = PlaybackPressure::default();
        for (r, d, low, delayed, want) in [
            (1, 0, false, false, "Unknown"),
            (9, 0, true, false, "Buffer low"),
            (10, 1, false, false, "Decoding"),
            (11, 1, false, true, "Settling"),
            (0, 0, false, false, "Settling"),
            (0, 0, false, false, "Stable"),
            (3, 0, false, false, "Rendering"),
        ] {
            assert_eq!(p.classify(Some(r), Some(d), low, delayed), want);
        }
        assert_eq!(p.classify(Some(10), None, false, false), "Unknown");
    }

    #[test]
    fn effective_rotation_drives_actual_plan_and_swaps_coded_axes_once() {
        let dir = std::env::temp_dir().join(format!("neon-rotation-test-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("shaders")).unwrap();
        std::fs::write(dir.join("shaders/CfL_Prediction.glsl"), b"fixture").unwrap();
        std::fs::write(dir.join("shaders/SSimDownscaler.glsl"), b"fixture").unwrap();
        let mut mock = MockMpv::new(&[
            ("glsl-shaders", ""),
            ("video-params/gamma", "srgb"),
            ("video-params/primaries", "bt.709"),
            ("video-params/w", "1280"),
            ("video-params/h", "720"),
            ("video-params/pixelformat", "yuv420p"),
            (
                "osd-dimensions",
                r#"{"w":1080,"h":1920,"ml":0,"mr":0,"mt":0,"mb":0}"#,
            ),
        ]);
        for angle in ["90", "270"] {
            mock.set_prop("video-rotate", angle);
            mock.set_prop("video-params/rotate", angle);
            let plan = build_plan(
                mock.handle(),
                Some(&dir),
                HardwareTier::High,
                ShaderMode::Auto,
                DebandMode::Off,
                None,
            );
            assert!(
                plan.shaders.is_empty(),
                "unsafe rotated shader: {:?}",
                plan.shaders
            );
            assert_eq!(plan.scale, "spline36");
            assert!(plan.linear_downscaling);
            assert!(plan.upscaling);
            assert!(!plan.downscaling);
        }
        mock.set_prop("video-params/rotate", "0");
        let plan = build_plan(
            mock.handle(),
            Some(&dir),
            HardwareTier::High,
            ShaderMode::Auto,
            DebandMode::Off,
            None,
        );
        assert!(
            !plan.shaders.is_empty(),
            "effective zero overrides configured user rotation"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn post_filter_cadence_distinguishes_renderer_overload_from_timing() {
        let mut mock = MockMpv::new(&[
            ("container-fps", "29.97"),
            ("estimated-vf-fps", "59.94"),
            ("speed", "1"),
            ("frame-drop-count", "0"),
            ("decoder-frame-drop-count", "0"),
            ("vo-passes", r#"{"fresh":[{"avg":20000000}]}"#),
        ]);
        let mut pressure = PlaybackPressure::default();
        assert_eq!(pressure.sample(mock.handle(), false, false), "Unknown");
        mock.set_prop("frame-drop-count", "10");
        assert_eq!(pressure.sample(mock.handle(), false, false), "Rendering");
        assert!(!has_headroom(mock.handle()));
        mock.set_prop("vo-passes", r#"{"fresh":[{"avg":10000000}]}"#);
        assert!(!has_headroom(mock.handle()));
        mock.set_prop("frame-drop-count", "12");
        assert_eq!(pressure.sample(mock.handle(), false, false), "Timing");
        mock.set_prop("container-fps", "NaN");
        assert!((frame_rate(mock.handle()) - 59.94).abs() < 0.001);
        let (_, metrics) = collect_media_info(mock.handle());
        assert!((metrics.fps - 59.94).abs() < 0.001);
        mock.set_prop("container-fps", "29.97");
        let (_, metrics) = collect_media_info(mock.handle());
        assert!(
            (metrics.fps - 29.97).abs() < 0.001,
            "encoded BPP must not use doubled filter cadence"
        );
    }

    #[test]
    fn protect_hdr_rotated_sources_and_album_art() {
        for gamma in ["pq", "hlg", "linear", "unknown", ""] {
            assert!(!safe_shader_input(gamma, "bt.709", 0, false));
        }
        assert!(safe_shader_input("bt.1886", "bt.709", 0, false));
        assert!(!safe_shader_input("srgb", "bt.2020", 0, false));
        assert!(!safe_shader_input("srgb", "bt.709", 90, false));
        assert!(!safe_shader_input("srgb", "bt.709", 0, true));
    }

    #[test]
    fn resolve_shader_path_expands_mpv_config_prefix() {
        let dir = Path::new("/tmp/neon-cfg");
        assert_eq!(
            resolve_shader_path(dir, "~~/shaders/a.glsl"),
            PathBuf::from("/tmp/neon-cfg/shaders/a.glsl")
        );
        assert_eq!(
            resolve_shader_path(dir, "/opt/shaders/b.glsl"),
            PathBuf::from("/opt/shaders/b.glsl")
        );
    }

    #[test]
    fn zero_container_fps_and_empty_hw_pixelformat_fall_through() {
        assert!((pick_fps(Some(0.0), Some(23.976)) - 23.976).abs() < 0.001);
        assert!((pick_fps(Some(f64::NAN), Some(24.0)) - 24.0).abs() < 0.001);
        assert!((pick_fps(Some(59.94), Some(23.976)) - 59.94).abs() < 0.001);
        assert_eq!(pick_fps(Some(0.0), Some(0.0)), 0.0);
        assert_eq!(pick_fps(None, None), 0.0);
        assert_eq!(
            pick_pixel_format(Some(String::new()), Some("yuv420p10".to_string())),
            "yuv420p10"
        );
        assert_eq!(
            pick_pixel_format(Some("  ".to_string()), Some("yuv420p".to_string())),
            "yuv420p"
        );
        assert_eq!(
            pick_pixel_format(Some("nv12".to_string()), Some("yuv420p".to_string())),
            "nv12"
        );
        assert_eq!(pick_pixel_format(None, None), "");
    }

    #[test]
    fn custom_shader_chain_does_not_imply_unsafe_video_input() {
        let mut mock = MockMpv::new(&[
            ("glsl-shaders", "owner.glsl"),
            ("video-params/gamma", "srgb"),
            ("video-params/primaries", "bt.709"),
            ("video-params/w", "640"),
            ("video-params/h", "360"),
            ("video-params/pixelformat", "yuv420p"),
            (
                "osd-dimensions",
                r#"{"w":1280,"h":720,"ml":0,"mr":0,"mt":0,"mb":0}"#,
            ),
            ("scale", "bilinear"),
            ("cscale", "bilinear"),
            ("linear-downscaling", "no"),
        ]);
        let plan = |mock: &MockMpv| {
            let plan = build_plan(
                mock.handle(),
                None,
                HardwareTier::High,
                ShaderMode::Auto,
                DebandMode::Off,
                None,
            );
            apply_plan_to_mpv(mock.handle(), &plan);
            plan
        };
        let result = plan(&mock);
        assert!(result.shaders.is_empty());
        assert_eq!(mock.prop("glsl-shaders").as_deref(), Some("owner.glsl"));
        assert_eq!(mock.prop("scale").as_deref(), Some("ewa_lanczossharp"));
        assert_eq!(mock.prop("cscale").as_deref(), Some("ewa_lanczossharp"));
        assert_eq!(mock.prop("linear-downscaling").as_deref(), Some("no"));
        mock.set_prop("scale", "bilinear");
        mock.mark_local_option("scale");
        mock.set_prop("video-params/gamma", "pq");
        plan(&mock);
        assert_eq!(mock.prop("scale").as_deref(), Some("bilinear"));
        assert_eq!(mock.prop("cscale").as_deref(), Some("spline36"));
    }

    #[test]
    fn apply_plan_writes_expected_mpv_properties() {
        let mock = MockMpv::new(&[("scale", "lanczos"), ("deband", "no")]);
        let plan = QualityPlan {
            content_kind: ContentKind::Anime,
            shaders: vec![
                "~~/shaders/a.glsl".to_string(),
                "~~/shaders/b.glsl".to_string(),
            ],
            scale: "ewa_lanczossharp",
            cscale: "ewa_lanczos",
            dscale: "mitchell",
            linear_downscaling: false,
            deband: true,
            upscaling: true,
            downscaling: false,
            effective_bpp: Some(0.09),
        };
        apply_plan_to_mpv(mock.handle(), &plan);
        let expected_sep = if cfg!(target_os = "windows") {
            ";"
        } else {
            ":"
        };
        assert_eq!(
            mock.prop("glsl-shaders").as_deref(),
            Some(format!("~~/shaders/a.glsl{expected_sep}~~/shaders/b.glsl").as_str())
        );
        assert_eq!(mock.prop("scale").as_deref(), Some("ewa_lanczossharp"));
        assert_eq!(mock.prop("cscale").as_deref(), Some("ewa_lanczos"));
        assert_eq!(mock.prop("dscale").as_deref(), Some("mitchell"));
        assert_eq!(mock.prop("linear-downscaling").as_deref(), Some("no"));
        assert_eq!(mock.prop("deband").as_deref(), Some("yes"));
    }
}
