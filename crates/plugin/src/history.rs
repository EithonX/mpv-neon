use std::path::Path;
use std::time::{Duration, Instant};

const CHECKPOINT_INTERVAL: Duration = Duration::from_secs(30);

use neon_core::history::{
    HistoryEntry, MAX_HISTORY_BYTES, MAX_HISTORY_PATH_BYTES, MAX_HISTORY_RECORDS,
    append_capped_history, bounded_history_title, parse_watch_history, serialize_history_line,
    validate_neon_history,
};

pub struct TrackedMedia {
    pub path: String,
    pub title: String,
    pub time_pos: f64,
    pub duration: f64,
}

#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResumeRequest {
    pub path: String,
    pub time_pos: f64,
    pub duration: f64,
}

impl ResumeRequest {
    pub fn new(path: String, time_pos: f64, duration: f64) -> Option<Self> {
        let request = Self {
            path,
            time_pos,
            duration,
        };
        request.valid().then_some(request)
    }

    pub fn from_launch() -> Option<Self> {
        let value = std::env::var("NEON_HISTORY_RESUME").ok()?;
        let request: Self = serde_json::from_str(&value).ok()?;
        request.valid().then_some(request)
    }

    fn valid(&self) -> bool {
        self.path.len() <= 32768
            && Path::new(&self.path).is_absolute()
            && local_path(&self.path).as_deref() == Some(self.path.as_str())
            && self.time_pos.is_finite()
            && self.duration.is_finite()
            && resume_pos(self.time_pos, self.duration) > 0.0
    }

    fn matches(&self, entry: &HistoryEntry) -> bool {
        self.path == entry.path
            && (self.time_pos - entry.time_pos).abs() < 0.001
            && (self.duration - entry.duration).abs() < 0.001
    }
}

pub struct HistoryState {
    pub save: bool,
    current: Option<TrackedMedia>,
    pending: Vec<TrackedMedia>,
    last_checkpoint_attempt: Instant,
    checkpointed: Option<String>,
}

impl HistoryState {
    pub fn new(save: bool) -> Self {
        Self {
            save,
            current: None,
            pending: Vec::new(),
            last_checkpoint_attempt: Instant::now(),
            checkpointed: None,
        }
    }

    pub fn track(&mut self, mut media: TrackedMedia) {
        media
            .title
            .truncate(bounded_history_title(&media.title).len());
        if self
            .current
            .as_ref()
            .is_some_and(|old| old.path != media.path)
        {
            self.finish();
        }
        self.current = Some(media);
    }

    pub fn finish(&mut self) {
        if let Some(old) = self.current.take()
            && self.checkpointed.as_ref() != Some(&history_line(&old))
        {
            self.pending.retain(|entry| entry.path != old.path);
            if self.pending.len() >= 16 {
                self.pending.remove(0);
            }
            self.pending.push(old);
        }
        self.checkpointed = None;
    }

    pub fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    pub fn forget_pending(&mut self, path: Option<&str>) {
        if let Some(path) = path {
            self.pending.retain(|entry| entry.path != path);
        } else {
            self.pending.clear();
        }
    }

    pub fn position(&mut self, time: f64) {
        if let Some(media) = &mut self.current
            && time.is_finite()
            && time >= 0.0
            && time <= media.duration + 0.5
        {
            media.time_pos = time;
        }
    }

    pub fn retitle(&mut self, title: &str) {
        if let Some(media) = &mut self.current {
            media.title = bounded_history_title(title).to_owned();
        }
    }

