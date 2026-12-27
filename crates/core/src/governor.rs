use crate::config::HardwareTier;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerSource {
    Ac,
    Battery,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GovernorAction {
    None,
    StepDown {
        new_tier: HardwareTier,
        toast: String,
    },
    BatteryMode {
        new_tier: HardwareTier,
        disable_interpolation: bool,
        toast: String,
    },
    AcRestored {
        new_tier: HardwareTier,
        restore_smooth_pans: bool,
        toast: String,
    },
}

#[derive(Debug, Clone)]
pub struct Governor {
    base_tier: HardwareTier,
    workload: HardwareTier,
    battery_limit: HardwareTier,
    battery_ceiling: HardwareTier,
    drop_ceiling: Option<HardwareTier>,
    drop_governor_enabled: bool,
    battery_guard_enabled: bool,
    power_source: PowerSource,
    observed_power: PowerSource,
    file_loaded_at: f64,
    last_seek_at: f64,
    last_sample_drops: Option<u64>,
    prev_delta: u64,
    grace_rebaseline: bool,
    last_step_down_at: Option<f64>,
    headroom: Option<(f64, f64)>,
    paused_headroom: Option<f64>,
    trial_used: bool,
    trial_active: bool,
}

impl Governor {
    pub fn new(
        base_tier: HardwareTier,
        drop_governor_enabled: bool,
        battery_guard_enabled: bool,
    ) -> Self {
        Self {
            base_tier,
            workload: HardwareTier::High,
            battery_limit: HardwareTier::Lite,
            battery_ceiling: HardwareTier::High,
            drop_ceiling: None,
            drop_governor_enabled,
            battery_guard_enabled,
            power_source: PowerSource::Unknown,
            observed_power: PowerSource::Unknown,
            file_loaded_at: 0.0,
            last_seek_at: -10.0,
            last_sample_drops: None,
            prev_delta: 0,
            grace_rebaseline: true,
            last_step_down_at: None,
            headroom: None,
            paused_headroom: None,
            trial_used: false,
            trial_active: false,
        }
    }

    pub fn set_workload(&mut self, limit: Option<HardwareTier>) {
        let tier = limit.unwrap_or(HardwareTier::High);
        if self.workload != tier {
            self.workload = tier;
            self.reset_headroom();
            self.prev_delta = 0;
            self.grace_rebaseline = true;
        }
    }

    pub fn set_battery_limit(&mut self, tier: Option<HardwareTier>) {
        let next = tier.unwrap_or(HardwareTier::Lite);
        if self.battery_limit != next {
            self.battery_limit = next;
            self.prev_delta = 0;
            self.grace_rebaseline = true;
        }
    }

    pub fn current_tier(&self) -> HardwareTier {
        let uncapped = self
            .base_tier
            .min(self.workload)
            .min(self.drop_ceiling.unwrap_or(HardwareTier::High));
        if self.power_source == PowerSource::Battery && self.battery_guard_enabled {
            uncapped.min(self.battery_limit).min(self.battery_ceiling)
        } else {
            uncapped
        }
    }

    pub fn power_source(&self) -> PowerSource {
        self.power_source
    }

    pub fn on_file_loaded(&mut self, now_secs: f64, current_drops: u64) {
        self.file_loaded_at = now_secs;
        self.last_seek_at = -10.0;
        self.last_sample_drops = Some(current_drops);
        self.prev_delta = 0;
        self.drop_ceiling = None;
        self.battery_ceiling = HardwareTier::High;
        self.grace_rebaseline = true;
        self.last_step_down_at = None;
        self.reset_headroom();
        self.trial_used = false;
        self.trial_active = false;
    }

    pub fn on_seek(&mut self, now_secs: f64, current_drops: u64) {
        self.reset_headroom();
        self.last_seek_at = now_secs;
        self.last_sample_drops = Some(current_drops);
        self.prev_delta = 0;
        self.grace_rebaseline = true;
    }

    pub fn on_power_update(
        &mut self,
        new_source: PowerSource,
        smooth_pans_pref: bool,
    ) -> GovernorAction {
        let previous_observation = std::mem::replace(&mut self.observed_power, new_source);
        if new_source == PowerSource::Unknown {
            if previous_observation == PowerSource::Ac {
                self.paused_headroom = self.headroom.take().map(|(first, last)| last - first);
            } else {
                self.reset_headroom();
            }
            return GovernorAction::None;
        }
        if new_source != self.power_source {
            self.reset_headroom();
        }
        if !self.battery_guard_enabled || new_source == self.power_source {
            self.power_source = new_source;
            return GovernorAction::None;
        }
        let prev = self.power_source;
        self.power_source = new_source;

        match (prev, new_source) {
            (_, PowerSource::Battery) => {
                let target = self.current_tier();
                GovernorAction::BatteryMode {
                    new_tier: target,
                    disable_interpolation: true,
                    toast: format!("Neon: Battery mode ({})", tier_label(target)),
                }
            }
            (PowerSource::Battery, PowerSource::Ac) => {
                let target = self.current_tier();
                GovernorAction::AcRestored {
                    new_tier: target,
                    restore_smooth_pans: smooth_pans_pref,
                    toast: format!("Neon: AC power restored ({})", tier_label(target)),
                }
            }
            _ => GovernorAction::None,
        }
    }

    fn reset_headroom(&mut self) {
        self.headroom = None;
        self.paused_headroom = None;
    }

    pub fn can_recover(&self) -> bool {
        self.observed_power == PowerSource::Ac
            && self.power_source == PowerSource::Ac
            && self.drop_ceiling.is_some()
            && !self.trial_used
    }

    pub fn needs_headroom_sample(&self) -> bool {
        self.can_recover() || self.paused_headroom.is_some()
    }

    pub fn record_headroom(&mut self, now: f64, stable: bool) {
        if !stable || !now.is_finite() {
            self.reset_headroom();
            return;
        }
        if !self.can_recover() {
            return;
        }
        let start = if let Some(paused) = self.paused_headroom.take() {
            now - paused
        } else {
            self.headroom
                .filter(|&(_, last)| (0.0..=3.5).contains(&(now - last)))
                .map_or(now, |(first, _)| first)
        };
        self.headroom = Some((start, now));
    }

    pub fn on_paused_seek(&mut self, now: f64) -> bool {
        self.paused_headroom = None;
        let Some((start, last)) = self.headroom.take() else {
            return false;
        };
        if !self.can_recover() || last - start < 90.0 || !(0.0..=3.5).contains(&(now - last)) {
            return false;
        }
        let next = match self.current_tier() {
            HardwareTier::Lite => HardwareTier::Balanced,
            HardwareTier::Balanced => HardwareTier::High,
            HardwareTier::High | HardwareTier::Purist => return false,
        };
        if next > self.base_tier.min(self.workload) {
            return false;
        }
        self.drop_ceiling = Some(next);
        self.trial_used = true;
        self.trial_active = true;
        true
    }

    pub fn on_unobserved_sample(&mut self) {
        self.last_sample_drops = None;
        self.prev_delta = 0;
        self.grace_rebaseline = true;
        self.reset_headroom();
    }

    /// Expected to be called every ~2.0 seconds with current mpv frame-drop-count.
    pub fn on_sample(
        &mut self,
        now_secs: f64,
        paused: bool,
        idle: bool,
        total_drops: u64,
    ) -> GovernorAction {
        if !self.drop_governor_enabled || paused || idle {
            self.prev_delta = 0;
            self.last_sample_drops = Some(total_drops);
            return GovernorAction::None;
        }

        // Ignore transient drops during file startup and immediately after seeks.
        if (now_secs - self.file_loaded_at) < 3.0 || (now_secs - self.last_seek_at) < 1.5 {
            self.last_sample_drops = Some(total_drops);
            self.prev_delta = 0;
            return GovernorAction::None;
        }

        if self.grace_rebaseline {
            self.grace_rebaseline = false;
            self.last_sample_drops = Some(total_drops);
            self.prev_delta = 0;
            return GovernorAction::None;
        }

        if self.last_step_down_at.is_some_and(|t| now_secs - t < 10.0) {
            self.last_sample_drops = Some(total_drops);
            self.prev_delta = 0;
            return GovernorAction::None;
        }

        let delta = match self.last_sample_drops {
            Some(prev) => total_drops.saturating_sub(prev),
            None => 0,
        };
        self.last_sample_drops = Some(total_drops);

        let repeated = self.prev_delta > 0 && delta > 0;
        let window_drops = self.prev_delta.saturating_add(delta);
        self.prev_delta = delta;

        if (self.trial_active && delta > 0) || (repeated && window_drops >= 4) {
            let before = self.current_tier();
            if before <= HardwareTier::Lite {
                return GovernorAction::None;
            }
            if let Some(next_ceiling) = before.step_down() {
                self.trial_active = false;
                self.reset_headroom();
                if self.power_source == PowerSource::Battery && self.battery_guard_enabled {
                    self.battery_ceiling = next_ceiling;
                } else {
                    self.drop_ceiling = Some(next_ceiling);
                }
                self.prev_delta = 0;
                self.last_step_down_at = Some(now_secs);
                let after = self.current_tier();
                if after < before {
                    return GovernorAction::StepDown {
                        new_tier: after,
                        toast: format!(
                            "Neon: switched to {} to prevent frame drops",
                            tier_label(after)
                        ),
                    };
                }
            }
        }

        GovernorAction::None
    }
}

fn tier_label(tier: HardwareTier) -> &'static str {
    match tier {
        HardwareTier::Purist => "Purist",
        HardwareTier::Lite => "Lite",
        HardwareTier::Balanced => "Balanced",
        HardwareTier::High => "High",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_counter_does_not_manufacture_a_drop_burst_when_it_returns() {
        let mut gov = Governor::new(HardwareTier::High, true, true);
        gov.on_file_loaded(0., 0);
        assert_eq!(gov.on_sample(4., false, false, 10), GovernorAction::None);
        gov.on_unobserved_sample();
        assert_eq!(gov.on_sample(8., false, false, 500), GovernorAction::None);
        assert_eq!(gov.on_sample(10., false, false, 501), GovernorAction::None);
        assert_eq!(gov.current_tier(), HardwareTier::High);
    }

    #[test]
    fn a_burst_or_counter_reset_does_not_justify_reduction() {
        let mut gov = Governor::new(HardwareTier::High, true, true);
        gov.on_file_loaded(0., 0);
        for (t, n) in [
            (4., 0),
            (6., 25),
            (8., 25),
            (10., 30),
            (12., 0),
            (14., 5),
            (16., 5),
        ] {
            assert_eq!(gov.on_sample(t, false, false, n), GovernorAction::None);
        }
    }

    #[test]
    fn ignores_warmup_and_seek_grace_windows() {
        let mut gov = Governor::new(HardwareTier::High, true, true);
        gov.on_file_loaded(10.0, 0);

        // Within 3.0s warmup: even 10 drops must not step down.
        assert_eq!(gov.on_sample(12.0, false, false, 10), GovernorAction::None);
        assert_eq!(gov.current_tier(), HardwareTier::High);

        // Seek resets grace window for 1.5s.
        gov.on_seek(20.0, 10);
        assert_eq!(gov.on_sample(21.0, false, false, 18), GovernorAction::None);
        assert_eq!(gov.current_tier(), HardwareTier::High);
    }

    #[test]
    fn steps_down_on_sustained_drops_and_does_not_oscillate_up() {
        let mut gov = Governor::new(HardwareTier::High, true, true);
        gov.on_file_loaded(0.0, 0);

        assert_eq!(gov.on_sample(4.0, false, false, 2), GovernorAction::None);
        assert_eq!(gov.on_sample(6.0, false, false, 4), GovernorAction::None);
        let act = gov.on_sample(8.0, false, false, 6);
        assert!(matches!(
            act,
            GovernorAction::StepDown {
                new_tier: HardwareTier::Balanced,
                ..
            }
        ));

        // Zero drops later must never auto-step back up on the same file.
        for t in [10.0, 12.0, 14.0, 16.0] {
            assert_eq!(gov.on_sample(t, false, false, 6), GovernorAction::None);
            assert_eq!(gov.current_tier(), HardwareTier::Balanced);
        }

        // Next file resets cleanly to base tier.
        gov.on_file_loaded(20.0, 0);
        assert_eq!(gov.current_tier(), HardwareTier::High);
    }

    #[test]
    fn switches_to_lite_on_battery_and_restores_on_ac() {
        let mut gov = Governor::new(HardwareTier::High, true, true);
        let bat = gov.on_power_update(PowerSource::Battery, true);
        assert!(matches!(
            bat,
            GovernorAction::BatteryMode {
                new_tier: HardwareTier::Lite,
                disable_interpolation: true,
                ..
            }
        ));
        assert_eq!(gov.current_tier(), HardwareTier::Lite);

        let ac = gov.on_power_update(PowerSource::Ac, true);
        assert!(matches!(
            ac,
            GovernorAction::AcRestored {
                new_tier: HardwareTier::High,
                restore_smooth_pans: true,
                ..
            }
        ));
    }

    #[test]
    fn ac_return_restores_drop_limited_tier_not_battery_cap() {
        let mut gov = Governor::new(HardwareTier::High, true, true);
        gov.on_file_loaded(0.0, 0);
        assert_eq!(gov.on_sample(4.0, false, false, 2), GovernorAction::None);
        assert_eq!(gov.on_sample(6.0, false, false, 4), GovernorAction::None);
        assert!(matches!(
            gov.on_sample(8.0, false, false, 6),
            GovernorAction::StepDown {
                new_tier: HardwareTier::Balanced,
                ..
            }
        ));
        assert!(matches!(
            gov.on_power_update(PowerSource::Battery, true),
            GovernorAction::BatteryMode {
                new_tier: HardwareTier::Lite,
                ..
            }
        ));
        assert!(matches!(
            gov.on_power_update(PowerSource::Ac, true),
            GovernorAction::AcRestored {
                new_tier: HardwareTier::Balanced,
                ..
            }
        ));
        assert_eq!(gov.current_tier(), HardwareTier::Balanced);
    }

    #[test]
    fn measured_battery_ceiling_has_independent_drop_history() {
        let mut gov = Governor::new(HardwareTier::High, true, true);
        gov.on_file_loaded(0., 0);
        gov.set_battery_limit(Some(HardwareTier::Balanced));
        gov.on_power_update(PowerSource::Battery, true);
        assert_eq!(gov.current_tier(), HardwareTier::Balanced);
        for (t, drops) in [(4., 0), (6., 3), (8., 6)] {
            gov.on_sample(t, false, false, drops);
        }
        assert_eq!(gov.current_tier(), HardwareTier::Lite);
        gov.on_power_update(PowerSource::Ac, true);
        assert_eq!(gov.current_tier(), HardwareTier::High);
        gov.on_power_update(PowerSource::Battery, true);
        assert_eq!(gov.current_tier(), HardwareTier::Lite);
        gov.on_file_loaded(10., 6);
        assert_eq!(gov.current_tier(), HardwareTier::Balanced);
    }

    #[test]
    fn battery_drops_do_not_penalize_an_inactive_ac_tier() {
        let mut gov = Governor::new(HardwareTier::High, true, true);
        gov.on_file_loaded(0.0, 0);
        gov.on_power_update(PowerSource::Battery, true);
        assert_eq!(gov.current_tier(), HardwareTier::Lite);
        assert_eq!(gov.on_sample(4.0, false, false, 2), GovernorAction::None);
        assert_eq!(gov.on_sample(6.0, false, false, 4), GovernorAction::None);
        assert_eq!(gov.on_sample(8.0, false, false, 6), GovernorAction::None);
        assert_eq!(gov.current_tier(), HardwareTier::Lite);
        assert!(matches!(
            gov.on_power_update(PowerSource::Ac, true),
            GovernorAction::AcRestored {
                new_tier: HardwareTier::High,
                ..
            }
        ));
    }

    #[test]
    fn purist_battery_toast_names_purist() {
        let mut gov = Governor::new(HardwareTier::Purist, true, true);
        match gov.on_power_update(PowerSource::Battery, true) {
            GovernorAction::BatteryMode {
                new_tier, toast, ..
            } => {
                assert_eq!(new_tier, HardwareTier::Purist);
                assert_eq!(toast, "Neon: Battery mode (Purist)");
            }
            other => panic!("unexpected action: {other:?}"),
        }
    }

    #[test]
    fn first_sample_after_grace_rebaselines_instead_of_counting_grace_drops() {
        let mut gov = Governor::new(HardwareTier::High, true, true);
        gov.on_file_loaded(0.0, 0);
        assert_eq!(gov.on_sample(2.0, false, false, 10), GovernorAction::None);
        assert_eq!(gov.on_sample(4.0, false, false, 14), GovernorAction::None);
        assert_eq!(gov.current_tier(), HardwareTier::High);
        assert_eq!(gov.on_sample(6.0, false, false, 16), GovernorAction::None);
        assert!(matches!(
            gov.on_sample(8.0, false, false, 18),
            GovernorAction::StepDown {
                new_tier: HardwareTier::Balanced,
                ..
            }
        ));
        gov.on_seek(20.0, 18);
        assert_eq!(gov.on_sample(21.0, false, false, 28), GovernorAction::None);
        assert_eq!(gov.on_sample(23.0, false, false, 32), GovernorAction::None);
        assert_eq!(gov.current_tier(), HardwareTier::Balanced);
    }

    #[test]
    fn step_down_cooldown_blocks_immediate_second_step() {
        let mut gov = Governor::new(HardwareTier::High, true, true);
        gov.on_file_loaded(0.0, 0);
        assert_eq!(gov.on_sample(4.0, false, false, 0), GovernorAction::None);
        assert_eq!(gov.on_sample(6.0, false, false, 2), GovernorAction::None);
        assert!(matches!(
            gov.on_sample(8.0, false, false, 4),
            GovernorAction::StepDown {
                new_tier: HardwareTier::Balanced,
                ..
            }
        ));
        for (t, drops) in [(10.0, 14), (12.0, 24), (14.0, 34), (16.0, 44)] {
            assert_eq!(gov.on_sample(t, false, false, drops), GovernorAction::None);
            assert_eq!(gov.current_tier(), HardwareTier::Balanced);
        }
        assert_eq!(gov.on_sample(18.0, false, false, 46), GovernorAction::None);
        assert!(matches!(
            gov.on_sample(20.0, false, false, 48),
            GovernorAction::StepDown {
                new_tier: HardwareTier::Lite,
                ..
            }
        ));
    }

    #[test]
    fn initial_unknown_is_not_reported_as_ac() {
        assert_eq!(
            Governor::new(HardwareTier::High, true, true).power_source(),
            PowerSource::Unknown
        );
    }
}

#[cfg(test)]
mod recovery_tests {
    use super::*;

    fn stepped_down() -> Governor {
        let mut g = Governor::new(HardwareTier::High, true, true);
        g.on_file_loaded(0., 0);
        g.on_power_update(PowerSource::Ac, false);
        for (t, drops) in [(4., 0), (6., 2), (8., 4)] {
            g.on_sample(t, false, false, drops);
        }
        assert_eq!(g.current_tier(), HardwareTier::Balanced);
        g
    }

    #[test]
    fn isolated_unknown_pauses_ac_headroom_without_counting_uncertain_time() {
        let mut g = stepped_down();
        for t in 10..=60 {
            g.record_headroom(f64::from(t), true);
        }
        g.on_power_update(PowerSource::Unknown, false);
        assert_eq!(g.power_source(), PowerSource::Ac); // maintain the existing playing tier
        assert!(!g.can_recover());
        for t in 61..=70 {
            g.record_headroom(f64::from(t), true);
        }
        assert!(!g.clone().on_paused_seek(71.));
        g.on_power_update(PowerSource::Ac, false);
        assert!(!g.clone().on_paused_seek(71.));
        for t in 71..=109 {
            g.record_headroom(f64::from(t), true);
        }
        assert!(!g.clone().on_paused_seek(110.));
        g.record_headroom(111., true); // 50 before unknown, 40 after
        assert!(g.on_paused_seek(112.));
    }

    #[test]
    fn prolonged_unknown_battery_and_unstable_observations_reset_headroom() {
        for reset in ["unknown", "battery", "unstable", "seek", "missed-sample"] {
            let mut g = stepped_down();
            for t in 10..=90 {
                g.record_headroom(f64::from(t), true);
            }
            g.on_power_update(PowerSource::Unknown, false);
            match reset {
                "unknown" => {
                    g.on_power_update(PowerSource::Unknown, false);
                }
                "battery" => {
                    g.on_power_update(PowerSource::Battery, false);
                }
                "unstable" => g.record_headroom(92., false),
                "seek" => g.on_seek(92., 4),
                "missed-sample" => g.on_unobserved_sample(),
                _ => unreachable!(),
            }
            g.on_power_update(PowerSource::Ac, false);
            for t in 101..=120 {
                g.record_headroom(f64::from(t), true);
            }
            assert!(!g.clone().on_paused_seek(121.), "{reset}");
            for t in 121..=191 {
                g.record_headroom(f64::from(t), true);
            }
            assert!(g.on_paused_seek(192.), "{reset}");
        }
    }

    #[test]
    fn bounded_recovery_needs_continuous_ac_headroom_and_a_boundary() {
        let mut g = Governor::new(HardwareTier::High, true, false);
        g.on_file_loaded(0., 0);
        g.on_power_update(PowerSource::Battery, false);
        assert_eq!(g.current_tier(), HardwareTier::High);
        for (t, drops) in [(4., 0), (6., 2), (8., 4)] {
            g.on_sample(t, false, false, drops);
        }
        assert_eq!(g.current_tier(), HardwareTier::Balanced);
        for t in 10..=101 {
            g.record_headroom(f64::from(t), true);
        }
        assert!(!g.on_paused_seek(102.));
        g.on_power_update(PowerSource::Ac, false);
        for t in 104..=200 {
            g.record_headroom(f64::from(t), t != 160);
        }
        assert!(!g.on_paused_seek(201.));
        for t in 202..=294 {
            g.record_headroom(f64::from(t), true);
        }
        assert_eq!(g.current_tier(), HardwareTier::Balanced);
        assert!(g.on_paused_seek(295.));
        g.on_seek(295., 4);
        assert_eq!(g.current_tier(), HardwareTier::High);
        g.on_sample(297., false, false, 5);
        g.on_sample(299., false, false, 6);
        assert_eq!(g.current_tier(), HardwareTier::Balanced);
        assert!(!g.can_recover());
    }
}
