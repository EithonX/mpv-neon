use crate::MpvHandle;
use neon_core::quality::QualityPlan;
use std::time::{Duration, Instant};

const NAMES: [&str; 2] = ["glsl-shaders", "deband"];
const BYPASS: [&str; 2] = ["", "no"];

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
        mpv.get_property_flag(NAMES[1])
            .map(|b| if b { "yes".into() } else { "no".into() })
            .or_else(|| {
                mpv.get_property_string(NAMES[1])
                    .filter(|v| matches!(v.as_str(), "yes" | "no"))
            })
    }
}

pub struct Comparison {
    previous: [String; 2],
    pending: [bool; 2],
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
        if NAMES.iter().any(|name| !mpv.automatic_allowed(name)) {
            return Begin::Refused("Custom video settings active");
        }
        let [Some(shaders), Some(deband)] = [value(mpv, 0), value(mpv, 1)] else {
            return Begin::Refused("Comparison unavailable: picture state unknown");
        };
        let mut state = Self {
            previous: [shaders, deband],
            pending: [false; 2],
            held: true,
            previous_plan: plan.cloned(),
            attempts: 0,
            incomplete: false,
            retry_at: Instant::now(),
        };
        for (i, name) in NAMES.iter().enumerate() {
            if state.previous[i] == BYPASS[i] {
                continue;
            }
            if !mpv.automatic_allowed(name) {
                state.held = false;
                return Begin::Partial(state);
            }
            let rc = mpv.set_property_string(name, BYPASS[i]);
            let observed = value(mpv, i);
            // A successful write with temporarily unavailable readback still
            // needs reconciliation. Do not claim the comparison is active.
            state.pending[i] =
                rc >= 0 && (observed.as_deref() == Some(BYPASS[i]) || observed.is_none());
            if rc < 0 || observed.as_deref() != Some(BYPASS[i]) {
                state.held = false;
                return Begin::Partial(state);
            }
        }
        Begin::Active(state)
    }

    pub fn observed(&self, mpv: &MpvHandle) -> Option<bool> {
        let observed = [value(mpv, 0), value(mpv, 1)];
        if observed
            .iter()
            .enumerate()
            .any(|(i, v)| v.as_deref().is_some_and(|v| v != BYPASS[i]))
        {
            Some(false)
        } else if observed.iter().all(Option::is_some) {
            Some(true)
        } else {
            None
        }
    }

    pub fn release(&mut self) {
        self.held = false;
        self.retry_at = Instant::now();
    }

    pub fn due(&self, now: Instant) -> bool {
        !self.held && now >= self.retry_at
    }

    pub fn restore(&mut self, mpv: &MpvHandle, now: Instant) -> bool {
        for i in (0..NAMES.len()).rev() {
            if !self.pending[i] {
                continue;
            }
            let Some(observed) = value(mpv, i) else {
                continue;
            };
            if observed != BYPASS[i] || !mpv.automatic_allowed(NAMES[i]) {
                // An external change supersedes the comparison's temporary value.
                self.pending[i] = false;
                continue;
            }
            let rc = mpv.set_property_string(NAMES[i], &self.previous[i]);
            let restored = value(mpv, i);
            if rc >= 0 && restored.as_ref() == Some(&self.previous[i]) {
                self.pending[i] = false;
            } else if restored
                .as_deref()
                .is_some_and(|v| v != BYPASS[i] && v != self.previous[i])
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
