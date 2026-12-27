use neon_core::config::SubtitleMode;
use neon_core::subs::scorer::{
    AudioTrack, SelectionOptions, SessionSubLearner, SubTrack, select_subtitles_with_options,
};

use crate::mpv_abi::MpvHandle;

use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::{Path, PathBuf};

pub(crate) fn selection_identity_matches(
    mpv: &MpvHandle,
    kind: &str,
    id: i64,
    expected: &str,
) -> bool {
    const FIELDS: &[&str] = &[
        "type",
        "id",
        "lang",
        "title",
        "codec",
        "external",
        "external-filename",
        "ff-index",
        "src-id",
        "forced",
        "hearing-impaired",
        "visual-impaired",
        "commentary",
        "default",
        "original",
        "demux-channel-count",
        "demux-samplerate",
    ];
    let Ok(expected) = serde_json::from_str::<serde_json::Value>(expected) else {
        return false;
    };
    if expected["type"].as_str() != Some(kind) || expected["id"].as_i64() != Some(id) {
        return false;
    }
    mpv.get_property_json("track-list")
        .and_then(|list| {
            list.as_array().map(|tracks| {
                tracks.iter().any(|track| {
                    FIELDS.iter().all(|field| {
                        track.get(field).filter(|v| !v.is_null())
                            == expected.get(field).filter(|v| !v.is_null())
                    })
                })
            })
        })
        .unwrap_or(false)
}

#[derive(PartialEq, Eq)]
struct ExternalKey {
    path: PathBuf,
    load_path: PathBuf,
    digest: [u8; 32],
}

impl ExternalKey {
    fn digest(path: &Path) -> Option<[u8; 32]> {
        const LIMIT: u64 = 16 * 1024 * 1024;
        let file = crate::state_io::open_read(path).ok()?;
        let size = file.metadata().ok()?.len();
        if size == 0 || size > LIMIT {
            return None;
        }
        let mut bytes = Vec::new();
        file.take(LIMIT + 1).read_to_end(&mut bytes).ok()?;
        (bytes.len() as u64 == size).then(|| Sha256::digest(&bytes).into())
    }

    fn local_path(mpv: &MpvHandle, id: i64) -> Option<PathBuf> {
        let list = mpv.get_property_json("track-list")?;
        let item = list.as_array()?.iter().find(|item| {
            item["type"].as_str() == Some("sub")
                && item["id"].as_i64() == Some(id)
                && item["external"].as_bool() == Some(true)
        })?;
        let raw = item["external-filename"].as_str()?;
        let path = PathBuf::from(crate::history::local_path(raw)?);
        path.extension()?.to_str().filter(|ext| {
            ["srt", "ass", "ssa", "vtt"]
                .iter()
                .any(|v| ext.eq_ignore_ascii_case(v))
        })?;
        Some(path)
    }

    fn path(mpv: &MpvHandle, id: i64) -> Option<PathBuf> {
        std::fs::canonicalize(Self::local_path(mpv, id)?).ok()
    }

    fn capture(mpv: &MpvHandle, id: i64) -> Option<Self> {
        let load_path = Self::local_path(mpv, id)?;
        let path = std::fs::canonicalize(&load_path).ok()?;
        let digest = Self::digest(&path)?;
        Some(Self {
            path,
            load_path,
            digest,
        })
    }
}

#[derive(Default)]
pub(crate) struct ExternalTimingSnapshot {
    slots: [Option<(i64, Option<ExternalKey>)>; 2],
}

impl ExternalTimingSnapshot {
    pub fn observe(&mut self, mpv: &MpvHandle, force: [bool; 2]) {
        for (slot, name) in crate::continuity::SUB_SLOTS.into_iter().enumerate() {
            match crate::continuity::observed_slot(mpv, name) {
                Some(Some(id)) => {
                    if force[slot] || self.slots[slot].as_ref().is_none_or(|(old, _)| *old != id) {
                        self.slots[slot] = Some((id, ExternalKey::capture(mpv, id)));
                    }
                }
                Some(None) => self.slots[slot] = None,
                None => {}
            }
        }
    }

