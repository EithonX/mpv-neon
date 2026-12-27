use serde::{Deserialize, Serialize};

use crate::config::{DebandMode, HardwareTier, ShaderMode};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ContentKind {
    Anime,
    Cinema,
    Series,
    Unknown,
}

impl ContentKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Anime => "anime",
            Self::Cinema => "cinema",
            Self::Series => "series",
            Self::Unknown => "unknown",
        }
    }
}

pub fn safe_shader_input(gamma: &str, primaries: &str, rotation: i64, still: bool) -> bool {
    !still
        && rotation.rem_euclid(180) == 0
        && matches!(
            gamma,
            "bt.1886" | "bt.709" | "srgb" | "gamma2.2" | "gamma2.4" | "gamma2.8"
        )
        && matches!(
            primaries,
            "bt.709" | "bt.601-525" | "bt.601-625" | "bt.470m"
        )
}

#[derive(Debug, Clone, Default)]
pub struct MediaSignals {
    pub audio_langs: Vec<String>,
    pub sub_codecs: Vec<String>,
    pub chapter_titles: Vec<String>,
    pub filename: String,
    pub duration_secs: f64,
    pub fps: f64,
}

#[derive(Debug, Clone, Default)]
pub struct VideoMetrics {
    pub video_w: u32,
    pub video_h: u32,
    pub display_w: u32,
    pub display_h: u32,
    pub fps: f64,
    pub file_size_bytes: u64,
    pub duration_secs: f64,
    pub video_bitrate_bps: f64,
    pub codec: String,
    pub pixel_format: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct QualityPlan {
    pub content_kind: ContentKind,
    pub effective_bpp: Option<f64>,
    pub deband: bool,
    pub shaders: Vec<String>,
    pub scale: &'static str,
    pub cscale: &'static str,
    pub dscale: &'static str,
    pub linear_downscaling: bool,
    pub upscaling: bool,
    pub downscaling: bool,
}

pub(crate) fn classify_content(signals: &MediaSignals) -> ContentKind {
    let mut anime_score: i32 = 0;

    if signals.audio_langs.iter().any(|l| {
        let low = l.to_ascii_lowercase();
        matches!(low.as_str(), "ja" | "jpn" | "jp" | "japanese")
    }) {
        anime_score += 35;
    }

    if signals.sub_codecs.iter().any(|c| {
        let low = c.to_ascii_lowercase();
        low.contains("ass") || low.contains("ssa")
    }) {
        anime_score += 25;
    }

    if (900.0..=1920.0).contains(&signals.duration_secs) {
        anime_score += 15;
    }

    if signals.chapter_titles.iter().any(|t| {
        let low = t.to_ascii_lowercase();
        low == "op"
            || low == "ed"
            || low.contains("opening")
            || low.contains("ending")
            || t.contains("オープニング")
            || t.contains("エンディング")
    }) {
        anime_score += 20;
    }

    if has_anime_release_group(&signals.filename) {
        anime_score += 10;
    }

    if anime_score >= 45 {
        ContentKind::Anime
    } else if signals.duration_secs >= 4500.0 {
        ContentKind::Cinema
    } else if signals.duration_secs > 0.0 {
        ContentKind::Series
    } else {
        ContentKind::Unknown
    }
}

fn has_anime_release_group(filename: &str) -> bool {
    let name = filename.rsplit(['/', '\\']).next().unwrap_or(filename);
    let stem = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
    let group = |value: &str| {
        matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "subsplease"
                | "erai-raws"
                | "horriblesubs"
                | "hats"
                | "judas"
                | "ember"
                | "asw"
                | "dkb"
                | "varyg"
                | "toonshub"
        )
    };
    if stem
        .split('[')
        .skip(1)
        .filter_map(|part| part.split_once(']').map(|(value, _)| value))
        .any(group)
    {
        return true;
    }
    let lower = stem.to_ascii_lowercase();
    let release = lower.strip_suffix("-erai-raws").or_else(|| {
        lower
            .rsplit_once('-')
            .filter(|(_, value)| group(value))
            .map(|(release, _)| release)
    });
    release.is_some_and(|release| {
        release
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|part| {
                matches!(
                    part,
                    "480p"
                        | "540p"
                        | "576p"
                        | "720p"
                        | "1080p"
                        | "2160p"
                        | "webrip"
                        | "webdl"
                        | "bluray"
                        | "bdrip"
                        | "x264"
                        | "x265"
                        | "h264"
                        | "h265"
                        | "hevc"
                        | "av1"
                )
            })
    })
}

