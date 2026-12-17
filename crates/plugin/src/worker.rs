use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use neon_core::skip::{SkipInterval, parse_aniskip_response};
use neon_core::subs::search::{SubtitleCue, parse_subtitles};
use neon_core::title::title_from_url;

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
        stream_index: usize,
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

const TASK_QUEUE_CAP: usize = 16;
const RESULT_QUEUE_CAP: usize = 32;
const MAX_API_BODY: u64 = 256 * 1024;

pub struct BackgroundWorker {
    tx: [SyncSender<WorkerTask>; 3],
    rx: Receiver<WorkerResult>,
    handles: Vec<JoinHandle<()>>,
    stop: Arc<AtomicBool>,
}

impl BackgroundWorker {
    pub fn spawn(waker: MpvWakeup) -> Self {
        let (results, rx) = mpsc::sync_channel(RESULT_QUEUE_CAP);
        let stop = Arc::new(AtomicBool::new(false));
        let mut handles = Vec::new();
        let tx = std::array::from_fn(|_| {
            let (sender, tasks) = mpsc::sync_channel(TASK_QUEUE_CAP);
            handles.push(spawn_lane(tasks, results.clone(), waker, stop.clone()));
            sender
        });
        Self {
            tx,
            rx,
            handles,
            stop,
        }
    }

    pub fn send(&self, task: WorkerTask) {
        let lane = match task {
            WorkerTask::ExtractSubtitles { .. } => 1,
            WorkerTask::ExportAbClip { .. } => 2,
            _ => 0,
        };
        let _ = self.tx[lane].try_send(task);
    }

    pub fn try_recv(&self) -> Option<WorkerResult> {
        self.rx.try_recv().ok()
    }
}

impl Drop for BackgroundWorker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        for tx in &self.tx {
            let _ = tx.try_send(WorkerTask::Shutdown);
        }
        for handle in self.handles.drain(..) {
            let _ = handle.join();
        }
    }
}

fn wakeup_if_running(stop: &AtomicBool, waker: &MpvWakeup) {
    if !stop.load(Ordering::Acquire) {
        waker.wakeup();
    }
}

fn spawn_lane(
    task_rx: Receiver<WorkerTask>,
    res_tx: SyncSender<WorkerResult>,
    waker: MpvWakeup,
    stop: Arc<AtomicBool>,
) -> JoinHandle<()> {
    thread::spawn(move || {
        let mut mal_id_cache: HashMap<String, Option<u64>> = HashMap::new();
        let agent = ureq::Agent::config_builder()
            .timeout_connect(Some(Duration::from_secs(2)))
            .timeout_global(Some(Duration::from_secs(3)))
            .build()
            .new_agent();

        while let Ok(task) = task_rx.recv() {
            if stop.load(Ordering::Acquire) {
                break;
            }
            match task {
                WorkerTask::Shutdown => break,
                WorkerTask::ResolveHttpTitle { gen_id, url } => {
                    if let Some(title) = resolve_http_title(&url) {
                        let _ = res_tx.try_send(WorkerResult::HttpTitle { gen_id, title });
                        wakeup_if_running(&stop, &waker);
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
                            .and_then(|t| resolve_mal_id_cached(&agent, t, &mut mal_id_cache))
                    });
                    if let Some(id) = resolved_mal {
                        let intervals = fetch_aniskip(&agent, id, episode, duration_secs);
                        if !intervals.is_empty() {
                            let _ = res_tx.try_send(WorkerResult::AniSkip { gen_id, intervals });
                            wakeup_if_running(&stop, &waker);
                        }
                    }
                }
                WorkerTask::ExtractSubtitles {
                    gen_id,
                    media_path,
                    external_path,
                    stream_index,
                    is_bitmap,
                    mpv_dir,
                } => {
                    let cues = if is_bitmap {
                        Err("Bitmap subtitles cannot be searched".to_string())
                    } else if let Some(ext) = external_path {
                        read_external(&ext)
                    } else {
                        extract_embedded_subs(&media_path, stream_index, mpv_dir.as_deref(), &stop)
                    };
                    let _ = res_tx.try_send(WorkerResult::SubtitlesReady { gen_id, cues });
                    wakeup_if_running(&stop, &waker);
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
                        &stop,
                    );
                    let _ = res_tx.try_send(WorkerResult::ClipExported { result });
                    wakeup_if_running(&stop, &waker);
                }
            }
        }
    })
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

