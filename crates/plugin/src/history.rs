use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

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
        if !self.save || media.path.is_empty() || media.duration <= 0.0 {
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
        let updated = append_capped_history(&existing, &line, 200);
        let tmp_path = dir.join(format!("neon-history.jsonl.{}.tmp", std::process::id()));
        let write_ok = std::fs::File::create(&tmp_path)
            .and_then(|mut f| {
                use std::io::Write;
                f.write_all(updated.as_bytes())?;
                f.sync_all()
            })
            .is_ok();
        if !write_ok || std::fs::rename(&tmp_path, &history_path).is_err() {
            let _ = std::fs::remove_file(&tmp_path);
            return;
        }
        self.current = None;
    }

    pub fn entries(config_dir: Option<&Path>) -> Vec<HistoryEntry> {
        config_dir
            .and_then(|dir| {
                let neon_hist = dir.join("neon-history.jsonl");
                if neon_hist.is_file() {
                    read_tail_utf8(&neon_hist, 256 * 1024)
                } else {
                    read_tail_utf8(&dir.join("watch-history"), 256 * 1024)
                }
            })
            .map(|s| {
                parse_watch_history(&s, 50)
                    .into_iter()
                    .filter(|item| {
                        crate::cache_ctrl::is_network_path(&item.path)
                            || Path::new(&item.path).is_file()
                    })
                    .take(5)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    }
}

pub fn resume_pos(time_pos: f64, duration: f64) -> f64 {
    if duration > 30.0 && time_pos > 5.0 && time_pos < duration * 0.95 {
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
    path: PathBuf,
}

impl HistoryLock {
    fn acquire(dir: &Path) -> Option<Self> {
        Self::acquire_with(dir, std::time::Duration::from_secs(2))
    }

    fn acquire_with(dir: &Path, wait: std::time::Duration) -> Option<Self> {
        let path = dir.join("neon-history.jsonl.lock");
        let deadline = std::time::Instant::now() + wait;
        loop {
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
            {
                Ok(mut file) => {
                    use std::io::Write;
                    let _ = writeln!(file, "{}", std::process::id());
                    return Some(Self { path });
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    let stale = std::fs::metadata(&path)
                        .and_then(|m| m.modified())
                        .ok()
                        .and_then(|t| t.elapsed().ok())
                        .is_some_and(|age| age.as_secs() >= 10);
                    if stale && std::fs::remove_file(&path).is_ok() {
                        continue;
                    }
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
        let _ = std::fs::remove_file(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resume_pos_only_inside_the_middle_of_long_media() {
        assert_eq!(resume_pos(100.0, 200.0), 100.0);
        assert_eq!(resume_pos(100.0, 30.0), 0.0);
        assert_eq!(resume_pos(5.0, 200.0), 0.0);
        assert_eq!(resume_pos(190.0, 200.0), 0.0);
        assert_eq!(resume_pos(0.0, 0.0), 0.0);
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