pub(crate) fn codec_efficiency_factor(codec: &str) -> f64 {
    let c = codec.to_ascii_lowercase();
    if c.contains("av1") || c.contains("av01") {
        1.75
    } else if c.contains("hevc") || c.contains("h265") || c.contains("265") {
        1.45
    } else if c.contains("vp9") {
        1.35
    } else if c.contains("h264") || c.contains("avc") || c.contains("264") {
        1.0
    } else if c.contains("mpeg2") || c.contains("mpeg4") {
        0.65
    } else {
        1.0
    }
}

pub(crate) fn is_ten_bit(pixel_format: &str) -> bool {
    let p = pixel_format.to_ascii_lowercase();
    p.contains("p010") || p.contains("p10") || p.contains("10le") || p.contains("10be")
}

pub(crate) fn is_chroma_subsampled(pixel_format: &str) -> bool {
    let p = pixel_format.to_ascii_lowercase();
    [
        "420", "422", "nv12", "nv21", "p010", "p016", "p210", "yuyv", "uyvy",
    ]
    .iter()
    .any(|token| p.contains(token))
}

pub fn compute_effective_bpp(metrics: &VideoMetrics) -> Option<f64> {
    if metrics.video_w == 0 || metrics.video_h == 0 || metrics.fps <= 0.0 {
        return None;
    }
    let bitrate_bps = if metrics.video_bitrate_bps.is_finite() && metrics.video_bitrate_bps > 0.0 {
        metrics.video_bitrate_bps
    } else if metrics.file_size_bytes > 0
        && metrics.duration_secs.is_finite()
        && metrics.duration_secs > 0.0
    {
        (metrics.file_size_bytes as f64 * 8.0) / metrics.duration_secs
    } else {
        return None;
    };
    if !bitrate_bps.is_finite() || !metrics.fps.is_finite() || bitrate_bps <= 0.0 {
        return None;
    }
    let pixels_per_sec = f64::from(metrics.video_w) * f64::from(metrics.video_h) * metrics.fps;
    let raw_bpp = bitrate_bps / pixels_per_sec;
    let codec_factor = codec_efficiency_factor(&metrics.codec);
    let bit_depth_factor = if is_ten_bit(&metrics.pixel_format) {
        1.15
    } else {
        1.0
    };
    let effective = raw_bpp * codec_factor * bit_depth_factor;
    (effective.is_finite() && effective > 0.0).then_some(effective)
}

