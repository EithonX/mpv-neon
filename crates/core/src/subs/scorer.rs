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
    pub commentary: bool,
    pub selected: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SubTrack {
    pub id: i64,
    pub lang: String,
    pub title: String,
    pub codec: String,
    pub default: bool,
    pub forced: bool,
    pub hearing_impaired: bool,
    pub commentary: bool,
    pub external: bool,
    pub sidecar_suffix: String,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SelectionOptions {
    pub always_dialogue: bool,
    pub prefer_accessibility: bool,
    pub allow_translation_second: bool,
    pub dubtitles_only: bool,
}

impl Default for SelectionOptions {
    fn default() -> Self {
        Self {
            always_dialogue: true,
            prefer_accessibility: false,
            allow_translation_second: false,
            dubtitles_only: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrackCoverage {
    Signs,
    SongOnly,
    Dialogue,
    Combined,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrackWording {
    Dubbed,
    Translation,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LangTag {
    pub base: String,
    pub script: Option<String>,
    pub region: Option<String>,
}

impl LangTag {
    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim().to_ascii_lowercase();
        if trimmed.is_empty() {
            return None;
        }
        let mut parts = trimmed.split(['-', '_']);
        let first = parts.next()?;
        let base = canonical_lang_base(first)?;
        if !(2..=3).contains(&base.len()) || !base.bytes().all(|b| b.is_ascii_alphabetic()) {
            return None;
        }
        let mut script = None;
        let mut region = None;
        for sub in parts {
            if sub.is_empty() || sub.len() > 8 || !sub.bytes().all(|b| b.is_ascii_alphanumeric()) {
                return None;
            }
            if sub.len() == 4 && sub.chars().all(|c| c.is_ascii_alphabetic()) && script.is_none() {
                script = Some(sub.to_string());
            } else if ((sub.len() == 2 && sub.chars().all(|c| c.is_ascii_alphabetic()))
                || (sub.len() == 3 && sub.chars().all(|c| c.is_ascii_digit())))
                && region.is_none()
            {
                region = Some(sub.to_string());
            }
        }
        Some(Self {
            base: base.to_string(),
            script,
            region,
        })
    }

    pub fn matches(&self, pref: &Self) -> bool {
        if self.base != pref.base {
            return false;
        }
        if let (Some(a), Some(b)) = (&self.script, &pref.script)
            && a != b
        {
            return false;
        }
        true
    }

    pub fn exact_match(&self, pref: &Self) -> bool {
        self.base == pref.base && self.script == pref.script && self.region == pref.region
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackEvidence {
    pub lang: Option<LangTag>,
    pub coverage: TrackCoverage,
    pub wording: TrackWording,
    pub is_accessible: bool,
    pub is_sdh: bool,
    pub is_commentary: bool,
    pub is_text_codec: bool,
    pub is_ass: bool,
    pub contradictory_forced_full: bool,
    pub source_hint: Option<String>,
    pub variant_hint: Option<String>,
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

fn canonical_lang_base(base: &str) -> Option<&str> {
    match base {
        "" | "und" | "zxx" | "mis" | "mul" => None,
        "en" | "eng" | "english" => Some("en"),
        "es" | "spa" | "spanish" => Some("es"),
        "fr" | "fre" | "fra" | "french" => Some("fr"),
        "de" | "ger" | "deu" | "german" => Some("de"),
        "ja" | "jpn" | "jp" | "japanese" => Some("ja"),
        "pt" | "por" | "portuguese" => Some("pt"),
        "ar" | "ara" | "arabic" => Some("ar"),
        "hi" | "hin" | "hindi" => Some("hi"),
        "bn" | "ben" | "bengali" => Some("bn"),
        "zh" | "chi" | "zho" => Some("zh"),
        "ko" | "kor" | "korean" => Some("ko"),
        "it" | "ita" => Some("it"),
        "ru" | "rus" => Some("ru"),
        "nl" | "dut" | "nld" => Some("nl"),
        "el" | "gre" | "ell" => Some("el"),
        "pl" | "pol" => Some("pl"),
        "tr" | "tur" | "turkish" => Some("tr"),
        "ro" | "rum" | "ron" => Some("ro"),
        "hu" | "hun" => Some("hu"),
        "sv" | "swe" => Some("sv"),
        "fi" | "fin" => Some("fi"),
        "da" | "dan" => Some("da"),
        "he" | "heb" => Some("he"),
        "bg" | "bul" => Some("bg"),
        "hr" | "hrv" => Some("hr"),
        "cs" | "cze" | "ces" => Some("cs"),
        "sk" | "slo" | "slk" => Some("sk"),
        "sr" | "srp" => Some("sr"),
        "sl" | "slv" => Some("sl"),
        "uk" | "ukr" => Some("uk"),
        "fa" | "per" | "fas" => Some("fa"),
        "vi" | "vie" => Some("vi"),
        "th" | "tha" => Some("th"),
        "id" | "ind" => Some("id"),
        "ms" | "may" | "msa" => Some("ms"),
        "ta" | "tam" => Some("ta"),
        "te" | "tel" => Some("te"),
        "ml" | "mal" => Some("ml"),
        "kn" | "kan" => Some("kn"),
        "mr" | "mar" => Some("mr"),
        "ur" | "urd" => Some("ur"),
        "pa" | "pan" => Some("pa"),
        "gu" | "guj" => Some("gu"),
        "ne" | "nep" => Some("ne"),
        "si" | "sin" => Some("si"),
        "no" | "nor" => Some("no"),
        "nb" | "nob" => Some("nb"),
        "nn" | "nno" => Some("nn"),
        "ca" | "cat" => Some("ca"),
        "eu" | "baq" | "eus" => Some("eu"),
        "gl" | "glg" => Some("gl"),
        "lt" | "lit" => Some("lt"),
        "lv" | "lav" => Some("lv"),
        "et" | "est" => Some("et"),
        other => Some(other),
    }
}

pub(crate) fn canonical_lang(lang: &str) -> String {
    LangTag::parse(lang).map_or_else(|| lang.trim().to_ascii_lowercase(), |t| t.base)
}

/// Protects compact role aliases (`S&S`, `S+S`, `S/S`) before punctuation splitting,
/// and splits `@` attribution so `Signs@EMBER`, `CC@FUNI`, `S&S@DiabloTripleA` retain
/// both semantic role and source hint.
fn split_attribution(raw: &str) -> (&str, Option<String>) {
    if let Some(pos) = raw.find('@') {
        let semantic = &raw[..pos];
        let hint = raw[pos + 1..]
            .trim()
            .trim_matches(|c: char| !c.is_ascii_alphanumeric())
            .to_ascii_lowercase();
        (semantic, (!hint.is_empty()).then_some(hint))
    } else {
        (raw, None)
    }
}

fn extract_bracket_source_hint(raw: &str) -> Option<String> {
    const KNOWN_SOURCES: &[&str] = &[
        "cr",
        "amzn",
        "amazon",
        "funi",
        "funimation",
        "nf",
        "hidive",
        "dsnp",
        "disney",
        "hulu",
        "sentai",
        "bili",
        "bilibili",
        "ember",
    ];
    let mut start = None;
    for (idx, ch) in raw.char_indices() {
        match ch {
            '(' | '[' => start = Some(idx + 1),
            ')' | ']' => {
                if let Some(s) = start.take() {
                    let inner = raw[s..idx].trim().to_ascii_lowercase();
                    if KNOWN_SOURCES.contains(&inner.as_str()) {
                        return Some(inner);
                    }
                }
            }
            _ => {}
        }
    }
    None
}

fn protect_compact_aliases(input: &str) -> String {
    let chars: Vec<char> = input.chars().collect();
    let mut out = String::with_capacity(input.len() + 16);
    let mut i = 0;
    while i < chars.len() {
        if i + 2 < chars.len()
            && chars[i].eq_ignore_ascii_case(&'s')
            && matches!(chars[i + 1], '&' | '+' | '/')
            && chars[i + 2].eq_ignore_ascii_case(&'s')
        {
            let prev_ok = i == 0 || !chars[i - 1].is_ascii_alphanumeric();
            let next_ok = i + 3 == chars.len() || !chars[i + 3].is_ascii_alphanumeric();
            if prev_ok && next_ok {
                out.push_str(" signs_and_songs ");
                i += 3;
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

pub fn normalize_text(input: &str) -> String {
    let protected =
        protect_compact_aliases(&input.chars().take(1024).collect::<String>().to_lowercase());
    let mut out = String::with_capacity(protected.len() + 2);
    out.push(' ');
    let mut prev_space = true;
    for ch in protected.chars() {
        let low = ch;
        let is_sep = matches!(
            low,
            '-' | '.'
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
                | '@'
                | '|'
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

fn infer_lang_from_title(padded: &str) -> Option<LangTag> {
    let labels: &[(&str, &[&str])] = &[
        ("en", &["english", "eng"]),
        (
            "es",
            &["spanish", "español", "espanol", "castellano", "latino"],
        ),
        ("ja", &["japanese", "jpn"]),
        ("hi", &["hindi"]),
        ("fr", &["french", "français"]),
        ("de", &["german", "deutsch"]),
        ("pt", &["portuguese"]),
        ("ar", &["arabic"]),
        ("ko", &["korean"]),
        ("bn", &["bengali"]),
        ("tr", &["turkish"]),
    ];
    let mut matches = labels
        .iter()
        .filter(|(_, aliases)| aliases.iter().any(|label| contains_phrase(padded, label)));
    let (lang, _) = matches.next()?;
    if matches.next().is_some() {
        return None;
    }
    LangTag::parse(lang)
}

fn extract_dub_variant(padded: &str) -> Option<String> {
    const VARIANTS: &[&str] = &[
        "disney",
        "streamline",
        "gkids",
        "adv",
        "ocean",
        "bang zoom",
        "viz",
        "animax",
        "sentai",
        "funimation",
    ];
    for v in VARIANTS {
        if contains_phrase(padded, v) {
            return Some((*v).to_string());
        }
    }
    None
}

fn is_known_text_codec(codec: &str) -> bool {
    matches!(
        codec.trim().to_ascii_lowercase().as_str(),
        "ass" | "ssa" | "subrip" | "srt" | "webvtt" | "vtt" | "text" | "mov_text"
    )
}

#[derive(PartialEq, Eq)]
enum CommentaryRole {
    Generic,
    Director,
    Cast,
    Staff,
}

fn commentary_role(title: &str) -> CommentaryRole {
    if contains_phrase(title, "director") || contains_phrase(title, "directors") {
        CommentaryRole::Director
    } else if contains_phrase(title, "cast") {
        CommentaryRole::Cast
    } else if contains_phrase(title, "staff") || contains_phrase(title, "crew") {
        CommentaryRole::Staff
    } else {
        CommentaryRole::Generic
    }
}

fn commentary_signature(title: &str) -> String {
    title
        .split_whitespace()
        .filter(|word| {
            !matches!(
                *word,
                "commentary"
                    | "audio"
                    | "subtitle"
                    | "subtitles"
                    | "caption"
                    | "captions"
                    | "closed"
                    | "cc"
                    | "sdh"
                    | "transcript"
                    | "track"
                    | "s"
            ) && infer_lang_from_title(&format!(" {word} ")).is_none()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn classify_audio(track: Option<&AudioTrack>) -> AudioClass {
    let Some(t) = track else {
        return AudioClass::Unknown;
    };
    let padded_title = normalize_text(&t.title);
    let lang_tag = LangTag::parse(&t.lang).or_else(|| infer_lang_from_title(&padded_title));

    let commentary_phrases = [
        "commentary",
        "director s commentary",
        "cast commentary",
        "staff commentary",
    ];
    if t.commentary
        || commentary_phrases
            .iter()
            .any(|p| contains_phrase(&padded_title, p))
    {
        return AudioClass::Commentary;
    }

    match lang_tag.as_ref().map(|l| l.base.as_str()) {
        Some("en") => AudioClass::English,
        Some(_) => AudioClass::Original,
        None => AudioClass::Unknown,
    }
}

fn sidecar_role(suffix: &str, language: Option<&LangTag>) -> Option<&'static str> {
    let mut tokens = suffix.rsplit('.');
    if !is_known_text_codec(tokens.next()?) {
        return None;
    }
    let role = tokens.next()?;
    let tag = LangTag::parse(tokens.next()?)?;
    if tokens.next().is_some() || !tag.matches(language?) {
        return None;
    }
    if role.eq_ignore_ascii_case("cc") {
        Some("cc")
    } else if role.eq_ignore_ascii_case("sdh") {
        Some("sdh")
    } else {
        None
    }
}

pub fn extract_track_evidence(track: &SubTrack) -> TrackEvidence {
    let (semantic_raw, at_source) = split_attribution(&track.title);
    let source_hint = at_source.or_else(|| extract_bracket_source_hint(&track.title));
    let padded = normalize_text(semantic_raw);

    let lang = LangTag::parse(&track.lang).or_else(|| infer_lang_from_title(&padded));
    let is_hindi_lang = lang.as_ref().is_some_and(|l| l.base == "hi");

    let is_commentary = track.commentary
        || [
            "commentary",
            "director commentary",
            "director s commentary",
            "cast commentary",
            "staff commentary",
            "trivia",
        ]
        .iter()
        .any(|p| contains_phrase(&padded, p));

    let negated_signs = contains_phrase(&padded, "without signs")
        || contains_phrase(&padded, "no signs")
        || contains_phrase(&padded, "non signs");
    let negated_forced =
        contains_phrase(&padded, "not forced") || contains_phrase(&padded, "non forced");
    let negated_sdh = contains_phrase(&padded, "not sdh")
        || contains_phrase(&padded, "non sdh")
        || contains_phrase(&padded, "no sdh")
        || contains_phrase(&padded, "without sdh");

    // Dub signs qualifiers ("signs for english dub", "dub signs") qualify signs, not dub dialogue.
    let has_dub_wording = contains_phrase(&padded, "dubtitle")
        || contains_phrase(&padded, "dubtitles")
        || contains_phrase(&padded, "dub script")
        || contains_phrase(&padded, "dub captions");

    let has_signs_token = !negated_signs
        && (contains_phrase(&padded, "signs_and_songs")
            || contains_phrase(&padded, "signs")
            || contains_phrase(&padded, "sign")
            || (!negated_forced && contains_phrase(&padded, "forced"))
            || contains_phrase(&padded, "foreign parts"));

    let has_song_only = !has_signs_token
        && (contains_phrase(&padded, "songs")
            || contains_phrase(&padded, "lyrics")
            || contains_phrase(&padded, "karaoke"));

    let has_explicit_full_or_dialogue = contains_phrase(&padded, "dialogue")
        || contains_phrase(&padded, "dialog")
        || contains_phrase(&padded, "diálogo")
        || contains_phrase(&padded, "full")
        || contains_phrase(&padded, "full subtitle")
        || contains_phrase(&padded, "full subtitles")
        || contains_phrase(&padded, "completo");

    let suffix = track
        .external
        .then(|| sidecar_role(&track.sidecar_suffix, lang.as_ref()))
        .flatten();
    let is_sdh = !negated_sdh
        && (suffix == Some("sdh")
            || contains_phrase(&padded, "sdh")
            || contains_phrase(&padded, "hearing impaired"));

    let title_hi_token = !is_hindi_lang
        && (track.title.contains("[HI]")
            || track.title.contains("(HI)")
            || contains_phrase(&padded, "hi"));

    let negated_cc = [
        "no cc",
        "non cc",
        "not cc",
        "without cc",
        "no closed captions",
        "without closed captions",
    ]
    .iter()
    .any(|p| contains_phrase(&padded, p));

    let is_accessible = track.hearing_impaired
        || is_sdh
        || (!negated_cc
            && (suffix == Some("cc")
                || contains_phrase(&padded, "cc")
                || contains_phrase(&padded, "closed captions")
                || contains_phrase(&padded, "closed caption")))
        || title_hi_token;

    let has_dialogue_signal = has_explicit_full_or_dialogue || has_dub_wording || is_accessible;

    let contradictory_forced_full = track.forced
        && !negated_forced
        && has_explicit_full_or_dialogue
        && !has_signs_token
        && !has_dub_wording;

    let coverage = if has_signs_token && (has_explicit_full_or_dialogue || has_dub_wording) {
        TrackCoverage::Combined
    } else if has_signs_token
        || (track.forced && !negated_forced && !has_dialogue_signal && !contradictory_forced_full)
    {
        TrackCoverage::Signs
    } else if has_song_only && !has_dialogue_signal {
        TrackCoverage::SongOnly
    } else if has_dialogue_signal {
        TrackCoverage::Dialogue
    } else {
        TrackCoverage::Unknown
    };

    let wording = if has_dub_wording {
        TrackWording::Dubbed
    } else if has_explicit_full_or_dialogue && !is_accessible {
        TrackWording::Translation
    } else {
        TrackWording::Unknown
    };

    let codec_low = track.codec.trim().to_ascii_lowercase();
    let is_ass = matches!(codec_low.as_str(), "ass" | "ssa");
    let is_text_codec = is_known_text_codec(&codec_low);
    let variant_hint = extract_dub_variant(&padded);

    TrackEvidence {
        lang,
        coverage,
        wording,
        is_accessible,
        is_sdh,
        is_commentary,
        is_text_codec,
        is_ass,
        contradictory_forced_full,
        source_hint,
        variant_hint,
    }
}

pub(crate) fn extract_sub_features(track: &SubTrack) -> SubFeatures {
    let ev = extract_track_evidence(track);
    let codec = track.codec.to_ascii_lowercase();
    SubFeatures {
        english: ev.lang.as_ref().is_some_and(|l| l.base == "en"),
        signs: matches!(ev.coverage, TrackCoverage::Signs | TrackCoverage::Combined),
        forced: track.forced,
        dialogue: matches!(
            ev.coverage,
            TrackCoverage::Dialogue | TrackCoverage::Combined
        ),
        full: ev.wording == TrackWording::Translation || ev.coverage == TrackCoverage::Combined,
        hearing_impaired: ev.is_accessible,
        dubtitle: ev.wording == TrackWording::Dubbed,
        commentary: ev.is_commentary,
        ass: ev.is_ass,
        subrip: matches!(codec.as_str(), "subrip" | "srt" | "webvtt" | "vtt"),
        default: track.default,
        external: track.external,
    }
}

fn parsed_preferred_langs(preferred_langs: &[String]) -> Vec<LangTag> {
    let mut out = Vec::new();
    for raw in preferred_langs {
        if let Some(tag) = LangTag::parse(raw)
            && !out.contains(&tag)
        {
            out.push(tag);
        }
    }
    out
}

pub fn audio_lang_tag(audio: Option<&AudioTrack>) -> Option<LangTag> {
    let t = audio?;
    let padded = normalize_text(&t.title);
    LangTag::parse(&t.lang).or_else(|| infer_lang_from_title(&padded))
}

pub fn audio_variant_hint(audio: Option<&AudioTrack>) -> Option<String> {
    let t = audio?;
    let padded = normalize_text(&t.title);
    extract_dub_variant(&padded)
}

fn variant_compatible(audio_variant: Option<&str>, track_variant: Option<&str>) -> bool {
    match (audio_variant, track_variant) {
        (Some(av), Some(tv)) => av == tv,
        _ => true,
    }
}

fn is_eligible_caption(ev: &TrackEvidence, options: &SelectionOptions) -> bool {
    if ev.is_commentary || ev.coverage == TrackCoverage::Signs {
        return false;
    }
    if ev.wording == TrackWording::Dubbed {
        return true;
    }
    if !options.dubtitles_only && ev.is_accessible {
        return true;
    }
    if options.allow_translation_second
        && !options.dubtitles_only
        && matches!(
            ev.coverage,
            TrackCoverage::Dialogue | TrackCoverage::Combined
        )
        && ev.wording == TrackWording::Translation
    {
        return true;
    }
    false
}

fn caption_wording_rank(ev: &TrackEvidence) -> u8 {
    if ev.wording == TrackWording::Dubbed {
        4
    } else if ev.is_accessible {
        3
    } else {
        1
    }
}

fn accessibility_rank(ev: &TrackEvidence, options: &SelectionOptions) -> u8 {
    if options.prefer_accessibility {
        u8::from(ev.is_sdh || ev.is_accessible)
    } else {
        u8::from(!ev.is_sdh)
    }
}

pub fn is_dual_available(
    audio: Option<&AudioTrack>,
    tracks: &[SubTrack],
    current_sid: Option<i64>,
    current_secondary_sid: Option<i64>,
    learner: &SessionSubLearner,
    preferred_langs: &[String],
) -> bool {
    let sel = select_subtitles_with_options(
        SubtitleMode::Dual,
        audio,
        tracks,
        current_sid,
        current_secondary_sid,
        learner,
        preferred_langs,
        &SelectionOptions::default(),
    );
    sel.primary_sid.is_some() && sel.secondary_sid.is_some()
}

pub fn select_subtitles(
    mode: SubtitleMode,
    audio: Option<&AudioTrack>,
    tracks: &[SubTrack],
    current_sid: Option<i64>,
    current_secondary_sid: Option<i64>,
    learner: &SessionSubLearner,
    preferred_langs: &[String],
) -> SubSelection {
    select_subtitles_with_options(
        mode,
        audio,
        tracks,
        current_sid,
        current_secondary_sid,
        learner,
        preferred_langs,
        &SelectionOptions::default(),
    )
}

#[allow(clippy::too_many_arguments)]
pub fn select_subtitles_with_options(
    mode: SubtitleMode,
    audio: Option<&AudioTrack>,
    tracks: &[SubTrack],
    current_sid: Option<i64>,
    current_secondary_sid: Option<i64>,
    learner: &SessionSubLearner,
    preferred_langs: &[String],
    options: &SelectionOptions,
) -> SubSelection {
    if mode == SubtitleMode::Off || tracks.is_empty() {
        return SubSelection {
            mode,
            primary_sid: None,
            secondary_sid: None,
        };
    }

    let preferred = parsed_preferred_langs(preferred_langs);
    if preferred.is_empty() {
        return SubSelection {
            mode,
            primary_sid: current_sid,
            secondary_sid: current_secondary_sid,
        };
    }

    let audio_class = classify_audio(audio);
    let audio_lang = audio_lang_tag(audio);
    let audio_variant = audio_variant_hint(audio);
    let first_pref = &preferred[0];
    let audio_matches_first_pref = audio_lang.as_ref().is_some_and(|al| al.matches(first_pref));

    type Candidate<'a> = (usize, &'a SubTrack, TrackEvidence);
    let evaluated: Vec<Candidate<'_>> = tracks
        .iter()
        .enumerate()
        .map(|(idx, t)| (idx, t, extract_track_evidence(t)))
        .collect();

    if audio_class == AudioClass::Commentary {
        let audio_title = audio.map_or(String::new(), |track| normalize_text(&track.title));
        let role = commentary_role(&audio_title);
        let signature = commentary_signature(&audio_title);
        for pref in &preferred {
            let candidates: Vec<_> = evaluated
                .iter()
                .filter(|(_, track, ev)| {
                    let title = normalize_text(&track.title);
                    ev.is_commentary
                        && !contains_phrase(&title, "trivia")
                        && commentary_role(&title) == role
                        && commentary_signature(&title) == signature
                        && ev.lang.as_ref().is_some_and(|lang| lang.matches(pref))
                        && !ev.contradictory_forced_full
                        && !matches!(ev.coverage, TrackCoverage::Signs | TrackCoverage::SongOnly)
                })
                .collect();
            let exact: Vec<_> = candidates
                .iter()
                .filter(|(_, track, _)| {
                    !audio_title.trim().is_empty() && normalize_text(&track.title) == audio_title
                })
                .collect();
            let selected = match (exact.as_slice(), candidates.as_slice()) {
                ([item], _) => Some(item.1.id),
                ([], [item]) => Some(item.1.id),
                _ => None,
            };
            if selected.is_some() || !candidates.is_empty() {
                return SubSelection {
                    mode,
                    primary_sid: selected,
                    secondary_sid: None,
                };
            }
        }
        return SubSelection {
            mode,
            primary_sid: None,
            secondary_sid: None,
        };
    }

    if audio_matches_first_pref {
        let matching_lang: Vec<&Candidate<'_>> = evaluated
            .iter()
            .filter(|(_, _, ev)| {
                !ev.is_commentary
                    && ev.lang.as_ref().is_some_and(|l| l.matches(first_pref))
                    && variant_compatible(audio_variant.as_deref(), ev.variant_hint.as_deref())
            })
            .collect();

        let signs_candidates: Vec<&Candidate<'_>> = matching_lang
            .iter()
            .copied()
            .filter(|(_, _, ev)| {
                ev.coverage == TrackCoverage::Signs && !ev.contradictory_forced_full
            })
            .collect();

        let pick_best_signs = |cands: &[&Candidate<'_>]| -> Option<i64> {
            cands
                .iter()
                .max_by(|a, b| {
                    let key = |item: &Candidate<'_>| {
                        let (idx, t, ev) = item;
                        let exact = ev.lang.as_ref().is_some_and(|l| l.exact_match(first_pref));
                        (
                            u8::from(exact),
                            u8::from(ev.is_ass),
                            u8::from(t.forced),
                            u8::from(t.default),
                            std::cmp::Reverse(*idx),
                        )
                    };
                    key(a).cmp(&key(b))
                })
                .map(|item| item.1.id)
        };

        if mode == SubtitleMode::Primary {
            if options.always_dialogue
                && let Some(best) = matching_lang
                    .iter()
                    .copied()
                    .filter(|(_, _, ev)| {
                        matches!(
                            ev.coverage,
                            TrackCoverage::Dialogue
                                | TrackCoverage::Combined
                                | TrackCoverage::Unknown
                        ) && !ev.contradictory_forced_full
                    })
                    .max_by_key(|item| {
                        let (idx, t, ev) = item;
                        (
                            u8::from(ev.lang.as_ref().is_some_and(|l| l.exact_match(first_pref))),
                            if options.prefer_accessibility {
                                u8::from(ev.is_accessible)
                            } else {
                                0
                            },
                            u8::from(ev.wording == TrackWording::Dubbed),
                            u8::from(options.prefer_accessibility || !ev.is_accessible),
                            u8::from(ev.coverage == TrackCoverage::Combined),
                            u8::from(ev.coverage != TrackCoverage::Unknown),
                            u8::from(t.default),
                            std::cmp::Reverse(*idx),
                        )
                    })
            {
                return SubSelection {
                    mode,
                    primary_sid: Some(best.1.id),
                    secondary_sid: None,
                };
            }
            return SubSelection {
                mode,
                primary_sid: pick_best_signs(&signs_candidates),
                secondary_sid: None,
            };
        }

        // Dual mode on matching spoken language:
        // Prefer a verified combined dub track (covers both signs and dub dialogue alone).
        let combined_dubs: Vec<&Candidate<'_>> = matching_lang
            .iter()
            .copied()
            .filter(|(_, _, ev)| {
                ev.coverage == TrackCoverage::Combined && ev.wording == TrackWording::Dubbed
            })
            .collect();
        if let Some(best_combined) = combined_dubs.iter().max_by(|a, b| {
            let key = |item: &Candidate<'_>| {
                let (idx, t, ev) = item;
                (
                    accessibility_rank(ev, options),
                    u8::from(ev.is_ass),
                    u8::from(t.default),
                    std::cmp::Reverse(*idx),
                )
            };
            key(a).cmp(&key(b))
        }) {
            return SubSelection {
                mode,
                primary_sid: Some(best_combined.1.id),
                secondary_sid: None,
            };
        }

        let secondary_captions: Vec<&Candidate<'_>> = matching_lang
            .iter()
            .copied()
            .filter(|(_, _, ev)| {
                ev.is_text_codec
                    && ev.coverage != TrackCoverage::Combined
                    && is_eligible_caption(ev, options)
            })
            .collect();

        if !signs_candidates.is_empty() && !secondary_captions.is_empty() {
            let mut best_pair: Option<(i64, i64)> = None;
            let mut best_key = None;
            for s in &signs_candidates {
                for c in &secondary_captions {
                    if s.1.id == c.1.id {
                        continue;
                    }
                    let shared_source = matches!(
                        (&s.2.source_hint, &c.2.source_hint),
                        (Some(a), Some(b)) if a == b
                    );
                    let key = (
                        if options.prefer_accessibility {
                            accessibility_rank(&c.2, options)
                        } else {
                            0
                        },
                        caption_wording_rank(&c.2),
                        accessibility_rank(&c.2, options),
                        u8::from(shared_source),
                        u8::from(s.2.is_ass),
                        u8::from(s.1.forced),
                        u8::from(c.2.is_ass),
                        std::cmp::Reverse(s.0),
                        std::cmp::Reverse(c.0),
                    );
                    if best_key.is_none_or(|bk| key > bk) {
                        best_key = Some(key);
                        best_pair = Some((s.1.id, c.1.id));
                    }
                }
            }
            if let Some((p, s)) = best_pair {
                return SubSelection {
                    mode,
                    primary_sid: Some(p),
                    secondary_sid: Some(s),
                };
            }
        }

        if let Some(p) = pick_best_signs(&signs_candidates) {
            return SubSelection {
                mode,
                primary_sid: Some(p),
                secondary_sid: None,
            };
        }

        let primary_captions: Vec<&Candidate<'_>> = matching_lang
            .iter()
            .copied()
            .filter(|(_, _, ev)| is_eligible_caption(ev, options))
            .collect();
        if let Some(best_cap) = primary_captions.iter().max_by(|a, b| {
            let key = |item: &Candidate<'_>| {
                let (idx, t, ev) = item;
                (
                    if options.prefer_accessibility {
                        accessibility_rank(ev, options)
                    } else {
                        0
                    },
                    caption_wording_rank(ev),
                    accessibility_rank(ev, options),
                    u8::from(ev.is_ass),
                    u8::from(t.default),
                    std::cmp::Reverse(*idx),
                )
            };
            key(a).cmp(&key(b))
        }) {
            return SubSelection {
                mode,
                primary_sid: Some(best_cap.1.id),
                secondary_sid: None,
            };
        }

        return SubSelection {
            mode,
            primary_sid: None,
            secondary_sid: None,
        };
    }

    // Case B: Spoken language differs from first_pref (or is unknown).
    // Never auto-pair in Dual; pick the highest-priority preferred language full translation.
    let learned = learner.prefs.get(&audio_class);
    for pref_lang in &preferred {
        let cands: Vec<&Candidate<'_>> = evaluated
            .iter()
            .filter(|(_, _, ev)| {
                !ev.is_commentary
                    && ev.lang.as_ref().is_some_and(|l| l.matches(pref_lang))
                    && ev.coverage != TrackCoverage::Signs
                    && ev.coverage != TrackCoverage::SongOnly
                    && ev.wording != TrackWording::Dubbed
                    && !ev.contradictory_forced_full
                    && (!ev.is_accessible || audio_lang.is_some() || options.prefer_accessibility)
            })
            .collect();

        if cands.is_empty() {
            continue;
        }
        if audio_lang.is_none()
            && cands.len() > 1
            && !cands.iter().any(|(_, _, ev)| {
                matches!(
                    ev.coverage,
                    TrackCoverage::Dialogue | TrackCoverage::Combined
                ) && ev.wording == TrackWording::Translation
            })
        {
            if cands.iter().any(|(_, t, _)| Some(t.id) == current_sid) {
                return SubSelection {
                    mode,
                    primary_sid: current_sid,
                    secondary_sid: None,
                };
            }
            return SubSelection {
                mode,
                primary_sid: None,
                secondary_sid: None,
            };
        }

        let best = cands
            .into_iter()
            .max_by(|a, b| {
                let key = |item: &Candidate<'_>| {
                    let (idx, t, ev) = item;
                    let learned_match = learned.is_some_and(|lp| {
                        lp.lang == pref_lang.base
                            && lp.features.ass == ev.is_ass
                            && lp.features.dialogue
                                == matches!(
                                    ev.coverage,
                                    TrackCoverage::Combined | TrackCoverage::Dialogue
                                )
                            && lp.features.signs == (ev.coverage == TrackCoverage::Combined)
                    });
                    let explicit_translation = matches!(
                        ev.coverage,
                        TrackCoverage::Combined | TrackCoverage::Dialogue
                    ) && ev.wording == TrackWording::Translation;
                    let exact_lang = ev.lang.as_ref().is_some_and(|l| l.exact_match(pref_lang));
                    let is_current = current_sid == Some(t.id);
                    (
                        u8::from(exact_lang),
                        u8::from(ev.is_accessible == options.prefer_accessibility),
                        u8::from(learned_match),
                        u8::from(explicit_translation),
                        u8::from(ev.coverage != TrackCoverage::Unknown),
                        u8::from(ev.coverage == TrackCoverage::Combined),
                        u8::from(ev.is_ass),
                        u8::from(ev.is_text_codec),
                        u8::from(is_current),
                        u8::from(t.default),
                        std::cmp::Reverse(*idx),
                    )
                };
                key(a).cmp(&key(b))
            })
            .expect("nonempty candidates");

        return SubSelection {
            mode,
            primary_sid: Some(best.1.id),
            secondary_sid: None,
        };
    }

    let fallback = evaluated.first().filter(|(_, t, ev)| {
        evaluated.len() == 1
            && audio_lang.is_some()
            && t.default
            && t.forced
            && t.title.trim().is_empty()
            && !t.external
            && !ev.is_commentary
            && matches!(
                t.codec.as_str(),
                "dvd_subtitle" | "hdmv_pgs_subtitle" | "dvdsub" | "pgssub"
            )
            && ev
                .lang
                .as_ref()
                .is_some_and(|lang| preferred.iter().any(|p| lang.matches(p)))
    });
    SubSelection {
        mode,
        primary_sid: fallback.map(|(_, t, _)| t.id),
        secondary_sid: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn audio(lang: &str, title: &str) -> AudioTrack {
        AudioTrack {
            id: 1,
            lang: lang.to_string(),
            title: title.to_string(),
            commentary: false,
            selected: true,
        }
    }

    fn sub(id: i64, lang: &str, title: &str, codec: &str) -> SubTrack {
        SubTrack {
            id,
            lang: lang.to_string(),
            title: title.to_string(),
            codec: codec.to_string(),
            default: false,
            forced: false,
            hearing_impaired: false,
            commentary: false,
            external: false,
            sidecar_suffix: String::new(),
            selected: false,
        }
    }

    #[test]
    fn malformed_and_named_language_tags_use_verified_language_evidence() {
        assert_eq!(LangTag::parse("English"), LangTag::parse("eng"));
        assert_eq!(LangTag::parse("Hindi"), LangTag::parse("hin"));
        assert_eq!(LangTag::parse("Turkish"), LangTag::parse("tur"));
        assert!(LangTag::parse("unknown").is_none());
        assert!(LangTag::parse("en--US").is_none());
        assert!(LangTag::parse("en/ja").is_none());
        assert_eq!(
            extract_track_evidence(&sub(1, "unknown", "English SDH", "subrip")).lang,
            LangTag::parse("en")
        );
        assert!(
            extract_track_evidence(&sub(2, "und", "English / Hindi", "subrip"))
                .lang
                .is_none()
        );
        assert_eq!(
            extract_track_evidence(&sub(3, "hin", "English / Hindi", "subrip")).lang,
            LangTag::parse("hi")
        );
        assert!(!extract_track_evidence(&sub(4, "hin", "HI", "subrip")).is_accessible);
        assert_eq!(
            audio_lang_tag(Some(&audio("unknown", "Turkish Original"))),
            LangTag::parse("tr")
        );
        assert_eq!(
            classify_audio(Some(&audio("unknown", "English / Hindi"))),
            AudioClass::Unknown
        );
    }

    #[test]
    fn foreign_disc_preserves_sole_unlabelled_default_forced_bitmap() {
        let mut dvd = sub(1, "eng", "", "dvd_subtitle");
        dvd.default = true;
        dvd.forced = true;
        let pick = |tracks: &[SubTrack]| {
            select_subtitles(
                SubtitleMode::Primary,
                Some(&audio("tur", "Surround")),
                tracks,
                None,
                None,
                &SessionSubLearner::default(),
                &["en".into()],
            )
            .primary_sid
        };
        assert_eq!(pick(std::slice::from_ref(&dvd)), Some(1));
        assert_eq!(
            pick(&[dvd.clone(), sub(2, "eng", "Full Dialogue", "ass")]),
            Some(2)
        );
        dvd.title = "Signs and Songs".into();
        assert_eq!(pick(&[dvd]), None);
    }

    #[test]
    fn english_dub_picks_signs_when_full_dialogue_is_explicitly_disabled() {
        let mut s1 = sub(1, "eng", "Signs & Songs", "ass");
        s1.forced = true;
        let mut s2 = sub(2, "eng", "Full Dialogue", "ass");
        s2.default = true;
        let sel = select_subtitles_with_options(
            SubtitleMode::Primary,
            Some(&audio("eng", "")),
            &[s1, s2],
            None,
            None,
            &SessionSubLearner::default(),
            &["en".to_string()],
            &SelectionOptions {
                always_dialogue: false,
                ..Default::default()
            },
        );
        assert_eq!(sel.primary_sid, Some(1));
        assert_eq!(sel.secondary_sid, None);
    }

    #[test]
    fn full_dialogue_and_accessibility_are_independent_and_empty_language_delegates() {
        let tracks = [
            sub(1, "eng", "Signs & Songs", "ass"),
            sub(2, "eng", "Full Dialogue", "srt"),
            sub(3, "eng", "English CC", "srt"),
        ];
        let audio = audio("eng", "");
        let learner = SessionSubLearner::default();
        let opts = SelectionOptions {
            always_dialogue: true,
            prefer_accessibility: true,
            ..Default::default()
        };
        let d = select_subtitles_with_options(
            SubtitleMode::Primary,
            Some(&audio),
            &tracks,
            None,
            None,
            &learner,
            &["en".into()],
            &opts,
        );
        assert_eq!(d.primary_sid, Some(3));
        let d = select_subtitles_with_options(
            SubtitleMode::Primary,
            Some(&audio),
            &tracks,
            Some(2),
            None,
            &learner,
            &[],
            &opts,
        );
        assert_eq!(d.primary_sid, Some(2));
        let d = select_subtitles_with_options(
            SubtitleMode::Off,
            Some(&audio),
            &tracks,
            Some(2),
            None,
            &learner,
            &[],
            &opts,
        );
        assert_eq!(d.primary_sid, None);
    }

    #[test]
    fn ordinary_english_pgs_beats_sdh_by_default_with_sdh_fallback() {
        let ordinary = sub(1, "eng", "English", "hdmv_pgs_subtitle");
        let mut sdh = sub(2, "eng", "English SDH", "hdmv_pgs_subtitle");
        sdh.hearing_impaired = true;
        sdh.default = true;
        let mut forced = sub(3, "eng", "Full Dialogue", "hdmv_pgs_subtitle");
        forced.forced = true;
        let unrelated = sub(4, "spa", "Full Dialogue", "hdmv_pgs_subtitle");
        let commentary = sub(5, "eng", "Director Commentary", "hdmv_pgs_subtitle");
        let pick = |spoken, tracks: &[SubTrack], opts: SelectionOptions| {
            select_subtitles_with_options(
                SubtitleMode::Primary,
                Some(&audio(spoken, "")),
                tracks,
                None,
                None,
                &SessionSubLearner::default(),
                &["en".into()],
                &opts,
            )
            .primary_sid
        };
        let candidates = [sdh.clone(), forced, unrelated, commentary, ordinary.clone()];
        for spoken in ["eng", "jpn"] {
            assert_eq!(
                pick(spoken, &candidates, SelectionOptions::default()),
                Some(1)
            );
            assert_eq!(
                pick(spoken, &candidates[..4], SelectionOptions::default()),
                Some(2)
            );
            assert_eq!(
                pick(spoken, &candidates[1..4], SelectionOptions::default()),
                None
            );
            assert_eq!(
                pick(
                    spoken,
                    &candidates,
                    SelectionOptions {
                        prefer_accessibility: true,
                        ..Default::default()
                    }
                ),
                Some(2)
            );
        }
        assert_eq!(
            pick(
                "eng",
                &[ordinary.clone(), sdh.clone()],
                SelectionOptions {
                    always_dialogue: false,
                    ..Default::default()
                }
            ),
            None
        );
        let dub = sub(6, "eng", "English Dub Captions", "ass");
        assert_eq!(
            pick("eng", &[ordinary, sdh, dub], SelectionOptions::default()),
            Some(6)
        );
    }

    #[test]
    fn strict_dual_pairs_signs_with_dubtitles_and_rejects_generic_translation() {
        let mut signs = sub(1, "eng", "Signs & Songs", "ass");
        signs.forced = true;
        let mut full = sub(2, "eng", "Full Dialogue", "ass");
        full.default = true;
        let dub = sub(3, "eng", "English Dubtitles", "ass");

        let strict_no_cap = select_subtitles(
            SubtitleMode::Dual,
            Some(&audio("eng", "")),
            &[signs.clone(), full.clone()],
            None,
            None,
            &SessionSubLearner::default(),
            &["en".to_string()],
        );
        assert_eq!(strict_no_cap.primary_sid, Some(1));
        assert_eq!(strict_no_cap.secondary_sid, None);

        let strict_with_dub = select_subtitles(
            SubtitleMode::Dual,
            Some(&audio("eng", "")),
            &[signs.clone(), full.clone(), dub],
            None,
            None,
            &SessionSubLearner::default(),
            &["en".to_string()],
        );
        assert_eq!(strict_with_dub.primary_sid, Some(1));
        assert_eq!(strict_with_dub.secondary_sid, Some(3));

        let legacy_opt_in = select_subtitles_with_options(
            SubtitleMode::Dual,
            Some(&audio("eng", "")),
            &[signs, full],
            None,
            None,
            &SessionSubLearner::default(),
            &["en".to_string()],
            &SelectionOptions {
                allow_translation_second: true,
                ..Default::default()
            },
        );
        assert_eq!(legacy_opt_in.primary_sid, Some(1));
        assert_eq!(legacy_opt_in.secondary_sid, Some(2));
    }

    #[test]
    fn japanese_audio_picks_dialogue_and_ignores_dual_pairing() {
        let mut signs = sub(1, "eng", "Signs & Songs", "ass");
        signs.forced = true;
        let mut full = sub(2, "eng", "Full Dialogue", "ass");
        full.default = true;
        let cc = sub(3, "eng", "English [CC]", "subrip");
        let sel = select_subtitles(
            SubtitleMode::Dual,
            Some(&audio("jpn", "")),
            &[signs, full, cc],
            None,
            None,
            &SessionSubLearner::default(),
            &["en".to_string()],
        );
        assert_eq!(sel.primary_sid, Some(2));
        assert_eq!(sel.secondary_sid, None);
    }

    #[test]
    fn foreign_audio_accessible_translation_is_available_without_claiming_dub_match() {
        let audio = audio("jpn", "Original");
        let tracks = [
            sub(1, "eng", "Signs & Songs", "ass"),
            sub(2, "eng", "Full Dialogue", "ass"),
            sub(3, "eng", "English SDH", "srt"),
            sub(4, "spa", "Spanish SDH", "srt"),
            sub(5, "eng", "English Dubtitles SDH", "srt"),
        ];
        let pick = |tracks: &[SubTrack], opts: &SelectionOptions| {
            let selected = select_subtitles_with_options(
                SubtitleMode::Dual,
                Some(&audio),
                tracks,
                None,
                None,
                &SessionSubLearner::default(),
                &["en".into()],
                opts,
            );
            assert_eq!(selected.secondary_sid, None);
            selected.primary_sid
        };
        let default = SelectionOptions::default();
        let accessible = SelectionOptions {
            prefer_accessibility: true,
            ..default
        };
        assert_eq!(pick(&tracks, &default), Some(2));
        assert_eq!(pick(&tracks, &accessible), Some(3));
        assert_eq!(pick(&tracks[2..], &default), Some(3));
        assert_eq!(pick(&tracks[3..], &accessible), None);
        assert_eq!(pick(&tracks[4..], &default), None);
    }

    #[test]
    fn commentary_uses_only_matching_commentary_track_and_never_guesses_between_transcripts() {
        let cast = audio("jpn", "Cast Commentary");
        let tracks = [
            sub(1, "eng", "Full Dialogue", "ass"),
            sub(2, "eng", "Director Commentary CC", "srt"),
            sub(3, "eng", "Cast Commentary SDH", "srt"),
            sub(4, "spa", "Cast Commentary", "srt"),
            sub(5, "eng", "Cast Commentary CC", "srt"),
        ];
        let pick = |audio: &AudioTrack, tracks: &[SubTrack]| {
            let selected = select_subtitles(
                SubtitleMode::Dual,
                Some(audio),
                tracks,
                None,
                None,
                &SessionSubLearner::default(),
                &["en".into()],
            );
            assert_eq!(selected.secondary_sid, None);
            selected.primary_sid
        };
        assert_eq!(pick(&cast, &tracks[..4]), Some(3));
        assert_eq!(pick(&cast, &tracks[..2]), None);
        assert_eq!(pick(&cast, &tracks), None);
        assert_eq!(
            pick(
                &audio("jpn", "Director Commentary John"),
                &[sub(7, "eng", "Director Commentary Jane SDH", "srt")]
            ),
            None
        );
        let flagged = AudioTrack {
            commentary: true,
            ..audio("jpn", "")
        };
        let generic = SubTrack {
            commentary: true,
            ..sub(6, "eng", "", "srt")
        };
        assert_eq!(
            pick(&flagged, &[tracks[0].clone(), generic.clone()]),
            Some(6)
        );
        assert_eq!(pick(&audio("jpn", "Original"), &[generic]), None);
    }

    #[test]
    fn session_override_learning_remembers_manual_choice_and_switch_back() {
        let t1 = sub(1, "eng", "Full Dialogue", "ass");
        let t2 = sub(2, "eng", "Full Dialogue", "subrip");
        let mut learner = SessionSubLearner::default();
        learner.record_auto_selection(Some(1));
        learner.on_user_sid_change(AudioClass::Original, &t2);
        let sel = select_subtitles(
            SubtitleMode::Primary,
            Some(&audio("jpn", "")),
            &[t1.clone(), t2.clone()],
            None,
            None,
            &learner,
            &["en".to_string()],
        );
        assert_eq!(sel.primary_sid, Some(2));

        learner.on_user_sid_change(AudioClass::Original, &t1);
        let back = select_subtitles(
            SubtitleMode::Primary,
            Some(&audio("jpn", "")),
            &[t1, t2],
            None,
            None,
            &learner,
            &["en".to_string()],
        );
        assert_eq!(back.primary_sid, Some(1));
    }
}
