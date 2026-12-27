use neon_core::cache::{self, CacheDecision, CacheInput};
use neon_core::config::CacheConfig;

use crate::mpv_abi::MpvHandle;

pub(crate) const CACHE_PROPERTIES: &[&str] = &[
    "cache-on-disk",
    "demuxer-max-bytes",
    "demuxer-max-back-bytes",
    "cache-secs",
];

#[derive(Default)]
pub struct Rebuffer {
    last: Option<f64>,
    severity: u8,
    written: Option<f64>,
    disabled: bool,
}

impl Rebuffer {
    pub fn configure(&mut self, mpv: &MpvHandle, network: bool) {
        *self = Self::default();
        self.disabled = !network
            || mpv.get_property_f64("cache-pause-wait") != Some(1.)
            || ["set-from-commandline", "set-locally"].iter().any(|flag| {
                mpv.get_property_flag(&format!("option-info/cache-pause-wait/{flag}")) == Some(true)
            });
    }

    fn target(&mut self, now: f64, stall: bool, speed: f64, headroom: u64) -> f64 {
        if self.last.is_some_and(|t| now - t >= 90.) {
            self.severity = 0;
            self.last = None;
        }
        if stall && self.last.is_none_or(|t| now - t > 2.) {
            self.severity = (self.severity + 1).min(3);
            self.last = Some(now);
        }
        if self.severity == 0 || !speed.is_finite() || speed <= 0. {
            return 1.;
        }
        (f64::from(self.severity) * 4. * speed)
            .min(0.75 * headroom as f64)
            .clamp(1., 20.)
    }

    pub fn adjust(&mut self, mpv: &MpvHandle, now: f64, stall: bool, headroom: u64) {
        if self.disabled || (!stall && self.last.is_none()) {
            return;
        }
        let speed = mpv.get_property_f64("speed").unwrap_or(1.);
        let wait = self.target(now, stall, speed, headroom);
        let previous = self.written.unwrap_or(1.);
        if !matches_wait(mpv, previous) {
            self.disabled = true;
            self.written = None;
            return;
        }
        if (wait - previous).abs() < 0.001 {
            return;
        }
        if mpv.set_property_string("cache-pause-wait", &format!("{wait:.4}")) == 0
            && matches_wait(mpv, wait)
        {
            self.written = Some(wait);
        } else {
            self.disabled = true;
            if !matches_wait(mpv, previous) {
                self.written = None;
            }
        }
    }

    pub fn finish(&mut self, mpv: &MpvHandle) {
        if let Some(wait) = self.written.take()
            && matches_wait(mpv, wait)
        {
            let _ = mpv.set_property_string("cache-pause-wait", "1");
        }
    }
}

fn matches_wait(mpv: &MpvHandle, wait: f64) -> bool {
    mpv.get_property_f64("cache-pause-wait")
        .is_some_and(|v| (v - wait).abs() < 0.001)
}

#[derive(Default)]
pub struct CacheController {
    target: Option<CacheDecision>,
    healthy: u8,
    high_rate: Option<f64>,
    boost_ticks: u8,
}

impl CacheController {
    pub fn start(&mut self, target: CacheDecision) {
        *self = Self {
            target: target.active.then_some(target),
            ..Self::default()
        };
    }

    pub fn note_stall(&mut self) {
        self.boost_ticks = 9;
    }

