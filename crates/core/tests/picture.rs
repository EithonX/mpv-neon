use neon_core::config::{DebandMode, HardwareTier, ShaderMode};
use neon_core::quality::{MediaSignals, VideoMetrics, build_quality_plan};
use serde_json::json;
use std::collections::BTreeMap;

#[test]
fn picture_contracts() {
    let mut results = BTreeMap::new();
    for (id, (w, h), (dw, dh), format, luma, chroma) in [
        ("P01", (1920, 800), (1920, 1080), "yuv420p", false, true),
        ("P02", (1280, 720), (1536, 864), "yuv420p", false, true),
        ("P03", (1280, 720), (1664, 936), "yuv420p", false, true),
        ("P04", (1280, 720), (1920, 1080), "yuv420p", true, true),
        (
            "P05-444",
            (1920, 1080),
            (1920, 1080),
            "yuv444p",
            false,
            false,
        ),
        ("P05-rgb", (1920, 1080), (1920, 1080), "rgb24", false, false),
        ("P05-unknown", (1920, 1080), (1920, 1080), "", false, false),
        ("P06", (3840, 2160), (1920, 1080), "yuv420p", false, true),
        ("P12", (1280, 720), (1920, 1080), "yuv420p", false, false),
    ] {
        let purist = id == "P12";
        let metrics = VideoMetrics {
            video_w: w,
            video_h: h,
            display_w: dw,
            display_h: dh,
            pixel_format: format.into(),
            fps: 24.,
            video_bitrate_bps: 240_000.,
            ..Default::default()
        };
        let plan = build_quality_plan(
            HardwareTier::High,
            if purist {
                ShaderMode::Purist
            } else {
                ShaderMode::Anime
            },
            DebandMode::Auto,
            purist.then_some(true),
            &MediaSignals {
                audio_langs: vec!["jpn".into()],
                sub_codecs: vec!["ass".into()],
                ..Default::default()
            },
            &metrics,
            |path| !path.contains("SSim"),
        );
        assert_eq!(
            plan.shaders.iter().any(|s| s.contains("ArtCNN")),
            luma,
            "{id}"
        );
        assert_eq!(
            plan.shaders.iter().any(|s| s.contains("CfL")),
            chroma,
            "{id}"
        );
        assert!(plan.linear_downscaling && !plan.deband, "{id}");
        if purist {
            assert!(plan.shaders.is_empty());
            assert_eq!(plan.scale, "spline36");
        }
        if id == "P06" {
            assert!(plan.downscaling);
            assert_eq!(plan.dscale, "hermite");
        }
        results.insert(id,json!({"planned":plan.shaders,"linear":plan.linear_downscaling,"deband":plan.deband,"scale":plan.scale,"dscale":plan.dscale}));
    }
    let expected: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/picture.json")).unwrap();
    assert_eq!(serde_json::to_value(results).unwrap(), expected);
}
