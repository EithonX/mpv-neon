use std::collections::HashSet;

use neon_core::skip::{SkipInterval, active_skip_at};

use crate::mpv_abi::MpvHandle;
use crate::state::{SkipTelemetry, publish};

#[derive(Debug, PartialEq)]
pub enum SkipAction {
    None,
    Seek { label: String, end_secs: f64 },
    Show { label: String, end_secs: f64 },
    Hide,
}

#[derive(Default)]
pub struct SkipState {
    intervals: Vec<SkipInterval>,
    scene: Option<f64>,
    local_count: usize,
    undo: Option<(std::time::Instant, f64)>,
    last_key: Option<String>,
    auto_skipped_keys: HashSet<String>,
}

impl SkipState {
    pub fn reset_for_file(&mut self) {
        self.undo = None;
        self.intervals.clear();
        self.scene = None;
        self.local_count = 0;
        self.last_key = None;
        self.auto_skipped_keys.clear();
    }

    pub fn reset_after_file(&mut self) {
        self.undo = None;
        self.intervals.clear();
        self.scene = None;
        self.local_count = 0;
        self.last_key = None;
    }

    pub fn set_intervals(&mut self, intervals: Vec<SkipInterval>) {
        self.local_count = intervals.len();
        self.intervals = intervals;
    }

    pub fn load_chapters(&mut self, chapters: &[neon_core::skip::Chapter], duration: f64) {
        self.set_intervals(neon_core::skip::detect_chapter_skips(chapters, duration));
        self.scene = neon_core::skip::post_credits_scene(chapters, duration);
    }

    pub fn missing_theme(&self) -> bool {
        ["Skip Opening", "Skip Ending"]
            .iter()
            .any(|label| !self.intervals.iter().any(|s| s.label == *label))
    }

    pub fn merge(
        &mut self,
        items: Vec<SkipInterval>,
        duration: f64,
        chapters: &[neon_core::skip::Chapter],
    ) -> bool {
        if !duration.is_finite() || duration <= 0. {
            return false;
        }
        let previous_count = self.intervals.len();
        for x in items {
            let limits = match x.label.as_str() {
                "Skip Opening" if x.start_secs < duration / 3. => 15.0..=150.,
                "Skip Ending" if x.start_secs > duration * 0.66 => 15.0..=150.,
                "Skip Recap" if x.start_secs < duration / 3. => 8.0..=180.,
                _ => continue,
            };
            if !x.start_secs.is_finite()
                || !x.end_secs.is_finite()
                || x.start_secs < 0.
                || x.end_secs >= duration
                || !limits.contains(&(x.end_secs - x.start_secs))
            {
                continue;
            }
            if self.intervals.iter().any(|s| {
                s.label == x.label || s.start_secs < x.end_secs && s.end_secs > x.start_secs
            }) {
                continue;
            }
            if chapters.iter().any(|c| {
                c.start_secs >= x.start_secs
                    && c.start_secs < x.end_secs
                    && !c.title.trim().is_empty()
            }) {
                continue;
            }
            self.intervals.push(x);
        }
        self.intervals.len() > previous_count
    }

    pub fn replace_remote(
        &mut self,
        items: Vec<SkipInterval>,
        duration: f64,
        chapters: &[neon_core::skip::Chapter],
    ) -> bool {
        let mut candidate = Self::default();
        candidate.load_chapters(chapters, duration);
        if !candidate.merge(items, duration, chapters) {
            return false;
        }
        self.intervals = candidate.intervals;
        self.local_count = candidate.local_count;
        self.scene = candidate.scene;
        true
    }

    fn hide(&mut self, mpv: &MpvHandle) {
        if self.last_key.take().is_some() {
            publish(
                mpv,
                "user-data/neon/skip",
                &SkipTelemetry {
                    active: false,
                    label: String::new(),
                    end_time: 0.,
                },
            );
        }
    }

    fn show(&mut self, mpv: &MpvHandle, label: String, end_secs: f64) {
        publish(
            mpv,
            "user-data/neon/skip",
            &SkipTelemetry {
                active: true,
                label,
                end_time: end_secs,
            },
        );
    }

    pub fn accept(&mut self, mpv: &MpvHandle) {
        if let Some(pos) = mpv.get_property_f64("time-pos") {
            self.accept_at(mpv, pos);
        }
    }

