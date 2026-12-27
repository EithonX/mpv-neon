use crate::MpvHandle;
use neon_core::quality::QualityPlan;
use std::time::{Duration, Instant};

const NAMES: [&str; 3] = ["glsl-shaders", "deband", "linear-downscaling"];
const SSIM: &str = "SSimDownscaler.glsl";

fn value(mpv: &MpvHandle, index: usize) -> Option<String> {
    if index == 0 {
        if mpv
            .get_property_json(NAMES[0])
            .is_some_and(|v| v.as_array().is_some_and(Vec::is_empty))
        {
            return Some(String::new());
        }
        mpv.get_property_string(NAMES[0])
    } else {
        mpv.get_property_flag(NAMES[index])
            .map(|b| if b { "yes".into() } else { "no".into() })
            .or_else(|| {
                mpv.get_property_string(NAMES[index])
                    .filter(|v| matches!(v.as_str(), "yes" | "no"))
            })
    }
}

pub struct Comparison {
    previous: [String; 3],
    bypass: [Option<&'static str>; 3],
    pending: [bool; 3],
    pub held: bool,
    previous_plan: Option<QualityPlan>,
    attempts: u8,
    incomplete: bool,
    retry_at: Instant,
}

pub enum Begin {
    Active(Comparison),
    Refused(&'static str),
    Partial(Comparison),
}

impl Comparison {
    pub fn begin(mpv: &MpvHandle, plan: Option<&QualityPlan>) -> Begin {
        if NAMES[..2].iter().any(|name| !mpv.automatic_allowed(name)) {
            return Begin::Refused("Custom video settings active");
        }
        let [Some(shaders), Some(deband)] = [value(mpv, 0), value(mpv, 1)] else {
            return Begin::Refused("Comparison unavailable: picture state unknown");
        };
        if shaders.is_empty() && deband == "no" {
            return Begin::Refused("No optional picture processing to compare");
        }
        let is_ssim = |path: &str| path.rsplit(['/', '\\']).next() == Some(SSIM);
        let has_ssim = mpv
            .get_property_json(NAMES[0])
            .and_then(|v| {
                v.as_array()
                    .map(|list| list.iter().any(|v| v.as_str().is_some_and(is_ssim)))
            })
            .unwrap_or_else(|| {
                let separator = if cfg!(windows) { ';' } else { ':' };
                shaders.split(separator).any(is_ssim)
            });
        let linear = if has_ssim
            && plan.is_some_and(|p| !p.linear_downscaling && p.shaders.iter().any(|s| is_ssim(s)))
            && mpv.automatic_allowed(NAMES[2])
        {
            let Some(linear) = value(mpv, 2) else {
                return Begin::Refused("Comparison unavailable: picture state unknown");
            };
            Some(linear)
        } else {
            None
        };
        let mut state = Self {
            bypass: [Some(""), Some("no"), linear.as_ref().map(|_| "yes")],
            previous: [shaders, deband, linear.unwrap_or_default()],
            pending: [false; 3],
            held: true,
            previous_plan: plan.cloned(),
            attempts: 0,
            incomplete: false,
            retry_at: Instant::now(),
        };
        for (i, name) in NAMES.iter().enumerate() {
            let Some(bypass) = state.bypass[i] else {
                continue;
            };
            if state.previous[i] == bypass {
                continue;
            }
            if !mpv.automatic_allowed(name) {
                state.held = false;
                return Begin::Partial(state);
            }
            let rc = mpv.set_property_string(name, bypass);
            let observed = value(mpv, i);
            // A successful write with temporarily unavailable readback still
            // needs reconciliation. Do not claim the comparison is active.
            state.pending[i] =
                rc >= 0 && (observed.as_deref() == Some(bypass) || observed.is_none());
            if rc < 0 || observed.as_deref() != Some(bypass) {
                state.held = false;
                return Begin::Partial(state);
            }
        }
        Begin::Active(state)
    }

