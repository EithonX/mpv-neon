use neon_core::skip::parse_anime_episode;
use neon_core::subs::scorer::{
    AudioClass, AudioTrack, LangTag, SubTrack, TrackCoverage, TrackEvidence, audio_lang_tag,
    audio_variant_hint, classify_audio, extract_track_evidence, normalize_text,
};
use serde::{Deserialize, Serialize};

use crate::mpv_abi::MpvHandle;

pub const SUB_SLOTS: [&str; 2] = ["sid", "secondary-sid"];

pub fn observed_slot(mpv: &MpvHandle, key: &str) -> Option<Option<i64>> {
    match mpv.get_property_string(key).as_deref()? {
        "no" => Some(None),
        value => value.parse::<i64>().ok().filter(|id| *id > 0).map(Some),
    }
}

pub fn explicit_option(mpv: &MpvHandle, key: &str) -> bool {
    mpv.explicit_option(key)
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    #[default]
    Series,
    Playlist,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    #[default]
    Automatic,
    Manual,
    Carried,
    Unavailable,
    Ambiguous,
    Explicit,
    Failed,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContinuityStatus {
    pub scope: Scope,
    pub audio: Status,
    pub primary: Status,
    pub secondary: Status,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Series {
    title: String,
    season: Option<u32>,
}

fn series(path: &str) -> Option<Series> {
    let parsed = if crate::cache_ctrl::is_network_path(path) {
        let title = neon_core::title::title_from_url(path.trim_start_matches("ytdl://"))?;
        parse_anime_episode(&title)?
    } else {
        parse_anime_episode(path)?
    };
    let title = title_key(&parsed.title);
    (!title.is_empty()).then_some(Series {
        title,
        season: parsed.season,
    })
}

pub(crate) fn playing_entry(mpv: &MpvHandle) -> Option<i64> {
    let position = mpv
        .get_property_i64("playlist-playing-pos")
        .filter(|p| *p >= 0)?;
    mpv.get_property_i64(&format!("playlist/{position}/id"))
        .filter(|id| *id > 0)
}

pub(crate) struct LiveMediaIdentity {
    path: String,
    entry: Option<i64>,
    edition: Option<i64>,
}

impl LiveMediaIdentity {
    pub(crate) fn capture(mpv: &MpvHandle) -> Option<Self> {
        let path = mpv
            .get_property_string("path")
            .filter(|path| !path.is_empty() && path.len() <= 16_384)?;
        let entry = playing_entry(mpv);
        let edition = mpv.get_property_i64("current-edition");
        if mpv.get_property_string("path").as_deref() != Some(path.as_str()) {
            return None;
        }
        Some(Self {
            path,
            entry,
            edition,
        })
    }

    pub(crate) fn entry(&self) -> Option<i64> {
        self.entry
    }

    pub(crate) fn with_expected_entry(mut self, expected: Option<i64>) -> Self {
        if self.entry.is_none() {
            self.entry = expected;
        }
        self
    }

    pub(crate) fn matches(&self, mpv: &MpvHandle) -> bool {
        let Some(live) = Self::capture(mpv) else {
            return false;
        };
        live.path == self.path
            && self.entry.is_none_or(|entry| live.entry == Some(entry))
            && self
                .edition
                .is_none_or(|edition| live.edition == Some(edition))
    }
}

#[derive(Debug)]
struct Anchor {
    entry: i64,
    position: i64,
    filename: String,
    path: String,
    series: Option<Series>,
    size: Option<i64>,
    duration: Option<f64>,
    edition: Option<i64>,
}

impl Anchor {
    fn capture(mpv: &MpvHandle) -> Option<Self> {
        let position = mpv
            .get_property_i64("playlist-playing-pos")
            .filter(|p| *p >= 0)?;
        let entry = mpv
            .get_property_i64(&format!("playlist/{position}/id"))
            .filter(|id| *id > 0)?;
        let filename = mpv
            .get_property_string(&format!("playlist/{position}/filename"))
            .filter(|v| !v.is_empty() && v.len() <= 16_384)?;
        let path = mpv
            .get_property_string("path")
            .filter(|v| !v.is_empty() && v.len() <= 16_384)?;
        Some(Self {
            entry,
            position,
            filename,
            series: series(&path),
            path,
            size: mpv.get_property_i64("file-size").filter(|v| *v > 0),
            duration: mpv
                .get_property_f64("duration")
                .filter(|d| d.is_finite() && *d > 0.),
            edition: mpv.get_property_i64("current-edition"),
        })
    }

    fn same_queue(&self, previous: &Self, mpv: &MpvHandle, scope: Scope) -> bool {
        if self.entry == previous.entry
            || (scope == Scope::Series && (self.series.is_none() || self.series != previous.series))
        {
            return false;
        }
        // The old position is a fast path, not an identity. Reordering or
        // jumping over episodes must not erase a choice in the same live queue.
        if mpv.get_property_i64(&format!("playlist/{}/id", previous.position))
            == Some(previous.entry)
            && mpv
                .get_property_string(&format!("playlist/{}/filename", previous.position))
                .as_deref()
                == Some(previous.filename.as_str())
        {
            return true;
        }
        mpv.get_property_json("playlist")
            .as_ref()
            .and_then(|list| list.as_array())
            .is_some_and(|items| {
                items.iter().any(|entry| {
                    entry["id"].as_i64() == Some(previous.entry)
                        && entry["filename"].as_str() == Some(previous.filename.as_str())
                })
            })
    }

    fn verified_reload(&self, previous: &Self, mpv: &MpvHandle) -> bool {
        let marked = mpv
            .get_property_json("user-data/neon/reload-entry")
            .as_ref()
            .and_then(serde_json::Value::as_str)
            .and_then(|s| s.parse::<i64>().ok())
            == Some(self.entry);
        let retry = crate::cache_ctrl::is_network_path(&self.path)
            && mpv.get_property_flag("user-data/neon/retrying") == Some(true)
            && !matches!(
                mpv.get_property_json("user-data/neon/disk-identity")
                    .as_ref()
                    .and_then(serde_json::Value::as_str),
                Some("changed" | "unverified")
            );
        (marked || retry)
            && self.entry == previous.entry
            && self.path == previous.path
            && self.filename == previous.filename
            && self.size.is_some()
            && self.size == previous.size
            && self
                .duration
                .zip(previous.duration)
                .is_some_and(|(a, b)| (a - b).abs() < 1.)
            && self.edition == previous.edition
    }
}

fn title_key(title: &str) -> String {
    normalize_text(title).trim().to_owned()
}

fn codec_key(codec: &str) -> String {
    match codec.trim().to_ascii_lowercase().as_str() {
        "srt" => "subrip".into(),
        "ssa" => "ass".into(),
        "vtt" => "webvtt".into(),
        value => value.to_owned(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AudioRole {
    Main,
    Commentary,
    Description,
    Original,
    Dubbed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AudioKey {
    lang: LangTag,
    title: String,
    variant: Option<String>,
    codec: String,
    role: AudioRole,
    channels: Option<u64>,
    original: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AudioCandidate {
    id: i64,
    key: Option<AudioKey>,
}

impl AudioCandidate {
    pub(crate) fn id(&self) -> i64 {
        self.id
    }
}

pub(crate) fn audio_candidates(mpv: &MpvHandle) -> Option<Vec<AudioCandidate>> {
    parse_audio_candidates(&mpv.get_property_json("track-list")?)
}

fn parse_audio_candidates(value: &serde_json::Value) -> Option<Vec<AudioCandidate>> {
    let mut tracks: Vec<_> = value
        .as_array()?
        .iter()
        .filter(|item| item["type"].as_str() == Some("audio"))
        .filter_map(|item| {
            let id = item["id"].as_i64().filter(|id| *id > 0)?;
            let title = item["title"].as_str().unwrap_or_default();
            let lang = item["lang"].as_str().unwrap_or_default();
            let codec = item["codec"].as_str().unwrap_or_default();
            let key = if item["external"].as_bool() == Some(true)
                || title.len() > 1024
                || lang.len() > 64
                || codec.is_empty()
                || codec.len() > 64
            {
                None
            } else {
                let audio = AudioTrack {
                    id,
                    title: title.to_owned(),
                    lang: lang.to_owned(),
                    commentary: item["commentary"].as_bool() == Some(true),
                    selected: false,
                };
                let normalized = normalize_text(title);
                let role = if item["commentary"].as_bool() == Some(true)
                    || classify_audio(Some(&audio)) == AudioClass::Commentary
                {
                    AudioRole::Commentary
                } else if item["visual-impaired"].as_bool() == Some(true)
                    || normalized.contains(" audio description ")
                    || normalized.contains(" descriptive audio ")
                    || normalized.contains(" described video ")
                {
                    AudioRole::Description
                } else if normalized.contains(" original ") {
                    AudioRole::Original
                } else if normalized.contains(" dub ") || normalized.contains(" dubbed ") {
                    AudioRole::Dubbed
                } else {
                    AudioRole::Main
                };
                audio_lang_tag(Some(&audio)).map(|lang| AudioKey {
                    lang,
                    title: title_key(title),
                    codec: codec_key(codec),
                    role,
                    variant: audio_variant_hint(Some(&audio)),
                    channels: item["demux-channel-count"].as_u64(),
                    original: item["original"].as_bool() == Some(true),
                })
            };
            Some(AudioCandidate { id, key })
        })
        .collect();
    tracks.sort_by_key(|track| track.id);
    Some(tracks)
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SubKey {
    evidence: TrackEvidence,
    title: String,
    codec: String,
    forced: bool,
}

impl SubKey {
    fn capture(track: &SubTrack) -> Option<Self> {
        if track.external
            || track.title.len() > 1024
            || track.lang.len() > 64
            || track.codec.is_empty()
            || track.codec.len() > 64
        {
            return None;
        }
        let evidence = extract_track_evidence(track);
        if evidence.lang.is_none() || evidence.contradictory_forced_full {
            return None;
        }
        Some(Self {
            evidence,
            title: title_key(&track.title),
            codec: codec_key(&track.codec),
            forced: track.forced,
        })
    }

    fn compatible(&self, other: &Self) -> bool {
        let (a, b) = (&self.evidence, &other.evidence);
        a.lang == b.lang
            && a.coverage == b.coverage
            && a.wording == b.wording
            && a.is_accessible == b.is_accessible
            && a.is_sdh == b.is_sdh
            && a.is_commentary == b.is_commentary
            && a.is_text_codec == b.is_text_codec
            && a.variant_hint == b.variant_hint
            && !matches!((&a.source_hint,&b.source_hint),(Some(x),Some(y)) if x!=y)
            && self.forced == other.forced
            && (a.is_text_codec || self.codec == other.codec)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Intent<K> {
    Off,
    Track(K),
    Unverified,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resolution {
    Selected(Option<i64>),
    Missing,
    Ambiguous,
}

fn unique_ranked<T: Copy + Ord>(candidates: impl Iterator<Item = (i64, T)>) -> Resolution {
    let mut best = None;
    let mut tied = false;
    for (id, rank) in candidates {
        match best {
            Some((_, old)) if old > rank => {}
            Some((_, old)) if old == rank => tied = true,
            _ => {
                best = Some((id, rank));
                tied = false;
            }
        }
    }
    match best {
        Some(_) if tied => Resolution::Ambiguous,
        Some((id, _)) => Resolution::Selected(Some(id)),
        None => Resolution::Missing,
    }
}

fn resolve_audio(intent: &Intent<AudioKey>, tracks: &[AudioCandidate]) -> Resolution {
    let key = match intent {
        Intent::Off => return Resolution::Selected(None),
        Intent::Unverified => return Resolution::Missing,
        Intent::Track(key) => key,
    };
    let candidates: Vec<_> = tracks
        .iter()
        .filter_map(|track| {
            let other = track.key.as_ref()?;
            (other.lang == key.lang && other.role == key.role && other.variant == key.variant)
                .then_some((track.id, other))
        })
        .collect();
    let exact_title = !key.title.is_empty() && candidates.iter().any(|(_, t)| t.title == key.title);
    if exact_title {
        return unique_ranked(
            candidates
                .into_iter()
                .filter(|(_, t)| t.title == key.title)
                .map(|(id, t)| {
                    (
                        id,
                        (
                            t.codec == key.codec,
                            t.channels == key.channels,
                            t.original == key.original,
                        ),
                    )
                }),
        );
    }
    match candidates.as_slice() {
        [] => Resolution::Missing,
        [(id, other)] if key.role != AudioRole::Commentary || other.title == key.title => {
            Resolution::Selected(Some(*id))
        }
        [_] => Resolution::Missing,
        _ if key.title.is_empty() && key.channels.is_some() => {
            let exact = candidates.into_iter().filter(|(_, t)| {
                t.title.is_empty() && t.codec == key.codec && t.channels == key.channels
            });
            match unique_ranked(exact.map(|(id, _)| (id, ()))) {
                Resolution::Missing => Resolution::Ambiguous,
                result => result,
            }
        }
        _ => Resolution::Ambiguous,
    }
}

fn resolve_sub(intent: &Intent<SubKey>, tracks: &[SubTrack]) -> Resolution {
    let key = match intent {
        Intent::Off => return Resolution::Selected(None),
        Intent::Unverified => return Resolution::Missing,
        Intent::Track(key) => key,
    };
    let candidates: Vec<_> = tracks
        .iter()
        .filter_map(|track| {
            let other = SubKey::capture(track)?;
            key.compatible(&other).then_some((track.id, other))
        })
        .collect();
    let exact_title = !key.title.is_empty() && candidates.iter().any(|(_, t)| t.title == key.title);
    if exact_title {
        return unique_ranked(
            candidates
                .into_iter()
                .filter(|(_, t)| t.title == key.title)
                .map(|(id, t)| {
                    (
                        id,
                        (
                            t.evidence.source_hint == key.evidence.source_hint,
                            t.codec == key.codec,
                        ),
                    )
                }),
        );
    }
    if key.evidence.coverage == TrackCoverage::Unknown || key.evidence.is_commentary {
        return if candidates.len() > 1 {
            Resolution::Ambiguous
        } else {
            Resolution::Missing
        };
    }
    match candidates.as_slice() {
        [] => Resolution::Missing,
        [(id, _)] => Resolution::Selected(Some(*id)),
        _ if key.evidence.source_hint.is_some() => {
            match unique_ranked(
                candidates
                    .into_iter()
                    .filter(|(_, t)| t.evidence.source_hint == key.evidence.source_hint)
                    .map(|(id, t)| (id, t.codec == key.codec)),
            ) {
                Resolution::Missing => Resolution::Ambiguous,
                result => result,
            }
        }
        _ => Resolution::Ambiguous,
    }
}

#[derive(Default)]
pub struct Continuity {
    anchor: Option<Anchor>,
    audio: Option<Intent<AudioKey>>,
    subtitles: [Option<Intent<SubKey>>; 2],
    pub status: ContinuityStatus,
    active: bool,
}

pub struct Transition {
    pub reload: bool,
    pub reset_audio: bool,
    pub reset_subs: [bool; 2],
}

impl Continuity {
    pub fn begin(&mut self, mpv: &MpvHandle) -> Transition {
        let current = Anchor::capture(mpv);
        let reload = current
            .as_ref()
            .zip(self.anchor.as_ref())
            .is_some_and(|(a, b)| a.verified_reload(b, mpv));
        let same_queue = current
            .as_ref()
            .zip(self.anchor.as_ref())
            .is_some_and(|(a, b)| a.same_queue(b, mpv, self.status.scope));
        let reset_audio = self.audio.is_some() && !reload;
        let reset_subs = std::array::from_fn(|i| self.subtitles[i].is_some() && !reload);
        if !same_queue && !reload {
            self.clear();
        }
        self.anchor = current;
        self.active = same_queue || reload;
        self.status.audio = Status::Automatic;
        self.status.primary = Status::Automatic;
        self.status.secondary = Status::Automatic;
        Transition {
            reload,
            reset_audio,
            reset_subs,
        }
    }

    pub fn suspend(&mut self) {
        self.active = false;
        self.status.audio = Status::Automatic;
        self.status.primary = Status::Automatic;
        self.status.secondary = Status::Automatic;
    }

    pub fn clear(&mut self) {
        self.audio = None;
        self.subtitles = [None, None];
        self.status = ContinuityStatus::default();
        self.active = false;
    }

    pub fn set_scope(&mut self, scope: Scope) {
        if self.anchor.is_some() {
            self.status.scope = scope;
        }
    }

    pub fn record_audio(&mut self, actual: Option<i64>, tracks: &[AudioCandidate]) {
        self.audio = Some(match actual {
            None => Intent::Off,
            Some(id) => tracks
                .iter()
                .find(|t| t.id == id)
                .and_then(|t| t.key.as_ref())
                .filter(|key| {
                    tracks
                        .iter()
                        .filter(|t| t.key.as_ref() == Some(*key))
                        .count()
                        == 1
                })
                .cloned()
                .map_or(Intent::Unverified, Intent::Track),
        });
        self.status.audio = Status::Manual;
    }

    pub fn record_sub(&mut self, slot: usize, actual: Option<i64>, tracks: &[SubTrack]) {
        self.subtitles[slot] = Some(match actual {
            None => Intent::Off,
            Some(id) => tracks
                .iter()
                .find(|t| t.id == id)
                .and_then(SubKey::capture)
                .filter(|key| {
                    tracks
                        .iter()
                        .filter(|t| SubKey::capture(t).as_ref() == Some(key))
                        .count()
                        == 1
                })
                .map_or(Intent::Unverified, Intent::Track),
        });
        self.set_sub_status(slot, Status::Manual);
    }

    pub fn clear_sub(&mut self, slot: usize) {
        self.subtitles[slot] = None;
        self.set_sub_status(slot, Status::Automatic);
    }

    pub fn clear_subs(&mut self) {
        self.subtitles = [None, None];
        self.status.primary = Status::Automatic;
        self.status.secondary = Status::Automatic;
    }

    pub fn set_sub_status(&mut self, slot: usize, status: Status) {
        if slot == 0 {
            self.status.primary = status
        } else {
            self.status.secondary = status
        }
    }

    pub fn sub_status(&self, slot: usize) -> Status {
        if slot == 0 {
            self.status.primary
        } else {
            self.status.secondary
        }
    }

    pub fn audio_resolution(&self, tracks: &[AudioCandidate]) -> Option<Resolution> {
        (self.active && self.status.audio != Status::Manual)
            .then(|| {
                self.audio
                    .as_ref()
                    .map(|intent| resolve_audio(intent, tracks))
            })
            .flatten()
    }

    pub fn sub_resolution(&self, slot: usize, tracks: &[SubTrack]) -> Option<Resolution> {
        (self.active && self.sub_status(slot) != Status::Manual)
            .then(|| {
                self.subtitles[slot]
                    .as_ref()
                    .map(|intent| resolve_sub(intent, tracks))
            })
            .flatten()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mpv_abi::test_support::MockMpv;
    use serde_json::json;

    fn audio_tracks(value: &serde_json::Value) -> Vec<AudioCandidate> {
        parse_audio_candidates(value).unwrap()
    }

    fn sub(id: i64, lang: &str, title: &str, codec: &str) -> SubTrack {
        SubTrack {
            id,
            lang: lang.into(),
            title: title.into(),
            codec: codec.into(),
            ..SubTrack::default()
        }
    }

    #[test]
    fn live_media_identity_ignores_queue_reorder_but_not_new_entry_or_edition() {
        let mut mock = MockMpv::new(&[
            ("path", "/episode.mkv"),
            ("playlist-playing-pos", "0"),
            ("playlist/0/id", "17"),
            ("current-edition", "0"),
        ]);
        let identity = LiveMediaIdentity::capture(mock.handle()).unwrap();
        mock.set_prop("playlist-playing-pos", "1");
        mock.set_prop("playlist/1/id", "17");
        assert!(identity.matches(mock.handle()));
        mock.set_prop("playlist/1/id", "18");
        assert!(!identity.matches(mock.handle()));
        mock.set_prop("playlist/1/id", "17");
        mock.set_prop("current-edition", "1");
        assert!(!identity.matches(mock.handle()));
        mock.set_prop("current-edition", "0");
        mock.set_prop("path", "/different.mkv");
        assert!(!identity.matches(mock.handle()));
        mock.set_prop("path", "/episode.mkv");
        mock.set_prop("playlist/1/id", "unavailable");
        assert!(!identity.matches(mock.handle()));
    }

    #[test]
    fn audio_matches_language_semantics_not_stream_index() {
        let first = audio_tracks(&json!([
            {"type":"audio","id":1,"lang":"jpn","title":"Japanese","codec":"aac"},
            {"type":"audio","id":2,"lang":"eng","title":"English - Dub","codec":"aac","demux-channel-count":2}
        ]));
        let next = audio_tracks(&json!([
            {"type":"audio","id":2,"lang":"ja","title":"Japanese","codec":"aac"},
            {"type":"audio","id":1,"lang":"en","title":"English Dub","codec":"opus","demux-channel-count":2},
            {"type":"audio","id":3,"lang":"eng","title":"English commentary","codec":"aac"},
            {"type":"audio","id":4,"lang":"eng","title":"English audio description","codec":"aac"},
        ]));
        let key = first[1].key.clone().unwrap();
        assert_eq!(
            resolve_audio(&Intent::Track(key.clone()), &next),
            Resolution::Selected(Some(1))
        );
        assert_eq!(
            resolve_audio(&Intent::Track(key), &next[..1]),
            Resolution::Selected(Some(1))
        );
        assert_eq!(
            resolve_audio(&Intent::Off, &next),
            Resolution::Selected(None)
        );
    }

    #[test]
    fn audio_language_variants_and_ambiguous_same_named_tracks_do_not_guess() {
        let first = audio_tracks(
            &json!([{"type":"audio","id":1,"lang":"es-419","title":"Latino","codec":"aac","demux-channel-count":2}]),
        );
        let key = first[0].key.clone().unwrap();
        let wrong = audio_tracks(
            &json!([{"type":"audio","id":1,"lang":"es-ES","title":"Latino","codec":"aac"}]),
        );
        assert_eq!(
            resolve_audio(&Intent::Track(key.clone()), &wrong),
            Resolution::Missing
        );
        let same = audio_tracks(&json!([
            {"type":"audio","id":2,"lang":"spa-419","title":"Latino","codec":"aac","demux-channel-count":2},
            {"type":"audio","id":3,"lang":"spa-419","title":"Latino","codec":"aac","demux-channel-count":2}
        ]));
        assert_eq!(
            resolve_audio(&Intent::Track(key), &same),
            Resolution::Ambiguous
        );
    }

    #[test]
    fn subtitles_require_language_role_accessibility_and_variant_evidence() {
        let previous = sub(1, "eng", "English Full Dialogue", "ass");
        let key = SubKey::capture(&previous).unwrap();
        let next = [
            sub(1, "en", "English Signs & Songs", "ass"),
            sub(2, "en", "English full dialogue", "subrip"),
            sub(3, "en", "English Full Dialogue SDH", "ass"),
            sub(4, "en", "English Full Dialogue CC", "ass"),
        ];
        assert_eq!(
            resolve_sub(&Intent::Track(key.clone()), &next),
            Resolution::Selected(Some(2))
        );
        assert_eq!(
            resolve_sub(&Intent::Track(key), &[next[0].clone(), next[2].clone()]),
            Resolution::Missing
        );
        let cc = SubKey::capture(&sub(5, "eng", "English CC", "subrip")).unwrap();
        assert_eq!(
            resolve_sub(&Intent::Track(cc), &next),
            Resolution::Selected(Some(4))
        );
        let dub = SubKey::capture(&sub(6, "en", "Bang Zoom Dubtitles", "ass")).unwrap();
        assert_eq!(
            resolve_sub(
                &Intent::Track(dub),
                &[sub(7, "eng", "Funimation Dubtitles", "ass")]
            ),
            Resolution::Missing
        );
    }

    #[test]
    fn unnamed_subtitles_and_duplicate_semantic_matches_fail_closed() {
        let key = SubKey::capture(&sub(1, "eng", "English", "ass")).unwrap();
        assert_eq!(
            resolve_sub(&Intent::Track(key.clone()), &[sub(2, "en", "", "ass")]),
            Resolution::Missing
        );
        assert_eq!(
            resolve_sub(
                &Intent::Track(key),
                &[
                    sub(2, "en", "English", "ass"),
                    sub(3, "en", "English", "ass")
                ]
            ),
            Resolution::Ambiguous
        );
        let mut external = sub(7, "eng", "Full Dialogue", "subrip");
        external.external = true;
        assert!(SubKey::capture(&external).is_none());
    }

    fn queue() -> MockMpv {
        MockMpv::new(&[
            ("playlist-playing-pos", "0"),
            ("playlist/0/id", "10"),
            ("playlist/0/filename", "Show.S01E01.mkv"),
            ("path", "Show.S01E01.mkv"),
            ("playlist/1/id", "20"),
            ("playlist/1/filename", "Show.S01E02.mkv"),
            ("playlist/2/id", "30"),
            ("playlist/2/filename", "Show.S01E03.mkv"),
            ("playlist/3/id", "40"),
            ("playlist/3/filename", "Movie.mkv"),
            ("file-size", "5000"),
            ("duration", "1400"),
        ])
    }

    fn load(mock: &mut MockMpv, pos: &str, path: &str) {
        mock.set_prop("playlist-playing-pos", pos);
        mock.set_prop("path", path);
    }

    #[test]
    fn same_series_adjacent_choices_survive_missing_episode_and_follow_backwards() {
        let mut mock = queue();
        let mut c = Continuity::default();
        c.begin(mock.handle());
        c.record_sub(0, Some(2), &[sub(2, "en", "Full dialogue", "ass")]);
        c.record_sub(1, None, &[]);
        load(&mut mock, "1", "Show.S01E02.mkv");
        c.begin(mock.handle());
        assert_eq!(c.sub_resolution(0, &[]), Some(Resolution::Missing));
        assert_eq!(c.sub_resolution(1, &[]), Some(Resolution::Selected(None)));
        load(&mut mock, "2", "Show.S01E03.mkv");
        c.begin(mock.handle());
        assert_eq!(
            c.sub_resolution(0, &[sub(8, "eng", "Full dialogue", "ass")]),
            Some(Resolution::Selected(Some(8)))
        );
        load(&mut mock, "1", "Show.S01E02.mkv");
        c.begin(mock.handle());
        assert_eq!(
            c.sub_resolution(0, &[sub(9, "eng", "Full dialogue", "ass")]),
            Some(Resolution::Selected(Some(9)))
        );
        load(&mut mock, "3", "Movie.mkv"); // no adjacency, so no continuation
        c.begin(mock.handle());
        assert_eq!(c.sub_resolution(1, &[]), None);
    }

    #[test]
    fn unrelated_movies_require_playlist_opt_in_and_discontinuities_clear_scope() {
        let mut mock = queue();
        let mut c = Continuity::default();
        load(&mut mock, "2", "Show.S01E03.mkv");
        c.begin(mock.handle());
        c.record_sub(0, None, &[]);
        load(&mut mock, "3", "Movie.mkv");
        c.begin(mock.handle());
        assert_eq!(c.sub_resolution(0, &[]), None);
        c.record_sub(0, None, &[]);
        c.set_scope(Scope::Playlist);
        load(&mut mock, "2", "Show.S01E03.mkv");
        c.begin(mock.handle());
        assert_eq!(c.sub_resolution(0, &[]), Some(Resolution::Selected(None)));
        load(&mut mock, "0", "Show.S01E01.mkv");
        c.begin(mock.handle());
        assert_eq!(c.status.scope, Scope::Playlist);
        assert_eq!(c.sub_resolution(0, &[]), Some(Resolution::Selected(None)));
        mock.set_prop("playlist/0/id", "50");
        mock.set_prop("playlist/0/filename", "Fresh.mkv");
        mock.set_prop("path", "Fresh.mkv");
        c.begin(mock.handle());
        assert_eq!(c.status.scope, Scope::Series);
        assert_eq!(c.sub_resolution(0, &[]), None);
    }

    #[test]
    fn reordered_queue_matches_entry_identity() {
        let mut mock = queue();
        let mut c = Continuity::default();
        c.begin(mock.handle());
        c.record_sub(1, None, &[]);
        // The current item remains the same entry, reordered to index 2.
        mock.set_prop("playlist/0/id", "20");
        mock.set_prop("playlist/0/filename", "Show.S01E02.mkv");
        mock.set_prop("playlist/1/id", "30");
        mock.set_prop("playlist/1/filename", "Show.S01E03.mkv");
        mock.set_prop("playlist/2/id", "10");
        mock.set_prop("playlist/2/filename", "Show.S01E01.mkv");
        mock.set_prop("playlist", r#"[{"id":20,"filename":"Show.S01E02.mkv"},{"id":30,"filename":"Show.S01E03.mkv"},{"id":10,"filename":"Show.S01E01.mkv"}]"#);
        load(&mut mock, "1", "Show.S01E03.mkv");
        c.begin(mock.handle());
        assert_eq!(c.sub_resolution(1, &[]), Some(Resolution::Selected(None)));
    }

    #[test]
    fn nonadjacent_episode_jump_retains_choices_only_in_the_same_live_queue() {
        let mut mock = queue();
        let mut c = Continuity::default();
        c.begin(mock.handle());
        c.record_sub(0, None, &[]);
        load(&mut mock, "2", "Show.S01E03.mkv");
        c.begin(mock.handle());
        assert_eq!(c.sub_resolution(0, &[]), Some(Resolution::Selected(None)));
        mock.set_prop("playlist/2/id", "50");
        mock.set_prop("playlist/2/filename", "Show.S01E04.mkv");
        mock.set_prop("path", "Show.S01E04.mkv");
        c.begin(mock.handle());
        assert_eq!(c.sub_resolution(0, &[]), None);
    }

    #[test]
    fn verified_reload_preserves_semantics_but_unmarked_or_changed_media_does_not() {
        let mut mock = queue();
        let mut c = Continuity::default();
        c.begin(mock.handle());
        c.record_sub(0, Some(1), &[sub(1, "en", "Full dialogue", "ass")]);
        mock.set_prop("user-data/neon/reload-entry", "10");
        assert!(c.begin(mock.handle()).reload);
        assert_eq!(
            c.sub_resolution(0, &[sub(4, "eng", "Full dialogue", "ass")]),
            Some(Resolution::Selected(Some(4)))
        );
        mock.set_prop("file-size", "6000");
        assert!(!c.begin(mock.handle()).reload);
        assert_eq!(c.sub_resolution(0, &[]), None);
    }
}
