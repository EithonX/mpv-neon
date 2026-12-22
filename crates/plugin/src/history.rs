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
}

impl HistoryState {
    pub fn new(save: bool) -> Self {
        Self {
            save,
            current: None,
        }
    }

    pub fn track(&mut self, media: TrackedMedia) {
        self.current = Some(media);
    }

    pub fn retitle(&mut self, title: String) {
        if let Some(media) = &mut self.current {
            media.title = title;
        }
    }

    pub fn persist(&mut self, config_dir: Option<&Path>) {
        let Some(media) = &self.current else {
            return;
        };
        if !self.save
            || media.path.contains("://")
            || media.path.is_empty()
            || media.duration <= 0.0
        {
            self.current = None;
            return;
        }
        let Some(dir) = config_dir else {
            return;
        };
        if !dir.is_absolute() || std::env::current_dir().is_ok_and(|cwd| cwd == dir) {
            return;
        }
        let saved_pos = resume_pos(media.time_pos, media.duration);
        let line = serialize_history_line(&media.path, &media.title, saved_pos, media.duration);
        let Some(_history_lock) = HistoryLock::acquire(dir) else {
            return;
        };
        let history_path = dir.join("neon-history.jsonl");
        let existing = match std::fs::metadata(&history_path) {
            Ok(_) => {
                let Some(text) = read_tail_utf8(&history_path, 256 * 1024) else {
                    return;
                };
                text
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(_) => return,
        };
        if media.time_pos <= 5.
            && parse_watch_history(&existing, 200).iter().any(|e| {
                e.path == media.path && e.time_pos > 5. && (e.duration - media.duration).abs() < 1.
            })
        {
            self.current = None;
            return;
        }
        let updated = append_capped_history(&existing, &line, 200);
        if Self::replace(dir, &updated) {
            self.current = None;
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
        let Ok(mut f) = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)
        else {
            return false;
        };
        use std::io::Write;
        let write_ok = f
            .write_all(updated.as_bytes())
            .and_then(|()| f.sync_all())
            .is_ok();
        drop(f);
        if !write_ok || std::fs::rename(&tmp_path, &history_path).is_err() {
            let _ = std::fs::remove_file(&tmp_path);
            return false;
        }
        true
    }

    pub fn forget(dir: &Path, item: Option<(&str, f64, f64)>) -> bool {
        if !dir.is_absolute() || std::env::current_dir().is_ok_and(|cwd| cwd == dir) {
            return false;
        }
        let Some(_lock) = HistoryLock::acquire_with(dir, std::time::Duration::ZERO) else {
            return false;
        };
        let path = dir.join("neon-history.jsonl");
        let Some((target, time, duration)) = item else {
            return std::fs::remove_file(path).is_ok();
        };
        if !std::fs::metadata(&path).is_ok_and(|m| m.len() <= 4 * 1024 * 1024) {
            return false;
        }
        let Ok(text) = std::fs::read_to_string(path) else {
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
        let text = read_tail_utf8(&dir.join("neon-history.jsonl"), 256 * 1024)?;
        let item = parse_watch_history(&text, 200)
            .into_iter()
            .find(|e| e.path == path)?;
        let pos = resume_pos(item.time_pos, duration);
        (pos > 0. && (item.duration - duration).abs() < 1.).then_some(pos)
    }

    pub fn entries(config_dir: Option<&Path>) -> Vec<HistoryEntry> {
        config_dir
            .and_then(|dir| read_tail_utf8(&dir.join("neon-history.jsonl"), 256 * 1024))
            .map(|s| {
                parse_watch_history(&s, 50)
                    .into_iter()
                    .filter(|item| {
                        local_path(&item.path).is_some()
                            && Path::new(&item.path).is_absolute()
                            && Path::new(&item.path).is_file()
                    })
                    .take(5)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    }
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
    let mut file = std::fs::File::open(path).ok()?;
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
        let file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)
            .ok()?;
        let deadline = std::time::Instant::now() + wait;
        loop {
            match file.try_lock() {
                Ok(()) => return Some(Self { file }),
                Err(std::fs::TryLockError::WouldBlock) => {
                    let remaining = deadline.saturating_duration_since(std::time::Instant::now());
                    if remaining.is_zero() {
                        return None;
                    }
                    std::thread::sleep(remaining.min(std::time::Duration::from_millis(10)));
                }
                Err(_) => return None,
            }
        }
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