    pub fn checkpoint(
        &mut self,
        config_dir: Option<&Path>,
        now: Instant,
    ) -> Result<Option<f64>, &'static str> {
        if !self.save || now.duration_since(self.last_checkpoint_attempt) < CHECKPOINT_INTERVAL {
            return Ok(None);
        }
        let Some(current) = self.current.as_ref().filter(|media| eligible(media)) else {
            return Ok(None);
        };
        let line = history_line(current);
        if self.checkpointed.as_ref() == Some(&line) {
            return Ok(None);
        }
        let position = resume_pos(current.time_pos, current.duration);
        self.last_checkpoint_attempt = now;
        self.write_entries(config_dir, Some(&line), Duration::ZERO)?;
        self.checkpointed = Some(line);
        Ok(Some(position))
    }

    pub fn persist(&mut self, config_dir: Option<&Path>) -> Result<bool, &'static str> {
        if !self.save {
            self.current = None;
            self.pending.clear();
            self.checkpointed = None;
            return Ok(false);
        }
        let line = self
            .current
            .as_ref()
            .filter(|media| eligible(media))
            .map(history_line);
        let line = line.filter(|line| self.checkpointed.as_ref() != Some(line));
        let saved = self.write_entries(config_dir, line.as_deref(), Duration::from_secs(2))?;
        self.current = None;
        self.checkpointed = None;
        Ok(saved)
    }

    fn write_entries(
        &mut self,
        config_dir: Option<&Path>,
        current: Option<&str>,
        lock_wait: Duration,
    ) -> Result<bool, &'static str> {
        self.pending.retain(eligible);
        if current.is_none() && self.pending.is_empty() {
            return Ok(false);
        }
        let dir = config_dir
            .filter(|dir| valid_state_dir(dir))
            .ok_or("History folder unavailable")?;
        let _history_lock =
            HistoryLock::acquire_with(dir, lock_wait).ok_or("History busy or inaccessible")?;
        let history_path = dir.join("neon-history.jsonl");
        let existing = read_history(&history_path)?;
        let mut updated: String = existing
            .split_inclusive('\n')
            .filter(|line| {
                parse_watch_history(line, 1)
                    .first()
                    .is_some_and(|entry| local_path(&entry.path).is_some())
            })
            .collect();
        for media in &self.pending {
            updated = append_capped_history(&updated, &history_line(media), MAX_HISTORY_RECORDS);
        }
        if let Some(line) = current {
            updated = append_capped_history(&updated, line, MAX_HISTORY_RECORDS);
        }
        if updated != existing && !Self::replace(dir, &updated) {
            return Err("Cannot save history");
        }
        self.pending.clear();
        Ok(true)
    }

    fn replace(dir: &Path, updated: &str) -> bool {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let tmp_path = dir.join(format!(
            "neon-history.jsonl.{}.{stamp}.tmp",
            std::process::id()
        ));
        let history_path = dir.join("neon-history.jsonl");
        crate::state_io::replace_private(&history_path, &tmp_path, updated.as_bytes()).is_ok()
    }

    pub fn forget(dir: &Path, item: Option<(&str, f64, f64)>) -> bool {
        if !valid_state_dir(dir) {
            return false;
        }
        let Some(_lock) = HistoryLock::acquire_with(dir, std::time::Duration::ZERO) else {
            return false;
        };
        let path = dir.join("neon-history.jsonl");
        let Some((target, time, duration)) = item else {
            return crate::state_io::remove_regular(&path).is_ok();
        };
        let Ok(text) = read_history(&path) else {
            return false;
        };
        let mut output = String::new();
        let mut found = false;
        for line in text.split_inclusive('\n') {
            if let Some(e) = parse_watch_history(line, 1).first()
                && e.path == target
            {
                if (e.time_pos - time).abs() > 0.001 || (e.duration - duration).abs() > 0.001 {
                    return false;
                }
                found = true;
            } else {
                output.push_str(line);
            }
        }
        found && Self::replace(dir, &output)
    }

    pub fn resume(dir: &Path, path: &str, duration: f64) -> Result<Option<f64>, &'static str> {
        if !valid_state_dir(dir) {
            return Err("History folder unavailable");
        }
        let text = read_history(&dir.join("neon-history.jsonl"))?;
        let item = parse_watch_history(&text, MAX_HISTORY_RECORDS)
            .into_iter()
            .find(|e| e.path == path);
        Ok(item.and_then(|item| {
            let pos = resume_pos(item.time_pos, duration);
            (pos > 0. && (item.duration - duration).abs() < 1.).then_some(pos)
        }))
    }

    pub fn resume_requested(
        dir: &Path,
        request: &ResumeRequest,
        actual_duration: f64,
    ) -> Result<Option<f64>, &'static str> {
        if !valid_state_dir(dir) {
            return Err("History folder unavailable");
        }
        if !actual_duration.is_finite()
            || (actual_duration - request.duration).abs() >= 1.0
            || resume_pos(request.time_pos, actual_duration) <= 0.0
        {
            return Ok(None);
        }
        let text = read_history(&dir.join("neon-history.jsonl"))?;
        Ok(parse_watch_history(&text, MAX_HISTORY_RECORDS)
            .into_iter()
            .find(|entry| entry.path == request.path)
            .filter(|entry| request.matches(entry))
            .map(|entry| entry.time_pos))
    }

    pub fn entries(config_dir: Option<&Path>) -> Result<Vec<HistoryEntry>, &'static str> {
        let Some(dir) = config_dir else {
            return Ok(Vec::new());
        };
        if !valid_state_dir(dir) {
            return Err("History folder unavailable");
        }
        let text = read_history(&dir.join("neon-history.jsonl"))?;
        Ok(parse_watch_history(&text, MAX_HISTORY_RECORDS)
            .into_iter()
            .filter(|item| {
                local_path(&item.path).is_some()
                    && Path::new(&item.path).is_absolute()
                    && Path::new(&item.path).is_file()
                    && resume_pos(item.time_pos, item.duration) > 0.0
            })
            .take(5)
            .collect())
    }
}

