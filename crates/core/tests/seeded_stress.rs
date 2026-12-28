//! Deterministic adversarial coverage for pure playback decisions and untrusted media metadata.
use neon_core::{
    cache::{CacheDecision, CacheInput, compute_cache, ram_ceilings, readjust_upward},
    config::{
        DebandMode, HardwareTier, NeonConfig, ShaderMode, SubtitleMode, TargetOs,
        compiler::compile_all,
    },
    governor::{Governor, GovernorAction, PowerSource},
    history::{
        MAX_HISTORY_BYTES, MAX_HISTORY_RECORDS, parse_watch_history, repair_history,
        serialize_history_line, validate_neon_history,
    },
    quality::{MediaSignals, VideoMetrics, build_quality_plan},
    skip::{Chapter, detect_chapter_skips, valid_chapter_timeline},
    subs::{
        scorer::{
            AudioTrack, SelectionOptions, SessionSubLearner, SubTrack,
            select_subtitles_with_options,
        },
        search::{SubtitleCue, parse_subtitles, search_cues, validate_downloaded_srt},
    },
    title::{title_from_url, unsafe_display_char},
};
use std::collections::HashSet;

const TIERS: [HardwareTier; 4] = [
    HardwareTier::Purist,
    HardwareTier::Lite,
    HardwareTier::Balanced,
    HardwareTier::High,
];
const LANGS: [&str; 10] = [
    "en", "eng", "ja", "jpn", "bn", "spa", "hi", "zh-Hant", "und", "",
];
const GLYPHS: [&str; 20] = [
    "x",
    " ",
    "A",
    "é",
    "İ",
    "Σ",
    "ς",
    "ß",
    "বাংলা",
    "世界",
    "नमस्ते",
    "👩🏽‍💻",
    "e\u{301}",
    "{",
    "}",
    "<",
    ">",
    "\\N",
    ":",
    "%",
];

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e3779b97f4a7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
        z ^ (z >> 31)
    }
    fn n(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
    fn coin(&mut self) -> bool {
        self.n(2) == 0
    }
    fn pick<T: Copy>(&mut self, a: &[T]) -> T {
        a[self.n(a.len())]
    }
    fn number(&mut self) -> f64 {
        match self.n(5) {
            0 => f64::from_bits(self.next()),
            1 => self.pick(&[
                0.,
                -0.0,
                -1.,
                f64::NAN,
                f64::INFINITY,
                f64::NEG_INFINITY,
                f64::MIN_POSITIVE,
                f64::MAX,
                23.976,
                59.94,
            ]),
            _ => self.n(1_000_000) as f64 / (1 + self.n(1000)) as f64,
        }
    }
    fn text(&mut self, n: usize) -> String {
        (0..n).map(|_| self.pick(&GLYPHS)).collect()
    }
}

fn check_cache(r: &mut Rng) {
    let input = CacheInput {
        enabled: r.coin(),
        network_only: r.coin(),
        is_network: r.coin(),
        is_image: r.coin(),
        is_audio_only: r.coin(),
        duration_secs: r.number(),
        file_size_bytes: r.next(),
        system_ram_mib: r.pick(&[0, 4096, 8192, 16384, 32768, u64::MAX]),
        ram_override_mib: r.pick(&[0, 0, 4096, 8192, 16384, u64::MAX]),
    };
    let d = compute_cache(&input);
    if !input.enabled || input.is_image || (input.network_only && !input.is_network) {
        assert_eq!(d, CacheDecision::inactive(), "{input:?}");
        return;
    }
    let ram = if input.ram_override_mib > 0 {
        input.ram_override_mib
    } else {
        input.system_ram_mib.max(4096)
    };
    let cap = ram_ceilings(ram);
    assert!(
        d.active
            && d.forward_mib > 0
            && d.forward_mib <= cap.max_forward_mib
            && d.back_mib > 0
            && d.back_mib <= cap.max_back_mib
            && (1..=180).contains(&d.cache_secs)
            && d.bitrate_mbps.is_finite()
            && d.bitrate_mbps >= 0.,
        "{input:?} => {d:?}"
    );
    let observed = r.number();
    if let Some(next) = readjust_upward(&d, observed, input.system_ram_mib, input.ram_override_mib)
    {
        assert!(
            next.active
                && next.forward_mib >= d.forward_mib
                && next.forward_mib <= cap.max_forward_mib
                && next.back_mib >= d.back_mib
                && next.back_mib <= cap.max_back_mib
                && (1..=180).contains(&next.cache_secs)
                && next.bitrate_mbps.is_finite(),
            "{input:?} {observed:?} {d:?} => {next:?}"
        );
    }
}

