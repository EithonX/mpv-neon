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
        let Some(media) = self.current.take() else {
            return;
        };
        if !self.save {
            return;
        }
        let Some(dir) = config_dir else {
            return;
        };
        if !dir.is_absolute() || std::env::current_dir().is_ok_and(|cwd| cwd == dir) {
            return;
        }
        if media.path.is_empty() || media.duration <= 0.0 {
            return;
        }
        let saved_pos = resume_pos(media.time_pos, media.duration);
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
        let line = serialize_history_line(&media.path, &media.title, saved_pos, media.duration);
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
        }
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
        let idx = text.find('\n')?;
        Some(text[idx + 1..].to_string())
    } else {
        Some(text.into_owned())
    }
}

struct HistoryLock {
    path: PathBuf,
}

impl HistoryLock {
    fn acquire(dir: &Path) -> Option<Self> {
        Self::acquire_with(dir, 500)
    }

    fn acquire_with(dir: &Path, attempts: usize) -> Option<Self> {
        let path = dir.join("neon-history.jsonl.lock");
        for _ in 0..attempts.max(1) {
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
                    if stale {
                        let _ = std::fs::remove_file(&path);
                        continue;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                Err(_) => return None,
            }
        }
        None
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
        let first = HistoryLock::acquire_with(&dir, 1).expect("first lock");
        assert!(HistoryLock::acquire_with(&dir, 1).is_none());
        drop(first);
        assert!(HistoryLock::acquire_with(&dir, 1).is_some());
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
