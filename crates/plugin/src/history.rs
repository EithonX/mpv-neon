use std::path::Path;
use std::time::{Duration, Instant};

const CHECKPOINT_INTERVAL: Duration = Duration::from_secs(30);
const PENDING_RETRY_INTERVAL: Duration = Duration::from_millis(500);
const PENDING_BATCH: usize = 8;

use neon_core::history::{
    HISTORY_EPOCH_FILE, HistoryEntry, MAX_HISTORY_BYTES, MAX_HISTORY_PATH_BYTES,
    MAX_HISTORY_RECORDS, append_capped_history, bounded_history_title, new_history_id,
    parse_watch_history, serialize_history_line, serialize_history_record, valid_history_id,
    validate_neon_history,
};

#[derive(Clone)]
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
    #[serde(default)]
    pub record_id: Option<String>,
    #[serde(default)]
    pub restart: bool,
}

impl ResumeRequest {
    pub fn new(
        path: String,
        time_pos: f64,
        duration: f64,
        record_id: Option<String>,
    ) -> Option<Self> {
        let request = Self {
            path,
            time_pos,
            duration,
            record_id,
            restart: false,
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
            && self.record_id.as_deref().is_none_or(valid_history_id)
            && self.time_pos.is_finite()
            && self.duration.is_finite()
            && resume_pos(self.time_pos, self.duration) > 0.0
    }

    fn matches(&self, entry: &HistoryEntry) -> bool {
        self.path == entry.path
            && match self.record_id.as_deref() {
                Some(id) => entry.record_id.as_deref() == Some(id),
                None => (self.time_pos - entry.time_pos).abs() < 0.001,
            }
            && (self.duration - entry.duration).abs() < 0.001
    }
}

#[derive(Clone)]
struct Ownership {
    epoch: Option<String>,
    entry: Option<HistoryEntry>,
}

type Owner = Result<Ownership, &'static str>;

#[derive(Clone)]
struct Session {
    media: TrackedMedia,
    owner: Owner,
    restart: bool,
    progressed: bool,
}

impl Session {
    fn eligible(&self) -> bool {
        eligible(&self.media)
            || (self.media.time_pos <= 5.0
                && self.media.duration > 30.0
                && (self.restart || self.progressed)
                && self.owner.as_ref().is_ok_and(|o| o.entry.is_some()))
    }
}

pub struct HistoryState {
    pub save: bool,
    current: Option<Session>,
    pending: Vec<Session>,
    opening: Option<(String, Owner, bool)>,
    last_checkpoint_attempt: Instant,
    last_pending_attempt: Option<Instant>,
    overflowed: bool,
    checkpointed: Option<String>,
}

impl HistoryState {
    pub fn new(save: bool) -> Self {
        Self {
            save,
            current: None,
            pending: Vec::new(),
            opening: None,
            last_checkpoint_attempt: Instant::now(),
            last_pending_attempt: None,
            overflowed: false,
            checkpointed: None,
        }
    }

    pub fn begin(&mut self, dir: Option<&Path>, path: &str, restart: bool) {
        self.finish();
        let owner = capture_owner(dir, path);
        self.opening = Some((path.to_owned(), owner, restart));
    }

    pub fn track(&mut self, mut media: TrackedMedia, dir: Option<&Path>) {
        media
            .title
            .truncate(bounded_history_title(&media.title).len());
        if let Some(current) = &mut self.current
            && current.media.path == media.path
        {
            current.progressed |= media.time_pos > 5.0;
            current.media = media;
            return;
        }
        if self.current.is_some() {
            self.finish();
        }
        let (_, owner, restart) = self
            .opening
            .take()
            .filter(|(path, _, _)| path == &media.path)
            .unwrap_or_else(|| (media.path.clone(), capture_owner(dir, &media.path), false));
        self.current = Some(Session {
            progressed: media.time_pos > 5.0,
            media,
            owner,
            restart,
        });
    }

