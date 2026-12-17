use neon_core::config::SubtitleMode;
use neon_core::subs::scorer::{
    AudioTrack, SessionSubLearner, SubTrack, is_dual_available, select_subtitles,
};

use crate::mpv_abi::MpvHandle;

pub fn refresh_dual_available(
    mpv: &MpvHandle,
    learner: &SessionSubLearner,
    slang: &[String],
) -> bool {
    let (audio, _, subs) = parse_track_list(mpv);
    let cur_sid = mpv.get_property_i64("sid");
    let cur_sec = mpv.get_property_i64("secondary-sid");
    is_dual_available(audio.as_ref(), &subs, cur_sid, cur_sec, learner, slang)
}

pub fn apply_smart_subtitles(
    mpv: &MpvHandle,
    sub_mode: SubtitleMode,
    learner: &mut SessionSubLearner,
    slang: &[String],
) -> bool {
    let (audio, _, subs) = parse_track_list(mpv);
    let cur_sid = mpv.get_property_i64("sid");
    let cur_sec = mpv.get_property_i64("secondary-sid");
    let dual_available = is_dual_available(audio.as_ref(), &subs, cur_sid, cur_sec, learner, slang);

    let sel = select_subtitles(
        sub_mode,
        audio.as_ref(),
        &subs,
        cur_sid,
        cur_sec,
        learner,
        slang,
    );
    learner.record_auto_selection(sel.primary_sid);

    if sub_mode == SubtitleMode::Off {
        let _ = mpv.set_property_string("sid", "no");
        let _ = mpv.set_property_string("secondary-sid", "no");
        let _ = mpv.set_property_string("sub-visibility", "no");
        let _ = mpv.set_property_string("secondary-sub-visibility", "no");
        return dual_available;
    }

    match sel.primary_sid {
        Some(id) => {
            let _ = mpv.set_property_string("sid", &id.to_string());
            let _ = mpv.set_property_string("sub-visibility", "yes");
        }
        None => {
            let _ = mpv.set_property_string("sid", "no");
            let _ = mpv.set_property_string("sub-visibility", "no");
        }
    }
    match sel.secondary_sid {
        Some(id) => {
            let _ = mpv.set_property_string("secondary-sid", &id.to_string());
            let _ = mpv.set_property_string("secondary-sub-visibility", "yes");
        }
        None => {
            let _ = mpv.set_property_string("secondary-sid", "no");
            let _ = mpv.set_property_string("secondary-sub-visibility", "no");
        }
    }
    dual_available
}

pub fn parse_track_list(mpv: &MpvHandle) -> (Option<AudioTrack>, Vec<String>, Vec<SubTrack>) {
    let Some(val) = mpv.get_property_json("track-list") else {
        return (None, Vec::new(), Vec::new());
    };
    parse_track_list_value(&val)
}

pub fn parse_track_list_value(
    val: &serde_json::Value,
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
            subs.push(SubTrack {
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

pub fn active_sub_extract_info(mpv: &MpvHandle) -> Option<(Option<String>, usize, bool)> {
    let sid = mpv.get_property_i64("sid")?;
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
        let (audio, langs, subs) = parse_track_list_value(&tracks);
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
        let _ = apply_smart_subtitles(mock.handle(), SubtitleMode::Off, &mut learner, &slang);
        assert_eq!(mock.prop("sid").as_deref(), Some("no"));
        assert_eq!(mock.prop("secondary-sid").as_deref(), Some("no"));
        assert_eq!(mock.prop("sub-visibility").as_deref(), Some("no"));
        assert_eq!(mock.prop("secondary-sub-visibility").as_deref(), Some("no"));
    }
}