fn resolve_mal_id_cached(
    agent: &ureq::Agent,
    title: &str,
    cache: &mut HashMap<String, Option<u64>>,
) -> Option<u64> {
    let key = title.trim().to_ascii_lowercase();
    if key.is_empty() {
        return None;
    }
    if let Some(cached) = cache.get(&key) {
        return *cached;
    }
    let resolved = fetch_jikan_mal_id(agent, title);
    cache.insert(key, resolved);
    resolved
}

fn fetch_jikan_mal_id(agent: &ureq::Agent, title: &str) -> Option<u64> {
    let encoded = percent_encode_query(title.trim());
    let url = format!("https://api.jikan.moe/v4/anime?q={encoded}&limit=1");

    let mut resp = agent
        .get(&url)
        .header("User-Agent", "neon-plugin/0.1")
        .call()
        .ok()?;
    let body = read_bounded_body(resp.body_mut().as_reader(), MAX_API_BODY)?;
    let parsed: serde_json::Value = serde_json::from_str(&body).ok()?;
    parsed
        .get("data")
        .and_then(|d| d.as_array())
        .and_then(|arr| arr.first())
        .and_then(|item| item.get("mal_id"))
        .and_then(|v| v.as_u64())
}

fn read_bounded_body(reader: impl Read, max_bytes: u64) -> Option<String> {
    let mut buf = Vec::new();
    reader.take(max_bytes + 1).read_to_end(&mut buf).ok()?;
    if buf.len() as u64 > max_bytes {
        return None;
    }
    String::from_utf8(buf).ok()
}

fn resolve_http_title(raw_url: &str) -> Option<String> {
    let url = raw_url.strip_prefix("ytdl://").unwrap_or(raw_url);
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return None;
    }
    title_from_url(url)
}

fn fetch_aniskip(
    agent: &ureq::Agent,
    mal_id: u64,
    episode: u32,
    duration_secs: f64,
) -> Vec<SkipInterval> {
    let url = format!(
        "https://api.aniskip.com/v2/skip-times/{mal_id}/{episode}?types=op&types=ed&types=recap&episodeLength={duration_secs:.0}"
    );

    let Ok(mut resp) = agent.get(&url).call() else {
        return Vec::new();
    };
    let Some(body) = read_bounded_body(resp.body_mut().as_reader(), MAX_API_BODY) else {
        return Vec::new();
    };
    let mut intervals = parse_aniskip_response(&body);
    intervals.retain(|i| {
        duration_secs.is_finite() && duration_secs > 0.0 && i.end_secs <= duration_secs
    });
    intervals
}

const MAX_SUBS: u64 = 8 * 1024 * 1024;

fn read_external(path: &str) -> Result<Vec<SubtitleCue>, String> {
    if path.starts_with("http://") || path.starts_with("https://") {
        return Err("Remote subtitle tracks cannot be searched".into());
    }
    let meta = std::fs::metadata(path).map_err(|e| e.to_string())?;
    if !meta.is_file() || meta.len() > MAX_SUBS {
        return Err("Expected a subtitle file of at most 8 MiB".into());
    }
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    read_subs(file)
}