pub fn build_quality_plan<F>(
    tier: HardwareTier,
    shader_mode: ShaderMode,
    deband_mode: DebandMode,
    manual_deband: Option<bool>,
    signals: &MediaSignals,
    metrics: &VideoMetrics,
    shader_exists: F,
) -> QualityPlan
where
    F: Fn(&str) -> bool,
{
    let content_kind = match shader_mode {
        ShaderMode::Anime => ContentKind::Anime,
        ShaderMode::Cinema => ContentKind::Cinema,
        ShaderMode::Auto | ShaderMode::Purist => classify_content(signals),
    };

    let effective_bpp = compute_effective_bpp(metrics);
    let purist = shader_mode == ShaderMode::Purist || tier == HardwareTier::Purist;
    let deband = !purist && manual_deband.unwrap_or(deband_mode == DebandMode::On);

    let enlarged = |out: u32, src: u32| src > 0 && u64::from(out) * 10 > u64::from(src) * 13;
    let upscaling = enlarged(metrics.display_w, metrics.video_w)
        && enlarged(metrics.display_h, metrics.video_h);

    let reduced = |src: u32, out: u32| out > 0 && u64::from(src) * 100 > u64::from(out) * 105;
    let reduced_width = reduced(metrics.video_w, metrics.display_w);
    let reduced_height = reduced(metrics.video_h, metrics.display_h);
    let known_geometry = metrics.video_w > 0
        && metrics.video_h > 0
        && metrics.display_w > 0
        && metrics.display_h > 0;
    let downscaling = known_geometry && (reduced_width || reduced_height);

    let mut shaders = Vec::new();
    let mut linear_downscaling = true;

    let effective_tier = if shader_mode == ShaderMode::Purist {
        HardwareTier::Purist
    } else {
        tier
    };

    let subsampled = is_chroma_subsampled(&metrics.pixel_format);

    match effective_tier {
        HardwareTier::Purist | HardwareTier::Lite => {}
        HardwareTier::Balanced => {
            if subsampled {
                push_if_present(
                    &mut shaders,
                    "~~/shaders/CfL_Prediction_Lite.glsl",
                    &shader_exists,
                );
            }
            if upscaling && content_kind == ContentKind::Anime {
                let candidate = "~~/shaders/ArtCNN_C4F16.glsl";
                push_if_present(&mut shaders, candidate, &shader_exists);
            }
        }
        HardwareTier::High => {
            if subsampled {
                push_if_present(
                    &mut shaders,
                    "~~/shaders/CfL_Prediction.glsl",
                    &shader_exists,
                );
            }
            if upscaling {
                match content_kind {
                    ContentKind::Anime => {
                        push_if_present(
                            &mut shaders,
                            "~~/shaders/ArtCNN_C4F32.glsl",
                            &shader_exists,
                        );
                    }
                    ContentKind::Cinema | ContentKind::Series | ContentKind::Unknown => {
                        push_if_present(
                            &mut shaders,
                            "~~/shaders/FSRCNNX_x2_8-0-4-1.glsl",
                            &shader_exists,
                        );
                    }
                }
            }
            if known_geometry
                && reduced_width
                && reduced_height
                && push_if_present(
                    &mut shaders,
                    "~~/shaders/SSimDownscaler.glsl",
                    &shader_exists,
                )
            {
                // The pinned SSimDownscaler is tuned for gamma-light filtering.
                linear_downscaling = false;
            }
        }
    }

    QualityPlan {
        content_kind,
        effective_bpp,
        deband,
        shaders,
        scale: if purist {
            "spline36"
        } else {
            "ewa_lanczossharp"
        },
        cscale: if purist {
            "spline36"
        } else {
            "ewa_lanczossharp"
        },
        dscale: "hermite",
        linear_downscaling,
        upscaling,
        downscaling,
    }
}