    pub fn verified(&self, current: &Self) -> [Option<i64>; 2] {
        std::array::from_fn(|slot| {
            let (_, old) = self.slots[slot].as_ref()?;
            let (id, new) = current.slots[slot].as_ref()?;
            let old = old.as_ref()?;
            let new = new.as_ref()?;
            (old.path == new.path && old.digest == new.digest).then_some(*id)
        })
    }
}

#[derive(PartialEq, Eq)]
struct TrackKey {
    id: i64,
    lang: String,
    title: String,
    codec: String,
    external: Option<ExternalKey>,
}

impl TrackKey {
    fn from_track(mpv: &MpvHandle, track: &SubTrack) -> Option<Self> {
        if track.title.len() > 1024 || track.lang.len() > 64 || track.codec.len() > 64 {
            return None;
        }
        let external = if track.external {
            Some(ExternalKey::capture(mpv, track.id)?)
        } else {
            None
        };
        Some(Self {
            id: track.id,
            lang: track.lang.clone(),
            title: track.title.clone(),
            codec: track.codec.clone(),
            external,
        })
    }

    fn matches_selected(&self, mpv: &MpvHandle, id: i64) -> bool {
        let tracks = parse_track_list(mpv).2;
        let Some(track) = tracks.iter().find(|track| track.id == id) else {
            return false;
        };
        if track.codec != self.codec {
            return false;
        }
        if let Some(external) = &self.external {
            track.external
                && ExternalKey::capture(mpv, id).is_some_and(|current| {
                    current.path == external.path && current.digest == external.digest
                })
        } else {
            !track.external && id == self.id && track.lang == self.lang && track.title == self.title
        }
    }

    fn resolve(&self, mpv: &MpvHandle) -> Option<i64> {
        let Some(external) = &self.external else {
            return parse_track_list(mpv)
                .2
                .iter()
                .find(|track| {
                    !track.external
                        && track.id == self.id
                        && track.lang == self.lang
                        && track.title == self.title
                        && track.codec == self.codec
                })
                .map(|t| t.id);
        };
        if ExternalKey::digest(&external.path) != Some(external.digest) {
            return None;
        }
        let matching = || {
            parse_track_list(mpv)
                .2
                .into_iter()
                .filter(|t| {
                    t.external
                        && t.codec == self.codec
                        && ExternalKey::path(mpv, t.id).as_ref() == Some(&external.path)
                })
                .map(|t| t.id)
                .collect::<Vec<_>>()
        };
        match matching().as_slice() {
            [id] => return Some(*id),
            [] => {}
            _ => return None,
        }
        if std::fs::canonicalize(&external.load_path).ok().as_ref() != Some(&external.path) {
            return None;
        }
        let path = external.load_path.to_str()?;
        if mpv.command(&["sub-add", path, "auto", &self.title, &self.lang]) < 0 {
            return None;
        }
        match matching().as_slice() {
            [id] => Some(*id),
            _ => None,
        }
    }
}

pub struct RetrySelection {
    entry: i64,
    path: String,
    edition: Option<i64>,
    size: i64,
    duration: f64,
    keys: [Option<TrackKey>; 2],
    pins: [bool; 2],
    unavailable: [bool; 2],
    visible: [Option<bool>; 2],
}

fn current_entry(mpv: &MpvHandle) -> Option<i64> {
    let pos = mpv
        .get_property_i64("playlist-playing-pos")
        .filter(|i| *i >= 0)?;
    mpv.get_property_i64(&format!("playlist/{pos}/id"))
}

impl RetrySelection {
    #[cfg(test)]
    pub(crate) fn verified_fixture() -> Self {
        Self {
            entry: 7,
            path: "https://example.invalid/episode.mkv".into(),
            edition: None,
            size: 100000,
            duration: 30.,
            keys: [
                Some(TrackKey {
                    id: 2,
                    lang: "spa".into(),
                    title: "Spanish dialogue".into(),
                    codec: "subrip".into(),
                    external: None,
                }),
                None,
            ],
            pins: [true, false],
            unavailable: [false; 2],
            visible: [Some(true), Some(false)],
        }
    }

