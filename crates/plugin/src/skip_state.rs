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
    last_key: Option<String>,
    auto_skipped_keys: HashSet<String>,
}

impl SkipState {
    pub fn reset_for_file(&mut self) {
        self.intervals.clear();
        self.last_key = None;
        self.auto_skipped_keys.clear();
    }

    pub fn reset_after_file(&mut self) {
        self.intervals.clear();
        self.last_key = None;
    }

    pub fn set_intervals(&mut self, intervals: Vec<SkipInterval>) {
        self.intervals = intervals;
    }

    pub fn adopt_if_empty(&mut self, intervals: Vec<SkipInterval>) {
        if self.intervals.is_empty() {
            self.intervals = intervals;
        }
    }

    pub fn is_empty(&self) -> bool {
        self.intervals.is_empty()
    }

    pub fn active_at(&self, pos: f64) -> Option<SkipInterval> {
        active_skip_at(&self.intervals, pos).cloned()
    }

    pub fn poll(&mut self, pos: f64, auto_skip: bool) -> SkipAction {
        if let Some(interval) = self.active_at(pos) {
            let key = format!("{}:{:.1}", interval.label, interval.end_secs);
            if auto_skip {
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
                return SkipAction::Show {
                    label: interval.label,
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
            return;
        }
        let pos = mpv.get_property_f64("time-pos").unwrap_or(0.0);
        match self.poll(pos, auto_skip) {
            SkipAction::Seek { label, end_secs } => {
                let _ = mpv.command(&["seek", &format!("{end_secs:.3}"), "absolute+exact"]);
                mpv.show_text(&format!("Skipped: {label}"), 1400);
            }
            SkipAction::Show { label, end_secs } => publish(
                mpv,
                "user-data/neon/skip",
                &SkipTelemetry {
                    active: true,
                    label,
                    end_time: end_secs,
                },
            ),
            SkipAction::Hide => publish(
                mpv,
                "user-data/neon/skip",
                &SkipTelemetry {
                    active: false,
                    label: String::new(),
                    end_time: 0.0,
                },
            ),
            SkipAction::None => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
