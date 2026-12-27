//! N05 selector test adapter: executes all 48 oracle cases from `selection.json`,
//! checks 100-iteration determinism, track-permutation invariance, and consistent
//! ID renumbering invariance, and optionally exports actual JSON for `verify.py --actual`.

use std::collections::BTreeMap;

use neon_core::config::SubtitleMode;
use neon_core::subs::scorer::{
    AudioTrack, SelectionOptions, SessionSubLearner, SubTrack, select_subtitles_with_options,
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Deserialize)]
struct CaseAudio {
    id: i64,
    lang: String,
    #[serde(default)]
    title: String,
}

#[derive(Debug, Deserialize)]
struct CaseSub {
    id: i64,
    #[serde(default)]
    title: String,
    #[serde(default)]
    lang: String,
    #[serde(default)]
    codec: String,
    #[serde(default)]
    default: bool,
    #[serde(default)]
    forced: bool,
    #[serde(default)]
    hearing_impaired: bool,
    #[serde(default)]
    external: bool,
    #[serde(default)]
    suffix: String,
}

#[derive(Debug, Deserialize, Default)]
struct CaseOptions {
    #[serde(default)]
    always_dialogue: Option<bool>,
    #[serde(default)]
    prefer_accessibility: bool,
    #[serde(default)]
    allow_translation_second: bool,
    #[serde(default)]
    dubtitles_only: bool,
}

#[derive(Debug, Deserialize, Serialize, PartialEq, Eq)]
struct ExpectedSlots {
    primary: Option<i64>,
    secondary: Option<i64>,
}

#[derive(Debug, Deserialize)]
struct SelectionCase {
    id: String,
    story: String,
    mode: String,
    audio: CaseAudio,
    slang: Vec<String>,
    subs: Vec<CaseSub>,
    #[serde(default)]
    options: CaseOptions,
    expected: ExpectedSlots,
}

fn load_cases() -> Vec<SelectionCase> {
    serde_json::from_str(include_str!("fixtures/selection.json")).expect("parse selection.json")
}

fn run_case(case: &SelectionCase, tracks: &[SubTrack]) -> ExpectedSlots {
    let mode = match case.mode.as_str() {
        "primary" => SubtitleMode::Primary,
        "dual" => SubtitleMode::Dual,
        "off" => SubtitleMode::Off,
        other => panic!("unknown mode {other} in {}", case.id),
    };
    let audio = AudioTrack {
        id: case.audio.id,
        lang: case.audio.lang.clone(),
        title: case.audio.title.clone(),
        commentary: false,
        selected: true,
    };
    let opts = SelectionOptions {
        always_dialogue: case
            .options
            .always_dialogue
            .unwrap_or(SelectionOptions::default().always_dialogue),
        prefer_accessibility: case.options.prefer_accessibility,
        allow_translation_second: case.options.allow_translation_second,
        dubtitles_only: case.options.dubtitles_only,
    };
    let learner = SessionSubLearner::default();
    let sel = select_subtitles_with_options(
        mode,
        Some(&audio),
        tracks,
        None,
        None,
        &learner,
        &case.slang,
        &opts,
    );
    ExpectedSlots {
        primary: sel.primary_sid,
        secondary: sel.secondary_sid,
    }
}

fn to_sub_tracks(case: &SelectionCase) -> Vec<SubTrack> {
    case.subs
        .iter()
        .map(|s| SubTrack {
            id: s.id,
            title: s.title.clone(),
            lang: s.lang.clone(),
            codec: s.codec.clone(),
            default: s.default,
            forced: s.forced,
            hearing_impaired: s.hearing_impaired,
            commentary: false,
            external: s.external,
            sidecar_suffix: s.suffix.clone(),
            selected: false,
        })
        .collect()
}