    pub fn snapshot(mpv: &MpvHandle, write: SubtitleWrite, pins: [bool; 2]) -> Option<Self> {
        if write.failed
            || !pins.contains(&true)
            || write.ids.map(Some)
                != crate::continuity::SUB_SLOTS
                    .map(|slot| crate::continuity::observed_slot(mpv, slot))
        {
            return None;
        }
        let path = mpv.get_property_string("path").filter(|p| !p.is_empty())?;
        let tracks = parse_track_list(mpv).2;
        let mut keys = [None, None];
        let mut unavailable = [false; 2];
        for (i, id) in write.ids.into_iter().enumerate() {
            if pins[i]
                && let Some(id) = id
            {
                keys[i] = tracks
                    .iter()
                    .find(|s| s.id == id)
                    .and_then(|track| TrackKey::from_track(mpv, track));
                if keys[i].is_none() {
                    // Do not reinterpret an unverified selected track as Off.
                    unavailable[i] = true;
                }
            }
        }
        Some(Self {
            entry: current_entry(mpv)?,
            path,
            edition: mpv.get_property_i64("current-edition"),
            size: mpv.get_property_i64("file-size").filter(|v| *v > 0)?,
            duration: mpv
                .get_property_f64("duration")
                .filter(|d| d.is_finite() && *d > 0.)?,
            keys,
            pins,
            unavailable,
            visible: ["sub-visibility", "secondary-sub-visibility"]
                .map(|p| mpv.get_property_flag(p)),
        })
    }

    fn matches_media(&self, mpv: &MpvHandle) -> bool {
        mpv.get_property_string("path").as_deref() == Some(self.path.as_str())
            && mpv.get_property_i64("current-edition") == self.edition
            && current_entry(mpv) == Some(self.entry)
            && mpv.get_property_i64("file-size") == Some(self.size)
            && mpv
                .get_property_f64("duration")
                .is_some_and(|d| (d - self.duration).abs() < 1.)
    }

    pub fn retain_unchanged(&mut self, mpv: &MpvHandle, keep: [bool; 2]) -> bool {
        if !self.matches_media(mpv) {
            return false;
        }
        for (i, slot) in crate::continuity::SUB_SLOTS.into_iter().enumerate() {
            if !self.pins[i] {
                continue;
            }
            let visibility = ["sub-visibility", "secondary-sub-visibility"][i];
            let matched = keep[i]
                && !self.unavailable[i]
                && self.visible[i].is_some()
                && mpv.get_property_flag(visibility) == self.visible[i]
                && match (&self.keys[i], crate::continuity::observed_slot(mpv, slot)) {
                    (None, Some(None)) => true,
                    (Some(key), Some(Some(id))) => key.matches_selected(mpv, id),
                    _ => false,
                };
            if !matched {
                self.keys[i] = None;
                self.pins[i] = false;
                self.unavailable[i] = false;
                self.visible[i] = None;
            }
        }
        self.pins.contains(&true)
    }

    fn reload_requested(&self, mpv: &MpvHandle) -> bool {
        mpv.get_property_json("user-data/neon/reload-entry")
            .as_ref()
            .and_then(serde_json::Value::as_str)
            .and_then(|entry| entry.parse::<i64>().ok())
            == Some(self.entry)
    }

    pub fn retained_paths(&self, mpv: &MpvHandle) -> Vec<PathBuf> {
        if !(self.reload_requested(mpv) || crate::cache_ctrl::is_network_path(&self.path)) {
            return Vec::new();
        }
        self.keys
            .iter()
            .filter_map(|key| Some(key.as_ref()?.external.as_ref()?.path.clone()))
            .collect()
    }