    fn accept_at(&mut self, mpv: &MpvHandle, pos: f64) {
        if let Some(interval) = self.active_at(pos) {
            let key = format!("{}:{:.1}", interval.label, interval.end_secs);
            if self.jump(mpv, pos, interval.end_secs) {
                self.auto_skipped_keys.insert(key);
                self.hide(mpv);
            } else {
                mpv.show_text("Skip unavailable on this source", 1500);
            }
        }
    }

    fn jump(&mut self, mpv: &MpvHandle, pos: f64, end: f64) -> bool {
        if mpv.command(&["seek", &format!("{end:.3}"), "absolute+exact"]) >= 0 {
            self.undo = Some((std::time::Instant::now(), pos));
            mpv.show_text("Skipped   Ctrl+Z to undo", 1700);
            true
        } else {
            false
        }
    }

    pub fn undo(&mut self, mpv: &MpvHandle) {
        if let Some((when, pos)) = self.undo {
            if when.elapsed().as_secs_f64() > 5.
                || mpv.command(&["seek", &format!("{pos:.3}"), "absolute+exact"]) >= 0
            {
                self.undo = None;
            } else {
                mpv.show_text("Undo seek unavailable", 1500);
            }
        }
    }

    pub fn active_at(&self, pos: f64) -> Option<SkipInterval> {
        active_skip_at(&self.intervals, pos).cloned()
    }

    pub fn poll(&mut self, pos: f64, auto_skip: bool) -> SkipAction {
        if let Some(interval) = self.active_at(pos) {
            let key = format!("{}:{:.1}", interval.label, interval.end_secs);
            if auto_skip
                && self
                    .intervals
                    .iter()
                    .take(self.local_count)
                    .any(|item| *item == interval)
            {
                if self.auto_skipped_keys.insert(key) {
                    return SkipAction::Seek {
                        label: interval.label,
                        end_secs: interval.end_secs,
                    };
                }
                return SkipAction::None;
            }
            if self.last_key.as_deref() != Some(key.as_str()) {
                self.last_key = Some(key);
                let scene =
                    interval.label == "Skip Ending" && self.scene == Some(interval.end_secs);
                return SkipAction::Show {
                    label: if scene {
                        "Skip to post-credits scene".to_owned()
                    } else {
                        interval.label
                    },
                    end_secs: interval.end_secs,
                };
            }
            SkipAction::None
        } else if self.last_key.take().is_some() {
            SkipAction::Hide
        } else {
            SkipAction::None
        }
    }

