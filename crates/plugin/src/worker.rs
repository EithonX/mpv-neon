use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use neon_core::skip::{SkipInterval, parse_aniskip_response};
use neon_core::subs::search::{SubtitleCue, parse_subtitles};
use neon_core::title::{parse_content_disposition, title_from_url};

use crate::mpv_abi::MpvWakeup;

pub enum WorkerTask {
    ResolveHttpTitle {
        gen_id: u64,
        url: String,
    },
    LookupAniSkip {
        gen_id: u64,
        mal_id: Option<u64>,
        anime_title: Option<String>,
        episode: u32,
        duration_secs: f64,
    },
    ExtractSubtitles {
        gen_id: u64,
        media_path: String,
        external_path: Option<String>,
        sub_order_idx: usize,
        is_bitmap: bool,
        mpv_dir: Option<PathBuf>,
    },
    ExportAbClip {
        media_path: String,
        start_secs: f64,
        end_secs: f64,
        out_dir: PathBuf,
        mpv_dir: Option<PathBuf>,
    },
    Shutdown,
}

pub enum WorkerResult {
    HttpTitle {
        gen_id: u64,
        title: String,
    },
    AniSkip {
        gen_id: u64,
        intervals: Vec<SkipInterval>,
    },
    SubtitlesReady {
        gen_id: u64,
        cues: Result<Vec<SubtitleCue>, String>,
    },
    ClipExported {
        result: Result<PathBuf, String>,
    },
}

pub struct BackgroundWorker {
    tx: Sender<WorkerTask>,
    rx: Receiver<WorkerResult>,
    handle: Option<JoinHandle<()>>,
}

impl BackgroundWorker {
    pub fn spawn(waker: MpvWakeup) -> Self {
        let (task_tx, task_rx) = mpsc::channel::<WorkerTask>();
        let (res_tx, res_rx) = mpsc::channel::<WorkerResult>();

        let handle = thread::spawn(move || {
            let mut mal_id_cache: HashMap<String, Option<u64>> = HashMap::new();

            while let Ok(task) = task_rx.recv() {
                match task {
                    WorkerTask::Shutdown => break,
                    WorkerTask::ResolveHttpTitle { gen_id, url } => {
                        if let Some(title) = fetch_http_title(&url) {
                            let _ = res_tx.send(WorkerResult::HttpTitle { gen_id, title });
                            waker.wakeup();
                        }
                    }
                    WorkerTask::LookupAniSkip {
                        gen_id,
                        mal_id,
                        anime_title,
                        episode,
                        duration_secs,
                    } => {
                        let resolved_mal = mal_id.or_else(|| {
                            anime_title
                                .as_deref()
                                .and_then(|t| resolve_mal_id_cached(t, &mut mal_id_cache))
                        });
                        if let Some(id) = resolved_mal {
                            let intervals = fetch_aniskip(id, episode, duration_secs);
                            if !intervals.is_empty() {
                                let _ = res_tx.send(WorkerResult::AniSkip { gen_id, intervals });
                                waker.wakeup();
                            }
                        }
                    }
                    WorkerTask::ExtractSubtitles {
                        gen_id,
                        media_path,
                        external_path,
                        sub_order_idx,
                        is_bitmap,
                        mpv_dir,
                    } => {
                        let cues = if is_bitmap {
                            Err("Bitmap subtitles cannot be searched".to_string())
                        } else if let Some(ext) = external_path {
                            std::fs::read_to_string(&ext)
                                .map(|s| parse_subtitles(&s))
                                .map_err(|e| format!("Failed to read subtitle file: {e}"))
                        } else {
                            extract_embedded_subs(&media_path, sub_order_idx, mpv_dir.as_deref())
                        };
                        let _ = res_tx.send(WorkerResult::SubtitlesReady { gen_id, cues });
                        waker.wakeup();
                    }
                    WorkerTask::ExportAbClip {
                        media_path,
                        start_secs,
                        end_secs,
                        out_dir,
                        mpv_dir,
                    } => {
                        let result = export_ab_clip(
                            &media_path,
                            start_secs,
                            end_secs,
                            &out_dir,
                            mpv_dir.as_deref(),
                        );
                        let _ = res_tx.send(WorkerResult::ClipExported { result });
                        waker.wakeup();
                    }
                }
            }
        });

        Self {
            tx: task_tx,
            rx: res_rx,
            handle: Some(handle),
        }
    }

    pub fn send(&self, task: WorkerTask) {
        let _ = self.tx.send(task);
    }

    pub fn try_recv(&self) -> Option<WorkerResult> {
        self.rx.try_recv().ok()
    }