    pub fn restore(&self, mpv: &MpvHandle, pins: &mut [bool; 2]) -> Option<[bool; 2]> {
        let retrying = mpv.get_property_flag("user-data/neon/retrying") == Some(true)
            && crate::cache_ctrl::is_network_path(&self.path);
        if !(retrying || self.reload_requested(mpv))
            || !self.matches_media(mpv)
            || (retrying
                && matches!(
                    mpv.get_property_json("user-data/neon/disk-identity")
                        .as_ref()
                        .and_then(serde_json::Value::as_str),
                    Some("changed" | "unverified")
                ))
        {
            return None;
        }
        let slots = ["sid", "secondary-sid"];
        let visibility = ["sub-visibility", "secondary-sub-visibility"];
        let mut wanted = [None; 2];
        let mut unavailable = false;
        for i in 0..2 {
            if !self.pins[i] || pins[i] {
                continue;
            }
            if self.unavailable[i] {
                unavailable = true;
                continue;
            }
            wanted[i] = match &self.keys[i] {
                None => Some(None),
                Some(key) => key.resolve(mpv).map(Some),
            };
            unavailable |= wanted[i].is_none();
        }
        if wanted[0].is_some_and(|id| id.is_some()) && wanted[0] == wanted[1] {
            wanted = [None; 2];
            unavailable = true;
        }
        let observed = slots.map(|slot| mpv.get_property_i64(slot));
        let mut ids = observed;
        let mut keep = [true; 2];
        for i in 0..2 {
            if let Some(id) = wanted[i] {
                if id.is_some() && pins[1 - i] && observed[1 - i] == id {
                    wanted[i] = None;
                    unavailable = true;
                    continue;
                }
                if id.is_some() && observed[1 - i] == id && wanted[1 - i].is_none() {
                    ids[1 - i] = None;
                    keep[1 - i] = false;
                }
                ids[i] = id;
                keep[i] = false;
            }
        }
        let mut restored = [false; 2];
        if wanted.iter().any(Option::is_some) {
            let write = write_slots(mpv, ids, keep);
            for i in 0..2 {
                let Some(id) = wanted[i] else {
                    continue;
                };
                let actual = mpv.get_property_string(slots[i]);
                let matches = match id {
                    Some(id) => actual.as_ref().and_then(|v| v.parse::<i64>().ok()) == Some(id),
                    None => actual.as_deref() == Some("no"),
                };
                let mut verified = !write.failed && matches;
                if verified
                    && let Some(visible) = self.visible[i]
                    && !mpv.explicit_option(visibility[i])
                {
                    verified = mpv
                        .set_property_string(visibility[i], if visible { "yes" } else { "no" })
                        >= 0
                        && mpv.get_property_flag(visibility[i]) == Some(visible);
                }
                if verified {
                    pins[i] = true;
                    restored[i] = true;
                } else {
                    unavailable = true;
                }
            }
        }
        if unavailable {
            mpv.show_text("Some saved subtitles could not be restored", 2400);
        }
        Some(restored)
    }
}

pub fn refresh_dual_available(
    mpv: &MpvHandle,
    learner: &SessionSubLearner,
    slang: &[String],
    options: &SelectionOptions,
) -> bool {
    let (audio, _, subs) = parse_track_list(mpv);
    let cur_sid = mpv.get_property_i64("sid");
    let cur_sec = mpv.get_property_i64("secondary-sid");
    let selected = select_subtitles_with_options(
        SubtitleMode::Dual,
        audio.as_ref(),
        &subs,
        cur_sid,
        cur_sec,
        learner,
        slang,
        options,
    );
    !slang.is_empty() && selected.primary_sid.is_some() && selected.secondary_sid.is_some()
}

#[derive(Debug, Clone, Copy)]
pub struct SubtitleWrite {
    pub ids: [Option<i64>; 2],
    pub failed: bool,
}

impl SubtitleWrite {
    pub(crate) fn observed_status(
        self,
        mpv: &MpvHandle,
        observed: [Option<i64>; 2],
        visible: [Option<bool>; 2],
        known: bool,
        pinned: [bool; 2],
    ) -> &'static str {
        let custom =
            ["sub-visibility", "secondary-sub-visibility"].map(|key| mpv.explicit_option(key));
        let protected = std::array::from_fn(|i| pinned[i] || custom[i]);
        let status = self.status(observed, visible, known, protected);
        if status == "applied"
            && (0..2).any(|i| !pinned[i] && custom[i] && visible[i] != Some(self.ids[i].is_some()))
        {
            "custom_visibility"
        } else {
            status
        }
    }

    pub fn status(
        self,
        observed: [Option<i64>; 2],
        visible: [Option<bool>; 2],
        known: bool,
        pinned: [bool; 2],
    ) -> &'static str {
        if self.failed {
            "partial_failure"
        } else if !known || visible.contains(&None) {
            "unknown"
        } else if observed != self.ids
            || (0..2).any(|slot| !pinned[slot] && visible[slot] != Some(self.ids[slot].is_some()))
        {
            "mismatch"
        } else {
            "applied"
        }
    }
}

