use std::path::{Path, PathBuf};
use std::time::Instant;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct PersistedPrefs {
    pub volume: Option<f64>,
    pub saved_speed: Option<f64>,
}

pub struct PrefsStore {
    path: Option<PathBuf>,
    state: PersistedPrefs,
    dirty: bool,
    last_change: Option<Instant>,
}

impl PrefsStore {
    pub fn load(config_dir: &Path) -> Self {
        if !config_dir.is_absolute() || std::env::current_dir().is_ok_and(|cwd| cwd == config_dir) {
            return Self::in_memory();
        }
        let path = config_dir.join("neon-state.json");
        let state = std::fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str::<PersistedPrefs>(&s).ok())
            .unwrap_or_default();
        Self {
            path: Some(path),
            state,
            dirty: false,
            last_change: None,
        }
    }

    pub fn in_memory() -> Self {
        Self {
            path: None,
            state: PersistedPrefs::default(),
            dirty: false,
            last_change: None,
        }
    }

    pub fn volume(&self) -> Option<f64> {
        self.state.volume
    }

    pub fn set_volume(&mut self, vol: f64) {
        let clamped = vol.clamp(0.0, 200.0);
        if self
            .state
            .volume
            .is_some_and(|v| (v - clamped).abs() < 0.01)
        {
            return;
        }
        self.state.volume = Some(clamped);
        self.dirty = true;
        self.last_change = Some(Instant::now());
    }

    pub fn toggle_speed(&mut self, current_speed: f64) -> f64 {
        if (current_speed - 1.0).abs() > 0.01 {
            self.state.saved_speed = Some(current_speed);
            self.dirty = true;
            self.last_change = Some(Instant::now());
            1.0
        } else {
            self.state.saved_speed.unwrap_or(1.5)
        }
    }

    pub fn flush_if_due(&mut self) {
        if !self.dirty {
            return;
        }
        if let Some(t) = self.last_change
            && t.elapsed().as_millis() >= 800
        {
            self.flush_now();
        }
    }

    pub fn flush_now(&mut self) {
        if !self.dirty {
            return;
        }
        let Some(ref path) = self.path else {
            self.dirty = false;
            self.last_change = None;
            return;
        };
        let Ok(json) = serde_json::to_string_pretty(&self.state) else {
            return;
        };
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        use std::io::Write;
        let tmp = path.with_extension(format!("json.{}.tmp", std::process::id()));
        let result = std::fs::File::create_new(&tmp).and_then(|mut file| {
            file.write_all(json.as_bytes())?;
            file.sync_all()?;
            drop(file);
            std::fs::rename(&tmp, path)
        });
        if let Err(e) = result {
            let _ = std::fs::remove_file(tmp);
            self.last_change = Some(Instant::now());
            eprintln!("Neon preferences pending: {e}");
        } else {
            self.dirty = false;
            self.last_change = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn speed_toggle_and_atomic_persistence_work() {
        let dir = std::env::temp_dir().join(format!("neon-prefs-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut store = PrefsStore::load(&dir);
        store.set_volume(82.0);
        assert!((store.toggle_speed(1.5) - 1.0).abs() < 0.001);
        assert!((store.toggle_speed(1.0) - 1.5).abs() < 0.001);
        store.flush_now();

        let reloaded = PrefsStore::load(&dir);
        assert_eq!(reloaded.volume(), Some(82.0));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn in_memory_store_tracks_state_without_disk_writes() {
        let mut store = PrefsStore::in_memory();
        store.set_volume(65.0);
        assert_eq!(store.volume(), Some(65.0));
        store.flush_now();
        assert!(!store.dirty);
    }
}
