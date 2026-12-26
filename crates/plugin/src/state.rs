use std::collections::VecDeque;
use std::time::Instant;

use neon_core::cache::CacheDecision;
use neon_core::governor::PowerSource;
use neon_core::subs::search::SearchMatch;
use serde::{Deserialize, Serialize};

use crate::mpv_abi::MpvHandle;

pub const STATE_SCHEMA_VERSION: u32 = 2;
pub const TRANSITION_LOG_CAPACITY: usize = 32;

/// Monotonic epochs isolating load, seek, and asynchronous worker operations.
/// A stale worker tagged with an earlier `load` epoch cannot mutate a newer file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Epochs {
    pub load: u64,
    pub seek: u64,
    pub request: u64,
}

#[allow(dead_code)]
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

    pub fn is_current_load(self, load_epoch: u64) -> bool {
        self.load == load_epoch
    }
}

/// Abstract monotonic time source for deterministic transition log replay.
#[allow(dead_code)]
pub trait Clock {
    fn now_ms(&self) -> u64;
}

#[derive(Debug)]
#[allow(dead_code)]
pub struct SystemClock {
    origin: Instant,
}

impl Default for SystemClock {
    fn default() -> Self {
        Self {
            origin: Instant::now(),
        }
    }
}

impl Clock for SystemClock {
    fn now_ms(&self) -> u64 {
        u64::try_from(self.origin.elapsed().as_millis()).unwrap_or(u64::MAX)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransitionEntry {
    pub rel_ms: u64,
    pub generation: u64,
    pub revision: u64,
    pub action_id: Option<String>,
    pub domain: String,
    pub requested: String,
    pub decided: String,
    pub applied: String,
    pub reason: String,
}

#[derive(Debug, Clone, Default)]
pub struct TransitionLog {
    entries: VecDeque<TransitionEntry>,
}

#[allow(dead_code)]
impl TransitionLog {
    pub fn record(&mut self, entry: TransitionEntry) {
        if self.entries.len() >= TRANSITION_LOG_CAPACITY {
            self.entries.pop_front();
        }
        self.entries.push_back(entry);
    }

    pub fn entries(&self) -> &VecDeque<TransitionEntry> {
        &self.entries
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PictureProtocolState {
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
    pub shaders: Vec<String>,
    pub deband: bool,
    pub effective_bpp: Option<f64>,
    pub drops: u64,
    pub power: String,
    pub acoustics: String,
    #[serde(default)]
    pub acoustics_applied: Option<String>,
    pub smooth_pans: bool,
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
    pub property_failures: u64,
    pub last_property_failure: Option<String>,
    pub worker_drops: u64,
    pub overridden_properties: Vec<String>,
}

/// Prevents hot-loop property writes when serialized telemetry has not changed
/// (ignoring the revision field itself).
#[derive(Debug, Default)]
pub struct StatePublisher {
    revision: u64,
    last_fingerprint: Option<String>,
}

impl StatePublisher {
    pub fn send(
        &mut self,
        telemetry: &mut LiveTelemetry,
        write: impl FnOnce(&str) -> bool,
    ) -> Option<String> {
        telemetry.revision = 0;
        let fingerprint = serde_json::to_string(telemetry).ok()?;
        if self.last_fingerprint.as_deref() == Some(fingerprint.as_str()) {
            return None;
        }
        telemetry.revision = self.revision.saturating_add(1);
        let json = serde_json::to_string(telemetry).ok()?;
        if !write(&json) {
            return None;
        }
        self.revision = telemetry.revision;
        self.last_fingerprint = Some(fingerprint);
        Some(json)
    }

    #[allow(dead_code)]
    pub fn current_revision(&self) -> u64 {
        self.revision
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct SkipTelemetry {
    pub active: bool,
    pub label: String,
    pub end_time: f64,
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
    use std::cell::Cell;
    use std::collections::BTreeSet;

    struct FakeClock {
        ms: Cell<u64>,
    }

    impl FakeClock {
        fn new(ms: u64) -> Self {
            Self { ms: Cell::new(ms) }
        }
        fn advance(&self, delta: u64) {
            self.ms.set(self.ms.get() + delta);
        }
    }

    impl Clock for FakeClock {
        fn now_ms(&self) -> u64 {
            self.ms.get()
        }
    }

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
            shaders: vec!["Anime4K_Upscale.glsl".into()],
            deband: true,
            effective_bpp: Some(0.12),
            drops: 3,
            power: "AC".into(),
            acoustics: "reference".into(),
            acoustics_applied: Some("reference".into()),
            smooth_pans: false,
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
            property_failures: 0,
            last_property_failure: None,
            worker_drops: 0,
            overridden_properties: Vec::new(),
        }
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
    fn epochs_reject_stale_load_and_reset_seek_on_new_file() {
        let mut epochs = Epochs::default();
        let g1 = epochs.next_load();
        assert_eq!(g1, 1);
        assert_eq!(epochs.next_seek(), 1);
        assert_eq!(epochs.next_request(), 1);
        assert!(epochs.is_current_load(g1));

        let g2 = epochs.next_load();
        assert_eq!(g2, 2);
        assert_eq!(epochs.seek, 0);
        assert!(!epochs.is_current_load(g1));
        assert!(epochs.is_current_load(g2));
    }

    #[test]
    fn state_publisher_suppresses_hot_loop_writes_for_unchanged_state() {
        let mut publisher = StatePublisher::default();
        let mut first = sample_telemetry();
        assert!(publisher.send(&mut first, |_| false).is_none());
        assert_eq!(publisher.current_revision(), 0);
        let json1 = publisher.send(&mut first, |_| true).expect("first publish");
        assert_eq!(first.revision, 1);
        assert!(json1.contains("\"revision\":1"));

        let mut duplicate = sample_telemetry();
        assert!(
            publisher.send(&mut duplicate, |_| true).is_none(),
            "identical state must not emit a duplicate write"
        );
        assert_eq!(publisher.current_revision(), 1);

        let mut changed = sample_telemetry();
        changed.subtitles.status = "partial_failure".into();
        changed.subtitles.observed_ids = [Some(1), None];
        let json2 = publisher
            .send(&mut changed, |_| true)
            .expect("changed publish");
        assert_eq!(changed.revision, 2);
        assert!(json2.contains("\"partial_failure\""));
    }

    #[test]
    fn transition_log_is_bounded_and_uses_injected_clock() {
        let clock = FakeClock::new(100);
        let mut log = TransitionLog::default();
        for i in 0..(TRANSITION_LOG_CAPACITY + 5) {
            clock.advance(10);
            log.record(TransitionEntry {
                rel_ms: clock.now_ms(),
                generation: 1,
                revision: i as u64 + 1,
                action_id: Some("subtitles.mode_cycle".into()),
                domain: "subtitles".into(),
                requested: "dual".into(),
                decided: "signs_only".into(),
                applied: "signs_only".into(),
                reason: "no_compatible_caption".into(),
            });
        }
        assert_eq!(log.len(), TRANSITION_LOG_CAPACITY);
        assert_eq!(log.entries().front().unwrap().revision, 6);
        assert_eq!(
            log.entries().back().unwrap().revision,
            (TRANSITION_LOG_CAPACITY + 5) as u64
        );
    }
}