    pub fn check(&mut self, mpv: &MpvHandle, enabled: bool, auto_skip: bool) {
        if !enabled || self.intervals.is_empty() {
            self.hide(mpv);
            return;
        }
        let Some(pos) = mpv
            .get_property_f64("time-pos")
            .filter(|v| v.is_finite() && *v >= 0.)
        else {
            return;
        };
        let auto_skip = auto_skip && mpv.get_property_flag("seekable") == Some(true);
        match self.poll(pos, auto_skip) {
            SkipAction::Seek { label, end_secs } => {
                if self.jump(mpv, pos, end_secs) {
                    self.hide(mpv);
                } else {
                    self.last_key = Some(format!("{label}:{end_secs:.1}"));
                    self.show(mpv, label, end_secs);
                    mpv.show_text("Automatic skip unavailable", 1500);
                }
            }
            SkipAction::Show { label, end_secs } => self.show(mpv, label, end_secs),
            SkipAction::Hide => publish(
                mpv,
                "user-data/neon/skip",
                &SkipTelemetry {
                    active: false,
                    label: String::new(),
                    end_time: 0.,
                },
            ),
            SkipAction::None => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manual_lookup_accepts_current_opening_and_preserves_existing_on_failure() {
        let mut s = SkipState::default();
        let interval = SkipInterval {
            label: "Skip Opening".into(),
            start_secs: 10.,
            end_secs: 90.,
        };
        assert!(s.replace_remote(vec![interval.clone()], 1440., &[]));
        assert_eq!(s.active_at(40.), Some(interval.clone()));
        assert!(!s.replace_remote(vec![], 1440., &[]));
        assert_eq!(s.active_at(40.), Some(interval));
    }

    #[test]
    fn community_recap_is_available_after_seeking_back_and_never_auto_skips() {
        let mut s = SkipState::default();
        let recap = SkipInterval {
            label: "Skip Recap".into(),
            start_secs: 0.,
            end_secs: 45.,
        };
        assert!(s.merge(vec![recap.clone()], 1440., &[]));
        assert_eq!(s.poll(100., true), SkipAction::None);
        assert_eq!(
            s.poll(10., true),
            SkipAction::Show {
                label: recap.label,
                end_secs: recap.end_secs,
            }
        );
    }

    #[test]
    fn chapter_skips_preserve_intro_and_post_ending_scene() {
        let chapters = [
            (0., "Intro"),
            (177.010, "OP"),
            (266.933, "Part A"),
            (784.867, "Part B"),
            (1339.880, "ED"),
            (1429.845, "Part C"),
            (1449.907, "Preview"),
        ]
        .map(|(start_secs, title)| neon_core::skip::Chapter {
            start_secs,
            title: title.into(),
        });
        let mut s = SkipState::default();
        s.load_chapters(&chapters, 1460.);
        assert_eq!(s.poll(100., false), SkipAction::None);
        for (pos, end) in [(180., 266.933), (1350., 1429.845)] {
            assert!(matches!(s.poll(pos,false),SkipAction::Show{end_secs,..} if end_secs==end));
            assert_eq!(s.active_at(pos).unwrap().end_secs, end);
            assert_eq!(s.poll(pos + 1., false), SkipAction::None);
            assert_eq!(s.poll(end, false), SkipAction::Hide);
            assert!(s.active_at(end).is_none());
        }
        assert_eq!(s.poll(1435., true), SkipAction::None);
    }

    fn state() -> SkipState {
        let mut s = SkipState::default();
        s.set_intervals(vec![SkipInterval {
            label: "Opening".to_string(),
            start_secs: 10.0,
            end_secs: 100.0,
        }]);
        s
    }

    #[test]
    fn community_is_manual_and_post_credit_hints_require_a_matching_boundary() {
        let mut s = SkipState::default();
        let ending = SkipInterval {
            label: "Skip Ending".into(),
            start_secs: 1200.,
            end_secs: 1290.,
        };
        s.merge(vec![ending.clone()], 1320., &[]);
        assert!(matches!(s.poll(1210.,true),SkipAction::Show{label,..} if label=="Skip Ending"));
        s.reset_for_file();
        s.set_intervals(vec![ending]);
        s.scene = Some(1290.);
        assert!(
            matches!(s.poll(1210.,false),SkipAction::Show{label,..} if label=="Skip to post-credits scene")
        );
    }

    #[test]
    fn manual_poll_shows_once_then_hides_on_exit() {
        let mut s = state();
        assert_eq!(s.poll(5.0, false), SkipAction::None);
        assert!(matches!(s.poll(50.0, false), SkipAction::Show { .. }));
        assert_eq!(s.poll(60.0, false), SkipAction::None);
        assert_eq!(s.poll(150.0, false), SkipAction::Hide);
        assert_eq!(s.poll(160.0, false), SkipAction::None);
    }

    #[test]
    fn auto_poll_seeks_once_per_interval() {
        let mut s = state();
        assert!(matches!(s.poll(50.0, true), SkipAction::Seek { .. }));
        assert_eq!(s.poll(50.0, true), SkipAction::None);
        s.reset_for_file();
        s.set_intervals(vec![SkipInterval {
            label: "Opening".to_string(),
            start_secs: 10.0,
            end_secs: 100.0,
        }]);
        assert!(matches!(s.poll(50.0, true), SkipAction::Seek { .. }));
    }

    #[test]
    fn manual_skip_click_marks_interval_so_seeking_back_never_auto_skips() {
        let mock = crate::mpv_abi::test_support::MockMpv::new(&[]);
        let mut s = state();
        s.accept_at(mock.handle(), 50.0);
        assert_eq!(s.poll(50.0, true), SkipAction::None);
    }

    #[test]
    fn reset_after_file_keeps_auto_skipped_keys() {
        let mut s = state();
        assert!(matches!(s.poll(50.0, true), SkipAction::Seek { .. }));
        s.reset_after_file();
        s.set_intervals(vec![SkipInterval {
            label: "Opening".to_string(),
            start_secs: 10.0,
            end_secs: 100.0,
        }]);
        assert_eq!(s.poll(50.0, true), SkipAction::None);
    }
}