    pub fn observed(&self, mpv: &MpvHandle) -> Option<bool> {
        let mut unknown = false;
        for (i, target) in self.bypass.iter().enumerate() {
            let Some(target) = target else { continue };
            match value(mpv, i).as_deref() {
                Some(observed) if observed != *target => return Some(false),
                Some(_) => {}
                None => unknown = true,
            }
        }
        (!unknown).then_some(true)
    }

    pub fn release(&mut self) {
        self.held = false;
        self.retry_at = Instant::now();
    }

    pub fn due(&self, now: Instant) -> bool {
        !self.held && now >= self.retry_at
    }

    pub fn restore(
        &mut self,
        mpv: &MpvHandle,
        now: Instant,
        current: Option<&QualityPlan>,
    ) -> bool {
        let changed = current.filter(|plan| self.plan_changed(Some(plan)));
        let target = |i: usize| {
            let Some(plan) = changed else {
                return self.previous[i].clone();
            };
            match i {
                0 => plan.shaders.join(if cfg!(windows) { ";" } else { ":" }),
                1 => if plan.deband { "yes" } else { "no" }.into(),
                _ => if plan.linear_downscaling { "yes" } else { "no" }.into(),
            }
        };
        for i in (0..NAMES.len()).rev() {
            let Some(bypass) = self.bypass[i] else {
                continue;
            };
            if !self.pending[i] {
                continue;
            }
            let Some(observed) = value(mpv, i) else {
                continue;
            };
            if observed != bypass || !mpv.automatic_allowed(NAMES[i]) {
                // An external change supersedes the comparison's temporary value.
                self.pending[i] = false;
                continue;
            }
            let target = target(i);
            if observed == target {
                self.pending[i] = false;
                continue;
            }
            let rc = mpv.set_property_string(NAMES[i], &target);
            let restored = value(mpv, i);
            if rc >= 0 && restored.as_ref() == Some(&target) {
                self.pending[i] = false;
            } else if restored
                .as_deref()
                .is_some_and(|v| v != bypass && v != target)
            {
                self.pending[i] = false;
                self.incomplete = true;
            }
        }
        self.attempts += 1;
        self.retry_at = now + Duration::from_millis(250);
        !self.pending.contains(&true)
    }

    pub fn incomplete(&self) -> bool {
        self.incomplete
    }

    pub fn exhausted(&self) -> bool {
        self.attempts >= 3
    }