fn check_picture(r: &mut Rng) {
    let dim = [0, 1, 720, 1080, 1920, 2160, 3840, u32::MAX];
    let metrics = VideoMetrics {
        video_w: r.pick(&dim),
        video_h: r.pick(&dim),
        display_w: r.pick(&dim),
        display_h: r.pick(&dim),
        fps: r.number(),
        file_size_bytes: r.next(),
        duration_secs: r.number(),
        video_bitrate_bps: r.number(),
        codec: r.pick(&["av1", "h264", "hevc", "mpeg2", ""]).into(),
        pixel_format: r.pick(&["yuv420p", "p010", "rgb24", "yuv444p", ""]).into(),
    };
    let tier = r.pick(&TIERS);
    let mode = r.pick(&[
        ShaderMode::Purist,
        ShaderMode::Auto,
        ShaderMode::Anime,
        ShaderMode::Cinema,
    ]);
    let signals = MediaSignals {
        filename: r.text(15),
        audio_langs: vec![r.pick(&LANGS).into()],
        duration_secs: metrics.duration_secs,
        fps: metrics.fps,
        ..Default::default()
    };
    let exists = r.coin();
    let plan = build_quality_plan(
        tier,
        mode,
        DebandMode::On,
        Some(true),
        &signals,
        &metrics,
        |_| exists,
    );
    assert!(plan.effective_bpp.is_none_or(|x| x.is_finite() && x > 0.0));
    assert!(!(plan.upscaling && plan.downscaling), "{metrics:?}");
    assert_eq!(
        plan.shaders.iter().collect::<HashSet<_>>().len(),
        plan.shaders.len()
    );
    if tier == HardwareTier::Purist || mode == ShaderMode::Purist {
        assert!(!plan.deband && plan.shaders.is_empty());
    }
    if !exists || tier <= HardwareTier::Lite {
        assert!(plan.shaders.is_empty());
    }
}

fn check_subtitles(r: &mut Rng) {
    let n = r.n(14);
    let mut tracks = Vec::new();
    for id in 1..=n as i64 {
        tracks.push(SubTrack {
            id,
            lang: r.pick(&LANGS).into(),
            title: r
                .pick(&[
                    "English",
                    "Full Dialogue",
                    "Signs & Songs",
                    "Dub captions",
                    "Commentary",
                    "Forced",
                    "CC",
                    "বাংলা",
                    "",
                ])
                .into(),
            codec: r.pick(&["ass", "subrip", "hdmv_pgs_subtitle", ""]).into(),
            default: r.coin(),
            forced: r.coin(),
            hearing_impaired: r.coin(),
            commentary: r.coin(),
            external: r.coin(),
            ..Default::default()
        });
    }
    let audio = AudioTrack {
        id: 1,
        lang: r.pick(&LANGS).into(),
        title: r.pick(&["Dub", "Original", "Commentary", ""]).into(),
        commentary: r.coin(),
        selected: true,
    };
    let prefs = vec!["en".into(), r.pick(&LANGS).into()];
    let mode = r.pick(&[SubtitleMode::Primary, SubtitleMode::Dual, SubtitleMode::Off]);
    let options = SelectionOptions {
        always_dialogue: r.coin(),
        prefer_accessibility: r.coin(),
        allow_translation_second: r.coin(),
        dubtitles_only: r.coin(),
    };
    let current = tracks.first().map(|t| t.id);
    let secondary = tracks.get(1).map(|t| t.id);
    let learner = SessionSubLearner::default();
    let chosen = select_subtitles_with_options(
        mode,
        Some(&audio),
        &tracks,
        current,
        secondary,
        &learner,
        &prefs,
        &options,
    );
    for id in [chosen.primary_sid, chosen.secondary_sid]
        .into_iter()
        .flatten()
    {
        assert!(tracks.iter().any(|t| t.id == id), "{chosen:?} {tracks:?}");
    }
    assert!(
        chosen.primary_sid.is_none() || chosen.primary_sid != chosen.secondary_sid,
        "{chosen:?} {tracks:?}"
    );
    if mode == SubtitleMode::Off {
        assert!(chosen.primary_sid.is_none() && chosen.secondary_sid.is_none());
    }
}

