use std::time::{Duration, Instant};

use neon_core::subs::search::SubtitleCue;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceIdentity {
    pub external_path: Option<String>,
    pub stream_index: usize,
    pub is_bitmap: bool,
    pub digest: Option<[u8; 32]>,
}

impl SourceIdentity {
    pub fn capture(mpv: &crate::mpv_abi::MpvHandle, id: i64) -> Option<Self> {
        let (external_path, stream_index, is_bitmap) =
            crate::subs_ctrl::active_sub_extract_info(mpv, id)?;
        let digest = external_path.as_deref().and_then(|path| {
            (!path.contains("://") && !is_bitmap)
                .then(|| crate::worker::external_subtitle_digest(path))
                .flatten()
        });
        Some(Self {
            external_path,
            stream_index,
            is_bitmap,
            digest,
        })
    }
}

#[derive(Default)]
pub struct SubSearchState {
    generation: u64,
    source: Option<(&'static str, i64)>,
    identity: Option<SourceIdentity>,
    cached_cues: Option<Vec<SubtitleCue>>,
    last_request: Option<(String, u64)>,
    pending_query: Option<String>,
    pending_ticket: u64,
    pending_since: Option<Instant>,
}

impl SubSearchState {
    #[cfg(test)]
    pub fn select(&mut self, slot: &'static str, id: i64) {
        self.select_source(slot, id, None);
    }

    pub fn select_source(&mut self, slot: &'static str, id: i64, identity: Option<SourceIdentity>) {
        if self.source != Some((slot, id)) || self.identity != identity {
            self.invalidate();
            self.source = Some((slot, id));
            self.identity = identity;
        }
    }

    pub fn matches_identity(&self, id: Option<i64>, identity: Option<&SourceIdentity>) -> bool {
        self.current(id) && self.identity.as_ref() == identity
    }
    pub fn slot(&self) -> &'static str {
        self.source.map_or("sid", |p| p.0)
    }
    pub fn track_id(&self) -> i64 {
        self.source.map_or(-1, |p| p.1)
    }
    pub fn current(&self, id: Option<i64>) -> bool {
        self.source.is_some_and(|p| Some(p.1) == id)
    }
    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn invalidate(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.source = None;
        self.identity = None;
        self.cached_cues = None;
        self.last_request = None;
        self.pending_query = None;
        self.pending_ticket = 0;
        self.pending_since = None;
    }

    pub fn remember_request(&mut self, query: &str, ticket: u64) {
        self.last_request = Some((query.to_owned(), ticket));
    }

    pub fn last_request(&self) -> Option<(&str, u64)> {
        self.last_request
            .as_ref()
            .map(|(query, ticket)| (query.as_str(), *ticket))
    }

    /// Close only the currently dispatched request. Completed cues remain
    /// cached (and are checked against source identity on the next request);
    /// an extraction in progress gets a fresh generation so late replies
    /// cannot become current.
    pub fn cancel_request(&mut self, ticket: u64) -> bool {
        if self.last_request.as_ref().map(|(_, current)| *current) != Some(ticket) {
            return false;
        }
        if self.pending_query.is_some() {
            self.invalidate();
            true
        } else {
            self.last_request = None;
            false
        }
    }

    pub fn cached_cues(&self) -> Option<&[SubtitleCue]> {
        self.cached_cues.as_deref()
    }

    pub fn store_cues(&mut self, cues: Vec<SubtitleCue>) {
        self.cached_cues = Some(cues);
    }

    #[cfg(test)]
    pub fn begin(&mut self, query: String, now: Instant) -> bool {
        self.begin_query(query, 0, now)
    }

    pub fn begin_query(&mut self, query: String, ticket: u64, now: Instant) -> bool {
        self.pending_ticket = ticket;
        if self.pending_query.replace(query).is_some() {
            return false;
        }
        self.pending_since = Some(now);
        true
    }