fn push_if_present<F>(list: &mut Vec<String>, shader: &str, exists: &F) -> bool
where
    F: Fn(&str) -> bool,
{
    if exists(shader) {
        list.push(shader.to_string());
        true
    } else {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bdrip_filename_alone_does_not_classify_as_anime() {
        let signals = MediaSignals {
            audio_langs: vec!["ja".to_string()],
            filename: "Some.Film.2024.1080p.BDRip.x265.mkv".to_string(),
            duration_secs: 5400.0,
            ..Default::default()
        };
        assert_eq!(classify_content(&signals), ContentKind::Cinema);
    }

    #[test]
    fn anime_hints_require_a_release_group_not_a_title_substring() {
        for filename in [
            "December.Sky.2024.mkv",
            "Remember.Me.mkv",
            "Thats.My.Boy.mkv",
            "The.Ember.mkv",
            "The-Ember.mkv",
            "Judas.mkv",
            "/[EMBER]/Remember.Me.mkv",
        ] {
            let signals = MediaSignals {
                filename: filename.into(),
                audio_langs: vec!["jpn".into()],
                duration_secs: 5400.,
                ..Default::default()
            };
            assert_eq!(
                classify_content(&signals),
                ContentKind::Cinema,
                "{filename}"
            );
        }
        for filename in [
            "[SubsPlease] Show - 01.mkv",
            "Show.1080p-EMBER.mkv",
            "[Erai-raws] Show.mkv",
            "Show.720p-Erai-raws.mkv",
            "Show [Judas].mkv",
        ] {
            let signals = MediaSignals {
                filename: filename.into(),
                audio_langs: vec!["jpn".into()],
                duration_secs: 5400.,
                ..Default::default()
            };
            assert_eq!(classify_content(&signals), ContentKind::Anime, "{filename}");
        }
    }

    #[test]
    fn strict_threshold_and_unknown_chroma() {
        for (w, h, expected) in [
            (130, 130, false),
            (131, 130, false),
            (131, 131, true),
            (0, 0, false),
        ] {
            let metrics = VideoMetrics {
                video_w: 100,
                video_h: 100,
                display_w: w,
                display_h: h,
                ..Default::default()
            };
            let plan = build_quality_plan(
                HardwareTier::High,
                ShaderMode::Anime,
                DebandMode::Off,
                None,
                &MediaSignals::default(),
                &metrics,
                |_| true,
            );
            assert_eq!(plan.upscaling, expected);
            assert!(!plan.shaders.iter().any(|s| s.contains("CfL")));
        }
    }

    #[test]
    fn letterbox_padding_is_not_video_upscaling() {
        let metrics = VideoMetrics {
            video_w: 1920,
            video_h: 800,
            display_w: 1920,
            display_h: 1080,
            ..Default::default()
        };
        let plan = build_quality_plan(
            HardwareTier::High,
            ShaderMode::Anime,
            DebandMode::Off,
            None,
            &MediaSignals::default(),
            &metrics,
            |_| true,
        );
        assert!(!plan.upscaling);
    }

    #[test]
    fn pillarbox_native_height_is_not_upscaling() {
        let metrics = VideoMetrics {
            video_w: 1440,
            video_h: 1080,
            display_w: 1920,
            display_h: 1080,
            ..Default::default()
        };
        let plan = build_quality_plan(
            HardwareTier::High,
            ShaderMode::Anime,
            DebandMode::Off,
            None,
            &MediaSignals::default(),
            &metrics,
            |_| true,
        );
        assert!(!plan.upscaling);
        assert!(!plan.downscaling);
    }

    #[test]
    fn pillarbox_below_display_height_upscales() {
        let metrics = VideoMetrics {
            video_w: 960,
            video_h: 720,
            display_w: 1920,
            display_h: 1080,
            ..Default::default()
        };
        let plan = build_quality_plan(
            HardwareTier::High,
            ShaderMode::Anime,
            DebandMode::Off,
            None,
            &MediaSignals::default(),
            &metrics,
            |_| true,
        );
        assert!(plan.upscaling);
    }

    #[test]
    fn native_1to1_playback_loads_zero_luma_upscalers() {
        let signals = MediaSignals {
            audio_langs: vec!["ja".to_string()],
            sub_codecs: vec!["ass".to_string()],
            duration_secs: 1440.0,
            fps: 23.976,
            ..Default::default()
        };
        let metrics = VideoMetrics {
            video_w: 1920,
            video_h: 1080,
            display_w: 1920,
            display_h: 1080,
            fps: 23.976,
            file_size_bytes: 500_000_000,
            duration_secs: 1440.0,
            codec: "hevc".to_string(),
            pixel_format: "yuv420p10le".to_string(),
            ..Default::default()
        };

        let plan = build_quality_plan(
            HardwareTier::High,
            ShaderMode::Auto,
            DebandMode::Off,
            None,
            &signals,
            &metrics,
            |_| true,
        );

        assert!(!plan.upscaling);
        assert!(!plan.downscaling);
        assert_eq!(plan.shaders, vec!["~~/shaders/CfL_Prediction.glsl"]);
    }

    #[test]
    fn deband_policy_respects_explicit_defaults_file_override_and_purist() {
        for (mode, manual, expected) in [
            (DebandMode::Off, None, false),
            (DebandMode::On, None, true),
            (DebandMode::Off, Some(true), true),
            (DebandMode::On, Some(false), false),
        ] {
            for (tier, shader_mode, purist) in [
                (HardwareTier::Lite, ShaderMode::Auto, false),
                (HardwareTier::High, ShaderMode::Auto, false),
                (HardwareTier::Purist, ShaderMode::Auto, true),
                (HardwareTier::High, ShaderMode::Purist, true),
            ] {
                let plan = build_quality_plan(
                    tier,
                    shader_mode,
                    mode,
                    manual,
                    &MediaSignals::default(),
                    &VideoMetrics::default(),
                    |_| false,
                );
                assert_eq!(
                    plan.deband,
                    expected && !purist,
                    "{tier:?} {shader_mode:?} {mode:?} {manual:?}"
                );
            }
        }
    }

    #[test]
    fn bpp_differentiates_bluray_remux_from_low_bpp_webdl() {
        let cinema_signals = MediaSignals {
            audio_langs: vec!["en".to_string()],
            duration_secs: 7200.0,
            fps: 23.976,
            ..Default::default()
        };
        // 30 GB 2h 1080p H.264 remux (~33 Mbps) -> high BPP, no deband.
        let remux = VideoMetrics {
            video_w: 1920,
            video_h: 1080,
            display_w: 1920,
            display_h: 1080,
            fps: 23.976,
            file_size_bytes: 30_000_000_000,
            duration_secs: 7200.0,
            codec: "h264".to_string(),
            pixel_format: "yuv420p".to_string(),
            ..Default::default()
        };
        let remux_plan = build_quality_plan(
            HardwareTier::Balanced,
            ShaderMode::Auto,
            DebandMode::Off,
            None,
            &cinema_signals,
            &remux,
            |_| true,
        );
        assert_eq!(remux_plan.content_kind, ContentKind::Cinema);
        assert!(!remux_plan.deband);

        // 1.2 GB 2h 1080p H.264 heavily compressed web-dl (~1.3 Mbps) -> low BPP alone cannot establish banding.
        let low_webdl = VideoMetrics {
            file_size_bytes: 1_200_000_000,
            ..remux
        };
        let webdl_plan = build_quality_plan(
            HardwareTier::Balanced,
            ShaderMode::Auto,
            DebandMode::Off,
            None,
            &cinema_signals,
            &low_webdl,
            |_| true,
        );
        assert!(!webdl_plan.deband);
    }

    #[test]
    fn high_tier_downscaling_disables_mpv_linear_downscaling_for_ssim() {
        let signals = MediaSignals {
            audio_langs: vec!["en".to_string()],
            duration_secs: 5400.0,
            fps: 24.0,
            ..Default::default()
        };
        let metrics = VideoMetrics {
            video_w: 3840,
            video_h: 2160,
            display_w: 1920,
            display_h: 1080,
            fps: 24.0,
            file_size_bytes: 20_000_000_000,
            duration_secs: 5400.0,
            codec: "hevc".to_string(),
            pixel_format: "p010".to_string(),
            ..Default::default()
        };
        let plan = build_quality_plan(
            HardwareTier::High,
            ShaderMode::Auto,
            DebandMode::Off,
            None,
            &signals,
            &metrics,
            |_| true,
        );
        assert!(plan.downscaling);
        assert!(!plan.linear_downscaling);
        assert!(
            plan.shaders
                .contains(&"~~/shaders/SSimDownscaler.glsl".to_string())
        );
    }

    #[test]
    fn ssim_requires_two_dimensional_downscaling() {
        for (w, h) in [(1920, 2160), (3840, 1080), (1920, 2120)] {
            let plan = build_quality_plan(
                HardwareTier::High,
                ShaderMode::Cinema,
                DebandMode::Off,
                None,
                &MediaSignals::default(),
                &VideoMetrics {
                    video_w: 3840,
                    video_h: 2160,
                    display_w: w,
                    display_h: h,
                    pixel_format: "yuv420p".into(),
                    ..Default::default()
                },
                |_| true,
            );
            assert!(plan.downscaling);
            assert!(
                plan.linear_downscaling,
                "mixed-axis {w}×{h} must keep native linear scaling"
            );
            assert!(
                !plan
                    .shaders
                    .iter()
                    .any(|shader| shader.contains("SSimDownscaler"))
            );
        }
    }

    #[test]
    fn low_bitrate_preserves_texture() {
        let signals = MediaSignals {
            audio_langs: vec!["ja".to_string()],
            sub_codecs: vec!["ass".to_string()],
            duration_secs: 1440.0,
            fps: 23.976,
            ..Default::default()
        };
        let metrics = VideoMetrics {
            video_w: 1280,
            video_h: 720,
            display_w: 1920,
            display_h: 1080,
            fps: 23.976,
            file_size_bytes: 180_000_000,
            duration_secs: 1440.0,
            codec: "h264".to_string(),
            pixel_format: "yuv420p".to_string(),
            ..Default::default()
        };
        let plan = build_quality_plan(
            HardwareTier::Balanced,
            ShaderMode::Auto,
            DebandMode::Off,
            None,
            &signals,
            &metrics,
            |_| true,
        );
        assert_eq!(plan.content_kind, ContentKind::Anime);
        assert!(plan.upscaling);
        assert!(
            plan.shaders
                .contains(&"~~/shaders/ArtCNN_C4F16.glsl".to_string())
        );
    }

    #[test]
    fn video_bitrate_takes_precedence_over_container_size() {
        let mut m = VideoMetrics {
            video_w: 1920,
            video_h: 1080,
            fps: 24.0,
            video_bitrate_bps: 1_000_000.0,
            duration_secs: 60.0,
            file_size_bytes: 90_000_000,
            ..Default::default()
        };
        let bpp = compute_effective_bpp(&m).unwrap();
        m.file_size_bytes *= 10;
        assert_eq!(compute_effective_bpp(&m), Some(bpp));
        assert!(bpp < 0.055);
    }
}