fn check_text(r: &mut Rng, case: usize) {
    let count = if case.is_multiple_of(97) {
        400
    } else {
        r.n(64)
    };
    let t = r.text(count);
    let format = r.n(4);
    let text = match format {
        0 => format!(
            "1\n00:00:00,100 --> 00:00:01,900\n{t}\n\n2\n00:00:02,000 --> 00:00:03,000\nmarker\n"
        ),
        1 => format!("WEBVTT\n\n00:00.100 --> 00:01.900\n{t}\n"),
        2 => format!(
            "[Events]\nFormat: Layer, Start, End, Text\nDialogue: 0,0:00:01.00,0:00:03.00,{t}\n"
        ),
        _ => format!("{t}\n{} --> {}\nmarker\n", r.number(), r.number()),
    };
    let _ = validate_downloaded_srt(&text);
    let cues = parse_subtitles(&text);
    for cue in &cues {
        assert!(
            cue.start_secs.is_finite()
                && cue.start_secs >= 0.
                && cue.end_secs.is_finite()
                && cue.end_secs > cue.start_secs
                && !cue.text.is_empty(),
            "{text:?} {cue:?}"
        );
    }
    let direct = SubtitleCue {
        start_secs: 1.,
        end_secs: 2.,
        text: format!("{t} MARKER"),
    };
    let needle = r.pick(&["marker", "x", "ς", "İ", "é", "e\u{301}", "বাংলা", "👩🏽‍💻", " "]);
    let limit = r.n(13);
    for result in [
        search_cues(&cues, needle, limit),
        search_cues(&[direct], needle, limit),
    ] {
        assert!(result.len() <= limit);
        for m in result {
            assert!(
                m.start_sec.is_finite()
                    && m.start_sec >= 0.
                    && m.snippet.chars().count() <= 320
                    && m.match_start_byte <= m.match_end_byte
                    && m.snippet.is_char_boundary(m.match_start_byte)
                    && m.snippet.is_char_boundary(m.match_end_byte),
                "{needle:?} {text:?} {m:?}"
            );
        }
    }
    let url = format!("https://synthetic.invalid/{t}.mkv?credential=STRESS_SECRET#STRESS_FRAGMENT");
    if let Some(title) = title_from_url(&url) {
        assert!(
            !title.contains("STRESS_SECRET")
                && !title.contains("STRESS_FRAGMENT")
                && !title.chars().any(unsafe_display_char),
            "{title:?}"
        );
    }
    let safe =
        title_from_url("https://synthetic.invalid/Fixture%20Title.mkv?credential=STRESS_SECRET");
    assert_eq!(safe.as_deref(), Some("Fixture Title.mkv"));
}

fn check_chapters(r: &mut Rng) {
    let duration = r.pick(&[0., -1., f64::NAN, f64::INFINITY, 600., 1200., 5400.]);
    let mut chapters = Vec::new();
    let mut pos = 0.;
    for _ in 0..r.n(12) {
        pos += r.pick(&[0., 20., 40., 90., 120., 600.]);
        chapters.push(Chapter {
            title: r
                .pick(&[
                    "OP", "Opening", "ED", "Recap", "Preview", "Part A", "Ending", "",
                ])
                .into(),
            start_secs: if r.n(5) == 0 { r.number() } else { pos },
        });
    }
    let intervals = detect_chapter_skips(&chapters, duration);
    if !valid_chapter_timeline(&chapters, duration) {
        assert!(intervals.is_empty());
        return;
    }
    for i in intervals {
        assert!(
            i.start_secs.is_finite()
                && i.end_secs.is_finite()
                && i.start_secs >= 0.
                && i.end_secs > i.start_secs
                && i.end_secs <= duration,
            "{duration:?} {chapters:?} {i:?}"
        );
    }
}

fn check_governor(r: &mut Rng) {
    let base = r.pick(&TIERS);
    let guard = r.coin();
    let enable = r.coin();
    let mut g = Governor::new(base, enable, guard);
    let mut workload = HardwareTier::High;
    let mut battery = HardwareTier::Lite;
    let mut time = 0.;
    let mut drops = 0u64;
    g.on_file_loaded(time, drops);
    for _ in 0..32 {
        time += r.pick(&[0.01, 0.5, 2., 3., 10., 60.]);
        drops = if r.n(12) == 0 {
            0
        } else {
            drops.saturating_add(r.n(6) as u64)
        };
        match r.n(9) {
            0 => g.on_file_loaded(time, drops),
            1 => g.on_seek(time, drops),
            2 => {
                workload = r.pick(&TIERS);
                g.set_workload(Some(workload));
            }
            3 => {
                battery = r.pick(&TIERS);
                g.set_battery_limit(Some(battery));
            }
            4 => {
                let _ = g.on_power_update(
                    r.pick(&[PowerSource::Ac, PowerSource::Battery, PowerSource::Unknown]),
                    r.coin(),
                );
            }
            5 => g.record_headroom(time, r.coin()),
            6 => {
                let _ = g.on_paused_seek(time);
            }
            7 => g.on_unobserved_sample(),
            _ => {
                let before = g.current_tier();
                let paused = r.coin();
                let idle = r.coin();
                let result = g.on_sample(time, paused, idle, drops);
                if let GovernorAction::StepDown { new_tier, .. } = result {
                    assert!(
                        !paused
                            && !idle
                            && enable
                            && new_tier < before
                            && new_tier == g.current_tier()
                    );
                } else if paused || idle || !enable {
                    assert_eq!(before, g.current_tier());
                }
            }
        }
        assert!(g.current_tier() <= base && g.current_tier() <= workload);
        if guard && g.power_source() == PowerSource::Battery {
            assert!(g.current_tier() <= battery);
        }
    }
}