    #[cfg(test)]
    pub fn take_pending(&mut self) -> String {
        self.take_pending_request().0
    }

    pub fn take_pending_request(&mut self) -> (String, u64) {
        self.pending_since = None;
        (
            self.pending_query.take().unwrap_or_default(),
            std::mem::take(&mut self.pending_ticket),
        )
    }

    #[cfg(test)]
    pub fn expire(&mut self, now: Instant) -> Option<String> {
        self.expire_request(now).map(|(query, _)| query)
    }

    pub fn expire_request(&mut self, now: Instant) -> Option<(String, u64)> {
        if self.pending_query.is_some()
            && self
                .pending_since
                .is_some_and(|t| now.duration_since(t) >= Duration::from_secs(60))
        {
            self.generation = self.generation.wrapping_add(1);
            Some(self.take_pending_request())
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancellation_is_ticket_scoped_and_keeps_completed_cues() {
        let now = Instant::now();
        let mut state = SubSearchState::default();
        state.select("sid", 4);
        let first = state.generation();
        state.remember_request("first", 5);
        assert!(state.begin_query("first".into(), 5, now));
        state.remember_request("new", 6);
        assert!(!state.begin_query("new".into(), 6, now));
        assert!(!state.cancel_request(5));
        assert_eq!(state.generation(), first);
        assert_eq!(state.last_request(), Some(("new", 6)));
        assert!(state.cancel_request(6));
        assert_ne!(state.generation(), first);
        assert!(state.last_request().is_none());
        assert!(state.take_pending_request().0.is_empty());

        state.select("sid", 4);
        let next = state.generation();
        state.remember_request("verified", 7);
        assert!(state.begin_query("verified".into(), 7, now));
        assert_eq!(state.take_pending_request(), ("verified".into(), 7));
        state.store_cues(vec![SubtitleCue {
            start_secs: 1.,
            end_secs: 2.,
            text: "verified".into(),
        }]);
        // Completed cache remains available; identity is still rechecked by
        // the next query. Closing does not invalidate unrelated/newer work.
        assert!(!state.cancel_request(7));
        assert_eq!(state.generation(), next);
        assert_eq!(state.cached_cues().unwrap()[0].text, "verified");
        assert!(state.last_request().is_none());
        state.remember_request("reopened", 8);
        assert!(!state.cancel_request(7));
        assert_eq!(state.last_request(), Some(("reopened", 8)));
    }

    #[test]
    fn stale_reply_rejected_after_changing_slot_or_track() {
        let mut state = SubSearchState::default();
        state.select("sid", 1);
        let first = state.generation();
        state.select("sid", 1);
        assert_eq!(first, state.generation());
        state.select("secondary-sid", 2);
        assert_ne!(first, state.generation());
        assert!(!state.current(Some(1)));
        assert!(state.current(Some(2)));
        let second = state.generation();
        state.select("secondary-sid", 3);
        assert_ne!(second, state.generation());
    }
    #[test]
    fn reused_track_id_with_different_source_invalidates_pending_cues() {
        let mut state = SubSearchState::default();
        state.select_source(
            "sid",
            1,
            Some(SourceIdentity {
                external_path: Some("first.srt".into()),
                stream_index: 0,
                is_bitmap: false,
                digest: None,
            }),
        );
        let epoch = state.generation();
        assert!(state.begin_query("hello".into(), 4, Instant::now()));
        state.select_source(
            "sid",
            1,
            Some(SourceIdentity {
                external_path: Some("second.srt".into()),
                stream_index: 0,
                is_bitmap: false,
                digest: None,
            }),
        );
        assert_ne!(state.generation(), epoch);
        assert!(!state.matches_identity(
            Some(1),
            Some(&SourceIdentity {
                external_path: Some("first.srt".into()),
                stream_index: 0,
                is_bitmap: false,
                digest: None
            })
        ));
        assert!(state.begin_query("hello".into(), 5, Instant::now()));
        assert!(!state.begin_query("hello again".into(), 6, Instant::now()));
        assert_eq!(state.take_pending_request(), ("hello again".into(), 6));
    }

    #[test]
    fn second_begin_replaces_query_but_keeps_original_deadline() {
        let t0 = Instant::now();
        let mut s = SubSearchState::default();
        assert!(s.begin("first".to_string(), t0));
        assert!(!s.begin("second".to_string(), t0 + Duration::from_secs(30)));
        assert_eq!(s.expire(t0 + Duration::from_secs(59)), None);
        assert_eq!(
            s.expire(t0 + Duration::from_secs(60)).as_deref(),
            Some("second")
        );
        assert_eq!(s.expire(t0 + Duration::from_secs(61)), None);
    }

    #[test]
    fn expire_bumps_generation_so_late_result_is_ignored() {
        let t0 = Instant::now();
        let mut s = SubSearchState::default();
        assert!(s.begin("q".to_string(), t0));
        let generation = s.generation();
        assert_eq!(s.expire(t0 + Duration::from_secs(60)).as_deref(), Some("q"));
        assert_ne!(s.generation(), generation);
        assert!(s.begin("q2".to_string(), t0 + Duration::from_secs(61)));
        assert_eq!(s.expire(t0 + Duration::from_secs(90)), None);
    }

    #[test]
    fn invalidate_bumps_generation_and_clears_state() {
        let mut s = SubSearchState::default();
        assert!(s.begin("q".to_string(), Instant::now()));
        s.invalidate();
        assert_eq!(s.generation(), 1);
        assert_eq!(s.take_pending(), "");
        assert!(s.cached_cues().is_none());
        assert!(s.begin("q2".to_string(), Instant::now()));
    }
}

#[derive(Default)]
pub struct PlayedLines {
    id: Option<i64>,
    cues: Vec<SubtitleCue>,
}

impl PlayedLines {
    pub fn record(&mut self, id: i64, start: f64, text: String) {
        if id <= 0
            || !start.is_finite()
            || start < 0.0
            || text.trim().is_empty()
            || text.len() > 2048
        {
            return;
        }
        if self.id != Some(id) {
            self.cues.clear();
            self.id = Some(id);
        }
        if self
            .cues
            .iter()
            .rev()
            .any(|cue| cue.start_secs == start && cue.text == text)
        {
            return;
        }
        if self.cues.len() >= 1024 {
            self.cues.drain(..64);
        }
        self.cues.push(SubtitleCue {
            start_secs: start,
            end_secs: start,
            text,
        });
    }

    pub fn cues(&self, id: i64) -> &[SubtitleCue] {
        if self.id == Some(id) { &self.cues } else { &[] }
    }
}

#[test]
fn bounded_track_specific_history() {
    let mut lines = PlayedLines::default();
    for i in 0..1100 {
        lines.record(1, f64::from(i), "test".into());
    }
    assert!(lines.cues(1).len() <= 1024);
    assert!(lines.cues(1)[0].start_secs > 0.0);
    lines.record(2, 5.0, "hello".into());
    lines.record(2, 5.0, "hello".into());
    assert!(lines.cues(1).is_empty());
    assert_eq!(lines.cues(2).len(), 1);
}

#[test]
fn played_dialogue_search_reveals_late_match_on_selected_track() {
    let mut lines = PlayedLines::default();
    lines.record(
        4,
        6.0,
        format!("{}Café at the end", "Earlier context. ".repeat(45)),
    );
    let hits = neon_core::subs::search::search_cues(lines.cues(4), "café", 12);
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].start_sec, 6.0);
    let hit = &hits[0];
    assert_eq!(
        &hit.snippet[hit.match_start_byte..hit.match_end_byte],
        "Café"
    );
    assert!(neon_core::subs::search::search_cues(lines.cues(5), "café", 12).is_empty());
    assert!(neon_core::subs::search::search_cues(lines.cues(4), "not present", 12).is_empty());
}