pub fn apply_smart_subtitles(
    mpv: &MpvHandle,
    sub_mode: SubtitleMode,
    learner: &mut SessionSubLearner,
    slang: &[String],
    pinned: [bool; 2],
    options: &SelectionOptions,
) -> (bool, SubtitleWrite) {
    let (audio, _, subs) = parse_track_list(mpv);
    let cur_sid = mpv.get_property_i64("sid");
    let cur_sec = mpv.get_property_i64("secondary-sid");
    let dual = select_subtitles_with_options(
        SubtitleMode::Dual,
        audio.as_ref(),
        &subs,
        cur_sid,
        cur_sec,
        learner,
        slang,
        options,
    );
    let dual_available =
        !slang.is_empty() && dual.primary_sid.is_some() && dual.secondary_sid.is_some();

    let sel = select_subtitles_with_options(
        sub_mode,
        audio.as_ref(),
        &subs,
        cur_sid,
        cur_sec,
        learner,
        slang,
        options,
    );

    let mut ids = [sel.primary_sid, sel.secondary_sid];
    for (i, id) in [cur_sid, cur_sec].into_iter().enumerate() {
        if pinned[i] {
            ids[i] = id;
            if id.is_some() && ids[1 - i] == id {
                ids[1 - i] = None;
            }
        }
    }
    let write = write_slots(mpv, ids, pinned);
    if !write.failed && !pinned[0] {
        learner.record_auto_selection(ids[0]);
    }
    (dual_available, write)
}

pub(crate) fn write_slots(
    mpv: &MpvHandle,
    ids: [Option<i64>; 2],
    preserve: [bool; 2],
) -> SubtitleWrite {
    write_slots_with_visibility(mpv, ids, preserve, false)
}

fn write_slots_with_visibility(
    mpv: &MpvHandle,
    ids: [Option<i64>; 2],
    preserve: [bool; 2],
    manual: bool,
) -> SubtitleWrite {
    let cur_sec = mpv.get_property_i64("secondary-sid");
    let mut failed = false;
    let mut set = |name: &str, value: &str| {
        failed |= mpv.set_property_string(name, value) < 0;
    };
    if cur_sec.is_some() && cur_sec == ids[0] {
        set("secondary-sid", "no");
        if mpv.get_property_i64("secondary-sid").is_some() {
            return SubtitleWrite { ids, failed: true };
        }
    }
    for (i, (id, name, visibility)) in [
        (ids[0], "sid", "sub-visibility"),
        (ids[1], "secondary-sid", "secondary-sub-visibility"),
    ]
    .into_iter()
    .enumerate()
    {
        if preserve[i] {
            continue;
        }
        if i == 1 && id.is_some() && id == mpv.get_property_i64("sid") {
            return SubtitleWrite { ids, failed: true };
        }
        let value = id.map_or_else(|| "no".into(), |v| v.to_string());
        set(name, &value);
        if manual || !mpv.explicit_option(visibility) {
            set(visibility, if id.is_some() { "yes" } else { "no" });
        }
    }
    if manual {
        for (i, visibility) in ["sub-visibility", "secondary-sub-visibility"]
            .into_iter()
            .enumerate()
        {
            if !preserve[i] && mpv.get_property_flag(visibility) != Some(ids[i].is_some()) {
                failed = true;
            }
        }
    }
    SubtitleWrite { ids, failed }
}

pub fn manual(
    mpv: &MpvHandle,
    slot: usize,
    id: Option<i64>,
    pins: &mut [bool; 2],
) -> Option<SubtitleWrite> {
    if slot > 1 || id.is_some_and(|id| !parse_track_list(mpv).2.iter().any(|track| track.id == id))
    {
        return None;
    }
    let mut ids = [
        mpv.get_property_i64("sid"),
        mpv.get_property_i64("secondary-sid"),
    ];
    let mut keep = [true; 2];
    if id.is_some() && ids[1 - slot] == id {
        ids[1 - slot] = ids[slot];
        pins[1 - slot] = true;
        keep[1 - slot] = false;
    }
    ids[slot] = id;
    pins[slot] = true;
    keep[slot] = false;
    Some(write_slots_with_visibility(mpv, ids, keep, true))
}