    pub fn request_restart(&mut self) {
        if let Some((_, _, restart)) = &mut self.opening {
            *restart = true;
        }
        if let Some(current) = &mut self.current {
            current.restart = true;
        }
    }

    pub fn mark_seek(&mut self) {
        if let Some(current) = &mut self.current
            && current.progressed
        {
            current.restart = true;
        }
    }

    pub fn finish(&mut self) {
        self.opening = None;
        if let Some(old) = self.current.take()
            && old.eligible()
            && self.checkpointed.as_ref() != Some(&history_line(&old.media))
        {
            self.pending
                .retain(|entry| !same_pending_owner(entry, &old));
            if self.pending.len() < MAX_HISTORY_RECORDS {
                self.pending.push(old);
            } else {
                self.overflowed = true;
            }
        }
        self.checkpointed = None;
    }

    pub fn take_overflow(&mut self) -> bool {
        std::mem::take(&mut self.overflowed)
    }

    pub fn try_persist_pending(
        &mut self,
        config_dir: Option<&Path>,
        now: Instant,
    ) -> Result<bool, &'static str> {
        if !self.save
            || !self.has_pending()
            || self
                .last_pending_attempt
                .is_some_and(|last| now.saturating_duration_since(last) < PENDING_RETRY_INTERVAL)
        {
            return Ok(false);
        }
        self.last_pending_attempt = Some(now);
        self.write_entries(config_dir, false, Duration::ZERO, PENDING_BATCH)
    }

    pub fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    pub fn forget_pending(&mut self, path: Option<&str>) {
        if let Some(path) = path {
            self.pending.retain(|entry| entry.media.path != path);
        } else {
            self.pending.clear();
        }
    }

    pub fn position(&mut self, time: f64) {
        if let Some(media) = &mut self.current
            && time.is_finite()
            && time >= 0.0
            && time <= media.media.duration + 0.5
        {
            media.media.time_pos = time;
            media.progressed |= time > 5.0;
        }
    }

    pub fn retitle(&mut self, title: &str) {
        if let Some(media) = &mut self.current {
            media.media.title = bounded_history_title(title).to_owned();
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
        let Some(current) = self.current.as_ref().filter(|media| media.eligible()) else {
            return Ok(None);
        };
        let line = history_line(&current.media);
        if self.checkpointed.as_ref() == Some(&line) {
            return Ok(None);
        }
        let position = resume_pos(current.media.time_pos, current.media.duration);
        self.last_checkpoint_attempt = now;
        self.write_entries(config_dir, true, Duration::ZERO, MAX_HISTORY_RECORDS)?;
        self.checkpointed = Some(line);
        Ok(Some(position))
    }

    pub fn persist(&mut self, config_dir: Option<&Path>) -> Result<bool, &'static str> {
        if !self.save {
            self.current = None;
            self.pending.clear();
            self.opening = None;
            self.checkpointed = None;
            return Ok(false);
        }
        let line = self
            .current
            .as_ref()
            .filter(|media| media.eligible())
            .map(|s| history_line(&s.media));
        let line = line.filter(|line| self.checkpointed.as_ref() != Some(line));
        let saved = self.write_entries(
            config_dir,
            line.is_some(),
            Duration::from_secs(2),
            MAX_HISTORY_RECORDS,
        )?;
        self.current = None;
        self.checkpointed = None;
        Ok(saved)
    }