fn eligible(media: &TrackedMedia) -> bool {
    media.path.len() <= MAX_HISTORY_PATH_BYTES
        && local_path(&media.path).is_some()
        && media.duration.is_finite()
        && media.duration > 30.0
        && media.time_pos.is_finite()
        && media.time_pos > 5.0
}

fn history_line(media: &TrackedMedia) -> String {
    serialize_history_line(
        &media.path,
        &media.title,
        resume_pos(media.time_pos, media.duration),
        media.duration,
    )
}

pub(crate) fn valid_state_dir(dir: &Path) -> bool {
    // A fallback path that is just the working directory is not necessarily a
    // player configuration. A real portable config may legitimately be cwd.
    dir.is_absolute()
        && (!std::env::current_dir().is_ok_and(|cwd| cwd == dir) || dir.join("neon.toml").is_file())
}

pub fn local_path(raw: &str) -> Option<String> {
    if raw.is_empty()
        || raw == "-"
        || raw.contains("://")
        || raw.starts_with("//")
        || raw.starts_with(r"\\")
    {
        return None;
    }
    std::path::absolute(raw)
        .ok()?
        .into_os_string()
        .into_string()
        .ok()
}

pub fn resume_pos(time_pos: f64, duration: f64) -> f64 {
    if duration > 30.0 && time_pos > 5.0 && time_pos < duration - 5.0 {
        time_pos
    } else {
        0.0
    }
}

fn read_history(path: &Path) -> Result<String, &'static str> {
    let text = match crate::state_io::read_text(path, MAX_HISTORY_BYTES as u64) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(_) => return Err("Cannot read history"),
    };
    validate_neon_history(&text).map_err(|_| "History contains invalid data")?;
    Ok(text)
}

struct HistoryLock {
    file: std::fs::File,
}

impl HistoryLock {
    #[cfg(test)]
    fn acquire(dir: &Path) -> Option<Self> {
        Self::acquire_with(dir, std::time::Duration::from_secs(2))
    }

    fn acquire_with(dir: &Path, wait: std::time::Duration) -> Option<Self> {
        let path = dir.join("neon-history.jsonl.lock");
        let file = crate::state_io::lock(&path, wait).ok()?;
        Some(Self { file })
    }
}

