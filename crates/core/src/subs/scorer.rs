use std::collections::HashMap;

use crate::config::SubtitleMode;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AudioClass {
    Commentary,
    English,
    Original,
    Unknown,
}

#[derive(Debug, Clone, Default)]
pub struct AudioTrack {
    pub id: i64,
    pub lang: String,
    pub title: String,
    pub selected: bool,
}

#[derive(Debug, Clone, Default)]
pub struct SubTrack {
    pub id: i64,
    pub lang: String,
    pub title: String,
    pub codec: String,
    pub default: bool,
    pub forced: bool,
    pub hearing_impaired: bool,
    pub external: bool,
    pub selected: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SubFeatures {
    pub english: bool,
    pub signs: bool,
    pub forced: bool,
    pub dialogue: bool,
    pub full: bool,
    pub hearing_impaired: bool,
    pub dubtitle: bool,
    pub commentary: bool,
    pub ass: bool,
    pub subrip: bool,
    pub default: bool,
    pub external: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LearnedSubPref {
    pub lang: String,
    pub features: SubFeatures,
}

#[derive(Debug, Clone, Default)]
pub struct SessionSubLearner {
    pub last_auto_sid: Option<i64>,
    pub prefs: HashMap<AudioClass, LearnedSubPref>,
}

impl SessionSubLearner {
    pub fn record_auto_selection(&mut self, sid: Option<i64>) {
        self.last_auto_sid = sid;
    }

    pub fn on_user_sid_change(&mut self, audio_class: AudioClass, track: &SubTrack) {
        if self.last_auto_sid == Some(track.id) {
            return;
        }
        // Clear last_auto_sid once a manual override occurs so switching back is also learned.
        self.last_auto_sid = None;
        let features = extract_sub_features(track);
        self.prefs.insert(
            audio_class,
            LearnedSubPref {
                lang: canonical_lang(&track.lang),
                features,
            },
        );
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectionContext {
    pub audio_class: AudioClass,
    pub current_sid: Option<i64>,
    pub current_secondary_sid: Option<i64>,
    pub learned: Option<LearnedSubPref>,
    pub preferred_langs: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubSelection {
    pub mode: SubtitleMode,
    pub primary_sid: Option<i64>,
    pub secondary_sid: Option<i64>,
}

pub(crate) fn normalize_text(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 2);
    out.push(' ');
    let mut prev_space = true;
    for ch in input.chars() {
        let low = ch.to_ascii_lowercase();
        let is_sep = matches!(
            low,
            '_' | '-'
                | '.'
                | '/'
                | '\\'
                | '+'
                | '['
                | ']'
                | '('
                | ')'
                | '{'
                | '}'
                | ':'
                | ','
                | ';'
                | '!'
                | '?'
                | '\''
                | '"'
                | '&'
        ) || low.is_whitespace();
        if is_sep {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(low);
            prev_space = false;
        }
    }
    if !prev_space {
        out.push(' ');
    }
    out
}

fn contains_phrase(padded: &str, phrase: &str) -> bool {
    let needle = format!(" {phrase} ");
    padded.contains(&needle)
}

fn normalize_lang(lang: &str) -> String {
    lang.trim().to_ascii_lowercase()
}

pub(crate) fn canonical_lang(lang: &str) -> String {
    let low = normalize_lang(lang);
    let base = low.split(['-', '_']).next().unwrap_or(&low);
    match base {
        "en" | "eng" => "en",
        "es" | "spa" => "es",
        "fr" | "fre" | "fra" => "fr",
        "de" | "ger" | "deu" => "de",
        "ja" | "jpn" | "jp" => "ja",
        "pt" | "por" => "pt",
        "ar" | "ara" => "ar",
        "hi" | "hin" => "hi",
        "bn" | "ben" => "bn",
        "zh" | "chi" | "zho" => "zh",
        "ko" | "kor" => "ko",
        other => other,
    }
    .to_string()
}

fn normalized_preferred_langs(preferred_langs: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for lang in preferred_langs {
        let code = canonical_lang(lang);
        if !code.is_empty() && !out.contains(&code) {
            out.push(code);
        }
    }
    if out.is_empty() {
        out.push("en".to_string());
    }
    out
}

fn lang_position_bonus(idx: usize) -> i32 {
    (120 - (i32::try_from(idx.min(4)).unwrap_or(4) * 20)).max(40)
}

fn preferred_lang_bonus(track: &SubTrack, f: &SubFeatures, preferred: &[String]) -> i32 {
    let track_lang = canonical_lang(&track.lang);
    if !track_lang.is_empty() {
        if let Some(idx) = preferred.iter().position(|p| p == &track_lang) {
            return lang_position_bonus(idx);
        }
        return 0;
    }
    if f.english
        && let Some(idx) = preferred.iter().position(|p| p == "en")
    {
        return lang_position_bonus(idx);
    }
    0
}

pub fn classify_audio(track: Option<&AudioTrack>) -> AudioClass {
    let Some(t) = track else {
        return AudioClass::Unknown;
    };
    let padded_title = normalize_text(&t.title);
    let lang = canonical_lang(&t.lang);

    let commentary_phrases = [
        "commentary",
        "director s commentary",
        "cast commentary",
        "staff commentary",
    ];
    if commentary_phrases
        .iter()
        .any(|p| contains_phrase(&padded_title, p))
    {
        return AudioClass::Commentary;
    }

    if lang == "en"
        || (matches!(lang.as_str(), "" | "und" | "zxx")
            && contains_phrase(&padded_title, "english"))
    {
        return AudioClass::English;
    }

    if matches!(lang.as_str(), "ja" | "jpn" | "jp")
        || contains_phrase(&padded_title, "japanese")
        || contains_phrase(&padded_title, "original")
        || (!lang.is_empty() && lang != "und" && lang != "zxx")
    {
        return AudioClass::Original;
    }

    AudioClass::Unknown
}

pub(crate) fn extract_sub_features(track: &SubTrack) -> SubFeatures {
    let lang = normalize_lang(&track.lang);
    let padded_title = normalize_text(&track.title);
    let codec = track.codec.to_ascii_lowercase();

    let english = matches!(lang.as_str(), "en" | "eng" | "en-us" | "en-gb")
        || contains_phrase(&padded_title, "english");

    let commentary = [
        "commentary",
        "director commentary",
        "staff commentary",
        "trivia",
    ]
    .iter()
    .any(|p| contains_phrase(&padded_title, p));

    let signs = track.forced
        || [
            "sign",
            "signs",
            "song",
            "songs",
            "karaoke",
            "lyrics",
            "typeset",
            "typesetting",
            "on screen text",
            "onscreen text",
            "title card",
            "opening",
            "ending",
            "credits",
            "op",
            "ed",
        ]
        .iter()
        .any(|p| contains_phrase(&padded_title, p));

    let forced = track.forced
        || [
            "forced",
            "foreign parts",
            "foreign dialogue",
            "foreign only",
            "non english",
        ]
        .iter()
        .any(|p| contains_phrase(&padded_title, p));

    let dialogue = [
        "dialogue",
        "dialog",
        "full",
        "full subtitle",
        "full subtitles",
        "full sub",
        "full subs",
        "translation",
        "official",
        "retail",
    ]
    .iter()
    .any(|p| contains_phrase(&padded_title, p));

    let full = dialogue || (english && !signs && !commentary);

    let hearing_impaired = track.hearing_impaired
        || [
            "sdh",
            "closed caption",
            "closed captions",
            "hearing impaired",
            "hard of hearing",
            "dub cc",
            "cc",
        ]
        .iter()
        .any(|p| contains_phrase(&padded_title, p));

    let dubtitle = [
        "dubtitle",
        "dubtitles",
        "dub sub",
        "dub subs",
        "dub script",
        "english dub",
    ]
    .iter()
    .any(|p| contains_phrase(&padded_title, p))
        || (contains_phrase(&padded_title, "dub") && (hearing_impaired || english));

    let ass = codec.contains("ass") || codec.contains("ssa");
    let subrip = codec.contains("srt") || codec.contains("subrip");

    SubFeatures {
        english,
        signs,
        forced,
        dialogue,
        full,
        hearing_impaired,
        dubtitle,
        commentary,
        ass,
        subrip,
        default: track.default,
        external: track.external,
    }
}

fn session_boost(track: &SubTrack, f: &SubFeatures, ctx: &SelectionContext) -> i32 {
    let Some(pref) = &ctx.learned else {
        return 0;
    };
    if (f.commentary && !pref.features.commentary) || (f.signs && !pref.features.signs) {
        return 0;
    }
    let mut lang_score = 0;
    let lang = canonical_lang(&track.lang);
    if !pref.lang.is_empty() && lang == pref.lang {
        lang_score += 30;
    }
    let mut feature_score = 0;
    if pref.features.dialogue && f.dialogue {
        feature_score += 20;
    }
    if pref.features.signs && f.signs {
        feature_score += 20;
    }
    if pref.features.hearing_impaired && f.hearing_impaired {
        feature_score += 20;
    }
    if pref.features.dubtitle && f.dubtitle {
        feature_score += 20;
    }
    if pref.features.english && f.english {
        feature_score += 10;
    }
    (lang_score + feature_score.min(60)).min(90)
}

pub(crate) fn score_regular_primary(
    track: &SubTrack,
    f: &SubFeatures,
    ctx: &SelectionContext,
) -> i32 {
    let mut score = 0;
    if ctx.current_sid == Some(track.id) {
        score += 20;
    }
    let lang_bonus = preferred_lang_bonus(track, f, &ctx.preferred_langs);
    score += lang_bonus;
    if f.default {
        score += 40;
    }
    if f.dialogue || f.full || (lang_bonus > 0 && !f.signs && !f.commentary) {
        score += 90;
    }
    if f.hearing_impaired {
        score += 20;
    }
    if f.external {
        score += 10;
    }
    if f.subrip {
        score += 30;
    } else if f.ass {
        score += 15;
    }
    if f.dubtitle {
        score -= 10;
    }
    if f.signs {
        score -= 160;
    }
    if f.commentary {
        score -= 220;
    }
    score + session_boost(track, f, ctx)
}

pub(crate) fn score_dubbed_primary(
    track: &SubTrack,
    f: &SubFeatures,
    ctx: &SelectionContext,
) -> i32 {
    let mut score = 0;
    if ctx.current_sid == Some(track.id) {
        score += 20;
    }
    let lang_bonus = preferred_lang_bonus(track, f, &ctx.preferred_langs);
    if lang_bonus > 0 {
        score += (lang_bonus / 2).max(20);
    }
    if f.signs {
        score += 180;
    }
    if f.forced {
        score += 80;
    }
    if f.ass {
        score += 35;
    } else if f.subrip {
        score -= 20;
    }
    if f.default {
        score += 15;
    }
    if f.external {
        score += 10;
    }
    if f.dialogue || f.full || (lang_bonus > 0 && !f.signs && !f.commentary) {
        score -= 90;
    }
    if f.hearing_impaired {
        score -= 40;
    }
    if f.dubtitle {
        score -= 60;
    }
    if f.commentary {
        score -= 220;
    }
    score + session_boost(track, f, ctx)
}

pub(crate) fn score_signs_primary(
    track: &SubTrack,
    f: &SubFeatures,
    ctx: &SelectionContext,
) -> i32 {
    let mut score = 0;
    if ctx.current_sid == Some(track.id) {
        score += 25;
    }
    let lang_bonus = preferred_lang_bonus(track, f, &ctx.preferred_langs);
    if lang_bonus > 0 {
        score += (lang_bonus / 3).max(15);
    }
    if f.signs {
        score += 170;
    }
    if f.forced {
        score += 60;
    }
    if f.ass {
        score += 35;
    } else if f.subrip {
        score -= 60;
    }
    if f.dialogue || f.full || (lang_bonus > 0 && !f.signs && !f.commentary) {
        score -= 130;
    }
    if f.hearing_impaired {
        score -= 150;
    }
    if f.dubtitle {
        score -= 180;
    }
    if f.commentary {
        score -= 220;
    }
    score
}

pub(crate) fn score_dialogue_secondary(
    track: &SubTrack,
    f: &SubFeatures,
    ctx: &SelectionContext,
) -> i32 {
    let mut score = 0;
    if ctx.current_secondary_sid == Some(track.id) {
        score += 20;
    }
    let lang_bonus = preferred_lang_bonus(track, f, &ctx.preferred_langs);
    score += lang_bonus;
    if f.dialogue || f.full || (lang_bonus > 0 && !f.signs && !f.commentary) {
        score += 90;
    }
    if f.default {
        score += 20;
    }
    if f.external {
        score += 15;
    }
    if f.subrip {
        score += 35;
    } else if f.ass {
        score += 10;
    }
    if ctx.audio_class == AudioClass::English {
        if f.hearing_impaired {
            score += 60;
        }
        if f.dubtitle {
            score += 60;
        }
    } else {
        if f.hearing_impaired {
            score += 20;
        }
        if f.dubtitle {
            score += 10;
        }
    }
    if f.signs || f.forced {
        score -= 180;
    }
    if f.commentary {
        score -= 220;
    }
    score
}

pub fn is_dual_available(
    audio: Option<&AudioTrack>,
    subs: &[SubTrack],
    current_sid: Option<i64>,
    current_secondary_sid: Option<i64>,
    learner: &SessionSubLearner,
    preferred_langs: &[String],
) -> bool {
    let sel = select_subtitles(
        SubtitleMode::Dual,
        audio,
        subs,
        current_sid,
        current_secondary_sid,
        learner,
        preferred_langs,
    );
    sel.mode == SubtitleMode::Dual && sel.secondary_sid.is_some()
}

fn track_language_matches(track: &SubTrack, features: &SubFeatures, language: &str) -> bool {
    let lang = canonical_lang(&track.lang);
    lang == language
        || (matches!(lang.as_str(), "" | "und") && language == "en" && features.english)
}

fn audio_language(audio: Option<&AudioTrack>, class: AudioClass) -> Option<String> {
    let audio = audio?;
    if class == AudioClass::Commentary {
        return None;
    }
    let lang = canonical_lang(&audio.lang);
    if !matches!(lang.as_str(), "" | "und" | "zxx") {
        Some(lang)
    } else if class == AudioClass::English {
        Some("en".into())
    } else {
        None
    }
}

fn bitmap_codec(codec: &str) -> bool {
    let codec = codec.to_ascii_lowercase();
    ["pgs", "dvd_subtitle", "vobsub", "dvb", "xsub"]
        .iter()
        .any(|v| codec.contains(v))
}

fn best_first(candidates: impl Iterator<Item = (i64, i32)>) -> Option<(i64, i32)> {
    let mut best: Option<(i64, i32)> = None;
    for candidate in candidates {
        if best.is_none_or(|(_, score)| candidate.1 > score) {
            best = Some(candidate);
        }
    }
    best
}

pub fn select_subtitles(
    mode: SubtitleMode,
    audio: Option<&AudioTrack>,
    subs: &[SubTrack],
    current_sid: Option<i64>,
    current_secondary_sid: Option<i64>,
    learner: &SessionSubLearner,
    preferred_langs: &[String],
) -> SubSelection {
    if mode == SubtitleMode::Off || subs.is_empty() {
        return SubSelection {
            mode,
            primary_sid: None,
            secondary_sid: None,
        };
    }

    let audio_class = classify_audio(audio);
    let ctx = SelectionContext {
        audio_class,
        current_sid,
        current_secondary_sid,
        learned: learner.prefs.get(&audio_class).cloned(),
        preferred_langs: normalized_preferred_langs(preferred_langs),
    };

    let featured: Vec<(&SubTrack, SubFeatures)> =
        subs.iter().map(|t| (t, extract_sub_features(t))).collect();

    if mode == SubtitleMode::Dual && featured.len() >= 2 {
        let best_signs = best_first(
            featured
                .iter()
                .filter(|(t, f)| {
                    let lang = canonical_lang(&t.lang);
                    matches!(lang.as_str(), "" | "und" | "zxx")
                        || ctx
                            .preferred_langs
                            .iter()
                            .any(|pref| track_language_matches(t, f, pref))
                })
                .map(|(t, f)| (t.id, score_signs_primary(t, f, &ctx))),
        );

        if let Some((primary_id, signs_score)) = best_signs
            && signs_score >= 150
        {
            let best_dialogue = best_first(
                featured
                    .iter()
                    .filter(|(t, _)| t.id != primary_id && !bitmap_codec(&t.codec))
                    .map(|(t, f)| (t.id, score_dialogue_secondary(t, f, &ctx))),
            );

            if let Some((sec_id, dlg_score)) = best_dialogue
                && dlg_score >= 120
            {
                return SubSelection {
                    mode: SubtitleMode::Dual,
                    primary_sid: Some(primary_id),
                    secondary_sid: Some(sec_id),
                };
            }
        }
    }

    if let Some(lang) = audio_language(audio, audio_class)
        && ctx.preferred_langs.first() == Some(&lang)
    {
        let best_dub = best_first(
            featured
                .iter()
                .filter(|(t, f)| track_language_matches(t, f, &lang) && !f.commentary)
                .map(|(t, f)| (t.id, score_dubbed_primary(t, f, &ctx))),
        );
        if let Some((id, score)) = best_dub
            && score >= 150
        {
            return SubSelection {
                mode: SubtitleMode::Primary,
                primary_sid: Some(id),
                secondary_sid: None,
            };
        }
    }

    let best_regular = best_first(
        featured
            .iter()
            .filter(|(_, f)| (f.dialogue || !f.signs) && !f.commentary)
            .map(|(t, f)| (t.id, score_regular_primary(t, f, &ctx))),
    )
    .filter(|(_, score)| *score >= 50)
    .map(|(id, _)| id);

    SubSelection {
        mode: SubtitleMode::Primary,
        primary_sid: best_regular,
        secondary_sid: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_tracks() -> Vec<SubTrack> {
        vec![
            SubTrack {
                id: 1,
                lang: "en".to_string(),
                title: "Signs & Songs".to_string(),
                codec: "ass".to_string(),
                forced: true,
                ..Default::default()
            },
            SubTrack {
                id: 2,
                lang: "en".to_string(),
                title: "Full Dialogue".to_string(),
                codec: "ass".to_string(),
                default: true,
                ..Default::default()
            },
            SubTrack {
                id: 3,
                lang: "en".to_string(),
                title: "Staff Commentary".to_string(),
                codec: "srt".to_string(),
                ..Default::default()
            },
        ]
    }

    #[test]
    fn lang_position_bonus_floors_at_forty() {
        assert_eq!(lang_position_bonus(0), 120);
        assert_eq!(lang_position_bonus(4), 40);
        assert_eq!(lang_position_bonus(usize::MAX), 40);
    }

    #[test]
    fn japanese_audio_picks_dialogue_and_avoids_signs_and_commentary() {
        let audio = AudioTrack {
            id: 1,
            lang: "ja".to_string(),
            title: "Japanese".to_string(),
            selected: true,
        };
        let learner = SessionSubLearner::default();
        let sel = select_subtitles(
            SubtitleMode::Primary,
            Some(&audio),
            &sample_tracks(),
            None,
            None,
            &learner,
            &[],
        );
        assert_eq!(sel.primary_sid, Some(2));
        assert_eq!(sel.secondary_sid, None);
    }

    #[test]
    fn english_dub_picks_signs_track_in_primary_mode() {
        let audio = AudioTrack {
            id: 2,
            lang: "en".to_string(),
            title: "English Dub".to_string(),
            selected: true,
        };
        let learner = SessionSubLearner::default();
        let sel = select_subtitles(
            SubtitleMode::Primary,
            Some(&audio),
            &sample_tracks(),
            None,
            None,
            &learner,
            &[],
        );
        assert_eq!(sel.primary_sid, Some(1));
    }

    #[test]
    fn smart_dual_pairs_signs_primary_with_dialogue_secondary() {
        let audio = AudioTrack {
            id: 2,
            lang: "en".to_string(),
            title: "English Dub".to_string(),
            selected: true,
        };
        let learner = SessionSubLearner::default();
        assert!(is_dual_available(
            Some(&audio),
            &sample_tracks(),
            None,
            None,
            &learner,
            &[]
        ));
        let sel = select_subtitles(
            SubtitleMode::Dual,
            Some(&audio),
            &sample_tracks(),
            None,
            None,
            &learner,
            &[],
        );
        assert_eq!(sel.mode, SubtitleMode::Dual);
        assert_eq!(sel.primary_sid, Some(1));
        assert_eq!(sel.secondary_sid, Some(2));
    }

    #[test]
    fn session_override_learning_remembers_manual_choice_and_switch_back() {
        let audio = AudioTrack {
            id: 1,
            lang: "ja".to_string(),
            title: "Japanese".to_string(),
            selected: true,
        };
        let tracks = vec![
            SubTrack {
                id: 1,
                lang: "en".to_string(),
                title: "Full Dialogue".to_string(),
                codec: "ass".to_string(),
                default: true,
                external: true,
                ..Default::default()
            },
            SubTrack {
                id: 2,
                lang: "en".to_string(),
                title: "English SDH".to_string(),
                codec: "srt".to_string(),
                hearing_impaired: true,
                ..Default::default()
            },
        ];

        let mut learner = SessionSubLearner::default();
        learner.record_auto_selection(Some(1));
        learner.on_user_sid_change(AudioClass::Original, &tracks[1]);
        assert!(learner.last_auto_sid.is_none());

        let next_sel = select_subtitles(
            SubtitleMode::Primary,
            Some(&audio),
            &tracks,
            None,
            None,
            &learner,
            &[],
        );
        assert_eq!(next_sel.primary_sid, Some(2));

        learner.on_user_sid_change(AudioClass::Original, &tracks[0]);
        let back_sel = select_subtitles(
            SubtitleMode::Primary,
            Some(&audio),
            &tracks,
            None,
            None,
            &learner,
            &[],
        );
        assert_eq!(back_sel.primary_sid, Some(1));
    }

    #[test]
    fn preferred_slang_selects_spanish_dialogue_over_english() {
        let audio = AudioTrack {
            id: 1,
            lang: "ja".to_string(),
            title: "Japanese".to_string(),
            selected: true,
        };
        let tracks = vec![
            SubTrack {
                id: 1,
                lang: "en".to_string(),
                title: "Full Dialogue".to_string(),
                codec: "ass".to_string(),
                default: true,
                ..Default::default()
            },
            SubTrack {
                id: 2,
                lang: "spa".to_string(),
                title: "Spanish".to_string(),
                codec: "ass".to_string(),
                ..Default::default()
            },
        ];
        let learner = SessionSubLearner::default();
        let sel = select_subtitles(
            SubtitleMode::Primary,
            Some(&audio),
            &tracks,
            None,
            None,
            &learner,
            &["es".to_string()],
        );
        assert_eq!(sel.primary_sid, Some(2));
    }

    #[test]
    fn non_english_slang_on_english_audio_picks_preferred_dialogue_not_english_signs() {
        let audio = AudioTrack {
            id: 1,
            lang: "en".to_string(),
            title: "English".to_string(),
            selected: true,
        };
        let tracks = vec![
            SubTrack {
                id: 1,
                lang: "en".to_string(),
                title: "Signs & Songs".to_string(),
                codec: "ass".to_string(),
                forced: true,
                ..Default::default()
            },
            SubTrack {
                id: 2,
                lang: "es".to_string(),
                title: "Spanish Full Dialogue".to_string(),
                codec: "ass".to_string(),
                ..Default::default()
            },
        ];
        let learner = SessionSubLearner::default();
        let sel = select_subtitles(
            SubtitleMode::Primary,
            Some(&audio),
            &tracks,
            None,
            None,
            &learner,
            &["es".to_string()],
        );
        assert_eq!(sel.primary_sid, Some(2));
    }

    #[test]
    fn secondary_english_in_slang_still_picks_primary_spanish_dialogue_on_english_audio() {
        let audio = AudioTrack {
            id: 1,
            lang: "en".to_string(),
            title: "English".to_string(),
            selected: true,
        };
        let tracks = vec![
            SubTrack {
                id: 1,
                lang: "en".to_string(),
                title: "Signs & Songs".to_string(),
                codec: "ass".to_string(),
                forced: true,
                ..Default::default()
            },
            SubTrack {
                id: 2,
                lang: "es".to_string(),
                title: "Spanish Full Dialogue".to_string(),
                codec: "ass".to_string(),
                ..Default::default()
            },
        ];
        let learner = SessionSubLearner::default();
        let sel = select_subtitles(
            SubtitleMode::Primary,
            Some(&audio),
            &tracks,
            None,
            None,
            &learner,
            &["es".to_string(), "en".to_string()],
        );
        assert_eq!(sel.primary_sid, Some(2));
    }

    #[test]
    fn session_learner_canonicalizes_iso_language_codes() {
        let mut learner = SessionSubLearner::default();
        let learned_track = SubTrack {
            id: 2,
            lang: "jpn".to_string(),
            title: "Japanese".to_string(),
            codec: "ass".to_string(),
            ..Default::default()
        };
        learner.on_user_sid_change(AudioClass::Original, &learned_track);

        let audio = AudioTrack {
            id: 1,
            lang: "ja".to_string(),
            title: "Japanese".to_string(),
            selected: true,
        };
        let subs = vec![
            SubTrack {
                id: 10,
                lang: "en".to_string(),
                title: "English".to_string(),
                codec: "ass".to_string(),
                default: true,
                ..Default::default()
            },
            SubTrack {
                id: 11,
                lang: "ja".to_string(),
                title: "Japanese".to_string(),
                codec: "ass".to_string(),
                ..Default::default()
            },
        ];
        let sel = select_subtitles(
            SubtitleMode::Primary,
            Some(&audio),
            &subs,
            None,
            None,
            &learner,
            &["ja".to_string(), "en".to_string()],
        );
        assert_eq!(sel.primary_sid, Some(11));
    }

    #[test]
    fn matching_non_english_audio_prefers_same_language_signs() {
        let audio = AudioTrack {
            lang: "spa".into(),
            title: "Spanish Dub".into(),
            ..Default::default()
        };
        let subs = [
            SubTrack {
                id: 1,
                lang: "es".into(),
                title: "Signs & Songs".into(),
                codec: "ass".into(),
                ..Default::default()
            },
            SubTrack {
                id: 2,
                lang: "es".into(),
                title: "Full Dialogue".into(),
                codec: "srt".into(),
                ..Default::default()
            },
        ];
        let sel = select_subtitles(
            SubtitleMode::Primary,
            Some(&audio),
            &subs,
            None,
            None,
            &SessionSubLearner::default(),
            &["es".into()],
        );
        assert_eq!(sel.primary_sid, Some(1));
    }
    #[test]
    fn unrelated_forced_track_cannot_win_dub_signs() {
        let audio = AudioTrack {
            lang: "eng".into(),
            ..Default::default()
        };
        let subs = [
            SubTrack {
                id: 1,
                lang: "ja".into(),
                title: "Signs".into(),
                codec: "ass".into(),
                forced: true,
                ..Default::default()
            },
            SubTrack {
                id: 2,
                lang: "en".into(),
                title: "Signs".into(),
                codec: "srt".into(),
                ..Default::default()
            },
        ];
        let sel = select_subtitles(
            SubtitleMode::Primary,
            Some(&audio),
            &subs,
            None,
            None,
            &SessionSubLearner::default(),
            &["en".into()],
        );
        assert_eq!(sel.primary_sid, Some(2));
    }
    #[test]
    fn english_region_tag_is_english() {
        let audio = AudioTrack {
            lang: "en-US".into(),
            ..Default::default()
        };
        assert_eq!(classify_audio(Some(&audio)), AudioClass::English);
    }
    #[test]
    fn secondary_bitmap_is_not_smart_dual_candidate() {
        let mut tracks = sample_tracks();
        tracks.truncate(2);
        tracks[1].codec = "hdmv_pgs_subtitle".into();
        assert!(!is_dual_available(
            None,
            &tracks,
            None,
            None,
            &SessionSubLearner::default(),
            &["en".into()]
        ));
    }

    #[test]
    fn dual_signs_primary_must_match_slang_when_language_is_known() {
        let audio = AudioTrack {
            id: 1,
            lang: "ja".to_string(),
            title: "Japanese".to_string(),
            selected: true,
        };
        let dialogue = SubTrack {
            id: 2,
            lang: "es".to_string(),
            title: "Spanish Full Dialogue".to_string(),
            codec: "ass".to_string(),
            ..Default::default()
        };
        let french_signs = SubTrack {
            id: 1,
            lang: "fr".to_string(),
            title: "Signs & Songs".to_string(),
            codec: "ass".to_string(),
            forced: true,
            ..Default::default()
        };
        let learner = SessionSubLearner::default();
        let sel = select_subtitles(
            SubtitleMode::Dual,
            Some(&audio),
            &[french_signs, dialogue.clone()],
            None,
            None,
            &learner,
            &["es".to_string()],
        );
        assert_eq!(sel.mode, SubtitleMode::Primary);
        assert_eq!(sel.primary_sid, Some(2));
        assert_eq!(sel.secondary_sid, None);

        let english_signs = SubTrack {
            id: 1,
            lang: "en".to_string(),
            title: "Signs & Songs".to_string(),
            codec: "ass".to_string(),
            forced: true,
            ..Default::default()
        };
        let sel = select_subtitles(
            SubtitleMode::Dual,
            Some(&audio),
            &[english_signs, dialogue],
            None,
            None,
            &learner,
            &["es".to_string(), "en".to_string()],
        );
        assert_eq!(sel.mode, SubtitleMode::Dual);
        assert_eq!(sel.primary_sid, Some(1));
        assert_eq!(sel.secondary_sid, Some(2));
    }

    #[test]
    fn session_boost_is_capped_and_cannot_promote_commentary() {
        let mut learner = SessionSubLearner::default();
        let learned_track = SubTrack {
            id: 1,
            lang: "en".to_string(),
            title: "English Dialogue".to_string(),
            codec: "ass".to_string(),
            ..Default::default()
        };
        learner.on_user_sid_change(AudioClass::Original, &learned_track);

        let commentary = SubTrack {
            id: 2,
            lang: "en".to_string(),
            title: "Director Commentary".to_string(),
            codec: "ass".to_string(),
            ..Default::default()
        };
        let dialogue = SubTrack {
            id: 3,
            lang: "en".to_string(),
            title: "Full Subtitles".to_string(),
            codec: "ass".to_string(),
            ..Default::default()
        };
        let audio = AudioTrack {
            id: 1,
            lang: "ja".to_string(),
            title: "Japanese".to_string(),
            selected: true,
        };
        let sel = select_subtitles(
            SubtitleMode::Primary,
            Some(&audio),
            &[commentary, dialogue],
            None,
            None,
            &learner,
            &["en".to_string()],
        );
        assert_eq!(sel.primary_sid, Some(3));
    }

    #[test]
    fn regular_selection_requires_a_minimum_score() {
        let audio = AudioTrack {
            lang: "ja".to_string(),
            ..Default::default()
        };
        let commentary_only = [SubTrack {
            id: 1,
            lang: "en".to_string(),
            title: "Director Commentary".to_string(),
            codec: "srt".to_string(),
            ..Default::default()
        }];
        let sel = select_subtitles(
            SubtitleMode::Primary,
            Some(&audio),
            &commentary_only,
            None,
            None,
            &SessionSubLearner::default(),
            &["en".to_string()],
        );
        assert_eq!(sel.primary_sid, None);

        let signs_only = [SubTrack {
            id: 2,
            lang: "en".to_string(),
            title: "Signs & Songs".to_string(),
            codec: "ass".to_string(),
            forced: true,
            ..Default::default()
        }];
        let sel = select_subtitles(
            SubtitleMode::Primary,
            Some(&audio),
            &signs_only,
            None,
            None,
            &SessionSubLearner::default(),
            &["en".to_string()],
        );
        assert_eq!(sel.primary_sid, None);
    }

    #[test]
    fn tied_scores_keep_the_first_track() {
        let audio = AudioTrack {
            lang: "ja".to_string(),
            ..Default::default()
        };
        let tracks = [
            SubTrack {
                id: 5,
                lang: "en".to_string(),
                title: "Full Dialogue".to_string(),
                codec: "ass".to_string(),
                ..Default::default()
            },
            SubTrack {
                id: 3,
                lang: "en".to_string(),
                title: "Full Dialogue".to_string(),
                codec: "ass".to_string(),
                ..Default::default()
            },
        ];
        let sel = select_subtitles(
            SubtitleMode::Primary,
            Some(&audio),
            &tracks,
            None,
            None,
            &SessionSubLearner::default(),
            &["en".to_string()],
        );
        assert_eq!(sel.primary_sid, Some(5));
    }

    #[test]
    fn session_boost_cannot_override_slang() {
        let mut learner = SessionSubLearner::default();
        let learned_track = SubTrack {
            id: 1,
            lang: "en".to_string(),
            title: "Full Dialogue".to_string(),
            codec: "ass".to_string(),
            ..Default::default()
        };
        learner.on_user_sid_change(AudioClass::Original, &learned_track);
        let audio = AudioTrack {
            lang: "ja".to_string(),
            ..Default::default()
        };
        let tracks = [
            learned_track,
            SubTrack {
                id: 2,
                lang: "es".to_string(),
                title: "Full Dialogue".to_string(),
                codec: "ass".to_string(),
                ..Default::default()
            },
        ];
        let sel = select_subtitles(
            SubtitleMode::Primary,
            Some(&audio),
            &tracks,
            None,
            None,
            &learner,
            &["es".to_string()],
        );
        assert_eq!(sel.primary_sid, Some(2));
    }
}