    pub fn shutdown(mut self) {
        let _ = self.tx.send(WorkerTask::Shutdown);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn percent_encode_query(input: &str) -> String {
    let mut out = String::with_capacity(input.len() * 2);
    for b in input.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else if b == b' ' {
            out.push_str("%20");
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn resolve_mal_id_cached(title: &str, cache: &mut HashMap<String, Option<u64>>) -> Option<u64> {
    let key = title.trim().to_ascii_lowercase();
    if key.is_empty() {
        return None;
    }
    if let Some(cached) = cache.get(&key) {
        return *cached;
    }
    let resolved = fetch_jikan_mal_id(title);
    cache.insert(key, resolved);
    resolved
}

fn fetch_jikan_mal_id(title: &str) -> Option<u64> {
    let encoded = percent_encode_query(title.trim());
    let url = format!("https://api.jikan.moe/v4/anime?q={encoded}&limit=1");
    let agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(3)))
        .build()
        .new_agent();

    let mut resp = agent
        .get(&url)
        .header("User-Agent", "neon-plugin/0.1")
        .call()
        .ok()?;
    let body = resp.body_mut().read_to_string().ok()?;
    let parsed: serde_json::Value = serde_json::from_str(&body).ok()?;
    parsed
        .get("data")
        .and_then(|d| d.as_array())
        .and_then(|arr| arr.first())
        .and_then(|item| item.get("mal_id"))
        .and_then(|v| v.as_u64())
}

fn fetch_http_title(raw_url: &str) -> Option<String> {
    let url = raw_url.strip_prefix("ytdl://").unwrap_or(raw_url);
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return None;
    }

    let agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(5)))
        .build()
        .new_agent();

    if let Ok(resp) = agent.get(url).header("Range", "bytes=0-0").call() {
        if let Some(cd) = resp.headers().get("content-disposition") {
            if let Ok(cd_str) = cd.to_str() {
                if let Some(name) = parse_content_disposition(cd_str) {
                    return Some(name);
                }
            }
        }
    }

    title_from_url(url)
}

fn fetch_aniskip(mal_id: u64, episode: u32, duration_secs: f64) -> Vec<SkipInterval> {
    let url = format!(
        "https://api.aniskip.com/v2/skip-times/{mal_id}/{episode}?types=op&types=ed&types=recap&episodeLength={duration_secs:.0}"
    );
    let agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(3)))
        .build()
        .new_agent();

    let Ok(mut resp) = agent.get(&url).call() else {
        return Vec::new();
    };
    let Ok(body) = resp.body_mut().read_to_string() else {
        return Vec::new();
    };
    parse_aniskip_response(&body)
}

fn extract_embedded_subs(
    media_path: &str,
    sub_order_idx: usize,
    mpv_dir: Option<&Path>,
) -> Result<Vec<SubtitleCue>, String> {
    let map_arg = format!("0:s:{sub_order_idx}");
    let ffmpeg = resolve_ffmpeg(mpv_dir);
    let out = Command::new(ffmpeg)
        .args([
            "-v", "error", "-i", media_path, "-map", &map_arg, "-f", "srt", "pipe:1",
        ])
        .output()
        .map_err(|e| format!("ffmpeg unavailable: {e}"))?;

    if !out.status.success() {
        return Err("Failed to extract embedded subtitles".to_string());
    }
    let text = String::from_utf8_lossy(&out.stdout);
    Ok(parse_subtitles(&text))
}

fn resolve_ffmpeg(mpv_dir: Option<&Path>) -> PathBuf {
    let bin_name = if cfg!(target_os = "windows") {
        "ffmpeg.exe"
    } else {
        "ffmpeg"
    };
    if let Some(dir) = mpv_dir {
        let local = dir.join(bin_name);
        if local.is_file() {
            return local;
        }
    }
    PathBuf::from(bin_name)
}

fn export_ab_clip(
    media_path: &str,
    start_secs: f64,
    end_secs: f64,
    out_dir: &Path,
    mpv_dir: Option<&Path>,
) -> Result<PathBuf, String> {
    std::fs::create_dir_all(out_dir).map_err(|e| format!("Cannot create clip directory: {e}"))?;

    let src = Path::new(media_path);
    let raw_stem = src.file_stem().and_then(|s| s.to_str()).unwrap_or("clip");
    let safe_stem: String = raw_stem
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | ' ') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let ext = src
        .extension()
        .and_then(|e| e.to_str())
        .filter(|e| e.chars().all(|c| c.is_ascii_alphanumeric()))
        .unwrap_or("mkv");

    let out_name = format!(
        "{}_{:.0}-{:.0}.{}",
        safe_stem.trim(),
        start_secs.max(0.0),
        end_secs.max(0.0),
        ext
    );
    let out_path = out_dir.join(out_name);
    let ffmpeg = resolve_ffmpeg(mpv_dir);

    let status = Command::new(ffmpeg)
        .args([
            "-y",
            "-ss",
            &format!("{start_secs:.3}"),
            "-to",
            &format!("{end_secs:.3}"),
            "-i",
            media_path,
            "-map",
            "0",
            "-c",
            "copy",
            "-avoid_negative_ts",
            "make_zero",
        ])
        .arg(&out_path)
        .status()
        .map_err(|e| format!("Failed to invoke ffmpeg: {e}"))?;

    if status.success() {
        Ok(out_path)
    } else {
        Err("ffmpeg clip export failed".to_string())
    }
}
