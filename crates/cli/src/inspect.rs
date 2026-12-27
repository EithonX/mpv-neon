use crate::{InstallPaths, NeonConfig, atomic, provision, ui};
use neon_core::config::SubtitleMode;
use neon_core::quality::{MediaSignals, VideoMetrics, build_quality_plan, safe_shader_input};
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
    unavailable_shaders: Vec<String>,
    source_transfer: Option<String>,
    source_primaries: Option<String>,
    source_rotation: Option<i64>,
    shader_preflight: &'static str,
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

fn color_value(value: &Value) -> Option<&str> {
    value
        .as_str()
        .filter(|v| !matches!(*v, "" | "unknown" | "unspecified" | "reserved" | "auto"))
}

fn source_rotation(video: &Value, source: &str) -> Option<i64> {
    if source == "mpv" {
        return video["rotation"].as_i64();
    }
    if let Some(matrix) = video["side_data_list"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|item| item["side_data_type"] == "Display Matrix")
    {
        return matrix["rotation"].as_i64();
    }
    match &video["tags"]["rotate"] {
        Value::Null => Some(0),
        value => value.as_str()?.parse().ok(),
    }
}

fn source_preflight(
    video: &Value,
    source: &str,
) -> (Option<String>, Option<String>, Option<i64>, &'static str) {
    let transfer = color_value(&video["color_transfer"]);
    let primaries = color_value(&video["color_primaries"]);
    let rotation = source_rotation(video, source);
    let (gamma, gamut) = if source == "ffprobe" {
        (
            transfer.map(|v| match v {
                "bt709" | "smpte170m" | "bt2020-10" | "bt2020-12" => "bt.1886",
                "iec61966-2-1" => "srgb",
                "gamma22" => "gamma2.2",
                "gamma28" => "gamma2.8",
                _ => v,
            }),
            primaries.map(|v| match v {
                "bt709" => "bt.709",
                "smpte170m" => "bt.601-525",
                "bt470bg" => "bt.601-625",
                "bt470m" => "bt.470m",
                _ => v,
            }),
        )
    } else {
        (transfer, primaries)
    };
    // Check known exclusions even when another source parameter is unknown.
    let known_exclusion = rotation.is_some_and(|r| r.rem_euclid(180) != 0)
        || gamma.is_some_and(|g| !safe_shader_input(g, "bt.709", 0, false))
        || gamut.is_some_and(|p| !safe_shader_input("srgb", p, 0, false))
        || disposition(video, "still_image");
    let status = if known_exclusion {
        "excluded_source"
    } else if gamma.is_none()
        || gamut.is_none()
        || rotation.is_none()
        || color_value(&video["pix_fmt"]).is_none()
    {
        "unknown_source"
    } else {
        "geometric_candidate"
    };
    (
        transfer.map(str::to_owned),
        primaries.map(str::to_owned),
        rotation,
        status,
    )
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
        .find(|v| {
            !disposition(v, "attached_pic") && (probe.source != "mpv" || v["selected"] == true)
        })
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
    let (source_transfer, source_primaries, source_rotation, shader_preflight) =
        source_preflight(video, probe.source);
    let pins = neon_core::shader_assets::ShaderPins::embedded();
    let mut unavailable_shaders = Vec::new();
    let desired = build_quality_plan(
        cfg.effective_tier(),
        cfg.video.shader_mode,
        cfg.video.deband_mode,
        None,
        &signals,
        &metrics,
        |_| shader_preflight == "geometric_candidate",
    );
    let mut quality = build_quality_plan(
        cfg.effective_tier(),
        cfg.video.shader_mode,
        cfg.video.deband_mode,
        None,
        &signals,
        &metrics,
        |path| {
            if shader_preflight != "geometric_candidate" {
                return false;
            }
            let Some(rel) = path.strip_prefix("~~/") else {
                return false;
            };
            let file = paths.config_dir.join(rel);
            atomic::validate_destination_ancestors(&paths.root_dir, &file).is_ok()
                && atomic::open_regular_read(&file).is_ok_and(|reader| {
                    pins.verify(path, reader) == neon_core::shader_assets::ShaderStatus::Verified
                })
        },
    );
    if shader_preflight != "geometric_candidate" {
        quality.scale = "spline36";
        quality.cscale = "spline36";
    }
    unavailable_shaders.extend(
        desired
            .shaders
            .into_iter()
            .filter(|asset| !quality.shaders.contains(asset)),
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
        "Candidates use source metadata and requested display geometry, not actual renderer geometry, calibrated headroom, output color or applied shaders.",
        "External tracks, filters, user overrides and power can change the runtime result.",
        "Stream numbers are container indexes, not mpv track IDs.",
    ];
    if probe.source == "mpv" {
        limitations.push("mpv read a paused frame with null video and audio output; its decoded signal may include inferred color metadata. No playback window or network lookup was opened.");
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
        unavailable_shaders,
        source_transfer,
        source_primaries,
        source_rotation,
        shader_preflight,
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
            "selected": selected_video,
            "color_transfer": if selected_video { params["gamma"].clone() } else { Value::Null },
            "color_primaries": if selected_video { params["primaries"].clone() } else { Value::Null },
            "rotation": if selected_video { params["rotate"].clone() } else { Value::Null },
            "pix_fmt": if selected_video { params["pixelformat"].clone() } else { Value::Null },
            "bit_rate": if selected_video { value["bitrate"].clone() } else { Value::Null },
            "tags": { "language": track["lang"], "title": track["title"] },
            "disposition": { "default": flag("default"), "forced": flag("forced"),
                "hearing_impaired": flag("hearing-impaired"), "comment": flag("commentary"), "attached_pic": flag("albumart"), "still_image": flag("image") },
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
        "-show_entries", "format=duration,size:stream=index,codec_type,codec_name,width,height,pix_fmt,avg_frame_rate,r_frame_rate,bit_rate,color_transfer,color_primaries:stream_tags=language,title,rotate:stream_side_data=side_data_type,rotation:stream_disposition=default,forced,hearing_impaired,comment,attached_pic,still_image:chapter_tags=title",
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
        println!("{}", ui::single_line(&result.file));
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
        println!(
            "Source color  {} / {} · rotation {}",
            result
                .source_transfer
                .as_deref()
                .map_or("unknown".into(), ui::sanitize_text),
            result
                .source_primaries
                .as_deref()
                .map_or("unknown".into(), ui::sanitize_text),
            result
                .source_rotation
                .map_or("unknown".into(), |r| format!("{r}°"))
        );
        println!(
            "Shader preflight  {}",
            match result.shader_preflight {
                "excluded_source" => "Source outside optional shader policy",
                "unknown_source" => "Source signal incomplete; no shader prediction",
                _ => "Geometric candidates only; runtime qualification required",
            }
        );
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
        if result.candidate_shaders.is_empty() && result.shader_preflight == "geometric_candidate" {
            println!(
                "Candidates    None for the requested geometry, settings and installed assets"
            );
        }
        if !result.unavailable_shaders.is_empty() {
            println!(
                "Unavailable   {} (missing or unverified; run neon repair)",
                result
                    .unavailable_shaders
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
                    ui::single_line(&c.language),
                    c.coverage,
                    ui::single_line(&c.title)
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
    fn known_unsafe_and_unknown_signals_do_not_qualify_geometric_candidates() {
        for (source, transfer, primaries, rotation, status) in [
            ("ffprobe", "smpte2084", "bt2020", 0, "excluded_source"),
            ("ffprobe", "arib-std-b67", "bt2020", 0, "excluded_source"),
            ("ffprobe", "bt709", "bt709", 90, "excluded_source"),
            ("ffprobe", "unknown", "bt709", 0, "unknown_source"),
            ("ffprobe", "bt709", "bt709", 0, "geometric_candidate"),
            ("mpv", "pq", "bt.2020", 0, "excluded_source"),
            ("mpv", "hlg", "bt.2020", 0, "excluded_source"),
            ("mpv", "bt.1886", "bt.709", 90, "excluded_source"),
            ("mpv", "bt.1886", "bt.709", 0, "geometric_candidate"),
        ] {
            let video = serde_json::json!({
                "color_transfer": transfer, "color_primaries": primaries,
                "rotation": rotation, "pix_fmt": "yuv420p10",
                "side_data_list": [{"side_data_type":"Display Matrix", "rotation":rotation}]
            });
            assert_eq!(
                source_preflight(&video, source).3,
                status,
                "{source} {transfer}"
            );
        }
        assert_eq!(
            source_preflight(&serde_json::json!({}), "mpv").3,
            "unknown_source"
        );
    }

    #[test]
    fn mpv_signal_belongs_only_to_selected_video() {
        let metadata = mpv_metadata(&serde_json::json!({
            "track":[
                {"ff-index":0,"type":"video","selected":false},
                {"ff-index":1,"type":"video","selected":true}
            ],
            "params":{"gamma":"pq","primaries":"bt.2020","rotate":90,"pixelformat":"yuv420p10"}
        }));
        let video = streams(&metadata, "video");
        assert!(video[0]["color_transfer"].is_null());
        assert_eq!(source_preflight(video[1], "mpv").3, "excluded_source");
        assert_eq!(source_rotation(video[1], "mpv"), Some(90));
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
