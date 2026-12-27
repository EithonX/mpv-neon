//! Cross-feature playback and legacy compatibility regression tests.

use neon_core::config::{DebandMode, HardwareTier, NeonConfig, ShaderMode, SubtitleMode, TargetOs};
use neon_core::quality::{MediaSignals, VideoMetrics, build_quality_plan};
use neon_core::skip::{Chapter, detect_chapter_skips};
use neon_core::subs::scorer::{AudioTrack, SessionSubLearner, SubTrack, select_subtitles};

fn sub(
    id: i64,
    title: &str,
    lang: &str,
    codec: &str,
    default: bool,
    forced: bool,
    hearing_impaired: bool,
) -> SubTrack {
    SubTrack {
        id,
        title: title.to_string(),
        lang: lang.to_string(),
        codec: codec.to_string(),
        default,
        forced,
        hearing_impaired,
        commentary: false,
        external: false,
        sidecar_suffix: String::new(),
        selected: false,
    }
}

fn eval(
    mode: SubtitleMode,
    audio_lang: &str,
    slang: &[&str],
    tracks: &[SubTrack],
) -> (Option<i64>, Option<i64>) {
    let audio = AudioTrack {
        id: 1,
        lang: audio_lang.to_string(),
        title: String::new(),
        commentary: false,
        selected: true,
    };
    let learner = SessionSubLearner::default();
    let preferred: Vec<String> = slang.iter().map(|s| (*s).to_string()).collect();
    let sel = select_subtitles(mode, Some(&audio), tracks, None, None, &learner, &preferred);
    (sel.primary_sid, sel.secondary_sid)
}

#[test]
fn select_subtitles_consistently_across_dub_and_translation_tracks() {
    // Default Primary includes dialogue even when audio matches.
    let s01 = eval(
        SubtitleMode::Primary,
        "eng",
        &["en"],
        &[
            sub(1, "Signs & Songs", "eng", "ass", false, true, false),
            sub(2, "Full Dialogue", "eng", "ass", true, false, false),
            sub(3, "English [CC]", "eng", "subrip", false, false, false),
        ],
    );
    assert_eq!(s01, (Some(2), None));

    // Actual dub words beat translation.
    let s02 = eval(
        SubtitleMode::Dual,
        "eng",
        &["en"],
        &[
            sub(1, "Full Dialogue", "eng", "ass", true, false, false),
            sub(2, "Signs & Songs", "eng", "ass", false, true, false),
            sub(3, "English Dubtitles", "eng", "ass", false, false, false),
        ],
    );
    assert_eq!(s02, (Some(2), Some(3)));

    // CC fallback.
    let s03 = eval(
        SubtitleMode::Dual,
        "eng",
        &["en"],
        &[
            sub(1, "Signs & Songs", "eng", "ass", false, true, false),
            sub(2, "English [CC]", "eng", "subrip", false, false, false),
            sub(3, "Full Dialogue", "eng", "ass", true, false, false),
        ],
    );
    assert_eq!(s03, (Some(1), Some(2)));

    // No automatic generic dialogue.
    let s04 = eval(
        SubtitleMode::Dual,
        "eng",
        &["en"],
        &[
            sub(1, "Signs & Songs", "eng", "ass", false, true, false),
            sub(2, "Full Dialogue", "eng", "ass", true, false, false),
        ],
    );
    assert_eq!(s04, (Some(1), None));

    // Translation alone on dub.
    let s05 = eval(
        SubtitleMode::Dual,
        "eng",
        &["en"],
        &[sub(1, "Full Dialogue", "eng", "ass", true, false, false)],
    );
    assert_eq!(s05, (None, None));

    // Only captions remain.
    let s06 = eval(
        SubtitleMode::Dual,
        "eng",
        &["en"],
        &[sub(
            1,
            "English Dubtitles",
            "eng",
            "ass",
            false,
            false,
            false,
        )],
    );
    assert_eq!(s06, (Some(1), None));

    // Japanese speech ignores Dual pairing.
    let s07 = eval(
        SubtitleMode::Dual,
        "jpn",
        &["en"],
        &[
            sub(1, "Signs & Songs", "eng", "ass", false, true, false),
            sub(2, "Full Dialogue", "eng", "ass", true, false, false),
            sub(3, "English [CC]", "eng", "subrip", false, false, false),
        ],
    );
    assert_eq!(s07, (Some(2), None));

    // Japanese speech, English CC is the only complete preferred-language track.
    let s08 = eval(
        SubtitleMode::Dual,
        "jpn",
        &["en"],
        &[
            sub(1, "Signs & Songs", "eng", "ass", false, true, false),
            sub(2, "English [CC]", "eng", "subrip", false, false, false),
        ],
    );
    assert_eq!(s08, (Some(2), None));

    // Unflagged role from metadata 807097.
    let s24 = eval(
        SubtitleMode::Dual,
        "eng",
        &["en"],
        &[
            sub(1, "CC@FUNI", "eng", "ass", false, false, false),
            sub(2, "Signs@EMBER", "eng", "ass", true, false, false),
        ],
    );
    assert_eq!(s24, (Some(2), Some(1)));

    // Compact role from metadata 1169838.
    let s25 = eval(
        SubtitleMode::Dual,
        "eng",
        &["en"],
        &[
            sub(1, "S&S@DiabloTripleA", "eng", "ass", false, false, false),
            sub(2, "Dialogue@NovaWorks", "eng", "ass", false, false, false),
        ],
    );
    assert_eq!(
        s25,
        (Some(1), None),
        "compact S&S label must select signs without an unrelated translation"
    );

    // Metadata 1298852 with no known dub variant.
    let s26 = eval(
        SubtitleMode::Dual,
        "eng",
        &["en"],
        &[
            sub(1, "Signs (CR)", "eng", "ass", false, true, false),
            sub(2, "Full Subtitles (CR)", "eng", "ass", true, false, false),
            sub(3, "Signs (AMZN)", "eng", "ass", false, false, false),
            sub(
                4,
                "Full Dubtitles (AMZN)",
                "eng",
                "ass",
                false,
                false,
                false,
            ),
            sub(5, "SDH Dubtitles (AMZN)", "eng", "ass", false, false, false),
        ],
    );
    assert_eq!(s26, (Some(3), Some(4)));
}

