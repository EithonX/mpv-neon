use crate::{InstallPaths, NeonConfig, atomic, provision, ui};
use neon_core::config::SubtitleMode;
use neon_core::quality::{MediaSignals, VideoMetrics, build_quality_plan};
use neon_core::subs::scorer::{
    AudioTrack, LangTag, SelectionOptions, SessionSubLearner, SubTrack, extract_track_evidence,
    select_subtitles_with_options,
};
use serde::Serialize;
use serde_json::Value;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

#[derive(Serialize)]
struct SubtitleCandidate {
    stream: i64,
    language: String,
    title: String,
    coverage: String,
    wording: String,
}

#[derive(Serialize)]
struct Inspection {
    file: String,
    metadata_source: &'static str,
    width: u32,
    height: u32,
    fps: Option<f64>,
    duration: Option<f64>,
    content: String,
    quality_limit: String,
    effective_bpp: Option<f64>,
    candidate_shaders: Vec<String>,
    scale: String,
    deband: bool,
    predicted_audio: Option<i64>,
    primary: Option<SubtitleCandidate>,
    secondary: Option<SubtitleCandidate>,
    subtitle_policy: String,
    display: Option<[u32; 2]>,
    limitations: Vec<&'static str>,
}

fn positive(value: f64) -> Option<f64> {
    (value.is_finite() && value > 0.0).then_some(value)
}

fn number(v: &Value) -> f64 {
    v.as_f64()
        .or_else(|| v.as_str()?.parse().ok())
        .and_then(positive)
        .unwrap_or_default()
}

fn fraction(v: &Value) -> f64 {
    let Some((n, d)) = v.as_str().and_then(|v| v.split_once('/')) else {
        return number(v);
    };
    positive(n.parse::<f64>().unwrap_or_default() / d.parse::<f64>().unwrap_or_default())
        .unwrap_or_default()
}

fn string(v: &Value) -> String {
    v.as_str().unwrap_or_default().to_owned()
}

fn tag(stream: &Value, key: &str) -> String {
    string(&stream["tags"][key])
}

fn streams<'a>(raw: &'a Value, kind: &str) -> Vec<&'a Value> {
    raw["streams"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|v| v["codec_type"] == kind && v["index"].as_i64().is_some())
        .collect()
}

fn disposition(v: &Value, key: &str) -> bool {
    v["disposition"][key].as_i64() == Some(1)
}

#[derive(Clone, Copy, Debug, clap::ValueEnum)]
pub enum MetadataSource {
    Ffprobe,
    Mpv,
}

impl Default for MetadataSource {
    fn default() -> Self {
        if cfg!(windows) {
            Self::Mpv
        } else {
            Self::Ffprobe
        }
    }
}

impl std::fmt::Display for MetadataSource {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::Ffprobe => "ffprobe",
            Self::Mpv => "mpv",
        })
    }
}

struct Probe {
    raw: Value,
    source: &'static str,
}

