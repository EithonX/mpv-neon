use crate::{MpvHandle, history, publish, state_io};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::io::{ErrorKind, Read, Seek, SeekFrom};
use std::path::Path;
use std::time::{Duration, UNIX_EPOCH};

const MAX_FILE_MOMENTS: usize = 64;
const MAX_TOTAL_MOMENTS: usize = 1024;
const MAX_STORE_BYTES: u64 = 1024 * 1024;
const MAX_DURATION_MS: u64 = 7 * 24 * 60 * 60 * 1000;
const SAMPLE_BYTES: u64 = 64 * 1024;
const STORE: &str = "neon-moments.json";

type Result<T> = std::result::Result<T, &'static str>;

#[derive(Clone, Debug, PartialEq, Eq)]
struct Identity {
    key: String,
    duration_ms: u64,
    editions: i64,
    edition: i64,
}

fn local_identity(path: &str, duration_ms: u64, editions: i64, edition: i64) -> Result<Identity> {
    let path = history::local_path(path).ok_or("Local files only")?;
    let canonical = std::fs::canonicalize(path).map_err(|_| "Cannot verify media file")?;
    let name = canonical.to_str().ok_or("Cannot verify media file")?;
    if name.starts_with("//") || name.starts_with(r"\\?\UNC\") || name.starts_with(r"\\UNC\") {
        return Err("Local files only");
    }
    let mut file = state_io::open_read(&canonical).map_err(|_| "Cannot verify media file")?;
    let meta = file.metadata().map_err(|_| "Cannot verify media file")?;
    let modified = meta.modified().map_err(|_| "Cannot verify media file")?;
    let modified = modified
        .duration_since(UNIX_EPOCH)
        .map_err(|_| "Cannot verify media file")?;
    let size = meta.len();
    if size == 0
        || duration_ms == 0
        || duration_ms > MAX_DURATION_MS
        || editions < 0
        || edition < 0
        || (editions > 0 && edition >= editions)
    {
        return Err("Cannot verify media file");
    }
    let mut hash = Sha256::new();
    hash.update(b"neon-moment-v1\0");
    hash.update((name.len() as u64).to_le_bytes());
    hash.update(name.as_bytes());
    hash.update(size.to_le_bytes());
    hash.update(modified.as_secs().to_le_bytes());
    hash.update(modified.subsec_nanos().to_le_bytes());
    hash.update(duration_ms.to_le_bytes());
    hash.update(editions.to_le_bytes());
    hash.update(edition.to_le_bytes());
    let count = size.min(SAMPLE_BYTES);
    let mut data = vec![0; count as usize];
    for offset in BTreeSet::from([0, (size - count) / 2, size - count]) {
        file.seek(SeekFrom::Start(offset))
            .and_then(|_| file.read_exact(&mut data))
            .map_err(|_| "Cannot verify media file")?;
        hash.update(offset.to_le_bytes());
        hash.update(&data);
    }
    let after = file.metadata().map_err(|_| "Cannot verify media file")?;
    let stamp = after
        .modified()
        .ok()
        .and_then(|v| v.duration_since(UNIX_EPOCH).ok());
    if after.len() != size || stamp != Some(modified) {
        return Err("Media changed · Reload file");
    }
    Ok(Identity {
        key: encode_hex(hash.finalize()),
        duration_ms,
        editions,
        edition,
    })
}