pub fn parse_track_list(mpv: &MpvHandle) -> (Option<AudioTrack>, Vec<String>, Vec<SubTrack>) {
    let Some(val) = mpv.get_property_json("track-list") else {
        return (None, Vec::new(), Vec::new());
    };
    let (mut selected, langs, tracks) =
        parse_track_list_value(&val, mpv.get_property_string("path").as_deref());
    if let Some(aid) = mpv.get_property_i64("aid") {
        selected = val
            .as_array()
            .and_then(|items| {
                items.iter().find(|item| {
                    item.get("type").and_then(|v| v.as_str()) == Some("audio")
                        && item.get("id").and_then(serde_json::Value::as_i64) == Some(aid)
                })
            })
            .map(|item| AudioTrack {
                id: aid,
                lang: item
                    .get("lang")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_owned(),
                title: item
                    .get("title")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_owned(),
                commentary: item["commentary"].as_bool() == Some(true),
                selected: true,
            })
            .or(selected);
    }
    (selected, langs, tracks)
}

pub fn parse_track_list_value(
    val: &serde_json::Value,
    media_path: Option<&str>,
) -> (Option<AudioTrack>, Vec<String>, Vec<SubTrack>) {
    let mut selected_audio: Option<AudioTrack> = None;
    let mut audio_langs = Vec::new();
    let mut subs = Vec::new();
    let Some(arr) = val.as_array() else {
        return (None, audio_langs, subs);
    };
    for item in arr {
        let kind = item.get("type").and_then(|v| v.as_str()).unwrap_or("");
        let id = item
            .get("id")
            .and_then(serde_json::Value::as_i64)
            .unwrap_or(0);
        let lang = item
            .get("lang")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let title = item
            .get("title")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let selected = item
            .get("selected")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);

        if kind == "audio" {
            if !lang.is_empty() {
                audio_langs.push(lang.clone());
            }
            if selected {
                selected_audio = Some(AudioTrack {
                    id,
                    lang,
                    title,
                    commentary: item["commentary"].as_bool() == Some(true),
                    selected,
                });
            }
        } else if kind == "sub" {
            let sidecar_suffix = item
                .get("external-filename")
                .and_then(|v| v.as_str())
                .zip(media_path)
                .and_then(|(file, media)| matched_suffix(file, media))
                .unwrap_or_default();
            subs.push(SubTrack {
                sidecar_suffix,
                id,
                lang,
                title,
                codec: item
                    .get("codec")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
                default: item
                    .get("default")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false),
                forced: item
                    .get("forced")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false),
                hearing_impaired: item
                    .get("hearing-impaired")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false),
                commentary: item["commentary"].as_bool() == Some(true),
                external: item
                    .get("external")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false),
                selected,
            });
        }
    }
    (selected_audio, audio_langs, subs)
}

pub fn active_sub_extract_info(mpv: &MpvHandle, sid: i64) -> Option<(Option<String>, usize, bool)> {
    let val = mpv.get_property_json("track-list")?;
    subtitle_extract_info(&val, sid)
}

pub fn subtitle_extract_info(
    val: &serde_json::Value,
    sid: i64,
) -> Option<(Option<String>, usize, bool)> {
    let item = val.as_array()?.iter().find(|item| {
        item.get("type").and_then(|v| v.as_str()) == Some("sub")
            && item.get("id").and_then(serde_json::Value::as_i64) == Some(sid)
    })?;
    let codec = item
        .get("codec")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let is_bitmap = codec.contains("pgs")
        || codec.contains("dvd_subtitle")
        || codec.contains("vobsub")
        || codec.contains("dvb");
    if item
        .get("external")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false)
    {
        let path = item.get("external-filename")?.as_str()?;
        return (!path.is_empty()).then(|| (Some(path.to_string()), 0, is_bitmap));
    }
    let stream_index = usize::try_from(item.get("ff-index")?.as_u64()?).ok()?;
    Some((None, stream_index, is_bitmap))
}

fn matched_suffix(file: &str, media: &str) -> Option<String> {
    use std::path::Path;
    if media.contains("://") || file.contains("://") {
        return None;
    }
    let (file, media) = (Path::new(file), Path::new(media));
    if file.parent() != media.parent() {
        return None;
    }
    let suffix = file
        .file_name()?
        .to_str()?
        .strip_prefix(media.file_stem()?.to_str()?)?
        .strip_prefix('.')?;
    Some(suffix.to_owned())
}