fn plan(
    paths: &InstallPaths,
    cfg: &NeonConfig,
    probe: &Probe,
    file: &Path,
    display: Option<[u32; 2]>,
    audio_stream: Option<i64>,
) -> Result<Inspection, String> {
    let raw = &probe.raw;
    let video = streams(raw, "video")
        .into_iter()
        .find(|v| !disposition(v, "attached_pic"))
        .ok_or("No video stream found.")?;
    let audio = streams(raw, "audio");
    let subs = streams(raw, "subtitle");
    let duration = number(&raw["format"]["duration"]);
    let fps = positive(fraction(&video["avg_frame_rate"]))
        .unwrap_or_else(|| fraction(&video["r_frame_rate"]));
    let filename = file
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let signals = MediaSignals {
        audio_langs: audio.iter().map(|s| tag(s, "language")).collect(),
        sub_codecs: subs.iter().map(|s| string(&s["codec_name"])).collect(),
        chapter_titles: raw["chapters"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|s| tag(s, "title"))
            .collect(),
        filename: filename.clone(),
        duration_secs: duration,
        fps,
    };
    let [display_w, display_h] = display.unwrap_or([0, 0]);
    let metrics = VideoMetrics {
        video_w: video["width"]
            .as_u64()
            .and_then(|v| u32::try_from(v).ok())
            .unwrap_or_default(),
        video_h: video["height"]
            .as_u64()
            .and_then(|v| u32::try_from(v).ok())
            .unwrap_or_default(),
        display_w,
        display_h,
        fps,
        file_size_bytes: std::fs::metadata(file).map_or(0, |meta| meta.len()),
        duration_secs: duration,
        video_bitrate_bps: number(&video["bit_rate"]),
        codec: string(&video["codec_name"]),
        pixel_format: string(&video["pix_fmt"]),
    };
    let quality = build_quality_plan(
        cfg.effective_tier(),
        cfg.video.shader_mode,
        cfg.video.deband_mode,
        None,
        &signals,
        &metrics,
        |path| {
            let Some(rel) = path.strip_prefix("~~/") else {
                return false;
            };
            let file = paths.config_dir.join(rel);
            atomic::validate_destination_ancestors(&paths.root_dir, &file).is_ok()
                && atomic::regular_file_metadata(&file).is_ok_and(|m| m.is_some())
        },
    );
    // mpv's live selection is not available until playback. The input to the
    // real subtitle scorer is either an explicit stream or a metadata estimate.
    let selected_audio = if let Some(index) = audio_stream {
        Some(
            *audio
                .iter()
                .find(|s| s["index"].as_i64() == Some(index))
                .ok_or("That audio stream is not present.")?,
        )
    } else {
        cfg.audio
            .alang
            .iter()
            .find_map(|pref| {
                let pref = LangTag::parse(pref)?;
                audio
                    .iter()
                    .find(|s| {
                        LangTag::parse(&tag(s, "language")).is_some_and(|lang| lang.matches(&pref))
                    })
                    .copied()
            })
            .or_else(|| audio.iter().find(|s| disposition(s, "default")).copied())
            .or_else(|| audio.first().copied())
    };
    let chosen_audio = selected_audio.map(|s| AudioTrack {
        id: s["index"].as_i64().unwrap_or_default(),
        lang: tag(s, "language"),
        title: tag(s, "title"),
        commentary: disposition(s, "comment"),
        selected: true,
    });
    let tracks: Vec<SubTrack> = subs
        .iter()
        .map(|s| SubTrack {
            id: s["index"].as_i64().unwrap_or_default(),
            lang: tag(s, "language"),
            title: tag(s, "title"),
            codec: string(&s["codec_name"]),
            default: disposition(s, "default"),
            forced: disposition(s, "forced"),
            hearing_impaired: disposition(s, "hearing_impaired"),
            commentary: disposition(s, "comment"),
            ..Default::default()
        })
        .collect();
    let selection = if cfg.subtitles.smart_subs && !cfg.subtitles.slang.is_empty() {
        Some(select_subtitles_with_options(
            cfg.subtitles.default_mode,
            chosen_audio.as_ref(),
            &tracks,
            None,
            None,
            &SessionSubLearner::default(),
            &cfg.subtitles.slang,
            &SelectionOptions {
                always_dialogue: cfg.subtitles.always_dialogue,
                prefer_accessibility: cfg.subtitles.prefer_accessibility,
                allow_translation_second: cfg.subtitles.allow_translation_second,
                dubtitles_only: cfg.subtitles.dubtitles_only,
            },
        ))
    } else {
        None
    };
    let candidate = |id: i64| {
        let selected = tracks.iter().find(|s| s.id == id)?;
        let evidence = extract_track_evidence(selected);
        Some(SubtitleCandidate {
            stream: id,
            language: selected.lang.clone(),
            title: selected.title.clone(),
            coverage: format!("{:?}", evidence.coverage),
            wording: format!("{:?}", evidence.wording),
        })
    };
    let mut limitations = vec![
        "Metadata preflight only, not a benchmark or a promise of runtime settings.",
        "Color space, rotation, external tracks, user overrides, power and real playback headroom can change the result.",
        "Stream numbers are container indexes, not mpv track IDs.",
    ];
    if probe.source == "mpv" {
        limitations.push("mpv read a paused frame with null video and audio output; no playback window or network lookup was opened.");
    }
    if display.is_none() {
        limitations.push("Display dimensions unknown; size-dependent shaders cannot be predicted. Use --display WIDTHxHEIGHT.");
    }
    Ok(Inspection {
        file: filename,
        metadata_source: probe.source,
        width: metrics.video_w,
        height: metrics.video_h,
        fps: positive(fps),
        duration: positive(duration),
        content: quality.content_kind.as_str().to_owned(),
        quality_limit: cfg.effective_tier().as_str().to_owned(),
        effective_bpp: quality.effective_bpp,
        candidate_shaders: quality.shaders,
        scale: quality.scale.into(),
        deband: quality.deband,
        predicted_audio: chosen_audio.map(|a| a.id),
        primary: selection
            .as_ref()
            .and_then(|s| s.primary_sid)
            .and_then(candidate),
        secondary: selection
            .as_ref()
            .and_then(|s| s.secondary_sid)
            .and_then(candidate),
        subtitle_policy: if cfg.subtitles.default_mode == SubtitleMode::Off {
            "off"
        } else if selection.is_none() {
            "mpv-managed"
        } else {
            "Neon metadata scorer"
        }
        .into(),
        display,
        limitations,
    })
}

