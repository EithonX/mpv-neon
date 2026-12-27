use std::path::{Path, PathBuf};
use std::time::Instant;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct PersistedPrefs {
    pub volume: Option<f64>,
    pub saved_speed: Option<f64>,
}

impl PersistedPrefs {
    fn sanitize(&mut self) -> bool {
        let previous = (self.volume, self.saved_speed);
        self.volume = self.volume.filter(|v| (0.0..=200.0).contains(v));
        self.saved_speed = self.saved_speed.filter(|v| valid_speed(*v));
        previous != (self.volume, self.saved_speed)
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

const READ_ERROR: &str = "Cannot read saved preferences";
const RECOVERED: &str = "Malformed preferences preserved; defaults used";
const INVALID_VALUES: &str = "Invalid saved preferences ignored";
const SAVE_ERROR: &str = "Preferences not saved; retrying";
const FOLDER_UNAVAILABLE: &str = "Preferences folder unavailable";

enum ReadError {
    Io(std::io::Error),
    Malformed(serde_json::Error),
}

fn read_preferences(path: &Path) -> Result<PersistedPrefs, ReadError> {
    match crate::state_io::read_text(path, 64 * 1024) {
        Ok(text) => serde_json::from_str(&text).map_err(ReadError::Malformed),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(PersistedPrefs::default()),
        Err(e) => Err(ReadError::Io(e)),
    }
}

fn read_under_lock(path: &Path) -> std::io::Result<(PersistedPrefs, Option<&'static str>)> {
    match read_preferences(path) {
        Ok(state) => Ok((state, None)),
        Err(ReadError::Malformed(e)) => {
            let backup = preserve_corrupt_state(path)
                .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
            eprintln!(
                "neon: malformed preferences preserved as {}",
                backup.display()
            );
            Ok((PersistedPrefs::default(), Some(RECOVERED)))
        }
        Err(ReadError::Io(e)) => Err(e),
    }
}

struct PreferencesRoot {
    canonical: PathBuf,
    has_settings: bool,
    #[cfg(unix)]
    directory: std::fs::File,
    #[cfg(windows)]
    directory: crate::windows_directory::DirectoryIdentity,
}

impl PreferencesRoot {
    fn capture(dir: &Path) -> std::io::Result<Self> {
        let canonical = dir.canonicalize()?;
        let metadata = std::fs::metadata(&canonical)?;
        if !metadata.is_dir() {
            return Err(std::io::ErrorKind::InvalidInput.into());
        }
        #[cfg(unix)]
        let directory = std::fs::File::open(&canonical)?;
        #[cfg(windows)]
        let directory = crate::windows_directory::DirectoryIdentity::capture(&canonical)?;
        Ok(Self {
            has_settings: dir.join("neon.toml").is_file(),
            directory,
            canonical,
        })
    }

    fn matches(&self, dir: &Path) -> bool {
        if dir.canonicalize().as_ref().ok() != Some(&self.canonical)
            || (self.has_settings && !dir.join("neon.toml").is_file())
        {
            return false;
        }
        let Ok(metadata) = std::fs::metadata(dir) else {
            return false;
        };
        if !metadata.is_dir() {
            return false;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            self.directory.metadata().is_ok_and(|original| {
                (original.dev(), original.ino()) == (metadata.dev(), metadata.ino())
            })
        }
        #[cfg(windows)]
        {
            crate::windows_directory::DirectoryIdentity::capture(&self.canonical)
                .is_ok_and(|current| current == self.directory)
        }
    }
}

pub struct PrefsStore {
    path: Option<PathBuf>,
    root: Option<PreferencesRoot>,
    error: Option<&'static str>,
    state: PersistedPrefs,
    dirty: [bool; 2],
    last_change: Option<Instant>,
}

impl PrefsStore {
    pub fn load(config_dir: &Path) -> Self {
        if !crate::history::valid_state_dir(config_dir) {
            return Self {
                error: Some(FOLDER_UNAVAILABLE),
                ..Self::in_memory()
            };
        }
        let Ok(root) = PreferencesRoot::capture(config_dir) else {
            return Self {
                error: Some(FOLDER_UNAVAILABLE),
                ..Self::in_memory()
            };
        };
        let path = config_dir.join("neon-state.json");
        let loaded = match read_preferences(&path) {
            Ok(state) => Ok((state, None)),
            Err(ReadError::Io(e)) => Err(e),
            Err(ReadError::Malformed(_)) => crate::state_io::lock(
                &config_dir.join("neon-state.json.lock"),
                std::time::Duration::from_millis(150),
            )
            .and_then(|_lock| read_under_lock(&path)),
        };
        let (mut state, mut error) = match loaded {
            Ok(loaded) => loaded,
            Err(e) => {
                eprintln!("neon: could not read neon-state.json ({e})");
                (PersistedPrefs::default(), Some(READ_ERROR))
            }
        };
        if state.sanitize() {
            error = Some(INVALID_VALUES);
        }
        Self {
            path: Some(path),
            root: Some(root),
            error,
            state,
            dirty: [false; 2],
            last_change: None,
        }
    }

    pub fn in_memory() -> Self {
        Self {
            path: None,
            root: None,
            error: None,
            state: PersistedPrefs::default(),
            dirty: [false; 2],
            last_change: None,
        }
    }

    pub fn error(&self) -> Option<&'static str> {
        self.error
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

    fn disable_persistence(&mut self) {
        self.path = None;
        self.root = None;
        self.error = Some(FOLDER_UNAVAILABLE);
        self.dirty = [false; 2];
        self.last_change = None;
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
        let Some(parent) = path.parent() else { return };
        let Some(root) = &self.root else { return };
        if !root.matches(parent) {
            self.disable_persistence();
            return;
        }
        let mut merged = None;
        let mut warning = None;
        let result = (|| -> std::io::Result<()> {
            let _lock = crate::state_io::lock(
                &parent.join("neon-state.json.lock"),
                std::time::Duration::from_millis(150),
            )?;
            if !root.matches(parent) {
                return Err(std::io::ErrorKind::NotFound.into());
            }
            // Each player only owns the fields it changed. Do not overwrite a
            // speed preference from another window merely to save this one's volume.
            let (mut latest, recovered) = read_under_lock(path)?;
            warning = recovered;
            if latest.sanitize() {
                warning = Some(INVALID_VALUES);
            }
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
            if !root.matches(parent) {
                return Err(std::io::ErrorKind::NotFound.into());
            }
            crate::state_io::replace_private(path, &tmp, json.as_bytes())?;
            merged = Some(latest);
            Ok(())
        })();
        if let Err(e) = result {
            if !root.matches(parent) {
                self.disable_persistence();
                return;
            }
            self.last_change = Some(Instant::now());
            if self.error != Some(SAVE_ERROR) {
                eprintln!("Neon preferences pending: {e}");
            }
            self.error = Some(SAVE_ERROR);
        } else {
            self.error = warning;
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
        std::fs::create_dir_all(&dir).unwrap();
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
        assert!(loaded.sanitize());
        assert_eq!(loaded.volume, None);
        assert_eq!(loaded.saved_speed, None);

        let mut out_of_range = PersistedPrefs {
            volume: Some(999.0),
            saved_speed: Some(50.0),
        };
        assert!(out_of_range.sanitize());
        assert_eq!(out_of_range.volume, None);
        assert_eq!(out_of_range.saved_speed, None);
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
        assert_eq!(store.error(), Some(RECOVERED));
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
    fn temporarily_unreadable_preferences_can_save_after_repair() {
        let dir = std::env::temp_dir().join(format!("neon-prefs-repair-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("neon-state.json");
        std::fs::create_dir(&path).unwrap();
        let mut store = PrefsStore::load(&dir);
        assert_eq!(store.error(), Some(READ_ERROR));
        store.set_volume(61.25);
        store.flush_now();
        assert_eq!(store.error(), Some(SAVE_ERROR));
        assert!(path.is_dir());
        std::fs::remove_dir(&path).unwrap();
        store.flush_now();
        assert_eq!(store.error(), None);
        assert_eq!(PrefsStore::load(&dir).volume(), Some(61.25));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn toggle_speed_preserves_custom_rate_across_reload() {
        let dir = std::env::temp_dir().join(format!("neon-prefs-x54-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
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
        std::fs::create_dir_all(&dir).unwrap();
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
    fn removed_preferences_directory_is_not_resurrected() {
        let dir = std::env::temp_dir().join(format!("neon-prefs-removed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut store = PrefsStore::load(&dir);
        store.set_volume(77.0);
        std::fs::remove_dir_all(&dir).unwrap();
        store.flush_now();
        assert!(
            !dir.exists(),
            "a removed installation must not be recreated by an old player"
        );
    }

    #[test]
    fn replaced_preferences_directory_is_not_modified() {
        let dir = std::env::temp_dir().join(format!("neon-prefs-replaced-{}", std::process::id()));
        let old = dir.with_extension("old");
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&old);
        std::fs::create_dir_all(&dir).unwrap();
        let mut store = PrefsStore::load(&dir);
        store.set_volume(77.0);
        std::fs::rename(&dir, &old).unwrap();
        std::fs::create_dir_all(&dir).unwrap();
        store.flush_now();
        assert!(
            !dir.join("neon-state.json").exists(),
            "old player must not write to another installation"
        );
        assert!(!dir.join("neon-state.json.lock").exists());
        assert_eq!(store.error(), Some(FOLDER_UNAVAILABLE));
        let mut replacement = PrefsStore::load(&dir);
        replacement.set_volume(39.0);
        replacement.flush_now();
        store.set_volume(88.0);
        store.flush_now();
        assert_eq!(PrefsStore::load(&dir).volume(), Some(39.0));
        std::fs::remove_dir_all(&dir).unwrap();
        std::fs::remove_dir_all(&old).unwrap();
    }

    #[test]
    fn missing_install_settings_disables_persistence_for_this_session() {
        let dir = std::env::temp_dir().join(format!("neon-prefs-purged-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let settings = dir.join("neon.toml");
        std::fs::write(&settings, "schema_version = 2").unwrap();
        let mut store = PrefsStore::load(&dir);
        store.set_volume(77.0);
        std::fs::remove_file(&settings).unwrap();
        store.flush_now();
        assert_eq!(store.error(), Some(FOLDER_UNAVAILABLE));
        assert!(!dir.join("neon-state.json").exists());
        std::fs::write(settings, "schema_version = 2").unwrap();
        store.set_volume(66.0);
        store.flush_now();
        assert!(!dir.join("neon-state.json").exists());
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