fn check_history_config(r: &mut Rng) {
    let mut input = Vec::new();
    let temp = std::env::temp_dir();
    for i in 0..r.n(28) {
        let path = match r.n(4) {
            0 => "https://synthetic.invalid/signed.mkv?secret=STRESS_SECRET".into(),
            1 => format!("relative-{i}.mkv"),
            _ => temp
                .join(format!("Synthetic-{}.mkv", r.n(5)))
                .to_string_lossy()
                .into_owned(),
        };
        let chars = r.n(24);
        let title = r.text(chars);
        let line = serialize_history_line(&path, &title, r.number(), r.number());
        input.extend_from_slice(line.as_bytes());
        input.push(b'\n');
        if r.coin() {
            input.extend_from_slice(b"{invalid\n");
        }
    }
    let repaired = repair_history(&input);
    assert!(
        repaired.retained <= MAX_HISTORY_RECORDS && repaired.content.len() <= MAX_HISTORY_BYTES
    );
    validate_neon_history(&repaired.content).unwrap();
    let rows = parse_watch_history(&repaired.content, MAX_HISTORY_RECORDS);
    assert_eq!(rows.len(), repaired.retained);
    for row in rows {
        assert!(
            !row.path.contains("://")
                && !row.path.contains("STRESS_SECRET")
                && row.time_pos.is_finite()
                && row.duration.is_finite()
                && (0.0..=1.0).contains(&row.progress)
        );
    }
    let twice = repair_history(repaired.content.as_bytes());
    let before = parse_watch_history(&repaired.content, MAX_HISTORY_RECORDS);
    let after = parse_watch_history(&twice.content, MAX_HISTORY_RECORDS);
    assert_eq!(before.len(), after.len());
    for (a, b) in before.iter().zip(&after) {
        assert_eq!(
            (&a.path, &a.title, &a.record_id),
            (&b.path, &b.title, &b.record_id)
        );
        for (left, right) in [(a.time_pos, b.time_pos), (a.duration, b.duration)] {
            assert!((left - right).abs() <= left.abs().max(right.abs()).max(1.) * 1e-12);
        }
    }

    let mut cfg = NeonConfig::default();
    cfg.audio.default_volume = r.n(211) as u32;
    cfg.subtitles.font_size = r.n(130) as u32;
    cfg.subtitles.font = r
        .pick(&[
            "Inter Medium",
            "Noto Sans বাংলা",
            "font'\ninjected=yes",
            "\u{202e}spoof",
            "Arial",
        ])
        .into();
    cfg.audio.alang = vec![r.pick(&LANGS).into()];
    cfg.video.shader_mode = r.pick(&[
        ShaderMode::Auto,
        ShaderMode::Purist,
        ShaderMode::Cinema,
        ShaderMode::Anime,
    ]);
    if let Ok(encoded) = cfg.to_toml_string() {
        let decoded = NeonConfig::from_toml_str(&encoded).expect("validated config roundtrip");
        assert_eq!(cfg, decoded);
        for os in [TargetOs::Windows, TargetOs::Linux, TargetOs::MacOs] {
            let one = compile_all(&decoded, os, None).unwrap();
            let two = compile_all(&decoded, os, None).unwrap();
            assert_eq!(one, two);
            assert!(!one.mpv_conf.contains("\ninjected=yes"));
        }
    } else {
        assert!(compile_all(&cfg, TargetOs::Linux, None).is_err());
    }
}

#[test]
fn seeded_core_stress() {
    let seed = std::env::var("NEON_CORE_STRESS_SEED")
        .ok()
        .map_or(20261228, |s| s.parse::<u64>().expect("numeric seed"));
    let cases = std::env::var("NEON_CORE_STRESS_CASES")
        .ok()
        .map_or(1000, |s| s.parse::<usize>().expect("numeric case count"));
    assert!(
        (1..=100_000).contains(&cases),
        "case count must be 1..=100000"
    );
    let mut r = Rng(seed);
    for case in 0..cases {
        let state = r.0;
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            check_cache(&mut r);
            check_picture(&mut r);
            check_subtitles(&mut r);
            check_text(&mut r, case);
            check_chapters(&mut r);
            check_governor(&mut r);
            check_history_config(&mut r);
        }));
        assert!(result.is_ok(), "seed={seed} case={case} RNG state={state}");
    }
    println!(
        "Core stress passed: seed={seed} cases={cases} governor_steps={}",
        cases * 32
    );
}