fn observed_identity(mpv: &MpvHandle) -> Result<Identity> {
    if mpv.get_property_flag("seekable") != Some(true) {
        return Err("Seekable local files only");
    }
    let path = mpv.get_property_string("path").ok_or("Media unavailable")?;
    let seconds = mpv
        .get_property_f64("duration")
        .filter(|d| d.is_finite() && *d > 0.0 && *d <= MAX_DURATION_MS as f64 / 1000.0)
        .ok_or("Duration unavailable")?;
    let editions = mpv
        .get_property_json("edition-list")
        .and_then(|list| {
            list.as_array()
                .and_then(|list| i64::try_from(list.len()).ok())
        })
        .ok_or("Edition unavailable")?;
    let edition = if editions == 0 {
        0
    } else {
        mpv.get_property_i64("current-edition")
            .ok_or("Edition unavailable")?
    };
    local_identity(&path, (seconds * 1000.0).round() as u64, editions, edition)
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Moment {
    id: String,
    time_ms: u64,
    label: String,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct MediaMoments {
    key: String,
    items: Vec<Moment>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Store {
    version: u8,
    media: Vec<MediaMoments>,
}

fn valid_hex(value: &str, len: usize) -> bool {
    value.len() == len
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn valid_label(value: &str) -> bool {
    value.chars().count() <= 80
        && value.trim() == value
        && !value.chars().any(|c| {
            c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
}

impl Store {
    fn empty() -> Self {
        Self {
            version: 1,
            media: Vec::new(),
        }
    }

    fn read(dir: &Path) -> Result<Self> {
        let text = match state_io::read_text(&dir.join(STORE), MAX_STORE_BYTES) {
            Ok(text) => text,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Self::empty()),
            Err(_) => return Err("Cannot read saved moments"),
        };
        let value: Self = serde_json::from_str(&text).map_err(|_| "Invalid saved moments")?;
        value.validate()?;
        Ok(value)
    }

    fn validate(&self) -> Result<()> {
        if self.version != 1 || self.media.len() > MAX_TOTAL_MOMENTS {
            return Err("Invalid saved moments");
        }
        let mut keys = BTreeSet::new();
        let mut ids = BTreeSet::new();
        let mut total = 0;
        for media in &self.media {
            if !valid_hex(&media.key, 64)
                || !keys.insert(&media.key)
                || media.items.is_empty()
                || media.items.len() > MAX_FILE_MOMENTS
            {
                return Err("Invalid saved moments");
            }
            total += media.items.len();
            for moment in &media.items {
                if !valid_hex(&moment.id, 32)
                    || !ids.insert(&moment.id)
                    || moment.time_ms >= MAX_DURATION_MS
                    || !valid_label(&moment.label)
                {
                    return Err("Invalid saved moments");
                }
            }
        }
        if total > MAX_TOTAL_MOMENTS {
            return Err("Invalid saved moments");
        }
        Ok(())
    }

    fn items(&self, identity: &Identity) -> Result<Vec<Moment>> {
        let items = self
            .media
            .iter()
            .find(|m| m.key == identity.key)
            .map(|m| m.items.clone())
            .unwrap_or_default();
        if items.iter().any(|m| m.time_ms >= identity.duration_ms) {
            return Err("Invalid saved moments");
        }
        Ok(items)
    }

    fn save(&mut self, dir: &Path, identity: &Identity, mut items: Vec<Moment>) -> Result<()> {
        if items.len() > MAX_FILE_MOMENTS {
            return Err("Saved moments limit reached");
        }
        if items
            .iter()
            .any(|item| item.time_ms >= identity.duration_ms)
        {
            return Err("Invalid saved moments");
        }
        self.media.retain(|m| m.key != identity.key);
        if !items.is_empty() {
            items.sort_by_key(|m| (m.time_ms, m.id.clone()));
            self.media.push(MediaMoments {
                key: identity.key.clone(),
                items,
            });
        }
        let total: usize = self.media.iter().map(|m| m.items.len()).sum();
        if total > MAX_TOTAL_MOMENTS {
            return Err("Saved moments limit reached");
        }
        self.validate()?;
        let bytes = serde_json::to_vec_pretty(self).map_err(|_| "Cannot save moments")?;
        if bytes.len() as u64 > MAX_STORE_BYTES {
            return Err("Saved moments limit reached");
        }
        let tmp = dir.join(format!("{STORE}.{}.{}.tmp", std::process::id(), new_id()?));
        state_io::replace_private(&dir.join(STORE), &tmp, &bytes).map_err(|_| "Cannot save moments")
    }
}

fn encode_hex(bytes: impl AsRef<[u8]>) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut output = String::with_capacity(bytes.as_ref().len() * 2);
    for &byte in bytes.as_ref() {
        output.push(char::from(HEX[usize::from(byte >> 4)]));
        output.push(char::from(HEX[usize::from(byte & 15)]));
    }
    output
}

fn new_id() -> Result<String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| "Cannot create saved moment")?;
    Ok(encode_hex(bytes))
}

fn revision(items: &[Moment]) -> Result<String> {
    let bytes = serde_json::to_vec(items).map_err(|_| "Invalid saved moments")?;
    Ok(encode_hex(Sha256::digest(bytes)))
}

#[derive(Serialize)]
struct Snapshot {
    generation: u64,
    status: &'static str,
    error: Option<&'static str>,
    revision: Option<String>,
    edition: Option<i64>,
    editions: Option<i64>,
    duration_ms: Option<u64>,
    can_refresh: bool,
    items: Vec<Moment>,
}

pub struct Moments {
    private: bool,
    generation: u64,
    identity: Option<Identity>,
    unavailable: Option<&'static str>,
}

impl Moments {
    pub fn new(private: bool) -> Self {
        Self {
            private,
            generation: 0,
            identity: None,
            unavailable: None,
        }
    }

    fn ready(&self, mpv: &MpvHandle, items: Vec<Moment>) {
        let Ok(revision) = revision(&items) else {
            self.error(mpv, "Invalid saved moments");
            return;
        };
        publish(
            mpv,
            "user-data/neon/moments",
            &Snapshot {
                generation: self.generation,
                status: "ready",
                error: None,
                revision: Some(revision),
                edition: self.identity.as_ref().map(|i| i.edition),
                editions: self.identity.as_ref().map(|i| i.editions),
                duration_ms: self.identity.as_ref().map(|i| i.duration_ms),
                can_refresh: true,
                items,
            },
        );
    }

    fn state(&self, mpv: &MpvHandle, status: &'static str, error: Option<&'static str>) {
        publish(
            mpv,
            "user-data/neon/moments",
            &Snapshot {
                generation: self.generation,
                status,
                error,
                revision: None,
                edition: None,
                editions: None,
                duration_ms: None,
                can_refresh: self.identity.is_some(),
                items: Vec::new(),
            },
        );
    }

    fn error(&self, mpv: &MpvHandle, error: &'static str) {
        self.state(mpv, "unavailable", Some(error));
    }

    pub fn clear(&mut self, mpv: &MpvHandle, generation: u64) {
        self.generation = generation;
        self.identity = None;
        self.unavailable = None;
        self.state(mpv, if self.private { "private" } else { "idle" }, None);
    }

    fn dir(dir: Option<&Path>) -> Result<&Path> {
        dir.filter(|dir| history::valid_state_dir(dir))
            .ok_or("Saved moments folder unavailable")
    }

    pub fn loaded(&mut self, mpv: &MpvHandle, dir: Option<&Path>, generation: u64) {
        self.clear(mpv, generation);
        if self.private {
            return;
        }
        match observed_identity(mpv) {
            Ok(identity) => {
                self.identity = Some(identity);
                self.refresh(mpv, dir);
            }
            Err(error) => {
                self.unavailable = Some(error);
                self.error(mpv, error);
            }
        }
    }

    fn refresh(&self, mpv: &MpvHandle, dir: Option<&Path>) {
        let result = Self::dir(dir)
            .and_then(Store::read)
            .and_then(|store| store.items(self.identity.as_ref().ok_or("Media unavailable")?));
        match result {
            Ok(items) => self.ready(mpv, items),
            Err(error) => self.error(mpv, error),
        }
    }

    pub fn handle(&mut self, mpv: &MpvHandle, dir: Option<&Path>, args: &[String]) {
        if self.private {
            self.state(mpv, "private", None);
            return;
        }
        let Some(generation) = args.get(1).and_then(|s| s.parse::<u64>().ok()) else {
            return;
        };
        if generation != self.generation {
            return;
        }
        let Some(identity) = self.identity.as_ref() else {
            self.error(mpv, self.unavailable.unwrap_or("Media unavailable"));
            return;
        };
        if observed_identity(mpv).as_ref() != Ok(identity) {
            self.identity = None;
            self.unavailable = Some("Media changed · Reload file");
            self.error(mpv, "Media changed · Reload file");
            mpv.show_text("Media changed · Reload file", 1800);
            return;
        }
        if args.get(2).map(String::as_str) == Some("refresh") {
            self.refresh(mpv, dir);
            return;
        }
        let expected = args.get(3).map(String::as_str);
        let action = args.get(2).map(String::as_str);
        let Ok(dir) = Self::dir(dir) else {
            self.error(mpv, "Saved moments folder unavailable");
            return;
        };
        let result = match (action, args.len()) {
            (Some("jump"), 5) => self.jump(mpv, dir, identity, expected, args),
            (Some("add"), 4) | (Some("rename"), 6) | (Some("delete-confirmed"), 5) => {
                self.edit(mpv, dir, identity, expected, args)
            }
            _ => Err("Invalid saved moment action"),
        };
        match result {
            Ok(message) => mpv.show_text(message, 1500),
            Err(error) => {
                self.refresh(mpv, Some(dir));
                mpv.show_text(error, 1800);
            }
        }
    }

    fn check_revision(items: &[Moment], expected: Option<&str>) -> Result<()> {
        if Some(revision(items)?.as_str()) != expected {
            return Err("Saved moments changed · Reopen menu");
        }
        Ok(())
    }

    fn jump(
        &self,
        mpv: &MpvHandle,
        dir: &Path,
        identity: &Identity,
        expected: Option<&str>,
        args: &[String],
    ) -> Result<&'static str> {
        let items = Store::read(dir)?.items(identity)?;
        Self::check_revision(&items, expected)?;
        let id = args.get(4).ok_or("Saved moment unavailable")?;
        let item = items
            .iter()
            .find(|m| &m.id == id)
            .ok_or("Saved moment unavailable")?;
        if mpv.command(&[
            "seek",
            &format!("{:.3}", item.time_ms as f64 / 1000.0),
            "absolute+exact",
        ]) < 0
        {
            return Err("Could not jump to moment");
        }
        self.ready(mpv, items);
        Ok("Seeking to saved moment")
    }

    fn edit(
        &self,
        mpv: &MpvHandle,
        dir: &Path,
        identity: &Identity,
        expected: Option<&str>,
        args: &[String],
    ) -> Result<&'static str> {
        let _lock = state_io::lock(&dir.join(format!("{STORE}.lock")), Duration::ZERO)
            .map_err(|_| "Saved moments busy or inaccessible")?;
        let mut store = Store::read(dir)?;
        let mut items = store.items(identity)?;
        Self::check_revision(&items, expected)?;
        let message = match args.get(2).map(String::as_str) {
            Some("add") if args.len() == 4 => {
                let time = mpv
                    .get_property_f64("time-pos")
                    .filter(|t| t.is_finite() && *t >= 0.0)
                    .ok_or("Playback position unavailable")?;
                let time_ms = (time * 1000.0).round() as u64;
                if time_ms >= identity.duration_ms {
                    return Err("Playback position unavailable");
                }
                if items.len() >= MAX_FILE_MOMENTS {
                    return Err("Saved moments limit reached");
                }
                if items.iter().any(|m| m.time_ms.abs_diff(time_ms) < 250) {
                    return Err("Moment already saved");
                }
                items.push(Moment {
                    id: new_id()?,
                    time_ms,
                    label: String::new(),
                });
                "Moment saved"
            }
            Some("rename") if args.len() == 6 => {
                let id = &args[4];
                let label = args[5].trim();
                if label.is_empty() || !valid_label(label) {
                    return Err("Enter a name of 1–80 characters");
                }
                let item = items
                    .iter_mut()
                    .find(|m| &m.id == id)
                    .ok_or("Saved moment unavailable")?;
                item.label = label.to_owned();
                "Moment renamed"
            }
            Some("delete-confirmed") if args.len() == 5 => {
                let id = &args[4];
                let before = items.len();
                items.retain(|m| &m.id != id);
                if items.len() == before {
                    return Err("Saved moment unavailable");
                }
                "Moment deleted"
            }
            _ => return Err("Invalid saved moment action"),
        };
        store.save(dir, identity, items)?;
        self.ready(mpv, store.items(identity)?);
        Ok(message)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir() -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("neon-moments-test-{}", new_id().unwrap()));
        std::fs::create_dir(&dir).unwrap();
        dir
    }

    fn moment(ms: u64, label: &str) -> Moment {
        Moment {
            id: new_id().unwrap(),
            time_ms: ms,
            label: label.into(),
        }
    }

    #[test]
    fn identity_requires_same_local_content_and_edition() {
        let dir = temp_dir();
        let path = dir.join("film.mkv");
        std::fs::write(&path, vec![7; 250_000]).unwrap();
        let raw = path.to_str().unwrap();
        let original = local_identity(raw, 120_000, 2, 0).unwrap();
        assert_eq!(original, local_identity(raw, 120_000, 2, 0).unwrap());
        assert_ne!(original, local_identity(raw, 120_000, 2, 1).unwrap());
        assert_ne!(original, local_identity(raw, 120_001, 2, 0).unwrap());
        assert!(local_identity(raw, 120_000, 2, 2).is_err());
        std::fs::write(&path, vec![8; 250_000]).unwrap();
        assert_ne!(original, local_identity(raw, 120_000, 2, 0).unwrap());
        assert!(local_identity("https://example.invalid/file", 120_000, 0, 0).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn store_preserves_other_editions_and_rejects_stale_revisions() {
        let dir = temp_dir();
        let path = dir.join("film.mkv");
        std::fs::write(&path, b"media").unwrap();
        let raw = path.to_str().unwrap();
        let a = local_identity(raw, 120_000, 2, 0).unwrap();
        let b = local_identity(raw, 120_000, 2, 1).unwrap();
        let first = moment(5_000, "Scene");
        let second = moment(7_000, "");
        let empty = revision(&[]).unwrap();
        let mut store = Store::read(&dir).unwrap();
        store.save(&dir, &a, vec![first.clone()]).unwrap();
        assert!(Moments::check_revision(&store.items(&a).unwrap(), Some(&empty)).is_err());
        let mut store = Store::read(&dir).unwrap();
        assert!(store.items(&b).unwrap().is_empty());
        store.save(&dir, &b, vec![second.clone()]).unwrap();
        let mut store = Store::read(&dir).unwrap();
        assert_eq!(store.items(&a).unwrap(), vec![first]);
        assert_eq!(store.items(&b).unwrap(), vec![second.clone()]);
        store.save(&dir, &a, vec![]).unwrap();
        assert_eq!(Store::read(&dir).unwrap().items(&b).unwrap(), vec![second]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn storage_rejects_limit_without_replacing_previous_state() {
        let dir = temp_dir();
        let path = dir.join("film.mkv");
        std::fs::write(&path, b"media").unwrap();
        let identity = local_identity(path.to_str().unwrap(), 120_000, 0, 0).unwrap();
        let mut store = Store::empty();
        let valid = moment(5000, "Kept");
        store.save(&dir, &identity, vec![valid.clone()]).unwrap();
        let over = (0..=MAX_FILE_MOMENTS)
            .map(|n| moment(n as u64 * 1000, ""))
            .collect();
        assert!(store.save(&dir, &identity, over).is_err());
        assert_eq!(
            Store::read(&dir).unwrap().items(&identity).unwrap(),
            vec![valid]
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn corrupt_state_is_not_silently_replaced() {
        let dir = temp_dir();
        let path = dir.join(STORE);
        for data in [
            "invalid",
            r#"{"version":2,"media":[]}"#,
            r#"{"version":1,"media":[{"key":"invalid","items":[]}]}"#,
        ] {
            std::fs::write(&path, data).unwrap();
            assert!(Store::read(&dir).is_err());
            assert_eq!(std::fs::read_to_string(&path).unwrap(), data);
        }
        assert!(valid_label("日本語 · একটি নাম"));
        assert!(!valid_label("a\u{202e}b"));
        assert!(!valid_label(&"x".repeat(81)));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