impl Drop for HistoryLock {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn active_checkpoint_is_throttled_and_keeps_recording() {
        let dir =
            std::env::temp_dir().join(format!("neon-history-checkpoint-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir(&dir).unwrap();
        let mut state = HistoryState::new(true);
        let started = state.last_checkpoint_attempt;
        let path = "/movies/movie.mkv";
        state.track(TrackedMedia {
            path: path.into(),
            title: "Movie".into(),
            time_pos: 25.,
            duration: 100.,
        });
        assert_eq!(
            state.checkpoint(Some(&dir), started + Duration::from_secs(29)),
            Ok(None)
        );
        assert!(!dir.join("neon-history.jsonl").exists());
        assert_eq!(
            state.checkpoint(Some(&dir), started + CHECKPOINT_INTERVAL),
            Ok(Some(25.))
        );
        assert_eq!(HistoryState::resume(&dir, path, 100.), Ok(Some(25.)));
        // An unchanged checkpoint must not overwrite an edit by a different process.
        let edited = serialize_history_line(path, "Movie", 40., 100.);
        std::fs::write(dir.join("neon-history.jsonl"), &edited).unwrap();
        assert_eq!(
            state.checkpoint(Some(&dir), started + CHECKPOINT_INTERVAL * 2),
            Ok(None)
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("neon-history.jsonl")).unwrap(),
            edited
        );
        state.position(50.);
        assert_eq!(
            state.checkpoint(Some(&dir), started + CHECKPOINT_INTERVAL * 2),
            Ok(Some(50.))
        );
        assert_eq!(HistoryState::resume(&dir, path, 100.), Ok(Some(50.)));
        state.position(70.);
        assert_eq!(state.persist(Some(&dir)), Ok(true));
        assert_eq!(HistoryState::resume(&dir, path, 100.), Ok(Some(70.)));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn checkpoint_respects_privacy_and_early_position_and_retries_failed_write() {
        let dir = std::env::temp_dir().join(format!(
            "neon-history-checkpoint-retry-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir(&dir).unwrap();
        let path = "/movies/movie.mkv";
        let saved = serialize_history_line(path, "Movie", 45., 100.);
        std::fs::write(dir.join("neon-history.jsonl"), &saved).unwrap();
        let mut state = HistoryState::new(true);
        let started = state.last_checkpoint_attempt;
        state.track(TrackedMedia {
            path: path.into(),
            title: "Movie".into(),
            time_pos: 4.,
            duration: 100.,
        });
        assert_eq!(
            state.checkpoint(Some(&dir), started + CHECKPOINT_INTERVAL),
            Ok(None)
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("neon-history.jsonl")).unwrap(),
            saved
        );
        state.position(20.);
        let held = HistoryLock::acquire(&dir).unwrap();
        assert_eq!(
            state.checkpoint(Some(&dir), started + CHECKPOINT_INTERVAL),
            Err("History busy or inaccessible")
        );
        drop(held);
        assert_eq!(
            state.checkpoint(
                Some(&dir),
                started + CHECKPOINT_INTERVAL + Duration::from_secs(1)
            ),
            Ok(None)
        );
        assert_eq!(
            state.checkpoint(Some(&dir), started + CHECKPOINT_INTERVAL * 2),
            Ok(Some(20.))
        );
        assert_eq!(HistoryState::resume(&dir, path, 100.), Ok(Some(20.)));
        state.position(99.);
        assert_eq!(
            state.checkpoint(Some(&dir), started + CHECKPOINT_INTERVAL * 3),
            Ok(Some(0.))
        );
        assert_eq!(HistoryState::resume(&dir, path, 100.), Ok(None));
        state.save = false;
        state.position(40.);
        assert_eq!(
            state.checkpoint(Some(&dir), started + CHECKPOINT_INTERVAL * 4),
            Ok(None)
        );
        assert_eq!(state.persist(Some(&dir)), Ok(false));
        assert_eq!(HistoryState::resume(&dir, path, 100.), Ok(None));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn continue_watching_filters_missing_files_before_limiting_results() {
        let dir =
            std::env::temp_dir().join(format!("neon-history-available-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let available = dir.join("available.mkv");
        std::fs::write(&available, "media").unwrap();
        let mut log = serialize_history_line(available.to_str().unwrap(), "Available", 20., 100.);
        for i in 0..60 {
            let missing = dir.join(format!("missing-{i}.mkv"));
            log = append_capped_history(
                &log,
                &serialize_history_line(missing.to_str().unwrap(), "Missing", 20., 100.),
                MAX_HISTORY_RECORDS,
            );
        }
        std::fs::write(dir.join("neon-history.jsonl"), log).unwrap();
        let entries = HistoryState::entries(Some(&dir)).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].path, available.to_str().unwrap());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn explicit_resume_requires_same_snapshot_and_duration() {
        let dir =
            std::env::temp_dir().join(format!("neon-explicit-history-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("film.mkv");
        let path = path.to_str().unwrap();
        let request = ResumeRequest::new(path.into(), 18.0, 40.0).unwrap();
        let history = dir.join("neon-history.jsonl");
        std::fs::write(&history, serialize_history_line(path, "Film", 18.0, 40.0)).unwrap();
        assert_eq!(
            HistoryState::resume_requested(&dir, &request, 40.0),
            Ok(Some(18.0))
        );
        assert_eq!(
            HistoryState::resume_requested(&dir, &request, 60.0),
            Ok(None)
        );
        std::fs::write(&history, serialize_history_line(path, "Film", 20.0, 40.0)).unwrap();
        assert_eq!(
            HistoryState::resume_requested(&dir, &request, 40.0),
            Ok(None)
        );
        assert!(ResumeRequest::new("https://example.invalid/file".into(), 18.0, 40.0).is_none());
        assert!(ResumeRequest::new(path.into(), 39.0, 40.0).is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn resume_preserves_credits_until_the_final_seconds() {
        assert_eq!(resume_pos(100.0, 200.0), 100.0);
        assert_eq!(resume_pos(100.0, 30.0), 0.0);
        assert_eq!(resume_pos(5.0, 200.0), 0.0);
        assert_eq!(resume_pos(190.0, 200.0), 190.0);
        assert_eq!(resume_pos(199.0, 200.0), 0.0);
        assert_eq!(resume_pos(0.0, 0.0), 0.0);
    }

    #[test]
    fn removal_checks_progress_under_lock_and_keeps_other_files() {
        let dir = std::env::temp_dir().join(format!("neon-forget-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let a = serialize_history_line("a", "A", 45., 120.);
        let b = serialize_history_line("b", "B", 65., 120.);
        std::fs::write(dir.join("neon-history.jsonl"), format!("{a}\n{b}\n")).unwrap();
        assert_eq!(HistoryState::resume(&dir, "a", 120.), Ok(Some(45.)));
        assert_eq!(HistoryState::resume(&dir, "a", 100.), Ok(None));
        assert!(!HistoryState::forget(&dir, Some(("a", 23., 120.))));
        let lock = HistoryLock::acquire(&dir).unwrap();
        assert!(!HistoryState::forget(&dir, None));
        drop(lock);
        assert!(HistoryState::forget(&dir, Some(("a", 45., 120.))));
        assert_eq!(HistoryState::resume(&dir, "a", 120.), Ok(None));
        assert_eq!(HistoryState::resume(&dir, "b", 120.), Ok(Some(65.)));
        assert!(HistoryState::forget(&dir, None));
        assert!(!dir.join("neon-history.jsonl").exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn successful_local_save_removes_old_network_history_rows() {
        let dir = std::env::temp_dir().join(format!("neon-history-network-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let signed = serialize_history_line(
            "https://cdn.invalid/movie.mkv?token=secret",
            "stream",
            25.,
            100.,
        );
        let local = serialize_history_line("/movies/prior.mkv", "prior", 45., 100.);
        std::fs::write(
            dir.join("neon-history.jsonl"),
            format!("{signed}\n{local}\n"),
        )
        .unwrap();
        let mut state = HistoryState::new(true);
        state.track(TrackedMedia {
            path: "/movies/next.mkv".into(),
            title: "next".into(),
            time_pos: 25.,
            duration: 100.,
        });
        state.persist(Some(&dir)).unwrap();
        let text = std::fs::read_to_string(dir.join("neon-history.jsonl")).unwrap();
        assert!(!text.contains("token=secret"));
        assert_eq!(parse_watch_history(&text, 20).len(), 2);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(dir.join("neon-history.jsonl"))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn history_lock_excludes_second_holder() {
        let dir = std::env::temp_dir().join(format!("neon-history-lock-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let first = HistoryLock::acquire_with(&dir, std::time::Duration::ZERO).expect("first lock");
        assert!(HistoryLock::acquire_with(&dir, std::time::Duration::ZERO).is_none());
        drop(first);
        assert!(HistoryLock::acquire_with(&dir, std::time::Duration::ZERO).is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn persist_keeps_entry_after_transient_lock_failure() {
        let dir = std::env::temp_dir().join(format!("neon-history-keep-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut state = HistoryState::new(true);
        state.track(TrackedMedia {
            path: "/movies/a.mkv".to_string(),
            title: "A".to_string(),
            time_pos: 50.0,
            duration: 100.0,
        });
        let held = HistoryLock::acquire_with(&dir, std::time::Duration::ZERO).expect("held lock");
        assert_eq!(
            state.persist(Some(&dir)),
            Err("History busy or inaccessible")
        );
        assert!(state.current.is_some());
        drop(held);
        state.persist(Some(&dir)).unwrap();
        assert!(state.current.is_none());
        let text = std::fs::read_to_string(dir.join("neon-history.jsonl")).unwrap();
        assert_eq!(parse_watch_history(&text, 10).len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_history_is_not_erased_by_a_new_save() {
        let dir = std::env::temp_dir().join(format!("neon-history-corrupt-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("neon-history.jsonl");
        std::fs::write(&path, "invalid json").unwrap();
        let mut state = HistoryState::new(true);
        state.track(TrackedMedia {
            path: "/movie.mkv".into(),
            title: "Movie".into(),
            time_pos: 50.0,
            duration: 120.0,
        });
        assert_eq!(
            state.persist(Some(&dir)),
            Err("History contains invalid data")
        );
        assert!(state.current.is_some());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "invalid json");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn pending_previous_file_cannot_be_overwritten_by_next_file_position() {
        let dir = std::env::temp_dir().join(format!("neon-history-queue-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let media = |path: &str, pos| TrackedMedia {
            path: path.to_owned(),
            title: path.to_owned(),
            time_pos: pos,
            duration: 100.,
        };
        let mut state = HistoryState::new(true);
        state.track(media("/a.mkv", 26.));
        state.position(27.);
        state.finish();
        state.position(1.); // No current item, e.g. a network stream.
        state.track(media("/b.mkv", 46.));
        state.persist(Some(&dir)).unwrap();
        assert_eq!(HistoryState::resume(&dir, "/a.mkv", 100.), Ok(Some(27.)));
        assert_eq!(HistoryState::resume(&dir, "/b.mkv", 100.), Ok(Some(46.)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn concurrent_history_writers_preserve_both_entries() {
        let dir = std::env::temp_dir().join(format!("neon-history-j06-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
        let mut handles = Vec::new();
        for idx in 0..2 {
            let dir = dir.clone();
            let barrier = barrier.clone();
            handles.push(std::thread::spawn(move || {
                let mut state = HistoryState::new(true);
                state.track(TrackedMedia {
                    path: format!("/movies/item-{idx}.mkv"),
                    title: format!("Item {idx}"),
                    time_pos: 40.0 + f64::from(idx),
                    duration: 120.0,
                });
                barrier.wait();
                state.persist(Some(&dir)).unwrap();
                assert!(state.current.is_none());
            }));
        }
        for handle in handles {
            handle.join().unwrap();
        }
        let text = std::fs::read_to_string(dir.join("neon-history.jsonl")).unwrap();
        let entries = parse_watch_history(&text, 10);
        assert_eq!(entries.len(), 2);
        let paths: std::collections::HashSet<_> = entries.into_iter().map(|e| e.path).collect();
        assert!(paths.contains("/movies/item-0.mkv"));
        assert!(paths.contains("/movies/item-1.mkv"));
        let leftovers: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn history_reader_distinguishes_missing_corrupt_and_complete_records() {
        let dir = std::env::temp_dir().join(format!("neon-history-reader-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("neon-history.jsonl");
        assert_eq!(read_history(&path).unwrap(), "");
        assert_eq!(HistoryState::resume(&dir, "/movie.mkv", 100.), Ok(None));
        std::fs::write(&path, "invalid").unwrap();
        assert_eq!(read_history(&path), Err("History contains invalid data"));
        assert_eq!(
            HistoryState::resume(&dir, "/movie.mkv", 100.),
            Err("History contains invalid data")
        );
        assert_eq!(
            HistoryState::entries(Some(&dir)),
            Err("History contains invalid data")
        );
        let line = serialize_history_line("/movie.mkv", "Movie", 20.0, 100.0);
        std::fs::write(&path, &line).unwrap();
        assert_eq!(read_history(&path).unwrap(), line);
        assert_eq!(
            HistoryState::resume(&dir, "/movie.mkv", 100.0),
            Ok(Some(20.0))
        );
        std::fs::remove_dir_all(dir).unwrap();
    }
}
