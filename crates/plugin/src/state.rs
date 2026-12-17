use neon_core::cache::CacheDecision;
use neon_core::history::HistoryEntry;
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

pub fn publish_state(mpv: &MpvHandle, state: &LiveTelemetry) {
    if let Ok(json) = serde_json::to_string(state) {
        let _ = mpv.set_property_string("user-data/neon/state", &json);
    }
}

pub fn publish_skip(mpv: &MpvHandle, skip: &SkipTelemetry) {
    if let Ok(json) = serde_json::to_string(skip) {
        let _ = mpv.set_property_string("user-data/neon/skip", &json);
    }
}

pub fn publish_history(mpv: &MpvHandle, entries: &[HistoryEntry]) {
    if let Ok(json) = serde_json::to_string(entries) {
        let _ = mpv.set_property_string("user-data/neon/history", &json);
    }
}

pub fn publish_search(mpv: &MpvHandle, results: &SearchTelemetry) {
    if let Ok(json) = serde_json::to_string(results) {
        let _ = mpv.set_property_string("user-data/neon/search_results", &json);
    }
}