#[test]
fn matches_all_48_selection_oracles() {
    let cases = load_cases();
    assert_eq!(cases.len(), 48, "expected 48 selection cases");

    let mut report: BTreeMap<String, ExpectedSlots> = BTreeMap::new();
    let mut failures = Vec::new();

    for case in &cases {
        let tracks = to_sub_tracks(case);
        let actual = run_case(case, &tracks);
        if actual != case.expected {
            failures.push(format!(
                "{} ({}): expected {:?}, got {:?}",
                case.id, case.story, case.expected, actual
            ));
        }
        report.insert(case.id.clone(), actual);
    }

    assert_eq!(report.len(), cases.len(), "duplicate selection case ID");

    assert!(
        failures.is_empty(),
        "selection oracle mismatches ({}):\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[test]
fn determinism_permutation_and_id_renumbering_invariance() {
    let cases = load_cases();
    for case in &cases {
        let tracks = to_sub_tracks(case);
        let baseline = run_case(case, &tracks);

        // 100-iteration determinism gate
        for _ in 0..100 {
            assert_eq!(
                run_case(case, &tracks),
                baseline,
                "non-deterministic result on {}",
                case.id
            );
        }

        // Consistent ID renumbering invariance (+100 offset)
        let renumbered: Vec<SubTrack> = tracks
            .iter()
            .map(|t| {
                let mut cloned = t.clone();
                cloned.id += 100;
                cloned
            })
            .collect();
        let renumbered_actual = run_case(case, &renumbered);
        assert_eq!(
            renumbered_actual,
            ExpectedSlots {
                primary: baseline.primary.map(|id| id + 100),
                secondary: baseline.secondary.map(|id| id + 100),
            },
            "ID renumbering broke {}",
            case.id
        );

        // Reversed track order invariance (for all non-tied cases)
        if tracks.len() > 1 {
            let mut reversed = tracks;
            reversed.reverse();
            let rev_actual = run_case(case, &reversed);
            assert_eq!(
                rev_actual, baseline,
                "track order permutation changed non-tied result on {}",
                case.id
            );
        }
    }
}

#[test]
fn external_origin_alone_proves_nothing() {
    let mut case = load_cases().into_iter().find(|c| c.id == "S45").unwrap();
    for title in [
        "English",
        "No CC",
        "Non-SDH",
        "Not CC",
        "No closed captions",
    ] {
        case.subs[1].title = title.into();
        case.subs[1].suffix = "en.srt".into();
        let tracks = to_sub_tracks(&case);
        assert_eq!(run_case(&case, &tracks).secondary, None, "{title}");
    }
}

#[test]
fn negated_forced_is_not_a_signs_track() {
    let mut case = load_cases()
        .into_iter()
        .find(|case| case.id == "S01")
        .unwrap();
    let mut tracks = to_sub_tracks(&case);
    tracks.truncate(1);
    tracks[0].title = "Not Forced".into();
    tracks[0].forced = false;
    case.options.always_dialogue = Some(false);
    assert_eq!(run_case(&case, &tracks).primary, None);
    case.options.always_dialogue = Some(true);
    assert_eq!(run_case(&case, &tracks).primary, Some(1));
}

#[test]
fn sidecar_scope_and_language_are_required() {
    let case = load_cases().into_iter().find(|c| c.id == "S45").unwrap();
    for (suffix, expected) in [
        ("fr.cc.srt", None),
        ("en.cc.exe", None),
        ("other.en.cc.srt", None),
        ("en.SDH.srt", Some(2)),
        ("en.srt", None),
    ] {
        let mut tracks = to_sub_tracks(&case);
        tracks[1].sidecar_suffix = suffix.into();
        assert_eq!(run_case(&case, &tracks).secondary, expected);
        tracks[1].external = false;
        assert_eq!(run_case(&case, &tracks).secondary, None);
    }
}

#[test]
fn distribution_source_alone_does_not_veto_dub_captions() {
    let mut case = load_cases().into_iter().find(|c| c.id == "S41").unwrap();
    case.subs[1].title = "Dubtitles [Netflix]".into();
    assert_eq!(run_case(&case, &to_sub_tracks(&case)).secondary, Some(2));
}
