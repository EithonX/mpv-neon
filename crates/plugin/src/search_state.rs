use std::time::{Duration, Instant};

use neon_core::subs::search::SubtitleCue;

#[derive(Default)]
pub struct SubSearchState {
    generation: u64,
    cached_cues: Option<Vec<SubtitleCue>>,
    pending_query: Option<String>,
    pending_since: Option<Instant>,
}

impl SubSearchState {
    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn invalidate(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.cached_cues = None;
        self.pending_query = None;
        self.pending_since = None;
    }

    pub fn cached_cues(&self) -> Option<&[SubtitleCue]> {
        self.cached_cues.as_deref()
    }

    pub fn store_cues(&mut self, cues: Vec<SubtitleCue>) {
        self.cached_cues = Some(cues);
    }

    pub fn begin(&mut self, query: String, now: Instant) -> bool {
        if self.pending_query.replace(query).is_some() {
            return false;
        }
        self.pending_since = Some(now);
        true
    }

    pub fn take_pending(&mut self) -> String {
        self.pending_since = None;
        self.pending_query.take().unwrap_or_default()
    }

    pub fn expire(&mut self, now: Instant) -> Option<String> {
        if self.pending_query.is_some()
            && self
                .pending_since
                .is_some_and(|t| now.duration_since(t) >= Duration::from_secs(60))
        {
            self.generation = self.generation.wrapping_add(1);
            Some(self.take_pending())
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
