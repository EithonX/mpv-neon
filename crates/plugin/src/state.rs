use neon_core::cache::CacheDecision;
use neon_core::config::HardwareTier;
use neon_core::governor::PowerSource;
use neon_core::subs::search::SearchMatch;
use serde::{Deserialize, Serialize};

use crate::mpv_abi::MpvHandle;

pub const STATE_SCHEMA_VERSION: u32 = 2;
/// Monotonic epochs isolating load, seek, and asynchronous worker operations.
/// A stale worker tagged with an earlier `load` epoch cannot mutate a newer file.
#[derive(Debug, Default)]
pub struct Epochs {
    pub load: u64,
    pub seek: u64,
    pub request: u64,
}

impl Epochs {
    pub fn next_load(&mut self) -> u64 {
        self.load = self.load.saturating_add(1);
        self.seek = 0;
        self.load
    }

    pub fn next_seek(&mut self) -> u64 {
        self.seek = self.seek.saturating_add(1);
        self.seek
    }

    pub fn next_request(&mut self) -> u64 {
        self.request = self.request.saturating_add(1);
        self.request
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubtitleProtocolState {
    #[serde(default)]
    pub always_dialogue: bool,
    #[serde(default)]
    pub automation_enabled: bool,
    pub requested: String,
    pub decided: String,
    pub applied: String,
    pub desired_ids: [Option<i64>; 2],
    pub observed_ids: [Option<i64>; 2],
    pub visible: [bool; 2],
    pub scope: String,
    pub reason: String,
    pub status: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FilterEvidence {
    pub status: String,
    pub asset: Option<String>,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkloadSource {
    Calibrated,
    MeasuredSubset,
    NoShaderWork,
    CustomFilters,
    Unmatched,
    Estimated,
    Manual,
    BatteryGuard,
    PowerTransition,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkloadEvidence {
    pub limit: Option<HardwareTier>,
    pub source: WorkloadSource,
}

impl WorkloadEvidence {
    pub fn from_measurement(
        measured: Option<HardwareTier>,
        has_profile: bool,
        battery_guard: bool,
        manual: bool,
    ) -> Self {
        let (limit, source) = match measured {
            Some(tier) => (Some(tier), WorkloadSource::Calibrated),
            None if has_profile => (Some(HardwareTier::Lite), WorkloadSource::Unmatched),
            None if battery_guard => (Some(HardwareTier::Lite), WorkloadSource::BatteryGuard),
            None if manual => (None, WorkloadSource::Manual),
            None => (None, WorkloadSource::Estimated),
        };
        Self { limit, source }
    }

    pub fn hold_at(&mut self, cap: HardwareTier) {
        if self.limit.is_none_or(|limit| cap < limit) {
            self.limit = Some(cap);
            self.source = WorkloadSource::PowerTransition;
        }
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PictureMedia {
    #[default]
    Unknown,
    None,
    Moving,
    Still,
    Artwork,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShaderIssue {
    pub asset: String,
    pub status: neon_core::shader_assets::ShaderStatus,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PictureProtocolState {
    #[serde(default)]
    pub media: PictureMedia,
    pub requested: String,
    pub decided: String,
    pub applied: String,
    pub image: [i64; 2],
    pub luma: FilterEvidence,
    pub chroma: FilterEvidence,
    pub downscale: FilterEvidence,
    pub pressure: String,
    pub pending_ac: bool,
    pub power: String,
    #[serde(default)]
    pub workload: Option<WorkloadEvidence>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shader_issues: Vec<ShaderIssue>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapabilityFlags {
    pub seekable: Option<bool>,
    pub dual_subtitles: bool,
    pub shaders: bool,
    pub hwdec: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LiveTelemetry {
    pub schema: u32,
    pub generation: u64,
    pub seek_epoch: u64,
    pub request_epoch: u64,
    pub revision: u64,
    pub action_id: Option<String>,
    pub subtitles: SubtitleProtocolState,
    pub picture: PictureProtocolState,
    pub capabilities: CapabilityFlags,
    // Legacy flat fields preserved during transition for backward compatibility.
    pub tier: String,
    pub shader_mode: String,
    pub content_kind: String,
    pub shaders: Option<Vec<String>>,
    pub deband: Option<bool>,
    pub effective_bpp: Option<f64>,
    pub drops: Option<u64>,
    pub power: String,
    pub acoustics: String,
    #[serde(default)]
    pub acoustics_applied: Option<String>,
    #[serde(default)]
    pub acoustics_configured: Option<String>,
    #[serde(default)]
    pub acoustics_status: String,
    #[serde(default)]
    pub audio_path: String,
    pub smooth_pans: bool,
    #[serde(default)]
    pub smooth_pans_configured: Option<bool>,
    #[serde(default)]
    pub smooth_pans_error: Option<String>,
    #[serde(default)]
    pub smooth_pans_suspended: bool,
    #[serde(default)]
    pub smooth_pans_passthrough: bool,
    pub sub_mode: String,
    pub dual_available: bool,
    pub idle_hub: bool,
    pub hub_history: bool,
    pub accent_color: String,
    pub hud_visible: bool,
    pub ab_bypass: bool,
    #[serde(default)]
    pub clip_exporting: bool,
    pub hwdec: String,
    pub resolution: String,
    pub cache: CacheDecision,
    pub config_error: Option<String>,
    #[serde(default)]
    pub history_error: Option<String>,
    #[serde(default)]
    pub track_continuity: crate::continuity::ContinuityStatus,
    #[serde(default)]
    pub verified_sub_timing: [Option<i64>; 2],
    #[serde(default)]
    pub preferences_error: Option<String>,
    #[serde(default)]
    pub aniskip_status: Option<String>,
    #[serde(default)]
    pub skipdb_status: Option<String>,
    pub property_failures: u64,
    pub last_property_failure: Option<String>,
    pub worker_drops: u64,
    pub overridden_properties: Vec<String>,
    #[serde(default)]
    pub user_config_overrides: Vec<String>,
    #[serde(default)]
    pub user_config_uncertain: bool,
}

/// Prevents hot-loop property writes when serialized telemetry has not changed
/// (ignoring the revision field itself).
#[derive(Debug, Default)]
pub struct StatePublisher {
    revision: u64,
    last_fingerprint: Option<String>,
}

impl StatePublisher {
    pub fn send(&mut self, telemetry: &mut LiveTelemetry, write: impl FnOnce(&str) -> bool) {
        telemetry.revision = 0;
        let Ok(fingerprint) = serde_json::to_string(telemetry) else {
            return;
        };
        if self.last_fingerprint.as_deref() == Some(fingerprint.as_str()) {
            return;
        }
        telemetry.revision = self.revision.saturating_add(1);
        let Ok(json) = serde_json::to_string(telemetry) else {
            return;
        };
        if write(&json) {
            self.revision = telemetry.revision;
            self.last_fingerprint = Some(fingerprint);
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct SkipTelemetry {
    pub generation: u64,
    pub revision: u64,
    pub active: bool,
    pub label: String,
    pub end_time: f64,
    pub token: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SearchTelemetry {
    pub generation: u64,
    #[serde(default)]
    pub request: u64,
    pub track_id: i64,
    pub slot: &'static str,
    pub query: String,
    pub status: String,
    pub results: Vec<SearchMatch>,
}

pub fn resolution_label(video_w: i64, video_h: i64, osd_w: i64, osd_h: i64) -> String {
    if video_w > 0 && video_h > 0 && osd_w > 0 && osd_h > 0 {
        format!("{video_h}p->{osd_h}p")
    } else if video_w > 0 && video_h > 0 {
        format!("{video_h}p")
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
        .filter_map(|s| s.rsplit(['/', '\\']).next().map(str::to_string))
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

    fn sample_telemetry() -> LiveTelemetry {
        LiveTelemetry {
            schema: STATE_SCHEMA_VERSION,
            generation: 1,
            seek_epoch: 0,
            request_epoch: 2,
            revision: 1,
            action_id: Some("subtitles.mode_cycle".into()),
            subtitles: SubtitleProtocolState {
                always_dialogue: false,
                automation_enabled: true,
                requested: "dual".into(),
                decided: "dual".into(),
                applied: "dual".into(),
                desired_ids: [Some(1), Some(2)],
                observed_ids: [Some(1), Some(2)],
                visible: [true, true],
                scope: "session".into(),
                reason: "matched".into(),
                status: "applied".into(),
            },
            picture: PictureProtocolState {
                media: PictureMedia::Moving,
                requested: "auto".into(),
                decided: "high".into(),
                applied: "high".into(),
                image: [1920, 1080],
                luma: FilterEvidence {
                    status: "configured".into(),
                    asset: Some("Anime4K_Upscale.glsl".into()),
                    reason: None,
                },
                chroma: FilterEvidence {
                    status: "inactive".into(),
                    asset: None,
                    reason: Some("none_configured".into()),
                },
                pressure: "Stable".into(),
                pending_ac: false,
                downscale: FilterEvidence {
                    status: "inactive".into(),
                    asset: None,
                    reason: None,
                },
                power: "AC".into(),
                workload: Some(WorkloadEvidence {
                    limit: Some(HardwareTier::High),
                    source: WorkloadSource::Calibrated,
                }),
                shader_issues: Vec::new(),
            },
            capabilities: CapabilityFlags {
                seekable: Some(true),
                dual_subtitles: true,
                shaders: true,
                hwdec: true,
            },
            tier: "high".into(),
            shader_mode: "auto".into(),
            content_kind: "anime".into(),
            shaders: Some(vec!["Anime4K_Upscale.glsl".into()]),
            deband: Some(true),
            effective_bpp: Some(0.12),
            drops: Some(3),
            power: "AC".into(),
            acoustics: "reference".into(),
            acoustics_applied: Some("reference".into()),
            acoustics_configured: Some("reference".into()),
            acoustics_status: "reference".into(),
            audio_path: "pcm".into(),
            smooth_pans: false,
            smooth_pans_configured: Some(false),
            smooth_pans_error: None,
            smooth_pans_suspended: false,
            smooth_pans_passthrough: false,
            sub_mode: "dual".into(),
            dual_available: true,
            idle_hub: true,
            hub_history: true,
            accent_color: "#FF8232".into(),
            hud_visible: true,
            ab_bypass: false,
            clip_exporting: false,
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
            history_error: None,
            track_continuity: Default::default(),
            verified_sub_timing: [None; 2],
            preferences_error: None,
            aniskip_status: None,
            skipdb_status: None,
            property_failures: 0,
            last_property_failure: None,
            worker_drops: 0,
            overridden_properties: Vec::new(),
            user_config_overrides: Vec::new(),
            user_config_uncertain: false,
        }
    }

    #[test]
    fn workload_limit_distinguishes_calibrated_and_unmatched_lite() {
        use HardwareTier::*;
        use WorkloadSource::*;
        let measured = WorkloadEvidence::from_measurement(Some(Lite), true, false, false);
        let unmatched = WorkloadEvidence::from_measurement(None, true, false, false);
        assert_eq!(measured.limit, Some(Lite));
        assert_eq!(unmatched.limit, Some(Lite));
        assert_eq!(measured.source, Calibrated);
        assert_eq!(unmatched.source, Unmatched);
        assert_eq!(
            serde_json::to_value(unmatched).unwrap(),
            serde_json::json!({"limit": "lite", "source": "unmatched"})
        );
    }

    #[test]
    fn workload_limit_reports_estimates_manual_and_battery_hold_without_retuning() {
        use HardwareTier::*;
        use WorkloadSource::*;
        let estimate = WorkloadEvidence::from_measurement(None, false, false, false);
        assert_eq!(
            estimate,
            WorkloadEvidence {
                limit: None,
                source: Estimated
            }
        );
        let manual = WorkloadEvidence::from_measurement(None, false, false, true);
        assert_eq!(
            manual,
            WorkloadEvidence {
                limit: None,
                source: Manual
            }
        );
        let battery = WorkloadEvidence::from_measurement(None, false, true, false);
        assert_eq!(
            battery,
            WorkloadEvidence {
                limit: Some(Lite),
                source: BatteryGuard
            }
        );
        let mut measured = WorkloadEvidence::from_measurement(Some(High), true, false, false);
        measured.hold_at(Lite);
        assert_eq!(
            measured,
            WorkloadEvidence {
                limit: Some(Lite),
                source: PowerTransition
            }
        );
        let mut matched = WorkloadEvidence::from_measurement(Some(Lite), true, false, false);
        matched.hold_at(High);
        assert_eq!(matched.source, Calibrated);
    }

    #[test]
    fn telemetry_labels_cover_fallbacks() {
        assert_eq!(resolution_label(1920, 1080, 1280, 720), "1080p->720p");
        assert_eq!(resolution_label(1920, 1080, 0, 0), "1080p");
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
        let sample = sample_telemetry();
        let serialized = serde_json::to_value(&sample).expect("serialize telemetry");
        let fixture: serde_json::Value =
            serde_json::from_str(include_str!("../../../scripts/telemetry_fixture.json"))
                .expect("parse fixture");
        assert_eq!(keys(&serialized), keys(&fixture));
        assert_eq!(keys(&serialized["cache"]), keys(&fixture["cache"]));
        assert_eq!(keys(&serialized["subtitles"]), keys(&fixture["subtitles"]));
        assert_eq!(keys(&serialized["picture"]), keys(&fixture["picture"]));
        assert_eq!(
            keys(&serialized["capabilities"]),
            keys(&fixture["capabilities"])
        );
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

    #[test]
    fn epochs_advance_and_reset_seek_on_new_file() {
        let mut epochs = Epochs::default();
        let g1 = epochs.next_load();
        assert_eq!(g1, 1);
        assert_eq!(epochs.next_seek(), 1);
        assert_eq!(epochs.next_request(), 1);

        let g2 = epochs.next_load();
        assert_eq!(g2, 2);
        assert_eq!(epochs.seek, 0);
        assert_eq!(epochs.load, g2);
        assert_eq!(epochs.request, 1);
    }

    #[test]
    fn state_publisher_retries_rejected_writes_and_deduplicates_only_written_state() {
        let mut publisher = StatePublisher::default();
        let mut first = sample_telemetry();
        let mut attempts = 0;
        publisher.send(&mut first, |_| {
            attempts += 1;
            false
        });
        assert_eq!(attempts, 1);

        let mut observed = Vec::new();
        publisher.send(&mut first, |json| {
            observed.push(serde_json::from_str::<serde_json::Value>(json).unwrap());
            true
        });
        assert_eq!(observed.len(), 1);
        assert_eq!(observed[0]["revision"], 1);

        let mut duplicate = sample_telemetry();
        publisher.send(&mut duplicate, |_| {
            panic!("identical state emitted a duplicate write")
        });

        let mut changed = sample_telemetry();
        changed.subtitles.status = "partial_failure".into();
        changed.subtitles.observed_ids = [Some(1), None];
        publisher.send(&mut changed, |json| {
            observed.push(serde_json::from_str::<serde_json::Value>(json).unwrap());
            true
        });
        assert_eq!(observed.len(), 2);
        assert_eq!(observed[1]["revision"], 2);
        assert_eq!(observed[1]["subtitles"]["status"], "partial_failure");
        assert_eq!(
            observed[1]["subtitles"]["observed_ids"],
            serde_json::json!([1, null])
        );
    }
}