    pub fn plan_changed(&self, current: Option<&QualityPlan>) -> bool {
        let Some(before) = self.previous_plan.as_ref() else {
            return current.is_some();
        };
        let Some(now) = current else {
            return false;
        };
        before.shaders != now.shaders
            || before.deband != now.deband
            || before.scale != now.scale
            || before.cscale != now.cscale
            || before.dscale != now.dscale
            || before.linear_downscaling != now.linear_downscaling
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mpv_abi::test_support::MockMpv;
    use neon_core::quality::ContentKind;

    fn ssim_plan() -> QualityPlan {
        QualityPlan {
            content_kind: ContentKind::Cinema,
            effective_bpp: None,
            deband: true,
            shaders: vec!["~~/shaders/SSimDownscaler.glsl".into()],
            scale: "spline36",
            cscale: "spline36",
            dscale: "hermite",
            linear_downscaling: false,
            upscaling: false,
            downscaling: true,
        }
    }

    fn ssim_mock(shader: &str) -> MockMpv {
        let mock = MockMpv::new(&[
            ("glsl-shaders", ""),
            ("deband", "no"),
            ("linear-downscaling", "yes"),
        ]);
        mock.handle().set_automatic("glsl-shaders", shader);
        mock.handle().set_automatic("deband", "yes");
        mock.handle().set_automatic("linear-downscaling", "no");
        mock
    }

    #[test]
    fn no_optional_picture_processing_is_not_an_active_comparison() {
        let mock = MockMpv::new(&[("glsl-shaders", ""), ("deband", "no")]);
        let writes = mock.write_count();
        assert!(matches!(
            Comparison::begin(mock.handle(), None),
            Begin::Refused("No optional picture processing to compare")
        ));
        assert_eq!(mock.write_count(), writes);
    }

    #[test]
    fn ssim_comparison_restores_base_linear_filter_then_original_picture() {
        let mock = ssim_mock("~~/shaders/SSimDownscaler.glsl");
        let Begin::Active(mut comparison) = Comparison::begin(mock.handle(), Some(&ssim_plan()))
        else {
            panic!("comparison not active");
        };
        assert_eq!(mock.prop("glsl-shaders").as_deref(), Some(""));
        assert_eq!(mock.prop("deband").as_deref(), Some("no"));
        assert_eq!(mock.prop("linear-downscaling").as_deref(), Some("yes"));
        assert_eq!(comparison.observed(mock.handle()), Some(true));
        comparison.release();
        assert!(comparison.restore(mock.handle(), Instant::now(), None));
        assert_eq!(
            mock.prop("glsl-shaders").as_deref(),
            Some("~~/shaders/SSimDownscaler.glsl")
        );
        assert_eq!(mock.prop("deband").as_deref(), Some("yes"));
        assert_eq!(mock.prop("linear-downscaling").as_deref(), Some("no"));
    }

    #[test]
    fn revoked_ssim_plan_keeps_base_linear_filter_after_release() {
        let mock = ssim_mock("~~/shaders/SSimDownscaler.glsl");
        let mut plan = ssim_plan();
        let Begin::Active(mut comparison) = Comparison::begin(mock.handle(), Some(&plan)) else {
            panic!("comparison not active");
        };
        plan.shaders.clear();
        plan.linear_downscaling = true;
        plan.deband = false;
        let writes = mock.write_count();
        comparison.release();
        assert!(comparison.restore(mock.handle(), Instant::now(), Some(&plan)));
        assert_eq!(
            mock.write_count(),
            writes,
            "base picture is now the verified target"
        );
        assert_eq!(mock.prop("glsl-shaders").as_deref(), Some(""));
        assert_eq!(mock.prop("linear-downscaling").as_deref(), Some("yes"));
        assert_eq!(mock.prop("deband").as_deref(), Some("no"));
    }

    #[test]
    fn ssim_comparison_respects_explicit_linear_option_and_stale_plan() {
        for (shader, explicit) in [
            ("~~/shaders/SSimDownscaler.glsl", true),
            ("~~/shaders/another.glsl", false),
        ] {
            let mut mock = ssim_mock(shader);
            if explicit {
                mock.mark_local_option("linear-downscaling");
            }
            let Begin::Active(mut comparison) =
                Comparison::begin(mock.handle(), Some(&ssim_plan()))
            else {
                panic!("comparison not active");
            };
            assert_eq!(mock.prop("linear-downscaling").as_deref(), Some("no"));
            assert_eq!(comparison.observed(mock.handle()), Some(true));
            comparison.release();
            assert!(comparison.restore(mock.handle(), Instant::now(), None));
            assert_eq!(mock.prop("linear-downscaling").as_deref(), Some("no"));
            assert_eq!(mock.prop("glsl-shaders").as_deref(), Some(shader));
        }
    }

    #[test]
    fn rejected_linear_change_leaves_comparison_inactive_and_restores_picture() {
        let mut mock = ssim_mock("~~/shaders/SSimDownscaler.glsl");
        mock.fail_property("linear-downscaling", -8);
        let Begin::Partial(mut comparison) = Comparison::begin(mock.handle(), Some(&ssim_plan()))
        else {
            panic!("must not report active after rejected linear write");
        };
        assert!(!comparison.held);
        assert_eq!(comparison.observed(mock.handle()), Some(false));
        assert!(comparison.restore(mock.handle(), Instant::now(), None));
        assert_eq!(mock.prop("linear-downscaling").as_deref(), Some("no"));
        assert_eq!(mock.prop("deband").as_deref(), Some("yes"));
        assert_eq!(
            mock.prop("glsl-shaders").as_deref(),
            Some("~~/shaders/SSimDownscaler.glsl")
        );
    }
}
