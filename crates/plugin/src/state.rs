use neon_core::cache::CacheDecision;
use neon_core::governor::PowerSource;
use neon_core::subs::search::SearchMatch;
use serde::Serialize;

use crate::mpv_abi::MpvHandle;

#[derive(Debug, Clone, Serialize)]
pub struct LiveTelemetry {
    pub tier: String,
    pub shader_mode: String,
    pub content_kind: String,
    pub shaders: Vec<String>,
    pub deband: bool,
    pub effective_bpp: Option<f64>,
    pub drops: u64,
    pub power: String,
    pub acoustics: String,
    pub smooth_pans: bool,
    pub sub_mode: String,
    pub dual_available: bool,
    pub idle_hub: bool,
    pub hub_history: bool,
    pub accent_color: String,
    pub hud_visible: bool,
    pub ab_bypass: bool,
    pub hwdec: String,
    pub resolution: String,
    pub cache: CacheDecision,
    pub config_error: Option<String>,
    pub property_failures: u64,
    pub last_property_failure: Option<String>,
    pub worker_drops: u64,
    pub overridden_properties: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SkipTelemetry {
    pub active: bool,
    pub label: String,
    pub end_time: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct SearchTelemetry {
    pub query: String,
    pub status: String,
    pub results: Vec<SearchMatch>,
}

pub fn resolution_label(video_w: i64, video_h: i64, osd_w: i64, osd_h: i64) -> String {
    if video_w > 0 && video_h > 0 {
        format!("{video_h}p->{osd_h}p")
    } else {
        format!("{osd_w}x{osd_h}")
    }
}

pub fn power_label(source: PowerSource) -> &'static str {
    match source {
        PowerSource::Ac => "AC",
        PowerSource::Battery => "BAT",
        PowerSource::Unknown => "UNK",
    }
}

pub fn shader_names(shaders: &[String]) -> Vec<String> {
    shaders
        .iter()
        .filter_map(|s| s.rsplit('/').next().map(str::to_string))
        .collect()
}

pub fn publish<T: Serialize>(mpv: &MpvHandle, key: &str, value: &T) {
    if let Ok(json) = serde_json::to_string(value) {
        let _ = mpv.set_property_string(key, &json);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn keys(value: &serde_json::Value) -> BTreeSet<String> {
        value.as_object().expect("object").keys().cloned().collect()
    }

    #[test]
    fn telemetry_labels_cover_fallbacks() {
        assert_eq!(resolution_label(1920, 1080, 1280, 720), "1080p->720p");
        assert_eq!(resolution_label(0, 0, 1280, 720), "1280x720");
        assert_eq!(power_label(PowerSource::Ac), "AC");
        assert_eq!(power_label(PowerSource::Battery), "BAT");
        assert_eq!(power_label(PowerSource::Unknown), "UNK");
        assert_eq!(
            shader_names(&["~~/shaders/a.glsl".to_string(), "b.glsl".to_string()]),
            vec!["a.glsl", "b.glsl"]
        );
        assert!(shader_names(&[]).is_empty());
    }

    #[test]
    fn live_telemetry_matches_shared_fixture() {
        let sample = LiveTelemetry {
            tier: "high".into(),
            shader_mode: "auto".into(),
            content_kind: "anime".into(),
            shaders: vec!["Anime4K_Upscale.glsl".into()],
            deband: true,
            effective_bpp: Some(0.12),
            drops: 3,
            power: "AC".into(),
            acoustics: "reference".into(),
            smooth_pans: false,
            sub_mode: "dual".into(),
            dual_available: true,
            idle_hub: true,
            hub_history: true,
            accent_color: "#FF8232".into(),
            hud_visible: true,
            ab_bypass: false,
            hwdec: "nvdec".into(),
            resolution: "1920x1080".into(),
            cache: CacheDecision {
                active: true,
                forward_mib: 320,
                back_mib: 106,
                cache_secs: 90,
                bitrate_mbps: 25.5,
            },
            config_error: None,
            property_failures: 0,
            last_property_failure: None,
            worker_drops: 0,
            overridden_properties: Vec::new(),
        };
        let serialized = serde_json::to_value(&sample).expect("serialize telemetry");
        let fixture: serde_json::Value =
            serde_json::from_str(include_str!("../../../scripts/telemetry_fixture.json"))
                .expect("parse fixture");
        assert_eq!(keys(&serialized), keys(&fixture));
        assert_eq!(keys(&serialized["cache"]), keys(&fixture["cache"]));
        for (key, fixture_value) in fixture.as_object().expect("fixture object") {
            let serialized_value = &serialized[key];
            assert!(
                fixture_value.is_null()
                    || std::mem::discriminant(fixture_value)
                        == std::mem::discriminant(serialized_value),
                "type drift on {key}"
            );
        }
    }
}
