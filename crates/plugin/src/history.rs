use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use neon_core::history::{
    HistoryEntry, append_capped_history, parse_watch_history, serialize_history_line,
};

pub struct TrackedMedia {
    pub path: String,
    pub title: String,
    pub time_pos: f64,
    pub duration: f64,
}

pub struct HistoryState {
    pub save: bool,
    current: Option<TrackedMedia>,
    pending: Vec<TrackedMedia>,
}

impl HistoryState {
    pub fn new(save: bool) -> Self {
        Self {
            save,
            current: None,
            pending: Vec::new(),
        }
    }

    pub fn track(&mut self, media: TrackedMedia) {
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
        if let Some(old) = self.current.take() {
            self.pending.retain(|entry| entry.path != old.path);
            if self.pending.len() >= 16 {
                self.pending.remove(0);
            }
            self.pending.push(old);
        }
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

    pub fn retitle(&mut self, title: String) {
        if let Some(media) = &mut self.current {
            media.title = title;
        }
    }

    pub fn persist(&mut self, config_dir: Option<&Path>) {
        if !self.save {
            self.current = None;
            self.pending.clear();
            return;
        }
        let eligible = |media: &TrackedMedia| {
            local_path(&media.path).is_some()
                && media.duration.is_finite()
                && media.duration > 30.0
                && media.time_pos.is_finite()
                && media.time_pos > 5.0
        };
        if self.current.as_ref().is_some_and(|media| !eligible(media)) {
            self.current = None;
        }
        self.pending.retain(eligible);
        if self.current.is_none() && self.pending.is_empty() {
            return;
        }
        let Some(dir) = config_dir else { return };
        if !valid_state_dir(dir) {
            return;
        }
        let Some(_history_lock) = HistoryLock::acquire(dir) else {
            return;
        };
        let history_path = dir.join("neon-history.jsonl");
        let existing = match std::fs::symlink_metadata(&history_path) {
            Ok(_) => {
                let Some(text) = read_tail_utf8(&history_path, 256 * 1024) else {
                    return;
                };
                text
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(_) => return,
        };
        // Old or imported history can contain signed network URLs. Do not
        // continue propagating them when saving a local playback position.
        let mut updated: String = existing
            .split_inclusive('\n')
            .filter(|line| {
                parse_watch_history(line, 1)
                    .first()
                    .is_some_and(|entry| local_path(&entry.path).is_some())
            })
            .collect();
        for media in self.pending.iter().chain(self.current.iter()) {
            let saved_pos = resume_pos(media.time_pos, media.duration);
            let line = serialize_history_line(&media.path, &media.title, saved_pos, media.duration);
            updated = append_capped_history(&updated, &line, 200);
        }
        if updated == existing || Self::replace(dir, &updated) {
            self.current = None;
            self.pending.clear();
        }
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
        let Ok(text) = crate::state_io::read_text(&path, 4 * 1024 * 1024) else {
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

    pub fn resume(dir: &Path, path: &str, duration: f64) -> Option<f64> {
        if !valid_state_dir(dir) {
            return None;
        }
        let text = read_tail_utf8(&dir.join("neon-history.jsonl"), 256 * 1024)?;
        let item = parse_watch_history(&text, 200)
            .into_iter()
            .find(|e| e.path == path)?;
        let pos = resume_pos(item.time_pos, duration);
        (pos > 0. && (item.duration - duration).abs() < 1.).then_some(pos)
    }

    pub fn entries(config_dir: Option<&Path>) -> Vec<HistoryEntry> {
        config_dir
            .filter(|dir| valid_state_dir(dir))
            .and_then(|dir| read_tail_utf8(&dir.join("neon-history.jsonl"), 256 * 1024))
            .map(|s| {
                parse_watch_history(&s, 50)
                    .into_iter()
                    .filter(|item| {
                        local_path(&item.path).is_some()
                            && Path::new(&item.path).is_absolute()
                            && Path::new(&item.path).is_file()
                            && resume_pos(item.time_pos, item.duration) > 0.0
                    })
                    .take(5)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    }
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

fn read_tail_utf8(path: &Path, max_bytes: u64) -> Option<String> {
    let mut file = crate::state_io::open_read(path).ok()?;
    let len = file.metadata().ok()?.len();
    let mut skip_first_line = false;
    if len > max_bytes {
        file.seek(SeekFrom::Start(len - max_bytes)).ok()?;
        skip_first_line = true;
    }
    let mut buf = Vec::new();
    file.take(max_bytes).read_to_end(&mut buf).ok()?;
    let text = String::from_utf8_lossy(&buf);
    if skip_first_line {
        match text.find('\n') {
            Some(idx) => Some(text[idx + 1..].to_string()),
            None => Some(String::new()),
        }
    } else {
        Some(text.into_owned())
    }
}

struct HistoryLock {
    file: std::fs::File,
}

impl HistoryLock {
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
        assert_eq!(HistoryState::resume(&dir, "a", 120.), Some(45.));
        assert_eq!(HistoryState::resume(&dir, "a", 100.), None);
        assert!(!HistoryState::forget(&dir, Some(("a", 23., 120.))));
        let lock = HistoryLock::acquire(&dir).unwrap();
        assert!(!HistoryState::forget(&dir, None));
        drop(lock);
        assert!(HistoryState::forget(&dir, Some(("a", 45., 120.))));
        assert_eq!(HistoryState::resume(&dir, "a", 120.), None);
        assert_eq!(HistoryState::resume(&dir, "b", 120.), Some(65.));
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
        state.persist(Some(&dir));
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
        state.persist(Some(&dir));
        assert!(state.current.is_some());
        drop(held);
        state.persist(Some(&dir));
        assert!(state.current.is_none());
        let text = std::fs::read_to_string(dir.join("neon-history.jsonl")).unwrap();
        assert_eq!(parse_watch_history(&text, 10).len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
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
        state.persist(Some(&dir));
        assert_eq!(HistoryState::resume(&dir, "/a.mkv", 100.), Some(27.));
        assert_eq!(HistoryState::resume(&dir, "/b.mkv", 100.), Some(46.));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn j06_concurrent_history_writers_preserve_both_entries() {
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
                state.persist(Some(&dir));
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
    fn read_tail_utf8_no_newline_tail_is_empty_not_failure() {
        let dir = std::env::temp_dir().join(format!("neon-plugin-tail2-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("hist.jsonl");
        std::fs::write(&p, "x".repeat(5000)).unwrap();
        assert_eq!(read_tail_utf8(&p, 1024).as_deref(), Some(""));
        std::fs::write(&p, "{\"path\":\"/a.mkv\"}").unwrap();
        assert_eq!(
            read_tail_utf8(&p, 1024).as_deref(),
            Some("{\"path\":\"/a.mkv\"}")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_tail_utf8_skips_partial_first_line_when_truncated() {
        let dir = std::env::temp_dir().join(format!("neon-plugin-tail-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("hist.jsonl");
        std::fs::write(&p, "first-line\nsecond-line\nthird-line\n").unwrap();
        let full = read_tail_utf8(&p, 1024).unwrap();
        assert!(full.contains("first-line"));
        let tail = read_tail_utf8(&p, 20).unwrap();
        assert!(!tail.contains("first-line"));
        assert!(tail.contains("third-line"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