pub fn parse_display(raw: &str) -> Result<[u32; 2], String> {
    let (w, h) = raw
        .split_once('x')
        .ok_or("Use WIDTHxHEIGHT, for example 1920x1080.")?;
    let w = w.parse::<u32>().map_err(|_| "Invalid display width")?;
    let h = h.parse::<u32>().map_err(|_| "Invalid display height")?;
    if !(1..=32768).contains(&w) || !(1..=32768).contains(&h) {
        return Err("Display dimensions must be between 1 and 32768.".into());
    }
    Ok([w, h])
}

const FORMAT_WHITELIST: &str =
    "matroska,webm,mov,mp4,m4a,3gp,3g2,mj2,mpegts,mpeg,avi,asf,flv,ogg,rm,ivf";

fn demuxer(file: &Path) -> Option<&'static str> {
    // Force a known local media container. Never allow mpv to interpret input as
    // a playlist, EDL, network stream, or other indirect resource.
    match file.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "mkv" | "webm" => Some("matroska"),
        "mp4" | "m4v" | "mov" | "3gp" | "3g2" | "mj2" => Some("mov"),
        "ts" | "m2ts" | "mts" => Some("mpegts"),
        "mpeg" | "mpg" | "vob" => Some("mpeg"),
        "avi" => Some("avi"),
        "wmv" | "asf" => Some("asf"),
        "flv" => Some("flv"),
        "ogv" | "ogg" => Some("ogg"),
        "rm" | "rmvb" => Some("rm"),
        "ivf" => Some("ivf"),
        _ => None,
    }
}

fn mpv_metadata(value: &Value) -> Value {
    let tracks = value["track"].as_array().into_iter().flatten().filter_map(|track| {
        let index = track["ff-index"].as_i64()?;
        if index < 0 || track["external"].as_bool() == Some(true) { return None; }
        let kind = match track["type"].as_str()? {
            "sub" => "subtitle",
            "video" => "video",
            "audio" => "audio",
            _ => return None,
        };
        let selected_video = kind == "video" && track["selected"].as_bool() == Some(true);
        let params = &value["params"];
        let non_null = |first: &Value, second: &Value| if first.is_null() { second.clone() } else { first.clone() };
        let flag = |key: &str| i32::from(track[key].as_bool() == Some(true));
        Some(serde_json::json!({
            "index": index,
            "codec_type": kind,
            "codec_name": track["codec"],
            "width": non_null(&track["demux-w"], &params["w"]),
            "height": non_null(&track["demux-h"], &params["h"]),
            "avg_frame_rate": non_null(&track["demux-fps"], &value["fps"]),
            "pix_fmt": if selected_video { params["pixelformat"].clone() } else { Value::Null },
            "bit_rate": if selected_video { value["bitrate"].clone() } else { Value::Null },
            "tags": { "language": track["lang"], "title": track["title"] },
            "disposition": { "default": flag("default"), "forced": flag("forced"),
                "hearing_impaired": flag("hearing-impaired"), "comment": flag("commentary"), "attached_pic": flag("albumart") },
        }))
    }).collect::<Vec<_>>();
    let chapters = value["chapters"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|chapter| serde_json::json!({"tags": {"title": chapter["title"]}}))
        .collect::<Vec<_>>();
    serde_json::json!({"streams": tracks, "chapters": chapters, "format": {"duration": value["duration"]}})
}

