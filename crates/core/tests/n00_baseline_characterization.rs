//! N00 baseline characterization tests.
//!
//! These tests use revised subtitle expectations and original non-subtitle behavior
//! for S01-S08, S24-S26, U01, P02, the 410569 Intro false positive, and the
//! 60 GB interrupted queue / privacy compiler defaults.
//!
//! Each test explicitly documents where current behavior diverges from the target
//! specification so CI stays green at N00 and assertions can be deliberately
//! transitioned in the owning N-task (N02, N04A, N04B, N05, N08, N12A).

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
        selected: true,
    };
    let learner = SessionSubLearner::default();
    let preferred: Vec<String> = slang.iter().map(|s| (*s).to_string()).collect();
    let sel = select_subtitles(mode, Some(&audio), tracks, None, None, &learner, &preferred);
    (sel.primary_sid, sel.secondary_sid)
}

#[test]
fn n00_characterizes_s01_to_s08_and_s24_to_s26_baseline_vs_target() {
    // S01: Default dub signs (Target: primary=1, secondary=None)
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
    assert_eq!(s01, (Some(1), None));

    // S02: Actual dub words beat translation (Target: primary=2, secondary=3)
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

    // S03: CC fallback (Target: primary=1, secondary=2)
    // S03 matches target on legacy scorer (CC beats Full Dialogue when CC token is clean).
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

    // S04: No automatic generic dialogue (Target: primary=1, secondary=None)
    // Transitioned in N05: generic Full Dialogue is never auto-paired as secondary.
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

    // S05: Translation alone on dub (Target: primary=None, secondary=None)
    // Transitioned in N05: generic translation alone on English dub abstains.
    let s05 = eval(
        SubtitleMode::Dual,
        "eng",
        &["en"],
        &[sub(1, "Full Dialogue", "eng", "ass", true, false, false)],
    );
    assert_eq!(s05, (None, None));

    // S06: Only captions remain (Target: primary=1, secondary=None)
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

    // S07: Japanese speech ignores Dual pairing (Target: primary=2, secondary=None)
    // Transitioned in N05: Japanese audio ignores Dual pairing and selects full translation (2).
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

    // S08: Japanese and no translation (Target: primary=None, secondary=None)
    // Transitioned in N05: Japanese audio with no full translation abstains.
    let s08 = eval(
        SubtitleMode::Dual,
        "jpn",
        &["en"],
        &[
            sub(1, "Signs & Songs", "eng", "ass", false, true, false),
            sub(2, "English [CC]", "eng", "subrip", false, false, false),
        ],
    );
    assert_eq!(s08, (None, None));

    // S24: Unflagged role from metadata 807097 (Target: primary=2, secondary=1)
    // Transitioned in N05: @ attribution split enables Signs@EMBER (2) + CC@FUNI (1).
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

    // S25: Compact role from metadata 1169838 (Target: primary=1, secondary=None)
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
        "N00 baseline note (S25): track 1 wins only by tie-break, not S&S role recognition"
    );

    // S26: Metadata 1298852 with no known dub variant (Target: primary=3, secondary=4)
    // Transitioned in N05: shared AMZN source pairs Signs (AMZN) (3) with Full Dubtitles (AMZN) (4).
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
fn n00_characterizes_u01_materialized_default_shadowing() {
    // U01: A defaults subtitle font_size = 40. In schema v1, NeonConfig::default().to_toml_string()
    // materializes `font_size = 40` into neon.toml, shadowing any future B default of 42.
    let rendered = NeonConfig::default().to_toml_string().unwrap();
    assert!(
        rendered.contains("font_size = 40"),
        "N00 baseline (U01): v1 materializes font_size = 40 into neon.toml"
    );
}

#[test]
fn n00_characterizes_p02_neural_luma_claimed_at_1_2x() {
    // P02: Given 1280x720 source displayed at 1536x864 (1.2x), target must reject neural luma.
    // Baseline divergence: current quality.rs checks > 1.05x and attaches ArtCNN at 1.2x.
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
        DebandMode::Auto,
        None,
        &signals,
        &metrics,
        |_| true,
    );
    assert!(plan.upscaling);
    assert!(
        plan.shaders.iter().any(|s| s.contains("ArtCNN")),
        "N00 baseline divergence (P02): ArtCNN is loaded at 1.2x (1280x720 -> 1536x864)"
    );
}

#[test]
fn n00_characterizes_410569_intro_false_positive() {
    // Observation 410569: Intro (0.0) -> OP (177.010) -> Part A (266.933) -> Part B (784.867)
    // -> ED (1339.880) -> Part C (1429.845) -> Preview (1449.907).
    // Target (X33/X34): Offer opening only at 177.010..266.933, never for Intro 0..177.010.
    // Baseline divergence: detect_chapter_skips classifies plain "Intro" as "Skip Opening".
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
    assert!(
        skips
            .iter()
            .any(|s| s.label == "Skip Opening" && s.start_secs == 0.0),
        "N00 baseline divergence (410569): plain Intro [0..177.01] is falsely classified as Skip Opening"
    );
}

#[test]
fn n00_characterizes_queue_network_and_privacy_compiler_defaults() {
    // Baseline characterization for 60 GB interrupted queue & privacy defaults:
    // compiler currently emits autocreate-playlist=same, keep-open=always,
    // save-watch-history=yes, and force-seekable=yes unconditionally.
    let compiled =
        neon_core::config::compiler::compile_all(&NeonConfig::default(), TargetOs::Linux, None)
            .unwrap();
    assert!(compiled.mpv_conf.contains("autocreate-playlist=same\n"));
    assert!(compiled.mpv_conf.contains("keep-open=always\n"));
    assert!(compiled.mpv_conf.contains("save-watch-history=yes\n"));
    assert!(compiled.mpv_conf.contains("force-seekable=yes\n"));
}