    pub fn update(
        &mut self,
        current: &CacheDecision,
        available: Option<u64>,
        rate: Option<f64>,
        speed: f64,
        ram: u64,
    ) -> Option<CacheDecision> {
        let target = self.target.as_mut()?;
        if !current.active {
            return None;
        }
        let rate = rate.filter(|r| r.is_finite() && *r > 0. && *r < 1e9);
        if let (Some(a), Some(b)) = (self.high_rate, rate)
            && let Some(updated) = cache::readjust_upward(target, a.min(b), ram, 0)
        {
            *target = updated;
        }
        self.high_rate = rate;
        let mut next = target.clone();
        self.boost_ticks = self.boost_ticks.saturating_sub(1);
        let speed = if speed.is_finite() {
            speed.clamp(1., 4.)
        } else {
            1.
        };
        let max = cache::ram_ceilings(ram);
        if next.bitrate_mbps > 0. {
            let multiplier = if self.boost_ticks > 0 {
                speed.max(1.5)
            } else {
                speed
            };
            next.forward_mib =
                ((next.forward_mib as f64 * multiplier).ceil() as u64).min(max.max_forward_mib);
            let secs = next.forward_mib as f64 * 8.388608 / next.bitrate_mbps;
            next.cache_secs = (secs.min(next.cache_secs as f64 * multiplier).floor() as u64).max(1);
        }
        budget(&mut next, available);
        let old = current.forward_mib + current.back_mib;
        let total = next.forward_mib + next.back_mib;
        if total > old {
            if available.is_none() || total - old < 8 {
                self.healthy = 0;
                return None;
            }
            self.healthy = self.healthy.saturating_add(1);
            if self.healthy < 3 {
                return None;
            }
            next.forward_mib = next.forward_mib.min(current.forward_mib + 32);
            next.back_mib = next.back_mib.min(current.back_mib + 8);
            budget(&mut next, available);
        } else {
            self.healthy = 0;
            if old - total < 8
                && next.forward_mib.abs_diff(current.forward_mib) < 8
                && next.cache_secs.abs_diff(current.cache_secs) < 3
            {
                return None;
            }
        }
        (next != *current).then_some(next)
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

pub fn compute_target(
    mpv: &MpvHandle,
    cfg: &CacheConfig,
    system_ram_mib: u64,
    is_network: bool,
) -> CacheDecision {
    if [
        "demuxer-max-bytes",
        "demuxer-max-back-bytes",
        "cache-secs",
        "cache-on-disk",
        "cache",
    ]
    .iter()
    .any(|key| {
        if *key == "cache"
            && mpv
                .get_property_string("stream-open-filename")
                .is_some_and(|s| s.starts_with("neonbuf://"))
        {
            return false;
        }
        ["set-from-commandline", "set-locally"]
            .iter()
            .any(|flag| mpv.get_property_flag(&format!("option-info/{key}/{flag}")) == Some(true))
    }) || mpv.get_property_string("cache").as_deref() == Some("no")
    {
        return CacheDecision::inactive();
    }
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

    cache::compute_cache(&CacheInput {
        enabled: cfg.enabled,
        network_only: cfg.network_only,
        is_network,
        is_image,
        is_audio_only: !has_video && has_audio,
        duration_secs,
        file_size_bytes,
        system_ram_mib,
        ram_override_mib: cfg.ram_override_mib,
    })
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

pub fn still_applied(mpv: &MpvHandle, decision: &CacheDecision) -> bool {
    let bytes = |name| {
        mpv.get_property_string(name)
            .and_then(|s| s.parse::<u64>().ok())
    };
    let secs = mpv
        .get_property_string("cache-secs")
        .and_then(|s| s.parse::<f64>().ok());
    decision.active
        && mpv.get_property_string("cache").as_deref() != Some("no")
        && CACHE_PROPERTIES
            .iter()
            .all(|name| mpv.automatic_allowed(name))
        && mpv.get_property_string("cache-on-disk").as_deref() == Some("no")
        && bytes("demuxer-max-bytes") == Some(decision.forward_mib * 1024 * 1024)
        && bytes("demuxer-max-back-bytes") == Some(decision.back_mib * 1024 * 1024)
        && secs.is_some_and(|s| (s - decision.cache_secs as f64).abs() < 0.001)
}

pub fn apply_decision(
    mpv: &MpvHandle,
    cfg: &CacheConfig,
    system_ram_mib: u64,
    mut decision: CacheDecision,
) -> CacheDecision {
    if !decision.active
        || !CACHE_PROPERTIES
            .iter()
            .all(|name| mpv.automatic_allowed(name))
    {
        restore_cache_properties(mpv);
        return CacheDecision::inactive();
    }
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
    for (name, value) in [
        ("cache-on-disk", "no".into()),
        ("demuxer-max-bytes", fwd_bytes.to_string()),
        ("demuxer-max-back-bytes", back_bytes.to_string()),
        ("cache-secs", decision.cache_secs.to_string()),
    ] {
        if !mpv.automatic_allowed(name) || mpv.set_property_string(name, &value) < 0 {
            restore_cache_properties(mpv);
            return CacheDecision::inactive();
        }
    }
    if !still_applied(mpv, &decision) {
        restore_cache_properties(mpv);
        return CacheDecision::inactive();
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
    fn rebuffer_requires_distinct_incidents_and_decays() {
        let mut a = Rebuffer::default();
        for (now, stall, speed, secs, want) in [
            (0., false, 1., 90, 1.),
            (8., true, 1., 30, 4.),
            (9., true, 1., 30, 4.),
            (20., true, 1.25, 30, 10.),
            (35., true, 1., 12, 9.),
            (36., false, 1., 30, 12.),
            (126., false, 2., 30, 1.),
            (130., true, 2., 1, 1.),
        ] {
            assert!((a.target(now, stall, speed, secs) - want).abs() < 1e-6);
        }
    }

    #[test]
    fn rebuffer_ignores_unconfirmed_write_and_disables_adjustment() {
        let mut mock = MockMpv::new(&[("cache-pause-wait", "1")]);
        let mut r = Rebuffer::default();
        r.configure(mock.handle(), true);
        mock.ignore_property(Some("cache-pause-wait"));
        r.adjust(mock.handle(), 1., true, 60);
        assert!(r.disabled);
        assert_eq!(r.written, None);
        assert_eq!(mock.prop("cache-pause-wait").as_deref(), Some("1"));
        let writes = mock.write_count();
        r.adjust(mock.handle(), 20., true, 60);
        r.finish(mock.handle());
        assert_eq!(mock.write_count(), writes);
    }

    #[test]
    fn failed_adjustment_preserves_ownership_of_last_confirmed_wait() {
        let mut mock = MockMpv::new(&[("cache-pause-wait", "1")]);
        let mut r = Rebuffer::default();
        r.configure(mock.handle(), true);
        r.adjust(mock.handle(), 1., true, 60);
        assert_eq!(r.written, Some(4.));
        mock.ignore_property(Some("cache-pause-wait"));
        r.adjust(mock.handle(), 20., true, 60);
        assert!(r.disabled);
        assert_eq!(r.written, Some(4.));
        mock.ignore_property(None);
        r.finish(mock.handle());
        assert_eq!(mock.prop("cache-pause-wait").as_deref(), Some("1"));
    }

    #[test]
    fn manual_wait_change_revokes_ownership_even_if_target_is_unchanged() {
        let mut mock = MockMpv::new(&[("cache-pause-wait", "1")]);
        let mut r = Rebuffer::default();
        r.configure(mock.handle(), true);
        r.adjust(mock.handle(), 1., true, 60);
        mock.set_prop("cache-pause-wait", "8");
        r.adjust(mock.handle(), 2., false, 60);
        assert!(r.disabled);
        assert_eq!(r.written, None);
        r.finish(mock.handle());
        assert_eq!(mock.prop("cache-pause-wait").as_deref(), Some("8"));
    }

    #[test]
    fn pressure_shrinks_immediately_and_releases_slowly() {
        let mut c = CacheController::default();
        let target = CacheDecision {
            active: true,
            forward_mib: 160,
            back_mib: 53,
            cache_secs: 20,
            bitrate_mbps: 65.,
        };
        c.start(target.clone());
        let low = c.update(&target, Some(400), None, 1., 8192).unwrap();
        assert_eq!((low.forward_mib, low.back_mib), (64, 16));
        for mem in [Some(3000), None, Some(3000), Some(3000)] {
            assert!(c.update(&low, mem, None, 1., 8192).is_none());
        }
        let grown = c.update(&low, Some(3000), None, 1., 8192).unwrap();
        assert_eq!((grown.forward_mib, grown.back_mib), (96, 24));
        assert!(grown.cache_secs > low.cache_secs);
        c.start(CacheDecision::inactive());
        assert!(c.update(&grown, Some(100), None, 2., 8192).is_none());
    }

    #[test]
    fn unknown_memory_never_promotes_cache_until_sustained_valid_headroom() {
        let mut controller = CacheController::default();
        let target = CacheDecision {
            active: true,
            forward_mib: 96,
            back_mib: 32,
            cache_secs: 90,
            bitrate_mbps: 8.,
        };
        controller.start(target.clone());
        for _ in 0..20 {
            assert!(
                controller
                    .update(&target, None, Some(1e7), 2., 8192)
                    .is_none()
            );
        }
        for _ in 0..2 {
            assert!(
                controller
                    .update(&target, Some(3000), Some(1e7), 2., 8192)
                    .is_none()
            );
        }
        assert!(
            controller
                .update(&target, Some(3000), Some(1e7), 2., 8192)
                .is_some()
        );
    }

    #[test]
    fn demand_and_stall_grow_forward_only_under_ceiling() {
        for speed in [1., 2.] {
            let mut c = CacheController::default();
            let target = CacheDecision {
                active: true,
                forward_mib: 96,
                back_mib: 32,
                cache_secs: 90,
                bitrate_mbps: 8.,
            };
            c.start(target.clone());
            if speed == 1. {
                c.note_stall();
            }
            let mut current = target;
            for _ in 0..8 {
                if let Some(next) = c.update(&current, Some(3000), None, speed, 8192) {
                    assert!(next.forward_mib <= 160);
                    current = next;
                }
            }
            assert_eq!(current.forward_mib, if speed == 1. { 144 } else { 160 });
            assert_eq!(current.back_mib, 32);
        }
    }

    #[test]
    fn a_single_rate_spike_cannot_inflate_cache() {
        let mut c = CacheController::default();
        let d = CacheDecision {
            active: true,
            forward_mib: 32,
            back_mib: 16,
            cache_secs: 180,
            bitrate_mbps: 1.,
        };
        c.start(d.clone());
        for rate in [1e7, 1e5, 1e5, 1e5] {
            assert!(c.update(&d, Some(5000), Some(rate), 1., 8192).is_none());
        }
        for _ in 0..3 {
            c.update(&d, Some(5000), Some(1e7), 1., 8192);
        }
        assert!(c.update(&d, Some(5000), Some(1e7), 1., 8192).is_some());
    }

    fn baseline() -> MockMpv {
        MockMpv::new(&[
            ("cache-on-disk", "yes"),
            ("demuxer-max-bytes", "67108864"),
            ("demuxer-max-back-bytes", "16777216"),
            ("cache-secs", "30"),
        ])
    }

    fn decision() -> CacheDecision {
        CacheDecision {
            active: true,
            forward_mib: 128,
            back_mib: 32,
            cache_secs: 60,
            bitrate_mbps: 16.,
        }
    }

    #[test]
    fn cache_reports_inactive_and_restores_on_rejected_group_write() {
        let mut mock = baseline();
        mock.fail_property("demuxer-max-back-bytes", -8);
        let applied = apply_decision(mock.handle(), &CacheConfig::default(), 8192, decision());
        assert!(!applied.active, "requested budget was reported as applied");
        assert_eq!(mock.prop("cache-on-disk").as_deref(), Some("yes"));
        assert_eq!(mock.prop("demuxer-max-bytes").as_deref(), Some("67108864"));
        assert_eq!(
            mock.prop("demuxer-max-back-bytes").as_deref(),
            Some("16777216")
        );
    }

    #[test]
    fn cache_rejects_successful_but_ignored_write() {
        let mut mock = baseline();
        mock.ignore_property(Some("cache-secs"));
        let applied = apply_decision(mock.handle(), &CacheConfig::default(), 8192, decision());
        assert!(!applied.active);
        assert_eq!(mock.prop("cache-on-disk").as_deref(), Some("yes"));
        assert_eq!(mock.prop("cache-secs").as_deref(), Some("30"));
    }

    #[test]
    fn cache_releases_all_other_owned_properties_after_manual_edit() {
        let mut mock = baseline();
        let cfg = CacheConfig::default();
        let applied = apply_decision(mock.handle(), &cfg, 8192, decision());
        assert!(applied.active);
        assert!(still_applied(mock.handle(), &applied));
        mock.set_prop("demuxer-max-bytes", "8388608");
        assert!(!still_applied(mock.handle(), &applied));
        let next = apply_decision(mock.handle(), &cfg, 8192, decision());
        assert!(!next.active);
        assert_eq!(mock.prop("demuxer-max-bytes").as_deref(), Some("8388608"));
        assert_eq!(
            mock.prop("demuxer-max-back-bytes").as_deref(),
            Some("16777216")
        );
        assert_eq!(mock.prop("cache-on-disk").as_deref(), Some("yes"));
        assert_eq!(mock.prop("cache-secs").as_deref(), Some("30"));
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