fn probe_mpv(paths: &InstallPaths, file: &Path) -> Result<Probe, String> {
    let format = demuxer(file).ok_or("FFprobe is unavailable. The built-in mpv probe requires a recognized local video container (MKV, MP4, MOV, AVI, TS, etc.).")?;
    let temp = atomic::staging(&std::env::temp_dir())?;
    let _cleanup = crate::Cleanup(temp.clone());
    let script = temp.join("inspect.lua");
    std::fs::write(&script, include_str!("inspect_probe.lua")).map_err(|e| e.to_string())?;
    let mut script_arg = std::ffi::OsString::from("--script=");
    script_arg.push(&script);
    let program = provision::resolve_tool(&paths.root_dir, "mpv");
    let result = crate::proc::run_output_timeout_limited(
        Command::new(program)
            .args([
                "--no-config",
                "--load-scripts=no",
                "--no-ytdl",
                "--no-osc",
                "--vo=null",
                "--ao=null",
                "--pause=yes",
                "--no-autoload-files",
                "--sub-auto=no",
                "--audio-file-auto=no",
                "--no-resume-playback",
                "--demuxer=lavf",
                "--demuxer-lavf-o=protocol_whitelist=file",
                "--msg-level=all=no",
            ])
            .arg(format!("--demuxer-lavf-format={format}"))
            .arg(script_arg)
            .arg("--")
            .arg(file),
        Duration::from_secs(20),
        2 * 1024 * 1024,
    )
    .map_err(|e| {
        format!("Cannot inspect metadata with mpv: {e}. Install FFprobe or make mpv available.")
    })?;
    if !result.status.success() {
        return Err("mpv could not read this local media file.".into());
    }
    let text = std::str::from_utf8(&result.stdout).map_err(|_| "Invalid mpv metadata encoding")?;
    let line = text
        .lines()
        .find_map(|line| line.strip_prefix("NEON_INSPECT "))
        .ok_or("mpv did not return container metadata")?;
    let value: Value =
        serde_json::from_str(line).map_err(|e| format!("Invalid mpv metadata: {e}"))?;
    Ok(Probe {
        raw: mpv_metadata(&value),
        source: "mpv",
    })
}

fn probe_metadata(
    paths: &InstallPaths,
    file: &Path,
    source: MetadataSource,
) -> Result<Probe, String> {
    if matches!(source, MetadataSource::Mpv) {
        return probe_mpv(paths, file);
    }
    let probe = provision::resolve_tool(&paths.root_dir, "ffprobe");
    let result = crate::proc::run_output_timeout_limited(Command::new(probe).args([
        "-v", "error", "-protocol_whitelist", "file", "-format_whitelist", FORMAT_WHITELIST,
        "-probesize", "16000000", "-analyzeduration", "10000000",
        "-show_entries", "format=duration,size:stream=index,codec_type,codec_name,width,height,pix_fmt,avg_frame_rate,r_frame_rate,bit_rate:stream_tags=language,title:stream_disposition=default,forced,hearing_impaired,comment,attached_pic:chapter_tags=title",
        "-of", "json", "-i",
    ]).arg(file), Duration::from_secs(20), 2 * 1024 * 1024);
    match result {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            Err("FFprobe not found. Install FFprobe or select --metadata-source mpv.".into())
        }
        Err(e) => Err(format!("Cannot inspect metadata: {e}")),
        Ok(out) if !out.status.success() => {
            Err("FFprobe could not read this local video container.".into())
        }
        Ok(out) => Ok(Probe {
            raw: serde_json::from_slice(&out.stdout)
                .map_err(|e| format!("Invalid metadata: {e}"))?,
            source: "ffprobe",
        }),
    }
}