#[test]
fn legacy_full_configuration_serializes_explicit_defaults() {
    // U01: A defaults subtitle font_size = 40. In schema v1, NeonConfig::default().to_toml_string()
    // materializes `font_size = 40` into neon.toml, shadowing any future B default of 42.
    let rendered = NeonConfig::default().to_toml_string().unwrap();
    assert!(
        rendered.contains("font_size = 40"),
        "legacy full configuration serializes the subtitle font size"
    );
}

#[test]
fn rejects_neural_luma_at_1_2x() {
    let signals = MediaSignals {
        audio_langs: vec!["jpn".to_string()],
        sub_codecs: vec!["ass".to_string()],
        chapter_titles: vec!["OP".to_string()],
        filename: "[SubsPlease] Show - 01 (720p).mkv".to_string(),
        duration_secs: 1440.0,
        fps: 23.976,
    };
    let metrics = VideoMetrics {
        video_w: 1280,
        video_h: 720,
        display_w: 1536,
        display_h: 864,
        fps: 23.976,
        file_size_bytes: 500_000_000,
        duration_secs: 1440.0,
        video_bitrate_bps: 2_500_000.0,
        codec: "h264".to_string(),
        pixel_format: "yuv420p".to_string(),
    };
    let plan = build_quality_plan(
        HardwareTier::High,
        ShaderMode::Auto,
        DebandMode::Off,
        None,
        &signals,
        &metrics,
        |_| true,
    );
    assert!(!plan.upscaling);
    assert!(!plan.shaders.iter().any(|s| s.contains("ArtCNN")));
}

#[test]
fn protects_cold_open_and_part_c() {
    let chapters = vec![
        Chapter {
            title: "Intro".to_string(),
            start_secs: 0.0,
        },
        Chapter {
            title: "OP".to_string(),
            start_secs: 177.010,
        },
        Chapter {
            title: "Part A".to_string(),
            start_secs: 266.933,
        },
        Chapter {
            title: "Part B".to_string(),
            start_secs: 784.867,
        },
        Chapter {
            title: "ED".to_string(),
            start_secs: 1339.880,
        },
        Chapter {
            title: "Part C".to_string(),
            start_secs: 1429.845,
        },
        Chapter {
            title: "Preview".to_string(),
            start_secs: 1449.907,
        },
    ];
    let skips = detect_chapter_skips(&chapters, 1470.0);
    assert_eq!(skips.len(), 2);
    assert_eq!(skips[0].start_secs, 177.010);
    assert_eq!(skips[1].end_secs, 1429.845);
}

#[test]
fn single_open_does_not_force_seekability_or_raw_history() {
    let compiled =
        neon_core::config::compiler::compile_all(&NeonConfig::default(), TargetOs::Linux, None)
            .unwrap();
    for flag in [
        "autocreate-playlist=no",
        "keep-open=yes",
        "save-watch-history=no",
    ] {
        assert!(compiled.mpv_conf.contains(flag));
    }
    assert!(!compiled.mpv_conf.contains("force-seekable=yes"));
}
