use neon_core::config::SubtitleMode;
use neon_core::subs::scorer::{
    AudioTrack, SelectionOptions, SessionSubLearner, SubTrack, select_subtitles_with_options,
};

use crate::mpv_abi::MpvHandle;

#[derive(PartialEq, Eq)]
struct TrackKey {
    id: i64,
    lang: String,
    title: String,
    codec: String,
}

impl TrackKey {
    fn from_track(track: &SubTrack) -> Option<Self> {
        if track.external
            || track.title.len() > 1024
            || track.lang.len() > 64
            || track.codec.len() > 64
        {
            return None;
        }
        Some(Self {
            id: track.id,
            lang: track.lang.clone(),
            title: track.title.clone(),
            codec: track.codec.clone(),
        })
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
    visible: [Option<bool>; 2],
}

fn current_entry(mpv: &MpvHandle) -> Option<i64> {
    let pos = mpv.get_property_i64("playlist-pos").filter(|i| *i >= 0)?;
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
                }),
                None,
            ],
            pins: [true, false],
            visible: [Some(true), Some(false)],
        }
    }

    pub fn snapshot(mpv: &MpvHandle, write: SubtitleWrite, mut pins: [bool; 2]) -> Option<Self> {
        if write.failed
            || !pins.contains(&true)
            || write.ids
                != [
                    mpv.get_property_i64("sid"),
                    mpv.get_property_i64("secondary-sid"),
                ]
        {
            return None;
        }
        let path = mpv.get_property_string("path").filter(|p| !p.is_empty())?;
        let tracks = parse_track_list(mpv).2;
        let mut keys = [None, None];
        for (i, id) in write.ids.into_iter().enumerate() {
            if pins[i]
                && let Some(id) = id
            {
                keys[i] = tracks
                    .iter()
                    .find(|s| s.id == id)
                    .and_then(TrackKey::from_track);
                if keys[i].is_none() {
                    // Never turn an unverified external or removed track into a pinned Off.
                    pins[i] = false;
                }
            }
        }
        if !pins.contains(&true) {
            return None;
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
            visible: ["sub-visibility", "secondary-sub-visibility"]
                .map(|p| mpv.get_property_flag(p)),
        })
    }

    pub fn restore(&self, mpv: &MpvHandle, pins: &mut [bool; 2]) -> bool {
        let retrying = mpv.get_property_flag("user-data/neon/retrying") == Some(true)
            && crate::cache_ctrl::is_network_path(&self.path);
        let reloading = mpv
            .get_property_json("user-data/neon/reload-entry")
            .as_ref()
            .and_then(serde_json::Value::as_str)
            .and_then(|entry| entry.parse::<i64>().ok())
            == Some(self.entry);
        if !(retrying || reloading)
            || mpv.get_property_string("path").as_deref() != Some(self.path.as_str())
            || mpv.get_property_i64("current-edition") != self.edition
            || (retrying
                && matches!(
                    mpv.get_property_json("user-data/neon/disk-identity")
                        .as_ref()
                        .and_then(serde_json::Value::as_str),
                    Some("changed" | "unverified")
                ))
            || current_entry(mpv) != Some(self.entry)
            || mpv.get_property_i64("file-size") != Some(self.size)
            || !mpv
                .get_property_f64("duration")
                .is_some_and(|d| (d - self.duration).abs() < 1.)
        {
            return false;
        }
        let tracks = parse_track_list(mpv).2;
        let mut ids = [
            mpv.get_property_i64("sid"),
            mpv.get_property_i64("secondary-sid"),
        ];
        for i in 0..2 {
            if !self.pins[i] {
                continue;
            }
            let id = self.keys[i].as_ref().map(|k| k.id);
            if let Some(key) = &self.keys[i]
                && !tracks
                    .iter()
                    .any(|s| s.id == key.id && TrackKey::from_track(s).as_ref() == Some(key))
            {
                return false;
            }
            if pins[i] && id != ids[i] {
                return false;
            }
            if id.is_some() && ids[1 - i] == id && !self.pins[1 - i] {
                if pins[1 - i] {
                    return false;
                }
                ids[1 - i] = None;
            }
            ids[i] = id;
        }
        let keep = std::array::from_fn(|i| {
            pins[i] || !self.pins[i] && ids[i] == mpv.get_property_i64(["sid", "secondary-sid"][i])
        });
        if write_slots(mpv, ids, keep).failed {
            return false;
        }
        for (i, prop) in ["sub-visibility", "secondary-sub-visibility"]
            .into_iter()
            .enumerate()
        {
            if self.pins[i]
                && !pins[i]
                && let Some(visible) = self.visible[i]
                && !["set-from-commandline", "set-locally"].iter().any(|flag| {
                    mpv.get_property_flag(&format!("option-info/{prop}/{flag}")) == Some(true)
                })
            {
                let _ = mpv.set_property_string(prop, if visible { "yes" } else { "no" });
            }
            pins[i] |= self.pins[i];
        }
        true
    }
}

pub fn explicit_slots(mpv: &MpvHandle) -> [bool; 2] {
    ["sid", "secondary-sid"].map(|key| {
        ["set-from-commandline", "set-locally"]
            .iter()
            .any(|flag| mpv.get_property_flag(&format!("option-info/{key}/{flag}")) == Some(true))
            && mpv
                .get_property_string(&format!("options/{key}"))
                .is_some_and(|v| v != "auto")
    })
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
        set(visibility, if id.is_some() { "yes" } else { "no" });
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
    Some(write_slots(mpv, ids, keep))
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
