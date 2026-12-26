use std::path::{Path, PathBuf};
use std::time::Instant;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct PersistedPrefs {
    pub volume: Option<f64>,
    pub saved_speed: Option<f64>,
}

impl PersistedPrefs {
    fn sanitize(&mut self) {
        self.volume = self
            .volume
            .filter(|v| v.is_finite())
            .map(|v| v.clamp(0.0, 200.0));
        self.saved_speed = self.saved_speed.filter(|v| valid_speed(*v));
    }
}

fn valid_speed(speed: f64) -> bool {
    speed.is_finite() && (0.1..=10.0).contains(&speed)
}

fn preserve_corrupt_state(path: &Path) -> Option<PathBuf> {
    for suffix in 0..100 {
        let backup = if suffix == 0 {
            path.with_extension("json.corrupt")
        } else {
            path.with_extension(format!("json.corrupt.{suffix}"))
        };
        match crate::state_io::move_regular_vacant(path, &backup) {
            Ok(()) => return Some(backup),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(_) => return None,
        }
    }
    None
}

pub struct PrefsStore {
    path: Option<PathBuf>,
    state: PersistedPrefs,
    dirty: [bool; 2],
    last_change: Option<Instant>,
}

impl PrefsStore {
    pub fn load(config_dir: &Path) -> Self {
        if !crate::history::valid_state_dir(config_dir) {
            return Self::in_memory();
        }
        let path = config_dir.join("neon-state.json");
        let (mut state, writable) = match crate::state_io::read_text(&path, 64 * 1024) {
            Ok(text) => match serde_json::from_str::<PersistedPrefs>(&text) {
                Ok(state) => (state, true),
                Err(e) => {
                    match crate::state_io::lock(
                        &config_dir.join("neon-state.json.lock"),
                        std::time::Duration::from_millis(150),
                    ) {
                        Ok(_lock) => match crate::state_io::read_text(&path, 64 * 1024) {
                            Ok(latest) => match serde_json::from_str::<PersistedPrefs>(&latest) {
                                Ok(state) => (state, true),
                                Err(_) => {
                                    let backup = preserve_corrupt_state(&path);
                                    if let Some(ref backup) = backup {
                                        eprintln!(
                                            "neon: corrupt neon-state.json ({e}); preserved as {}",
                                            backup.display()
                                        );
                                    }
                                    (PersistedPrefs::default(), backup.is_some())
                                }
                            },
                            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                                (PersistedPrefs::default(), true)
                            }
                            Err(_) => (PersistedPrefs::default(), false),
                        },
                        // A busy player may be replacing its state. Retry only
                        // when a preference really changes, under the usual lock.
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            (PersistedPrefs::default(), true)
                        }
                        Err(_) => (PersistedPrefs::default(), false),
                    }
                }
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (PersistedPrefs::default(), true),
            Err(e) => {
                eprintln!("neon: could not read neon-state.json ({e}); preferences kept in memory");
                (PersistedPrefs::default(), false)
            }
        };
        state.sanitize();
        Self {
            path: writable.then_some(path),
            state,
            dirty: [false; 2],
            last_change: None,
        }
    }

    pub fn in_memory() -> Self {
        Self {
            path: None,
            state: PersistedPrefs::default(),
            dirty: [false; 2],
            last_change: None,
        }
    }

    pub fn volume(&self) -> Option<f64> {
        self.state.volume
    }

    pub fn set_volume(&mut self, vol: f64) {
        if !vol.is_finite() {
            return;
        }
        let clamped = vol.clamp(0.0, 200.0);
        if self
            .state
            .volume
            .is_some_and(|v| (v - clamped).abs() < 0.01)
        {
            return;
        }
        self.state.volume = Some(clamped);
        self.dirty[0] = true;
        self.last_change = Some(Instant::now());
    }

    pub fn planned_speed(&self, current_speed: f64) -> f64 {
        if !valid_speed(current_speed) || (current_speed - 1.0).abs() > 0.01 {
            1.0
        } else {
            self.state
                .saved_speed
                .filter(|v| valid_speed(*v))
                .unwrap_or(1.5)
        }
    }

    pub fn remember_applied_reset(&mut self, previous: f64, observed: f64) {
        if valid_speed(previous) && (previous - 1.0).abs() > 0.01 && (observed - 1.0).abs() < 0.001
        {
            self.state.saved_speed = Some(previous);
            self.dirty[1] = true;
            self.last_change = Some(Instant::now());
        }
    }

    #[cfg(test)]
    fn toggle_speed(&mut self, current: f64) -> f64 {
        let target = self.planned_speed(current);
        self.remember_applied_reset(current, target);
        target
    }

    pub fn flush_if_due(&mut self) {
        if !self.dirty.contains(&true) {
            return;
        }
        if let Some(t) = self.last_change
            && t.elapsed().as_millis() >= 800
        {
            self.flush_now();
        }
    }

    pub fn flush_now(&mut self) {
        if !self.dirty.contains(&true) {
            return;
        }
        let Some(ref path) = self.path else {
            self.dirty = [false; 2];
            self.last_change = None;
            return;
        };
        let mut merged = None;
        let result = (|| -> std::io::Result<()> {
            let parent = path.parent().ok_or(std::io::ErrorKind::InvalidInput)?;
            std::fs::create_dir_all(parent)?;
            let _lock = crate::state_io::lock(
                &parent.join("neon-state.json.lock"),
                std::time::Duration::from_millis(150),
            )?;
            // Each player only owns the fields it changed. Do not overwrite a
            // speed preference from another window merely to save this one's volume.
            let mut latest = match crate::state_io::read_text(path, 64 * 1024) {
                Ok(raw) => match serde_json::from_str::<PersistedPrefs>(&raw) {
                    Ok(state) => state,
                    Err(e) if preserve_corrupt_state(path).is_some() => {
                        eprintln!("Neon preserved malformed preferences: {e}");
                        PersistedPrefs::default()
                    }
                    Err(e) => return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, e)),
                },
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => PersistedPrefs::default(),
                Err(e) => return Err(e),
            };
            latest.sanitize();
            if self.dirty[0] {
                latest.volume = self.state.volume;
            }
            if self.dirty[1] {
                latest.saved_speed = self.state.saved_speed;
            }
            let json = serde_json::to_string_pretty(&latest).map_err(std::io::Error::other)?;
            let stamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos();
            let tmp = path.with_extension(format!("json.{}.{stamp}.tmp", std::process::id()));
            crate::state_io::replace_private(path, &tmp, json.as_bytes())?;
            merged = Some(latest);
            Ok(())
        })();
        if let Err(e) = result {
            self.last_change = Some(Instant::now());
            eprintln!("Neon preferences pending: {e}");
        } else {
            if let Some(latest) = merged {
                self.state = latest;
            }
            self.dirty = [false; 2];
            self.last_change = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_speed_reset_does_not_overwrite_saved_preference() {
        let mut store = PrefsStore::in_memory();
        assert_eq!(store.toggle_speed(1.5), 1.);
        assert_eq!(store.planned_speed(2.), 1.);
        store.remember_applied_reset(2., 2.);
        assert_eq!(store.planned_speed(1.), 1.5);
        store.remember_applied_reset(2., 1.);
        assert_eq!(store.planned_speed(1.), 2.);
    }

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
    fn nonfinite_volume_and_speed_are_rejected() {
        let mut store = PrefsStore::in_memory();
        store.set_volume(65.0);
        store.set_volume(f64::NAN);
        store.set_volume(f64::INFINITY);
        store.set_volume(f64::NEG_INFINITY);
        assert_eq!(store.volume(), Some(65.0));
        assert_eq!(store.toggle_speed(f64::NAN), 1.0);
        assert_eq!(store.toggle_speed(f64::INFINITY), 1.0);
        assert_eq!(store.toggle_speed(-2.0), 1.0);
        assert!(store.state.saved_speed.is_none());

        let mut loaded = PersistedPrefs {
            volume: Some(f64::NAN),
            saved_speed: Some(f64::INFINITY),
        };
        loaded.sanitize();
        assert_eq!(loaded.volume, None);
        assert_eq!(loaded.saved_speed, None);

        let mut clamped = PersistedPrefs {
            volume: Some(999.0),
            saved_speed: Some(50.0),
        };
        clamped.sanitize();
        assert_eq!(clamped.volume, Some(200.0));
        assert_eq!(clamped.saved_speed, None);
    }

    #[test]
    fn corrupt_state_is_preserved_before_fresh_state_is_written() {
        let dir = std::env::temp_dir().join(format!("neon-prefs-corrupt-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("neon-state.json"), "{not json").unwrap();
        std::fs::write(dir.join("neon-state.json.corrupt"), "older backup").unwrap();
        let mut store = PrefsStore::load(&dir);
        assert_eq!(store.volume(), None);
        assert_eq!(
            std::fs::read_to_string(dir.join("neon-state.json.corrupt")).unwrap(),
            "older backup"
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("neon-state.json.corrupt.1")).unwrap(),
            "{not json"
        );
        assert!(!dir.join("neon-state.json").exists());
        store.set_volume(55.0);
        store.flush_now();
        assert_eq!(PrefsStore::load(&dir).volume(), Some(55.0));
        assert_eq!(
            std::fs::read_to_string(dir.join("neon-state.json.corrupt.1")).unwrap(),
            "{not json"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn linked_preferences_are_not_read_or_replaced() {
        use std::os::unix::fs::symlink;
        let dir = std::env::temp_dir().join(format!("neon-prefs-linked-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join("external");
        std::fs::write(&target, r#"{"volume":29}"#).unwrap();
        let path = dir.join("neon-state.json");
        symlink(&target, &path).unwrap();
        let mut store = PrefsStore::load(&dir);
        assert_eq!(store.volume(), None);
        store.set_volume(55.);
        store.flush_now();
        assert!(path.is_symlink());
        assert_eq!(
            std::fs::read_to_string(&target).unwrap(),
            r#"{"volume":29}"#
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn x54_toggle_speed_preserves_custom_rate_across_reload() {
        let dir = std::env::temp_dir().join(format!("neon-prefs-x54-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut store = PrefsStore::load(&dir);
        assert!((store.toggle_speed(1.35) - 1.0).abs() < 0.001);
        assert!((store.toggle_speed(1.0) - 1.35).abs() < 0.001);
        store.flush_now();

        let mut reloaded = PrefsStore::load(&dir);
        assert!((reloaded.toggle_speed(1.0) - 1.35).abs() < 0.001);
        assert!((reloaded.toggle_speed(1.35) - 1.0).abs() < 0.001);
        assert!((reloaded.toggle_speed(1.0) - 1.35).abs() < 0.001);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn two_instances_merge_independently_changed_preferences() {
        let dir = std::env::temp_dir().join(format!("neon-prefs-merge-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut a = PrefsStore::load(&dir);
        let mut b = PrefsStore::load(&dir);
        a.toggle_speed(1.65);
        b.set_volume(42.);
        a.flush_now();
        b.flush_now();
        let mut reopened = PrefsStore::load(&dir);
        assert_eq!(reopened.volume(), Some(42.));
        assert_eq!(reopened.toggle_speed(1.), 1.65);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn in_memory_store_tracks_state_without_disk_writes() {
        let mut store = PrefsStore::in_memory();
        store.set_volume(65.0);
        assert_eq!(store.volume(), Some(65.0));
        store.flush_now();
        assert_eq!(store.dirty, [false; 2]);
    }
}
