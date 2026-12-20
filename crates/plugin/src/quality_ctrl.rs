use std::path::{Path, PathBuf};

use neon_core::config::{DebandMode, HardwareTier, ShaderMode};
use neon_core::quality::{self, MediaSignals, QualityPlan, VideoMetrics};
use neon_core::skip::Chapter;

use crate::mpv_abi::MpvHandle;
use crate::subs_ctrl::parse_track_list;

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

pub fn collect_media_info(mpv: &MpvHandle) -> (MediaSignals, VideoMetrics) {
    let (_, audio_langs, subs) = parse_track_list(mpv);
    let sub_codecs = subs.into_iter().map(|s| s.codec).collect();
    let chapter_titles = parse_chapters(mpv).into_iter().map(|c| c.title).collect();
    let filename = mpv.get_property_string("filename").unwrap_or_default();
    let duration_secs = mpv.get_property_f64("duration").unwrap_or(0.0);
    let fps = pick_fps(
        mpv.get_property_f64("container-fps"),
        mpv.get_property_f64("estimated-vf-fps"),
    );

    let signals = MediaSignals {
        audio_langs,
        sub_codecs,
        chapter_titles,
        filename,
        duration_secs,
        fps,
    };

    let [display_w, display_h] = image_size(mpv);
    let metrics = VideoMetrics {
        video_w: neon_core::nonneg_i64_to_u32(mpv.get_property_i64("video-params/w").unwrap_or(0)),
        video_h: neon_core::nonneg_i64_to_u32(mpv.get_property_i64("video-params/h").unwrap_or(0)),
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

fn pick_fps(container_fps: Option<f64>, estimated_fps: Option<f64>) -> f64 {
    [container_fps, estimated_fps]
        .into_iter()
        .flatten()
        .find(|fps| fps.is_finite() && *fps > 0.0)
        .unwrap_or(0.0)
}

fn pick_pixel_format(hw_pixel_format: Option<String>, pixel_format: Option<String>) -> String {
    [hw_pixel_format, pixel_format]
        .into_iter()
        .flatten()
        .find(|format| !format.trim().is_empty())
        .unwrap_or_default()
}

pub fn build_and_apply(
    mpv: &MpvHandle,
    config_dir: Option<&Path>,
    tier: HardwareTier,
    shader_mode: ShaderMode,
    deband_mode: DebandMode,
    manual_deband: Option<bool>,
    ab_bypass: bool,
) -> QualityPlan {
    let (signals, metrics) = collect_media_info(mpv);
    let plan = quality::build_quality_plan(
        tier,
        shader_mode,
        deband_mode,
        manual_deband,
        &signals,
        &metrics,
        |shader| config_dir.is_some_and(|dir| resolve_shader_path(dir, shader).is_file()),
    );
    if !ab_bypass {
        apply_plan_to_mpv(mpv, &plan);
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
    let _ = mpv.set_property_string("glsl-shaders", &joined);
    let _ = mpv.set_property_string("scale", plan.scale);
    let _ = mpv.set_property_string("cscale", plan.cscale);
    let _ = mpv.set_property_string("dscale", plan.dscale);
    let _ = mpv.set_property_string(
        "linear-downscaling",
        if plan.linear_downscaling { "yes" } else { "no" },
    );
    let _ = mpv.set_property_string("deband", if plan.deband { "yes" } else { "no" });
}

pub fn resolve_shader_path(config_dir: &Path, mpv_path: &str) -> PathBuf {
    if let Some(rest) = mpv_path.strip_prefix("~~/") {
        config_dir.join(rest)
    } else {
        PathBuf::from(mpv_path)
    }
}

pub fn parse_chapters(mpv: &MpvHandle) -> Vec<Chapter> {
    let Some(val) = mpv.get_property_json("chapter-list") else {
        return Vec::new();
    };
    let Some(arr) = val.as_array() else {
        return Vec::new();
    };
    arr.iter()
        .map(|c| Chapter {
            title: c
                .get("title")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
            start_secs: c
                .get("time")
                .and_then(serde_json::Value::as_f64)
                .unwrap_or(0.0),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mpv_abi::test_support::MockMpv;
    use neon_core::quality::ContentKind;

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
