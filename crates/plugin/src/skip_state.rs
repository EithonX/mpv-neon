use std::collections::HashSet;

use neon_core::skip::{Chapter, SkipInterval, active_skip_at, valid_chapter_timeline};
use serde::Serialize;

use crate::mpv_abi::MpvHandle;
use crate::state::{SkipTelemetry, publish};

#[derive(Debug, PartialEq)]
pub enum SkipAction {
    None,
    Seek {
        label: String,
        end_secs: f64,
        token: String,
    },
    Show {
        label: String,
        end_secs: f64,
        token: String,
    },
    Hide,
}

const MAX_CATALOG_ITEMS: usize = 128;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum ChapterSource {
    #[default]
    Unavailable,
    Empty,
    Available,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SegmentSource {
    Chapter,
    AniSkip,
    SkipDb,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
struct Segment {
    #[serde(flatten)]
    interval: SkipInterval,
    source: SegmentSource,
    confidence: Option<f64>,
    skip_allowed: bool,
}

fn segment_token(interval: &SkipInterval) -> String {
    format!(
        "{}:{:.3}:{:.3}",
        interval.label, interval.start_secs, interval.end_secs
    )
}

impl Segment {
    fn new(
        interval: SkipInterval,
        source: SegmentSource,
        confidence: Option<f64>,
        duration: f64,
    ) -> Self {
        let skip_allowed = interval.end_secs + 1. < duration;
        Self {
            interval,
            source,
            confidence,
            skip_allowed,
        }
    }
}

#[derive(Serialize)]
struct SegmentCatalog<'a> {
    generation: u64,
    revision: u64,
    chapters: ChapterSource,
    total: usize,
    items: Vec<&'a Segment>,
}

struct SkipUndo {
    created: std::time::Instant,
    from: f64,
    target: f64,
    confirmed: bool,
}

#[derive(Default)]
pub struct SkipState {
    segments: Vec<Segment>,
    scene: Option<f64>,
    revision: u64,
    generation: u64,
    chapters: ChapterSource,
    remote_duration: Option<f64>,
    undo: Option<SkipUndo>,
    last_key: Option<String>,
    auto_skipped_keys: HashSet<String>,
    failed_auto_keys: HashSet<String>,
    awaiting_restart: bool,
    navigation_pending: bool,
    navigation_anchor: Option<f64>,
    automatic_target: Option<f64>,
    restore_target: Option<(f64, std::time::Instant)>,
}

impl SkipState {
    pub fn reset_for_file(
        &mut self,
        verified_reload: bool,
        generation: u64,
        resume_target: Option<f64>,
    ) {
        self.undo = None;
        self.segments.clear();
        self.scene = None;
        self.revision = 0;
        self.generation = generation;
        self.chapters = ChapterSource::Unavailable;
        self.remote_duration = None;
        self.last_key = None;
        self.awaiting_restart = true;
        self.navigation_pending = verified_reload;
        self.navigation_anchor = resume_target;
        self.automatic_target = None;
        self.restore_target = resume_target.map(|target| (target, std::time::Instant::now()));
        if !verified_reload {
            self.auto_skipped_keys.clear();
            self.failed_auto_keys.clear();
        }
    }

    pub fn reset_after_file(&mut self) {
        self.undo = None;
        self.segments.clear();
        self.scene = None;
        self.revision = 0;
        self.chapters = ChapterSource::Unavailable;
        self.remote_duration = None;
        self.last_key = None;
        self.awaiting_restart = false;
        self.navigation_pending = false;
        self.navigation_anchor = None;
        self.automatic_target = None;
        self.restore_target = None;
    }

    pub fn on_seek(&mut self) {
        if self.undo.as_ref().is_some_and(|undo| undo.confirmed) {
            self.undo = None;
        }
        self.awaiting_restart = true;
        self.navigation_pending = true;
    }

    pub fn on_playback_restart(&mut self, mpv: &MpvHandle) {
        if !self.awaiting_restart {
            return;
        }
        let Some(pos) = mpv
            .get_property_f64("time-pos")
            .filter(|p| p.is_finite() && *p >= 0.)
        else {
            return;
        };
        if let Some(undo) = self.undo.as_mut()
            && !undo.confirmed
        {
            if (undo.target - pos).abs() <= 0.25 {
                undo.confirmed = true;
                undo.created = std::time::Instant::now();
                let shown_by_ui = mpv.get_property_flag("user-data/neon/skip-notice-ui-ready")
                    == Some(true)
                    && mpv.command(&[
                        "script-message-to",
                        "neon_ui",
                        "neon-skip-confirmed",
                        &self.generation.to_string(),
                        &pos.to_string(),
                    ]) >= 0;
                if !shown_by_ui {
                    mpv.show_text("Skipped", 1700);
                }
            } else {
                self.undo = None;
                mpv.show_text("Skip seek could not be verified", 1500);
            }
        }
        if let Some((target, _)) = self.restore_target {
            if (target - pos).abs() <= 0.25 {
                self.restore_target = None;
                self.navigation_anchor = Some(pos);
            }
        } else if self.navigation_pending {
            let automatic = self
                .automatic_target
                .take()
                .is_some_and(|target| (target - pos).abs() <= 0.25);
            self.navigation_anchor = (!automatic).then_some(pos);
        }
        self.awaiting_restart = false;
        self.navigation_pending = false;
    }

    #[cfg(test)]
    pub fn set_intervals(&mut self, intervals: Vec<SkipInterval>) {
        self.segments = intervals
            .into_iter()
            .map(|interval| Segment::new(interval, SegmentSource::Chapter, None, f64::INFINITY))
            .collect();
        self.chapters = ChapterSource::Available;
        self.remote_duration = None;
        self.revision = self.revision.saturating_add(1);
    }

    fn chapter_catalog(chapters: Option<&[Chapter]>, duration: f64) -> Self {
        let mut state = Self::default();
        if let Some(chapters) =
            chapters.filter(|chapters| valid_chapter_timeline(chapters, duration))
        {
            state.segments = neon_core::skip::detect_chapter_skips(chapters, duration)
                .into_iter()
                .map(|interval| Segment::new(interval, SegmentSource::Chapter, None, duration))
                .collect();
            state.scene = neon_core::skip::post_credits_scene(chapters, duration);
            state.chapters = if chapters.is_empty() {
                ChapterSource::Empty
            } else {
                ChapterSource::Available
            };
        }
        state
    }

    fn update_catalog(&mut self, candidate: Self) -> bool {
        if self.segments == candidate.segments
            && self.chapters == candidate.chapters
            && self.scene == candidate.scene
            && self.remote_duration == candidate.remote_duration
        {
            return false;
        }
        self.segments = candidate.segments;
        self.chapters = candidate.chapters;
        self.scene = candidate.scene;
        self.remote_duration = candidate.remote_duration;
        self.revision = self.revision.saturating_add(1);
        true
    }

    pub fn refresh_chapters(&mut self, chapters: Option<&[Chapter]>, duration: f64) -> bool {
        let mut candidate = Self::chapter_catalog(chapters, duration);
        if self
            .remote_duration
            .is_some_and(|old| (old - duration).abs() <= 1.)
            && let Some(chapters) = chapters
            && candidate.chapters != ChapterSource::Unavailable
        {
            let remotes = self
                .segments
                .iter()
                .filter(|s| s.source != SegmentSource::Chapter)
                .cloned();
            candidate.merge_candidates(remotes, duration, chapters);
            if candidate.remote_duration.is_some() {
                candidate.remote_duration = self.remote_duration;
            }
        }
        self.update_catalog(candidate)
    }

    pub fn community_summary(&self) -> Option<(SegmentSource, usize)> {
        let source = self
            .segments
            .iter()
            .find(|s| s.source != SegmentSource::Chapter)?
            .source;
        let count = self.segments.iter().filter(|s| s.source == source).count();
        Some((source, count))
    }

    pub fn chapters_available(&self) -> bool {
        self.chapters != ChapterSource::Unavailable
    }

    fn order(&self) -> Vec<usize> {
        let mut indices: Vec<_> = (0..self.segments.len()).collect();
        indices.sort_by(|&a, &b| {
            self.segments[a]
                .interval
                .start_secs
                .total_cmp(&self.segments[b].interval.start_secs)
        });
        indices.truncate(MAX_CATALOG_ITEMS);
        indices
    }

    pub fn publish_catalog(&self, mpv: &MpvHandle, generation: u64) {
        let items = self
            .order()
            .into_iter()
            .map(|i| &self.segments[i])
            .collect();
        publish(
            mpv,
            "user-data/neon/segments",
            &SegmentCatalog {
                generation,
                revision: self.revision,
                chapters: self.chapters,
                total: self.segments.len(),
                items,
            },
        );
    }

    pub fn jump_catalog(
        &mut self,
        mpv: &MpvHandle,
        revision: u64,
        index: usize,
        edge: &str,
    ) -> Result<(), &'static str> {
        if self.revision != revision {
            return Err("Skip segments changed");
        }
        let segment = self
            .order()
            .get(index)
            .and_then(|i| self.segments.get(*i))
            .ok_or("Skip segments changed")?;
        let skip_key = format!(
            "{}:{:.1}",
            segment.interval.label, segment.interval.end_secs
        );
        let target = match edge {
            "start" => segment.interval.start_secs,
            "end" if segment.skip_allowed => segment.interval.end_secs,
            "end" => return Err("Segment ends at end of media"),
            _ => return Err("Invalid segment action"),
        };
        let position = mpv
            .get_property_f64("time-pos")
            .filter(|p| p.is_finite() && *p >= 0.)
            .ok_or("Segment navigation unavailable")?;
        if mpv.get_property_flag("seekable") != Some(true)
            || !mpv
                .get_property_f64("duration")
                .is_some_and(|duration| duration.is_finite() && target < duration)
        {
            return Err("Segment navigation unavailable");
        }
        if edge == "end" {
            if !self.jump(mpv, position, target) {
                return Err("Segment navigation unavailable");
            }
            self.auto_skipped_keys.insert(skip_key);
            self.hide(mpv);
        } else {
            if mpv.command(&["seek", &format!("{target:.3}"), "absolute+exact"]) < 0 {
                return Err("Segment navigation unavailable");
            }
            self.undo = None;
            self.on_seek();
        }
        Ok(())
    }

    pub fn missing_theme(&self) -> bool {
        ["Skip Opening", "Skip Ending"]
            .iter()
            .any(|label| !self.segments.iter().any(|s| s.interval.label == *label))
    }

    fn merge_candidates(
        &mut self,
        items: impl IntoIterator<Item = Segment>,
        duration: f64,
        chapters: &[Chapter],
    ) -> bool {
        if !valid_chapter_timeline(chapters, duration) {
            return false;
        }
        let previous_count = self.segments.len();
        for mut item in items {
            let x = &item.interval;
            if item.source == SegmentSource::Chapter {
                continue;
            }
            // One explicit community source per session; never union conflicting providers.
            if self
                .segments
                .iter()
                .any(|s| s.source != SegmentSource::Chapter && s.source != item.source)
            {
                continue;
            }
            let limits = match (item.source, x.label.as_str()) {
                (SegmentSource::AniSkip, "Skip Opening") if x.start_secs < duration / 3. => {
                    15.0..=150.
                }
                (SegmentSource::AniSkip, "Skip Ending") if x.start_secs > duration * 0.66 => {
                    15.0..=150.
                }
                (SegmentSource::AniSkip, "Skip Recap") if x.start_secs < duration / 3. => {
                    8.0..=180.
                }
                (SegmentSource::SkipDb, "Skip Opening" | "Skip Recap")
                    if x.start_secs < duration / 3. =>
                {
                    5.0..=300.
                }
                (SegmentSource::SkipDb, "Skip Ending" | "Skip Preview")
                    if x.start_secs > duration * 0.66 =>
                {
                    5.0..=900.
                }
                _ => continue,
            };
            if !x.start_secs.is_finite()
                || !x.end_secs.is_finite()
                || x.start_secs < 0.
                || x.end_secs > duration
                || !limits.contains(&(x.end_secs - x.start_secs))
                || self.segments.iter().any(|s| {
                    s.interval.label == x.label
                        || s.interval.start_secs < x.end_secs && s.interval.end_secs > x.start_secs
                })
                || chapters.iter().any(|c| {
                    c.start_secs >= x.start_secs
                        && c.start_secs < x.end_secs
                        && !c.title.trim().is_empty()
                })
            {
                continue;
            }
            item.skip_allowed = x.end_secs + 1. < duration;
            self.segments.push(item);
        }
        if self.segments.len() > previous_count {
            self.remote_duration = Some(duration);
            self.revision = self.revision.saturating_add(1);
            true
        } else {
            false
        }
    }

    pub fn merge(&mut self, items: Vec<SkipInterval>, duration: f64, chapters: &[Chapter]) -> bool {
        self.merge_candidates(
            items
                .into_iter()
                .map(|interval| Segment::new(interval, SegmentSource::AniSkip, None, duration)),
            duration,
            chapters,
        )
    }

    pub fn replace_remote(
        &mut self,
        items: Vec<SkipInterval>,
        duration: f64,
        chapters: &[Chapter],
    ) -> bool {
        let mut candidate = Self::chapter_catalog(Some(chapters), duration);
        if !candidate.chapters_available() || !candidate.merge(items, duration, chapters) {
            return false;
        }
        self.update_catalog(candidate);
        true
    }

    pub fn replace_skipdb(
        &mut self,
        items: Vec<neon_core::skip::skipdb::Marker>,
        duration: f64,
        chapters: &[Chapter],
    ) -> usize {
        let mut candidate = Self::chapter_catalog(Some(chapters), duration);
        if !candidate.chapters_available()
            || !candidate.merge_candidates(
                items.into_iter().map(|item| {
                    Segment::new(
                        item.interval,
                        SegmentSource::SkipDb,
                        Some(item.confidence),
                        duration,
                    )
                }),
                duration,
                chapters,
            )
        {
            return 0;
        }
        let count = candidate
            .segments
            .iter()
            .filter(|s| s.source == SegmentSource::SkipDb)
            .count();
        self.update_catalog(candidate);
        count
    }

    fn hide(&mut self, mpv: &MpvHandle) {
        if self.last_key.take().is_some() {
            publish(
                mpv,
                "user-data/neon/skip",
                &SkipTelemetry {
                    generation: self.generation,
                    revision: self.revision,
                    active: false,
                    label: String::new(),
                    end_time: 0.,
                    token: None,
                },
            );
        }
    }

    fn show(&mut self, mpv: &MpvHandle, label: String, end_secs: f64, token: String) {
        publish(
            mpv,
            "user-data/neon/skip",
            &SkipTelemetry {
                generation: self.generation,
                revision: self.revision,
                active: true,
                label,
                end_time: end_secs,
                token: Some(token),
            },
        );
    }

    pub fn accept(&mut self, mpv: &MpvHandle) {
        if self.awaiting_restart
            || self.restore_target.is_some()
            || mpv.get_property_flag("seeking") != Some(false)
        {
            return;
        }
        if mpv.get_property_flag("seekable") != Some(true) {
            if mpv
                .get_property_f64("time-pos")
                .and_then(|pos| self.active_at(pos))
                .is_some()
            {
                mpv.show_text("Skip unavailable on this source", 1500);
            }
            return;
        }
        if let Some(pos) = mpv.get_property_f64("time-pos") {
            self.accept_at(mpv, pos);
        }
    }

    pub fn accept_expected(&mut self, mpv: &MpvHandle, revision: u64, token: &str) {
        if self.revision != revision
            || mpv.get_property_flag("seeking") != Some(false)
            || self.awaiting_restart
            || mpv
                .get_property_f64("time-pos")
                .and_then(|pos| self.active_segment(pos))
                .is_none_or(|segment| segment_token(&segment.interval) != token)
        {
            mpv.show_text("Skip segments changed", 1500);
            return;
        }
        self.accept(mpv);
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
            self.undo = None;
            self.on_seek();
            self.undo = Some(SkipUndo {
                created: std::time::Instant::now(),
                from: pos,
                target: end,
                confirmed: false,
            });
            true
        } else {
            false
        }
    }

    pub fn undo(&mut self, mpv: &MpvHandle) {
        if let Some(undo) = self.undo.as_ref() {
            if !undo.confirmed
                || self.awaiting_restart
                || mpv.get_property_flag("seeking") != Some(false)
            {
                return;
            }
            if undo.created.elapsed().as_secs_f64() > 5. {
                self.undo = None;
            } else if mpv.command(&["seek", &format!("{:.3}", undo.from), "absolute+exact"]) >= 0 {
                self.on_seek();
                self.undo = None;
            } else {
                mpv.show_text("Undo seek unavailable", 1500);
            }
        }
    }

    pub fn active_at(&self, pos: f64) -> Option<SkipInterval> {
        self.active_segment(pos)
            .map(|segment| segment.interval.clone())
    }

    fn active_segment(&self, pos: f64) -> Option<&Segment> {
        self.segments.iter().find(|s| {
            s.skip_allowed && active_skip_at(std::slice::from_ref(&s.interval), pos).is_some()
        })
    }

    pub fn poll(&mut self, pos: f64, auto_skip: bool) -> SkipAction {
        if let Some(segment) = self.active_segment(pos).cloned() {
            let interval = segment.interval;
            let key = format!("{}:{:.1}", interval.label, interval.end_secs);
            let token = segment_token(&interval);
            let pill_key = format!("{}:{token}", self.revision);
            let navigated_here = self
                .navigation_anchor
                .is_some_and(|anchor| anchor >= interval.start_secs && anchor < interval.end_secs);
            if auto_skip
                && !navigated_here
                && segment.source == SegmentSource::Chapter
                && !self.failed_auto_keys.contains(&key)
            {
                if self.auto_skipped_keys.insert(key) {
                    return SkipAction::Seek {
                        label: interval.label,
                        end_secs: interval.end_secs,
                        token,
                    };
                }
                if self.last_key.take().is_some() {
                    return SkipAction::Hide;
                }
                return SkipAction::None;
            }
            if self.last_key.as_deref() != Some(pill_key.as_str()) {
                self.last_key = Some(pill_key);
                let scene =
                    interval.label == "Skip Ending" && self.scene == Some(interval.end_secs);
                return SkipAction::Show {
                    label: if scene {
                        "Skip to post-credits scene".to_owned()
                    } else {
                        interval.label
                    },
                    end_secs: interval.end_secs,
                    token,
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
        if !enabled || self.segments.is_empty() || mpv.get_property_flag("seekable") != Some(true) {
            self.hide(mpv);
            return;
        }
        let Some(pos) = mpv
            .get_property_f64("time-pos")
            .filter(|v| v.is_finite() && *v >= 0.)
        else {
            self.hide(mpv);
            return;
        };
        if self.awaiting_restart || mpv.get_property_flag("seeking") == Some(true) {
            self.hide(mpv);
            return;
        }
        if let Some((target, since)) = self.restore_target {
            if (target - pos).abs() <= 0.25 || since.elapsed().as_secs_f64() >= 2. {
                self.restore_target = None;
                self.navigation_anchor = Some(pos);
            } else {
                self.hide(mpv);
                return;
            }
        }
        let loop_active = mpv
            .get_property_f64("ab-loop-a")
            .zip(mpv.get_property_f64("ab-loop-b"))
            .is_some_and(|(a, b)| a.is_finite() && b.is_finite() && a >= 0. && b > a)
            && mpv.get_property_i64("remaining-ab-loops") != Some(0);
        let auto_skip = auto_skip
            && mpv.get_property_flag("pause") == Some(false)
            && mpv.get_property_flag("seeking") == Some(false)
            && mpv.get_property_flag("paused-for-cache") == Some(false)
            && !loop_active;
        match self.poll(pos, auto_skip) {
            SkipAction::Seek {
                label,
                end_secs,
                token,
            } => {
                if self.jump(mpv, pos, end_secs) {
                    self.automatic_target = Some(end_secs);
                    self.hide(mpv);
                } else {
                    let key = format!("{label}:{end_secs:.1}");
                    self.failed_auto_keys.insert(key);
                    self.last_key = Some(format!("{}:{token}", self.revision));
                    self.show(mpv, label, end_secs, token);
                    mpv.show_text("Automatic skip unavailable", 1500);
                }
            }
            SkipAction::Show {
                label,
                end_secs,
                token,
            } => self.show(mpv, label, end_secs, token),
            SkipAction::Hide => publish(
                mpv,
                "user-data/neon/skip",
                &SkipTelemetry {
                    generation: self.generation,
                    revision: self.revision,
                    active: false,
                    label: String::new(),
                    end_time: 0.,
                    token: None,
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
    fn skipdb_markers_remain_manual_attributed_and_terminal_credits_are_not_skippable() {
        let mock = crate::mpv_abi::test_support::MockMpv::new(&[
            ("duration", "1000"),
            ("seekable", "yes"),
            ("time-pos", "0"),
        ]);
        let mut s = SkipState::default();
        s.refresh_chapters(Some(&[]), 1000.);
        let marker = |label, start, end| neon_core::skip::skipdb::Marker {
            interval: SkipInterval {
                label: String::from(label),
                start_secs: start,
                end_secs: end,
            },
            confidence: 0.93,
        };
        assert_eq!(
            s.replace_skipdb(
                vec![
                    marker("Skip Opening", 10., 30.),
                    marker("Skip Ending", 940., 1000.)
                ],
                1000.,
                &[]
            ),
            2
        );
        assert!(matches!(s.poll(15., true), SkipAction::Show { .. }));
        assert!(s.active_at(945.).is_none());
        s.publish_catalog(mock.handle(), 8);
        let raw: serde_json::Value =
            serde_json::from_str(&mock.prop("user-data/neon/segments").unwrap()).unwrap();
        assert_eq!(raw["items"][0]["source"], "skipdb");
        assert_eq!(raw["items"][0]["confidence"], 0.93);
        assert_eq!(raw["items"][1]["skip_allowed"], false);
        assert!(s.jump_catalog(mock.handle(), s.revision, 1, "end").is_err());
        let old = s.revision;
        s.refresh_chapters(Some(&[]), 1005.);
        assert!(s.active_at(15.).is_none());
        assert_ne!(s.revision, old);
        assert!(s.jump_catalog(mock.handle(), old, 0, "start").is_err());
    }

    #[test]
    fn updated_embedded_chapters_win_against_old_community_data() {
        let mut s = SkipState::default();
        s.refresh_chapters(Some(&[]), 1000.);
        let remote = SkipInterval {
            label: "Skip Opening".into(),
            start_secs: 10.,
            end_secs: 70.,
        };
        assert!(s.merge(vec![remote], 1000., &[]));
        let chapters = [
            Chapter {
                title: "Opening".into(),
                start_secs: 20.,
            },
            Chapter {
                title: "Story".into(),
                start_secs: 50.,
            },
        ];
        assert!(s.refresh_chapters(Some(&chapters), 1000.));
        assert!(s.active_at(12.).is_none());
        assert_eq!(s.active_at(30.).unwrap().end_secs, 50.);
        assert!(matches!(s.poll(30., true), SkipAction::Seek { .. }));
        assert!(!s.refresh_chapters(Some(&chapters), 1000.));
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
                label: recap.label.clone(),
                end_secs: recap.end_secs,
                token: segment_token(&recap),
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
        s.refresh_chapters(Some(&chapters), 1460.);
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
        s.reset_for_file(false, 1, None);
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
        s.reset_for_file(false, 1, None);
        s.set_intervals(vec![SkipInterval {
            label: "Opening".to_string(),
            start_secs: 10.0,
            end_secs: 100.0,
        }]);
        assert!(matches!(s.poll(50.0, true), SkipAction::Seek { .. }));
    }

    #[test]
    fn automatic_skip_waits_for_playback_and_yields_to_a_valid_ab_loop() {
        let mut mock = crate::mpv_abi::test_support::MockMpv::new(&[
            ("time-pos", "50"),
            ("seekable", "yes"),
            ("pause", "yes"),
            ("seeking", "no"),
            ("paused-for-cache", "no"),
        ]);
        let mut s = state();
        s.check(mock.handle(), true, true);
        assert!(s.auto_skipped_keys.is_empty());
        assert!(s.last_key.is_some());
        mock.set_prop("pause", "no");
        mock.set_prop("ab-loop-a", "40");
        mock.set_prop("ab-loop-b", "60");
        mock.set_prop("remaining-ab-loops", "-1");
        s.check(mock.handle(), true, true);
        assert!(s.auto_skipped_keys.is_empty());
        mock.set_prop("remaining-ab-loops", "0");
        s.check(mock.handle(), true, true);
        assert_eq!(s.auto_skipped_keys.len(), 1);
    }

    #[test]
    fn explicit_seek_waits_for_restart_and_survives_late_chapter_data() {
        let mut mock = crate::mpv_abi::test_support::MockMpv::new(&[
            ("time-pos", "50"),
            ("seekable", "yes"),
            ("pause", "no"),
            ("seeking", "no"),
            ("paused-for-cache", "no"),
        ]);
        let mut s = SkipState::default();
        s.reset_for_file(false, 1, None);
        s.on_seek();
        s.on_playback_restart(mock.handle());
        s.set_intervals(state().segments.into_iter().map(|v| v.interval).collect());
        s.check(mock.handle(), true, true);
        assert!(s.auto_skipped_keys.is_empty());
        assert!(s.last_key.is_some());
        s.on_seek();
        s.check(mock.handle(), true, true);
        assert!(s.auto_skipped_keys.is_empty());
        s.on_playback_restart(mock.handle());
        s.check(mock.handle(), true, true);
        assert!(s.auto_skipped_keys.is_empty());
        assert!(s.last_key.is_some());
        s.on_seek();
        mock.set_prop("time-pos", "5");
        s.on_playback_restart(mock.handle());
        mock.set_prop("time-pos", "12");
        s.check(mock.handle(), true, true);
        assert_eq!(s.auto_skipped_keys.len(), 1);
    }

    #[test]
    fn initial_load_and_automatic_seek_do_not_masquerade_as_navigation() {
        let mut mock = crate::mpv_abi::test_support::MockMpv::new(&[
            ("time-pos", "50"),
            ("seekable", "yes"),
            ("pause", "no"),
            ("seeking", "no"),
            ("paused-for-cache", "no"),
        ]);
        let mut s = state();
        s.awaiting_restart = true;
        s.on_playback_restart(mock.handle());
        s.check(mock.handle(), true, true);
        assert!(s.awaiting_restart);
        assert_eq!(s.automatic_target, Some(100.));
        mock.set_prop("time-pos", "100");
        s.on_seek();
        s.on_playback_restart(mock.handle());
        assert_eq!(s.navigation_anchor, None);
        s.on_seek();
        mock.set_prop("time-pos", "52");
        s.on_playback_restart(mock.handle());
        assert!(matches!(s.poll(52., true), SkipAction::Show { .. }));
    }

    #[test]
    fn failed_automatic_seek_keeps_manual_skip_available_without_retry_storm() {
        let mut mock = crate::mpv_abi::test_support::MockMpv::new(&[
            ("time-pos", "50"),
            ("seekable", "yes"),
            ("pause", "no"),
            ("seeking", "no"),
            ("paused-for-cache", "no"),
        ]);
        mock.fail_property("seek", -1);
        let mut s = state();
        s.check(mock.handle(), true, true);
        assert_eq!(s.failed_auto_keys.len(), 1);
        assert!(s.last_key.is_some());
        for _ in 0..3 {
            s.check(mock.handle(), true, true);
        }
        assert!(s.last_key.is_some());
        assert_eq!(s.failed_auto_keys.len(), 1);
        let raw = mock.prop("user-data/neon/skip").unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&raw).unwrap()["active"],
            true
        );
    }

    #[test]
    fn verified_reload_does_not_auto_skip_before_delayed_resume_event() {
        let mut mock = crate::mpv_abi::test_support::MockMpv::new(&[
            ("time-pos", "0"),
            ("seekable", "yes"),
            ("pause", "yes"),
            ("seeking", "no"),
            ("paused-for-cache", "no"),
        ]);
        let mut s = SkipState::default();
        s.reset_for_file(true, 5, Some(20.));
        s.set_intervals(state().segments.into_iter().map(|v| v.interval).collect());
        s.on_playback_restart(mock.handle());
        s.check(mock.handle(), true, true);
        assert!(s.auto_skipped_keys.is_empty());
        // Live position/playing state has changed but the native Seek event is still queued.
        mock.set_prop("time-pos", "20");
        mock.set_prop("pause", "no");
        s.check(mock.handle(), true, true);
        assert!(s.auto_skipped_keys.is_empty());
        assert!(s.last_key.is_some());
        assert_eq!(s.navigation_anchor, Some(20.));
    }

    #[test]
    fn undo_requires_verified_skip_landing_and_dies_on_new_navigation() {
        let mut mock = crate::mpv_abi::test_support::MockMpv::new(&[
            ("time-pos", "50"),
            ("seekable", "yes"),
            ("seeking", "no"),
        ]);
        let mut s = state();
        s.accept_at(mock.handle(), 50.);
        assert!(!s.undo.as_ref().unwrap().confirmed);
        s.undo(mock.handle());
        assert!(s.undo.is_some());
        mock.set_prop("time-pos", "60");
        s.on_playback_restart(mock.handle());
        assert!(s.undo.is_none());
        s.accept_at(mock.handle(), 60.);
        mock.set_prop("time-pos", "100");
        s.on_playback_restart(mock.handle());
        assert!(s.undo.as_ref().unwrap().confirmed);
        s.on_seek();
        assert!(s.undo.is_none());
    }

    #[test]
    fn unseekable_or_unavailable_position_clears_active_skip_pill() {
        let mut mock = crate::mpv_abi::test_support::MockMpv::new(&[
            ("time-pos", "50"),
            ("seekable", "yes"),
            ("seeking", "no"),
        ]);
        let mut s = state();
        s.check(mock.handle(), true, false);
        assert!(s.last_key.is_some());
        mock.set_prop("seekable", "no");
        s.check(mock.handle(), true, false);
        assert!(s.last_key.is_none());
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&mock.prop("user-data/neon/skip").unwrap())
                .unwrap()["active"],
            false
        );
        mock.set_prop("seekable", "yes");
        s.check(mock.handle(), true, false);
        assert!(s.last_key.is_some());
        mock.set_prop("time-pos", "unavailable");
        s.check(mock.handle(), true, false);
        assert!(s.last_key.is_none());
    }

    #[test]
    fn manual_skip_click_marks_interval_so_seeking_back_never_auto_skips() {
        let mock = crate::mpv_abi::test_support::MockMpv::new(&[]);
        let mut s = state();
        s.accept_at(mock.handle(), 50.0);
        assert_eq!(s.poll(50.0, true), SkipAction::None);
    }

    #[test]
    fn only_verified_reload_preserves_consumed_skip() {
        let mut s = state();
        assert!(matches!(s.poll(50., true), SkipAction::Seek { .. }));
        let interval = s.segments[0].interval.clone();
        s.reset_after_file();
        s.reset_for_file(true, 1, None);
        s.set_intervals(vec![interval.clone()]);
        assert_eq!(s.poll(50., true), SkipAction::None);
        s.reset_after_file();
        s.reset_for_file(false, 1, None);
        s.set_intervals(vec![interval]);
        assert!(matches!(s.poll(50., true), SkipAction::Seek { .. }));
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