#[test]
fn scoped_sidecars() {
    assert_eq!(
        matched_suffix("film.cc.en.cc.srt", "film.cc.mkv").as_deref(),
        Some("en.cc.srt")
    );
    assert_eq!(matched_suffix("film2.en.cc.srt", "film.mkv"), None);
    assert_eq!(matched_suffix("other/film.en.cc.srt", "film.mkv"), None);
}

#[test]
fn observed_mismatch_cannot_become_success() {
    let write = SubtitleWrite {
        ids: [Some(3), Some(4)],
        failed: false,
    };
    let visible = [Some(true), Some(true)];
    assert_eq!(
        write.status([Some(3), None], visible, true, [false; 2]),
        "mismatch"
    );
    assert_eq!(
        write.status(write.ids, visible, false, [false; 2]),
        "unknown"
    );
    assert_eq!(
        write.status(write.ids, visible, true, [false; 2]),
        "applied"
    );
    assert_eq!(
        SubtitleWrite {
            failed: true,
            ..write
        }
        .status(write.ids, visible, true, [false; 2]),
        "partial_failure"
    );
}

#[test]
fn sidecar_evidence_reaches_selector() {
    let list = serde_json::json!([{"id":2,"type":"sub","external":true,"lang":"en","codec":"subrip","external-filename":"film.en.cc.srt"}]);
    for (media, expected) in [("film.mkv", true), ("other.mkv", false)] {
        let (_, _, tracks) = parse_track_list_value(&list, Some(media));
        assert_eq!(
            neon_core::subs::scorer::extract_track_evidence(&tracks[0]).is_accessible,
            expected
        );
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::mpv_abi::test_support::MockMpv;

    #[test]
    fn subtitle_search_uses_primary_id_and_absolute_ffmpeg_index() {
        let tracks = serde_json::json!([
            {"type":"sub", "id":2, "selected":true, "ff-index":5, "codec":"ass"},
            {"type":"audio", "id":3, "ff-index":1},
            {"type":"sub", "id":3, "selected":true, "ff-index":8, "codec":"subrip"},
            {"type":"sub", "id":4, "external":true},
            {"type":"sub", "id":5, "codec":"ass"}
        ]);
        assert_eq!(subtitle_extract_info(&tracks, 3), Some((None, 8, false)));
        assert_eq!(subtitle_extract_info(&tracks, 4), None);
        assert_eq!(subtitle_extract_info(&tracks, 5), None);
    }

    #[test]
    fn parse_track_list_collects_all_audio_languages_and_selected_track() {
        let tracks = serde_json::json!([
            {"type":"audio", "id":1, "lang":"eng", "title":"English", "selected":true},
            {"type":"audio", "id":2, "lang":"jpn", "title":"Japanese", "selected":false},
            {"type":"sub", "id":1, "lang":"eng", "title":"Signs & Songs", "codec":"ass", "forced":true},
            {"type":"sub", "id":2, "lang":"eng", "title":"Full Dialogue", "codec":"ass"}
        ]);
        let (audio, langs, subs) = parse_track_list_value(&tracks, None);
        assert_eq!(langs, vec!["eng", "jpn"]);
        assert_eq!(audio.as_ref().map(|a| a.id), Some(1));
        assert_eq!(subs.len(), 2);
        assert!(subs[0].forced);
    }

    #[test]
    fn apply_smart_subtitles_off_hides_primary_and_secondary() {
        let mock = MockMpv::new(&[
            ("sid", "1"),
            ("secondary-sid", "2"),
            ("sub-visibility", "yes"),
            ("secondary-sub-visibility", "yes"),
        ]);
        let mut learner = SessionSubLearner::default();
        let slang = vec!["en".to_string()];
        let _ = apply_smart_subtitles(
            mock.handle(),
            SubtitleMode::Off,
            &mut learner,
            &slang,
            [false; 2],
            &SelectionOptions::default(),
        );
        assert_eq!(mock.prop("sid").as_deref(), Some("no"));
        assert_eq!(mock.prop("secondary-sid").as_deref(), Some("no"));
        assert_eq!(mock.prop("sub-visibility").as_deref(), Some("no"));
        assert_eq!(mock.prop("secondary-sub-visibility").as_deref(), Some("no"));
    }
}