fn local_media_path(file: &Path) -> Result<std::path::PathBuf, String> {
    if !file.is_file() {
        return Err("Inspect requires a local media file, not a URL or directory.".into());
    }
    file.canonicalize().map_err(|error| error.to_string())
}

pub fn run(
    paths: &InstallPaths,
    file: &Path,
    display: Option<[u32; 2]>,
    audio_stream: Option<i64>,
    metadata_source: MetadataSource,
    json: bool,
) -> Result<(), String> {
    let file = local_media_path(file)?;
    let cfg = crate::load_existing_config(paths)?;
    let probe = probe_metadata(paths, &file, metadata_source)?;
    let result = plan(paths, &cfg, &probe, &file, display, audio_stream)?;
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&result).map_err(|e| e.to_string())?
        );
    } else {
        println!("{}", ui::sanitize_text(&result.file));
        println!(
            "{} × {} · {} · {}\n",
            result.width,
            result.height,
            result
                .fps
                .map_or("unknown fps".into(), |fps| format!("{fps:.3} fps")),
            result.content
        );
        println!("Metadata      {} (local)", result.metadata_source);
        println!(
            "Picture       {} limit · {} · deband {}",
            result.quality_limit,
            result.scale,
            if result.deband { "on" } else { "off" }
        );
        if let Some(bpp) = result.effective_bpp {
            println!("Source BPP    {bpp:.3} (estimated)");
        }
        if !result.candidate_shaders.is_empty() {
            println!(
                "Candidates    {}",
                result
                    .candidate_shaders
                    .iter()
                    .map(|s| s.rsplit('/').next().unwrap_or(s))
                    .collect::<Vec<_>>()
                    .join(", ")
            );
        }
        println!(
            "Audio         {}",
            result
                .predicted_audio
                .map_or("unknown".into(), |id| format!("stream {id} (predicted)"))
        );
        println!("Subtitles     {}", result.subtitle_policy);
        for (slot, candidate) in [
            ("Primary", &result.primary),
            ("Secondary", &result.secondary),
        ] {
            if let Some(c) = candidate {
                println!(
                    "{slot:13} stream {} · {} · {} · {}",
                    c.stream,
                    ui::sanitize_text(&c.language),
                    c.coverage,
                    ui::sanitize_text(&c.title)
                );
            }
        }
        println!();
        for note in result.limitations {
            println!("{note}");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    #[test]
    fn inspect_accepts_an_existing_local_path_with_url_like_punctuation() {
        let root = std::env::temp_dir().join(format!("neon-inspect-colon-{}", std::process::id()));
        std::fs::create_dir_all(root.join("folder:")).unwrap();
        let file = root.join("folder:").join("movie.mkv");
        std::fs::write(&file, b"fixture").unwrap();
        let unusual = std::path::PathBuf::from(format!("{}/folder://movie.mkv", root.display()));
        assert_eq!(
            local_media_path(&unusual).unwrap(),
            file.canonicalize().unwrap()
        );
        assert!(local_media_path(&root).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn invalid_metadata_and_display_are_bounded() {
        assert_eq!(
            fraction(&Value::String("24000/1001".into())),
            24000.0 / 1001.0
        );
        assert_eq!(fraction(&Value::String("1/0".into())), 0.0);
        assert!(parse_display("0x1080").is_err());
        assert_eq!(demuxer(Path::new("episode.MKV")), Some("matroska"));
        assert_eq!(demuxer(Path::new("playlist.m3u8")), None);
        let raw = mpv_metadata(
            &serde_json::json!({"track":[{"ff-index":4,"type":"sub","lang":"eng","codec":"subrip","default":true},{"type":"audio","external":true}],"duration":12}),
        );
        assert_eq!(streams(&raw, "subtitle")[0]["index"], 4);
        assert!(streams(&raw, "audio").is_empty());
        assert_eq!(parse_display("1920x1080").unwrap(), [1920, 1080]);
    }
}
