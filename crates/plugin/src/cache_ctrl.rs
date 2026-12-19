use neon_core::cache::{self, CacheDecision, CacheInput};
use neon_core::config::CacheConfig;

use crate::mpv_abi::MpvHandle;

const CACHE_PROPERTIES: &[&str] = &[
    "cache-on-disk",
    "demuxer-max-bytes",
    "demuxer-max-back-bytes",
    "cache-secs",
];

#[derive(Debug, Default)]
pub struct CacheReadjustState {
    attempts: u8,
    done: bool,
}

impl CacheReadjustState {
    pub fn reset(&mut self) {
        self.attempts = 0;
        self.done = false;
    }

    pub fn due(&self, elapsed_secs: f64) -> bool {
        !self.done && elapsed_secs >= 30.0 + f64::from(self.attempts) * 30.0
    }

    pub fn record(&mut self, succeeded: bool) {
        self.attempts = self.attempts.saturating_add(1);
        if succeeded || self.attempts >= 5 {
            self.done = true;
        }
    }
}

pub fn is_network_path(path: &str) -> bool {
    let clean = path.strip_prefix("ytdl://").unwrap_or(path);
    clean.starts_with("http://") || clean.starts_with("https://")
}

pub fn media_bytes_per_sec(video: Option<f64>, audio: Option<f64>) -> Option<f64> {
    let rate: f64 = [video, audio]
        .into_iter()
        .flatten()
        .filter(|v| v.is_finite() && *v > 0.0)
        .map(|v| v / 8.0)
        .sum();
    (rate.is_finite() && rate > 0.0).then_some(rate)
}

pub fn compute_and_apply(
    mpv: &MpvHandle,
    cfg: &CacheConfig,
    system_ram_mib: u64,
    is_network: bool,
) -> CacheDecision {
    let is_image = mpv
        .get_property_flag("current-tracks/video/image")
        .unwrap_or(false)
        && !mpv
            .get_property_flag("current-tracks/video/albumart")
            .unwrap_or(false);
    let has_video = mpv.get_property_i64("vid").is_some();
    let has_audio = mpv.get_property_i64("aid").is_some();
    let duration_secs = mpv.get_property_f64("duration").unwrap_or(0.0);
    let file_size_bytes =
        neon_core::nonneg_i64_to_u64(mpv.get_property_i64("file-size").unwrap_or(0));

    let decision = cache::compute_cache(&CacheInput {
        enabled: cfg.enabled,
        network_only: cfg.network_only,
        is_network,
        is_image,
        is_audio_only: !has_video && has_audio,
        duration_secs,
        file_size_bytes,
        system_ram_mib,
        ram_override_mib: cfg.ram_override_mib,
    });

    apply_decision(mpv, cfg, system_ram_mib, decision)
}

pub fn budget(decision: &mut CacheDecision, available: Option<u64>) {
    if let Some(free) = available {
        let cap = (free / 5).max(24);
        decision.forward_mib = decision.forward_mib.min(cap * 4 / 5);
        decision.back_mib = decision.back_mib.min(cap - decision.forward_mib);
        if decision.bitrate_mbps > 0.0 {
            let seconds = decision.forward_mib as f64 * 8.388608 / decision.bitrate_mbps;
            decision.cache_secs = decision.cache_secs.min((seconds.floor() as u64).max(1));
        }
    }
}

pub fn apply_decision(
    mpv: &MpvHandle,
    cfg: &CacheConfig,
    system_ram_mib: u64,
    mut decision: CacheDecision,
) -> CacheDecision {
    if decision.active {
        let _ = mpv.set_property_string("cache-on-disk", "no");
        let ram = match cfg.ram_override_mib {
            0 => system_ram_mib,
            n => n,
        };
        let ceilings = cache::ram_ceilings(ram);
        decision.forward_mib = decision.forward_mib.min(ceilings.max_forward_mib);
        decision.back_mib = decision.back_mib.min(ceilings.max_back_mib);
        budget(&mut decision, crate::power::available_mib());
        let fwd_bytes = decision.forward_mib * 1024 * 1024;
        let back_bytes = decision.back_mib * 1024 * 1024;
        let _ = mpv.set_property_string("demuxer-max-bytes", &fwd_bytes.to_string());
        let _ = mpv.set_property_string("demuxer-max-back-bytes", &back_bytes.to_string());
        let _ = mpv.set_property_string("cache-secs", &decision.cache_secs.to_string());
    }
    decision
}

pub fn restore_cache_properties(mpv: &MpvHandle) {
    mpv.restore_initial_properties(CACHE_PROPERTIES);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mpv_abi::test_support::MockMpv;

    #[test]
    fn low_memory_preserves_forward_priority() {
        let mut d = CacheDecision {
            active: true,
            forward_mib: 160,
            back_mib: 80,
            cache_secs: 90,
            bitrate_mbps: 40.,
        };
        budget(&mut d, Some(500));
        assert_eq!((d.forward_mib, d.back_mib), (80, 20));
        budget(&mut d, None);
        assert_eq!(d.forward_mib, 80);
    }
    #[test]
    fn cache_rate_uses_media_bits_per_second_and_ignores_missing_values() {
        assert_eq!(
            media_bytes_per_sec(Some(8_000_000.0), Some(128_000.0)),
            Some(1_016_000.0)
        );
        assert_eq!(media_bytes_per_sec(Some(f64::NAN), None), None);
        assert_eq!(media_bytes_per_sec(None, Some(128_000.0)), Some(16_000.0));
    }

    #[test]
    fn readjust_retries_bounded_until_success() {
        let mut state = CacheReadjustState::default();
        assert!(!state.due(29.0));
        assert!(state.due(30.0));
        state.record(false);
        assert!(!state.due(30.0));
        assert!(!state.due(59.0));
        assert!(state.due(60.0));
        state.record(true);
        assert!(!state.due(90.0));
        assert!(!state.due(3600.0));

        let mut exhausted = CacheReadjustState::default();
        for elapsed in [30.0, 60.0, 90.0, 120.0, 150.0] {
            assert!(exhausted.due(elapsed), "{elapsed}");
            exhausted.record(false);
        }
        assert!(!exhausted.due(180.0));
        assert!(!exhausted.due(3600.0));
        exhausted.reset();
        assert!(exhausted.due(30.0));
    }

    #[test]
    fn apply_decision_clamps_ram_and_restores_initial_values() {
        let mock = MockMpv::new(&[
            ("cache-on-disk", "yes"),
            ("demuxer-max-bytes", "67108864"),
            ("demuxer-max-back-bytes", "16777216"),
            ("cache-secs", "30"),
        ]);
        let cfg = CacheConfig::default();
        let applied = apply_decision(
            mock.handle(),
            &cfg,
            8192,
            CacheDecision {
                active: true,
                forward_mib: 512,
                back_mib: 256,
                cache_secs: 90,
                bitrate_mbps: 40.0,
            },
        );
        assert!((1..=160).contains(&applied.forward_mib));
        assert!(applied.back_mib <= 80);
        assert_eq!(mock.prop("cache-on-disk").as_deref(), Some("no"));
        assert_eq!(
            mock.prop("demuxer-max-bytes"),
            Some((applied.forward_mib * 1024 * 1024).to_string())
        );

        restore_cache_properties(mock.handle());
        assert_eq!(mock.prop("cache-on-disk").as_deref(), Some("yes"));
        assert_eq!(mock.prop("demuxer-max-bytes").as_deref(), Some("67108864"));
        assert_eq!(mock.prop("cache-secs").as_deref(), Some("30"));
        assert!(mock.handle().overridden_properties().is_empty());
    }
}