    fn write_entries(
        &mut self,
        config_dir: Option<&Path>,
        current: bool,
        lock_wait: Duration,
        pending_limit: usize,
    ) -> Result<bool, &'static str> {
        self.pending.retain(Session::eligible);
        if !current && self.pending.is_empty() {
            return Ok(false);
        }
        let dir = config_dir
            .filter(|dir| valid_state_dir(dir))
            .ok_or("History folder unavailable")?;
        let _history_lock = HistoryLock::for_write(dir, lock_wait)?;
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
        let epoch = read_epoch(dir)?;
        let processed = self.pending.len().min(pending_limit);
        let mut rejected = None;
        let mut current_owner = None;
        let mut wrote = false;
        for session in self
            .pending
            .iter()
            .take(processed)
            .chain(self.current.iter().filter(|_| current))
        {
            match write_session(session, &mut updated, &epoch) {
                Ok(owner) => {
                    wrote = true;
                    current_owner = Some(owner);
                }
                Err(error) => {
                    rejected = Some(error);
                    current_owner = None;
                }
            }
        }
        if wrote && updated != existing && !Self::replace(dir, "neon-history.jsonl", &updated) {
            return Err("Cannot save history");
        }
        self.pending.drain(..processed);
        if current && let Some(session) = &mut self.current {
            session.owner = current_owner.ok_or(rejected.unwrap_or("Cannot save history"));
        }
        if let Some(error) = rejected {
            if current {
                self.checkpointed = self.current.as_ref().map(|s| history_line(&s.media));
            }
            return Err(error);
        }
        Ok(wrote)
    }

    fn replace(dir: &Path, name: &str, updated: &str) -> bool {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let tmp_path = dir.join(format!("{name}.{}.{stamp}.tmp", std::process::id()));
        crate::state_io::replace_private(&dir.join(name), &tmp_path, updated.as_bytes()).is_ok()
    }

    fn advance_epoch(dir: &Path) -> bool {
        new_history_id().is_ok_and(|id| Self::replace(dir, HISTORY_EPOCH_FILE, &id))
    }

    pub fn forget(dir: &Path, item: Option<(&str, f64, f64, Option<&str>)>) -> bool {
        if !valid_state_dir(dir) {
            return false;
        }
        let Some(_lock) = HistoryLock::acquire_with(dir, std::time::Duration::ZERO) else {
            return false;
        };
        let path = dir.join("neon-history.jsonl");
        let Some((target, time, duration, record_id)) = item else {
            return Self::advance_epoch(dir) && crate::state_io::remove_regular(&path).is_ok();
        };
        let Ok(text) = read_history(&path) else {
            return false;
        };
        let Some(latest) = parse_watch_history(&text, MAX_HISTORY_RECORDS)
            .into_iter()
            .find(|entry| entry.path == target)
        else {
            return false;
        };
        if (latest.duration - duration).abs() > 0.001
            || match record_id {
                Some(id) => latest.record_id.as_deref() != Some(id),
                None => (latest.time_pos - time).abs() > 0.001,
            }
        {
            return false;
        }
        let output: String = text
            .split_inclusive('\n')
            .filter(|line| {
                parse_watch_history(line, 1)
                    .first()
                    .is_none_or(|entry| entry.path != target)
            })
            .collect();
        Self::advance_epoch(dir) && Self::replace(dir, "neon-history.jsonl", &output)
    }

    #[cfg(test)]
    pub fn resume(dir: &Path, path: &str, duration: f64) -> Result<Option<f64>, &'static str> {
        Self::resume_entry(dir, path, duration).map(|entry| entry.map(|e| e.time_pos))
    }

    pub fn resume_entry(
        dir: &Path,
        path: &str,
        duration: f64,
    ) -> Result<Option<HistoryEntry>, &'static str> {
        if !valid_state_dir(dir) {
            return Err("History folder unavailable");
        }
        let text = read_history(&dir.join("neon-history.jsonl"))?;
        Ok(parse_watch_history(&text, MAX_HISTORY_RECORDS)
            .into_iter()
            .find(|e| e.path == path)
            .filter(|e| {
                resume_pos(e.time_pos, duration) > 0.0 && (e.duration - duration).abs() < 1.0
            }))
    }

    pub fn current_record_id(&self) -> Option<&str> {
        self.current
            .as_ref()?
            .owner
            .as_ref()
            .ok()?
            .entry
            .as_ref()?
            .record_id
            .as_deref()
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
            .filter(|entry| {
                request.matches(entry) && resume_pos(entry.time_pos, actual_duration) > 0.0
            })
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

fn read_epoch(dir: &Path) -> Result<Option<String>, &'static str> {
    match crate::state_io::read_text(&dir.join(HISTORY_EPOCH_FILE), 32) {
        Ok(id) if valid_history_id(&id) => Ok(Some(id)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        _ => Err("Cannot read history deletion marker"),
    }
}

fn same_pending_owner(a: &Session, b: &Session) -> bool {
    a.media.path == b.media.path
        && (a.media.duration - b.media.duration).abs() < 1.0
        && match (&a.owner, &b.owner) {
            (Ok(a), Ok(b)) => match (&a.entry, &b.entry) {
                (Some(first), Some(second)) => match (&first.record_id, &second.record_id) {
                    (Some(first), Some(second)) => first == second,
                    (None, None) => a.epoch == b.epoch && first == second,
                    _ => false,
                },
                (None, None) => a.epoch == b.epoch,
                _ => false,
            },
            _ => false,
        }
}

fn capture_owner(dir: Option<&Path>, path: &str) -> Owner {
    let dir = dir
        .filter(|dir| valid_state_dir(dir))
        .ok_or("History folder unavailable")?;
    let epoch = read_epoch(dir)?;
    let entry = parse_watch_history(
        &read_history(&dir.join("neon-history.jsonl"))?,
        MAX_HISTORY_RECORDS,
    )
    .into_iter()
    .find(|e| e.path == path);
    if read_epoch(dir)? != epoch {
        return Err("History changed during file open");
    }
    Ok(Ownership { epoch, entry })
}

fn write_session(session: &Session, updated: &mut String, epoch: &Option<String>) -> Owner {
    let owner = session.owner.as_ref().map_err(|error| *error)?;
    let media = &session.media;
    let existing = parse_watch_history(updated, MAX_HISTORY_RECORDS)
        .into_iter()
        .find(|e| e.path == media.path);
    let same = match (&owner.entry, &existing) {
        (Some(before), Some(now)) => {
            (before.duration - now.duration).abs() < 0.001
                && match before.record_id.as_deref() {
                    Some(id) => now.record_id.as_deref() == Some(id),
                    None => {
                        now.record_id.is_none()
                            && owner.epoch == *epoch
                            && (before.time_pos - now.time_pos).abs() < 0.001
                    }
                }
        }
        (None, None) => owner.epoch == *epoch,
        (None, Some(now)) => owner.epoch == *epoch && (now.duration - media.duration).abs() < 1.0,
        (Some(_), None) => false,
    };
    if !same {
        return Err("History changed or removed in another session");
    }
    let id = match existing
        .as_ref()
        .filter(|e| (e.duration - media.duration).abs() < 1.0)
        .and_then(|e| e.record_id.clone())
    {
        Some(id) => id,
        None => new_history_id().map_err(|_| "Cannot create history identity")?,
    };
    let line = serialize_history_record(
        &media.path,
        &media.title,
        resume_pos(media.time_pos, media.duration),
        media.duration,
        Some(&id),
    );
    *updated = append_capped_history(updated, &line, MAX_HISTORY_RECORDS);
    Ok(Ownership {
        epoch: epoch.clone(),
        entry: parse_watch_history(&line, 1).pop(),
    })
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
        Self::for_write(dir, wait).ok()
    }

    fn for_write(dir: &Path, wait: Duration) -> Result<Self, &'static str> {
        let path = dir.join("neon-history.jsonl.lock");
        let file = crate::state_io::lock(&path, wait).map_err(|e| {
            if e.kind() == std::io::ErrorKind::WouldBlock {
                if wait.is_zero() {
                    "History save waiting for another window"
                } else {
                    "History still busy; unsaved positions not written"
                }
            } else {
                "History inaccessible"
            }
        })?;
        Ok(Self { file })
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

    fn local_fixture(name: &str) -> (std::path::PathBuf, TrackedMedia) {
        let dir = std::env::temp_dir().join(format!("neon-history-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir(&dir).unwrap();
        let media = TrackedMedia {
            path: dir.join("movie.mkv").to_str().unwrap().to_owned(),
            title: "Movie".into(),
            time_pos: 50.,
            duration: 100.,
        };
        (dir, media)
    }

    fn seed(dir: &Path, media: &TrackedMedia) -> HistoryEntry {
        let mut state = HistoryState::new(true);
        state.track(media.clone(), Some(dir));
        assert_eq!(state.persist(Some(dir)), Ok(true));
        parse_watch_history(&read_history(&dir.join("neon-history.jsonl")).unwrap(), 1)
            .pop()
            .unwrap()
    }

    #[test]
    fn routine_contention_queues_multiple_files_and_retries_after_release() {
        let (dir, mut media) = local_fixture("nonblocking");
        let mut state = HistoryState::new(true);
        state.track(media.clone(), Some(&dir));
        let lock = HistoryLock::acquire(&dir).unwrap();
        state.finish();
        let before = Instant::now();
        assert_eq!(
            state.try_persist_pending(Some(&dir), before),
            Err("History save waiting for another window")
        );
        assert!(before.elapsed() < Duration::from_millis(250));
        let first = media.path.clone();
        media.path = dir.join("next.mkv").to_str().unwrap().to_owned();
        state.begin(Some(&dir), &media.path, false);
        state.track(media.clone(), Some(&dir));
        state.finish();
        assert_eq!(state.pending.len(), 2);
        assert_eq!(
            state.try_persist_pending(Some(&dir), before + Duration::from_millis(100)),
            Ok(false)
        );
        drop(lock);
        assert_eq!(
            state.try_persist_pending(Some(&dir), before + PENDING_RETRY_INTERVAL),
            Ok(true)
        );
        assert!(!state.has_pending());
        assert_eq!(HistoryState::resume(&dir, &first, 100.), Ok(Some(50.)));
        assert_eq!(HistoryState::resume(&dir, &media.path, 100.), Ok(Some(50.)));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn full_pending_queue_preserves_accepted_sessions_and_coalesces_same_incarnation() {
        let (dir, mut media) = local_fixture("queue-full");
        let mut state = HistoryState::new(true);
        for idx in 0..MAX_HISTORY_RECORDS {
            media.path = dir.join(format!("{idx}.mkv")).to_str().unwrap().to_owned();
            state.track(media.clone(), Some(&dir));
            state.finish();
        }
        assert_eq!(state.pending.len(), MAX_HISTORY_RECORDS);
        media.path = dir.join("overflow.mkv").to_str().unwrap().to_owned();
        state.track(media.clone(), Some(&dir));
        state.finish();
        assert!(state.take_overflow());
        assert!(!state.take_overflow());
        assert_eq!(state.pending.len(), MAX_HISTORY_RECORDS);
        media.path = dir.join("0.mkv").to_str().unwrap().to_owned();
        media.time_pos = 70.;
        state.track(media.clone(), Some(&dir));
        state.finish();
        assert!(!state.take_overflow());
        assert_eq!(state.pending.len(), MAX_HISTORY_RECORDS);
        let now = Instant::now();
        assert_eq!(state.try_persist_pending(Some(&dir), now), Ok(true));
        assert_eq!(state.pending.len(), MAX_HISTORY_RECORDS - PENDING_BATCH);
        assert_eq!(state.persist(Some(&dir)), Ok(true));
        assert!(!state.has_pending());
        let entries = parse_watch_history(
            &read_history(&dir.join("neon-history.jsonl")).unwrap(),
            MAX_HISTORY_RECORDS,
        );
        assert_eq!(entries.len(), MAX_HISTORY_RECORDS);
        assert_eq!(HistoryState::resume(&dir, &media.path, 100.), Ok(Some(70.)));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn deliberate_restart_clears_saved_position_but_brief_open_keeps_it() {
        let (dir, mut media) = local_fixture("restart");
        let first = seed(&dir, &media);
        let mut state = HistoryState::new(true);
        media.time_pos = 2.;
        state.track(media.clone(), Some(&dir));
        assert_eq!(state.persist(Some(&dir)), Ok(false));
        assert_eq!(HistoryState::resume(&dir, &media.path, 100.), Ok(Some(50.)));
        state.begin(Some(&dir), &media.path, true);
        state.track(media.clone(), Some(&dir));
        assert_eq!(state.persist(Some(&dir)), Ok(true));
        assert_eq!(HistoryState::resume(&dir, &media.path, 100.), Ok(None));
        let current =
            parse_watch_history(&read_history(&dir.join("neon-history.jsonl")).unwrap(), 1)
                .pop()
                .unwrap();
        assert_eq!(current.record_id, first.record_id);
        media.time_pos = 55.;
        seed(&dir, &media);
        state.track(media.clone(), Some(&dir));
        state.position(2.);
        assert_eq!(state.persist(Some(&dir)), Ok(true));
        assert_eq!(HistoryState::resume(&dir, &media.path, 100.), Ok(None));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn progress_churn_preserves_identity_but_forget_wins_over_live_writer() {
        let (dir, mut media) = local_fixture("forget-live");
        let first = seed(&dir, &media);
        let request =
            ResumeRequest::new(media.path.clone(), 50., 100., first.record_id.clone()).unwrap();
        let mut state = HistoryState::new(true);
        state.track(media.clone(), Some(&dir));
        media.time_pos = 60.;
        let advanced = seed(&dir, &media);
        assert_eq!(first.record_id, advanced.record_id);
        assert_eq!(
            HistoryState::resume_requested(&dir, &request, 100.),
            Ok(Some(60.))
        );
        assert!(HistoryState::forget(
            &dir,
            Some((&media.path, 50., 100., first.record_id.as_deref()))
        ));
        state.position(80.);
        assert_eq!(
            state.checkpoint(
                Some(&dir),
                state.last_checkpoint_attempt + CHECKPOINT_INTERVAL
            ),
            Err("History changed or removed in another session")
        );
        assert_eq!(HistoryState::resume(&dir, &media.path, 100.), Ok(None));
        let new = seed(&dir, &media);
        assert_ne!(new.record_id, first.record_id);
        assert!(!HistoryState::forget(
            &dir,
            Some((&media.path, 50., 100., first.record_id.as_deref()))
        ));
        assert_eq!(
            HistoryState::resume_requested(&dir, &request, 100.),
            Ok(None)
        );
        state.position(90.);
        assert_eq!(
            state.persist(Some(&dir)),
            Err("History changed or removed in another session")
        );
        assert_eq!(HistoryState::resume(&dir, &media.path, 100.), Ok(Some(60.)));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn deletion_epoch_protects_absent_at_load_aba_without_path_tombstones() {
        let (dir, media) = local_fixture("forget-aba");
        let mut old = HistoryState::new(true);
        old.begin(Some(&dir), &media.path, false);
        let record = seed(&dir, &media);
        assert!(HistoryState::forget(
            &dir,
            Some((&media.path, 50., 100., record.record_id.as_deref()))
        ));
        old.track(media.clone(), Some(&dir));
        assert_eq!(
            old.persist(Some(&dir)),
            Err("History changed or removed in another session")
        );
        assert_eq!(HistoryState::resume(&dir, &media.path, 100.), Ok(None));
        let marker = std::fs::read_to_string(dir.join(HISTORY_EPOCH_FILE)).unwrap();
        assert!(valid_history_id(&marker));
        assert!(!marker.contains(&media.path));
        let mut other = media.clone();
        other.path = dir.join("other.mkv").to_str().unwrap().to_owned();
        let first = seed(&dir, &media);
        let mut unaffected = HistoryState::new(true);
        unaffected.track(media.clone(), Some(&dir));
        let other_record = seed(&dir, &other);
        assert!(HistoryState::forget(
            &dir,
            Some((&other.path, 50., 100., other_record.record_id.as_deref()))
        ));
        unaffected.position(70.);
        assert_eq!(unaffected.persist(Some(&dir)), Ok(true));
        let entry = parse_watch_history(&read_history(&dir.join("neon-history.jsonl")).unwrap(), 1)
            .pop()
            .unwrap();
        assert_eq!(entry.record_id, first.record_id);
        assert_eq!(entry.time_pos, 70.);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn active_checkpoint_is_throttled_and_keeps_recording() {
        let dir =
            std::env::temp_dir().join(format!("neon-history-checkpoint-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir(&dir).unwrap();
        let mut state = HistoryState::new(true);
        let started = state.last_checkpoint_attempt;
        let path = "/movies/movie.mkv";
        state.track(
            TrackedMedia {
                path: path.into(),
                title: "Movie".into(),
                time_pos: 25.,
                duration: 100.,
            },
            Some(&dir),
        );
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
        let id = parse_watch_history(&read_history(&dir.join("neon-history.jsonl")).unwrap(), 1)[0]
            .record_id
            .clone();
        let edited = serialize_history_record(path, "Movie", 40., 100., id.as_deref());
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
        state.track(
            TrackedMedia {
                path: path.into(),
                title: "Movie".into(),
                time_pos: 4.,
                duration: 100.,
            },
            Some(&dir),
        );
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
            Err("History save waiting for another window")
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
        let request = ResumeRequest::new(path.into(), 18.0, 40.0, None).unwrap();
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
        assert!(
            ResumeRequest::new("https://example.invalid/file".into(), 18.0, 40.0, None).is_none()
        );
        assert!(ResumeRequest::new(path.into(), 39.0, 40.0, None).is_none());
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
        assert!(!HistoryState::forget(&dir, Some(("a", 23., 120., None))));
        let lock = HistoryLock::acquire(&dir).unwrap();
        assert!(!HistoryState::forget(&dir, None));
        drop(lock);
        assert!(HistoryState::forget(&dir, Some(("a", 45., 120., None))));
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
        state.track(
            TrackedMedia {
                path: "/movies/next.mkv".into(),
                title: "next".into(),
                time_pos: 25.,
                duration: 100.,
            },
            Some(&dir),
        );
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
        state.track(
            TrackedMedia {
                path: "/movies/a.mkv".to_string(),
                title: "A".to_string(),
                time_pos: 50.0,
                duration: 100.0,
            },
            Some(&dir),
        );
        let held = HistoryLock::acquire_with(&dir, std::time::Duration::ZERO).expect("held lock");
        assert_eq!(
            state.persist(Some(&dir)),
            Err("History still busy; unsaved positions not written")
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
        state.track(
            TrackedMedia {
                path: "/movie.mkv".into(),
                title: "Movie".into(),
                time_pos: 50.0,
                duration: 120.0,
            },
            Some(&dir),
        );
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
        state.track(media("/a.mkv", 26.), Some(&dir));
        state.position(27.);
        state.finish();
        state.position(1.); // No current item, e.g. a network stream.
        state.track(media("/b.mkv", 46.), Some(&dir));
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
                state.track(
                    TrackedMedia {
                        path: format!("/movies/item-{idx}.mkv"),
                        title: format!("Item {idx}"),
                        time_pos: 40.0 + f64::from(idx),
                        duration: 120.0,
                    },
                    Some(&dir),
                );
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