fn read_subs(reader: impl Read) -> Result<Vec<SubtitleCue>, String> {
    let mut bytes = Vec::new();
    reader
        .take(MAX_SUBS + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > MAX_SUBS {
        return Err("Subtitles exceed 8 MiB".into());
    }
    Ok(parse_subtitles(&String::from_utf8_lossy(&bytes)))
}

fn run_ffmpeg(
    cmd: &mut Command,
    stop: &AtomicBool,
    timeout: u64,
) -> Result<Vec<SubtitleCue>, String> {
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("ffmpeg unavailable: {e}"))?;
    let stdout = child.stdout.take().expect("piped stdout");
    let reader = thread::spawn(move || read_subs(stdout));
    let start = Instant::now();
    let result = loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => break Ok(()),
            Ok(Some(status)) => break Err(format!("ffmpeg exited with {status}")),
            Err(e) => break Err(e.to_string()),
            Ok(None) => {}
        }
        if stop.load(Ordering::Relaxed) || start.elapsed().as_secs() >= timeout {
            break Err("ffmpeg stopped or timed out".into());
        }
        thread::sleep(Duration::from_millis(50));
    };
    if result.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    let cues = reader.join().map_err(|_| "Subtitle reader failed")?;
    result?;
    cues
}

fn extract_embedded_subs(
    media_path: &str,
    stream_index: usize,
    mpv_dir: Option<&Path>,
    stop: &AtomicBool,
) -> Result<Vec<SubtitleCue>, String> {
    let clean = media_path.strip_prefix("ytdl://").unwrap_or(media_path);
    if clean.starts_with("http://") || clean.starts_with("https://") {
        return Err("Embedded subtitle search requires a local file".into());
    }
    let map_arg = format!("0:{stream_index}");
    let ffmpeg = resolve_ffmpeg(mpv_dir);
    run_ffmpeg(
        Command::new(ffmpeg).args([
            "-v", "error", "-i", media_path, "-map", &map_arg, "-f", "srt", "pipe:1",
        ]),
        stop,
        45,
    )
}

fn run_ffmpeg_status(cmd: &mut Command, stop: &AtomicBool, timeout: u64) -> Result<(), String> {
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("ffmpeg unavailable: {e}"))?;
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(status)) => return Err(format!("ffmpeg exited with {status}")),
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(e.to_string());
            }
            Ok(None) => {}
        }
        if stop.load(Ordering::Relaxed) || start.elapsed().as_secs() >= timeout {
            let _ = child.kill();
            let _ = child.wait();
            return Err("ffmpeg stopped or timed out".into());
        }
        thread::sleep(Duration::from_millis(50));
    }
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
    stop: &AtomicBool,
) -> Result<PathBuf, String> {
    let clean = media_path.strip_prefix("ytdl://").unwrap_or(media_path);
    if clean.starts_with("http://")
        || clean.starts_with("https://")
        || media_path.starts_with("ytdl://")
    {
        return Err("A-B clip export requires a local file".into());
    }
    std::fs::create_dir_all(out_dir).map_err(|e| format!("Cannot create clip directory: {e}"))?;

    let src = Path::new(media_path);
    let raw_stem = src.file_stem().and_then(|s| s.to_str()).unwrap_or("clip");
    let safe_stem: String = raw_stem
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') {
                '_'
            } else {
                c
            }
        })
        .collect();
    let ext = src
        .extension()
        .and_then(|e| e.to_str())
        .filter(|e| e.chars().all(|c| c.is_ascii_alphanumeric()))
        .unwrap_or("mkv");

    let stem = safe_stem.trim();
    let stem = if stem.is_empty() { "clip" } else { stem };
    let base_name = format!(
        "{}_{:.0}-{:.0}",
        stem,
        start_secs.max(0.0),
        end_secs.max(0.0)
    );
    let mut out_path = out_dir.join(format!("{base_name}.{ext}"));
    let mut suffix = 2u32;
    while out_path.exists() {
        out_path = out_dir.join(format!("{base_name}_{suffix}.{ext}"));
        suffix += 1;
    }
    let ffmpeg = resolve_ffmpeg(mpv_dir);

    let mut cmd = Command::new(ffmpeg);
    cmd.args([
        "-n",
        "-ss",
        &format!("{start_secs:.3}"),
        "-to",
        &format!("{end_secs:.3}"),
        "-i",
        media_path,
        "-map",
        "0:v?",
        "-map",
        "0:a?",
        "-map",
        "0:s?",
        "-c",
        "copy",
        "-avoid_negative_ts",
        "make_zero",
    ])
    .arg(&out_path);
    run_ffmpeg_status(&mut cmd, stop, 180)?;
    Ok(out_path)
}
