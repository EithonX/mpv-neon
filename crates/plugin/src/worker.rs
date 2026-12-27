use std::collections::{HashMap, VecDeque};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use neon_core::skip::{
    SkipInterval, aniskip_for_duration, parse_jikan_candidates, select_mal_candidate,
};
use neon_core::subs::search::{SubtitleCue, parse_subtitles};
use neon_core::title::title_from_url;

use crate::mpv_abi::MpvWakeup;

pub enum WorkerTask {
    Discover {
        request: u64,
        job: crate::discovery::Job,
    },
    ResolveHttpTitle {
        gen_id: u64,
        url: String,
    },
    LookupAniSkip {
        gen_id: u64,
        mal_id: Option<u64>,
        anime_title: Option<String>,
        season: Option<u32>,
        episode: u32,
        duration_secs: f64,
    },
    LookupSkipDb {
        gen_id: u64,
        title: neon_core::skip::skipdb::Title,
        duration_secs: f64,
    },
    ExtractSubtitles {
        gen_id: u64,
        media_path: String,
        external_path: Option<String>,
        external_digest: Option<[u8; 32]>,
        stream_index: usize,
        is_bitmap: bool,
        mpv_dir: Option<PathBuf>,
    },
    ExportAbClip {
        request: u64,
        media_path: String,
        start_secs: f64,
        end_secs: f64,
        out_dir: PathBuf,
        mpv_dir: Option<PathBuf>,
    },
}

pub enum WorkerResult {
    Discovered {
        request: u64,
        result: Result<crate::discovery::Answer, &'static str>,
    },
    HttpTitle {
        gen_id: u64,
        title: String,
    },
    AniSkip {
        gen_id: u64,
        result: Result<Vec<SkipInterval>, &'static str>,
    },
    SkipDb {
        gen_id: u64,
        result: Result<neon_core::skip::skipdb::Report, &'static str>,
    },
    SubtitlesReady {
        gen_id: u64,
        cues: Result<Vec<SubtitleCue>, String>,
    },
    ClipExported {
        request: u64,
        result: Result<PathBuf, String>,
    },
}

const TASK_QUEUE_CAP: usize = 16;
const RESULT_QUEUE_CAP: usize = 32;
const MAX_API_BODY: u64 = 256 * 1024;

pub struct BackgroundWorker {
    tx: Option<[SyncSender<WorkerTask>; 4]>,
    rx: Receiver<WorkerResult>,
    handles: Vec<JoinHandle<()>>,
    stop: Arc<AtomicBool>,
    dropped: Arc<AtomicU64>,
}

impl BackgroundWorker {
    pub fn spawn(waker: MpvWakeup) -> Self {
        let (results, rx) = mpsc::sync_channel(RESULT_QUEUE_CAP);
        let stop = Arc::new(AtomicBool::new(false));
        let dropped = Arc::new(AtomicU64::new(0));
        let mut handles = Vec::new();
        let tx = std::array::from_fn(|_| {
            let (sender, tasks) = mpsc::sync_channel(TASK_QUEUE_CAP);
            handles.push(spawn_lane(
                tasks,
                results.clone(),
                waker,
                stop.clone(),
                dropped.clone(),
            ));
            sender
        });
        Self {
            tx: Some(tx),
            rx,
            handles,
            stop,
            dropped,
        }
    }

    pub fn send(&self, task: WorkerTask) -> bool {
        let lane = match task {
            WorkerTask::ExtractSubtitles { .. } => 1,
            WorkerTask::ExportAbClip { .. } => 2,
            WorkerTask::Discover { .. } => 3,
            _ => 0,
        };
        let Some(tx) = self.tx.as_ref() else {
            self.dropped.fetch_add(1, Ordering::Relaxed);
            return false;
        };
        match tx[lane].try_send(task) {
            Ok(()) => true,
            Err(_) => {
                self.dropped.fetch_add(1, Ordering::Relaxed);
                false
            }
        }
    }

    pub fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    pub fn try_recv(&self) -> Option<WorkerResult> {
        self.rx.try_recv().ok()
    }
}

impl Drop for BackgroundWorker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        self.tx.take();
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

fn send_result(
    res_tx: &SyncSender<WorkerResult>,
    mut result: WorkerResult,
    stop: &AtomicBool,
    dropped: &AtomicU64,
    timeout: Duration,
) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        match res_tx.try_send(result) {
            Ok(()) => return true,
            Err(TrySendError::Full(returned)) => {
                result = returned;
                if stop.load(Ordering::Acquire) || Instant::now() >= deadline {
                    dropped.fetch_add(1, Ordering::Relaxed);
                    return false;
                }
                thread::sleep(Duration::from_millis(10));
            }
            Err(TrySendError::Disconnected(_)) => {
                dropped.fetch_add(1, Ordering::Relaxed);
                return false;
            }
        }
    }
}

fn metadata_agent() -> Result<ureq::Agent, &'static str> {
    let mut builder = ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(3)))
        .timeout_global(Some(Duration::from_secs(6)))
        .http_status_as_error(false)
        .max_redirects(0);
    if let Some(path) = std::env::var_os("NEON_METADATA_CA_BUNDLE") {
        builder = builder.tls_config(
            crate::http_tls::trust_bundle(Path::new(&path))
                .map_err(|_| "Invalid metadata CA bundle")?,
        );
    }
    Ok(builder.build().new_agent())
}

fn spawn_lane(
    task_rx: Receiver<WorkerTask>,
    res_tx: SyncSender<WorkerResult>,
    waker: MpvWakeup,
    stop: Arc<AtomicBool>,
    dropped: Arc<AtomicU64>,
) -> JoinHandle<()> {
    thread::spawn(move || {
        let mut mal_id_cache = MalCache::default();
        let agent = metadata_agent();

        while let Ok(task) = task_rx.recv() {
            if stop.load(Ordering::Acquire) {
                break;
            }
            match task {
                WorkerTask::Discover { request, job } => {
                    let result = crate::discovery::run(job);
                    send_result(
                        &res_tx,
                        WorkerResult::Discovered { request, result },
                        &stop,
                        &dropped,
                        Duration::from_secs(2),
                    );
                    wakeup_if_running(&stop, &waker);
                }
                WorkerTask::ResolveHttpTitle { gen_id, url } => {
                    if let Some(title) = resolve_http_title(&url) {
                        send_result(
                            &res_tx,
                            WorkerResult::HttpTitle { gen_id, title },
                            &stop,
                            &dropped,
                            Duration::from_secs(2),
                        );
                        wakeup_if_running(&stop, &waker);
                    }
                }
                WorkerTask::LookupAniSkip {
                    gen_id,
                    mal_id,
                    anime_title,
                    season,
                    episode,
                    duration_secs,
                } => {
                    let result = (|| {
                        let agent = agent.as_ref().map_err(|error| *error)?;
                        let id = match mal_id {
                            Some(id) => id,
                            None => resolve_mal_id_cached(
                                anime_title.as_deref().unwrap_or_default(),
                                season,
                                &mut mal_id_cache,
                                |title, season| fetch_jikan_mal_id(agent, title, season),
                            )?
                            .ok_or("Anime title not verified")?,
                        };
                        fetch_aniskip(agent, id, episode, duration_secs)
                    })();
                    send_result(
                        &res_tx,
                        WorkerResult::AniSkip { gen_id, result },
                        &stop,
                        &dropped,
                        Duration::from_secs(2),
                    );
                    wakeup_if_running(&stop, &waker);
                }
                WorkerTask::LookupSkipDb {
                    gen_id,
                    title,
                    duration_secs,
                } => {
                    let result = agent
                        .as_ref()
                        .map_err(|error| *error)
                        .and_then(|agent| fetch_skipdb(agent, &title, duration_secs));
                    send_result(
                        &res_tx,
                        WorkerResult::SkipDb { gen_id, result },
                        &stop,
                        &dropped,
                        Duration::from_secs(2),
                    );
                    wakeup_if_running(&stop, &waker);
                }
                WorkerTask::ExtractSubtitles {
                    gen_id,
                    media_path,
                    external_path,
                    external_digest,
                    stream_index,
                    is_bitmap,
                    mpv_dir,
                } => {
                    let cues = if is_bitmap {
                        Err("Bitmap subtitles cannot be searched".to_string())
                    } else if let Some(ext) = external_path {
                        read_external(&ext, external_digest)
                    } else {
                        extract_embedded_subs(&media_path, stream_index, mpv_dir.as_deref(), &stop)
                    };
                    send_result(
                        &res_tx,
                        WorkerResult::SubtitlesReady { gen_id, cues },
                        &stop,
                        &dropped,
                        Duration::from_secs(5),
                    );
                    wakeup_if_running(&stop, &waker);
                }
                WorkerTask::ExportAbClip {
                    request,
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
                    send_result(
                        &res_tx,
                        WorkerResult::ClipExported { request, result },
                        &stop,
                        &dropped,
                        Duration::from_secs(5),
                    );
                    wakeup_if_running(&stop, &waker);
                }
            }
        }
    })
}

pub(crate) fn percent_encode_query(input: &str) -> String {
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

const MAL_CACHE_CAP: usize = 128;
const MAL_NEGATIVE_TTL: Duration = Duration::from_secs(600);

#[derive(Default)]
struct MalCache {
    entries: HashMap<String, (Option<u64>, Instant)>,
    order: VecDeque<String>,
}

impl MalCache {
    fn get(&mut self, key: &str, now: Instant) -> Option<Option<u64>> {
        let (value, inserted) = *self.entries.get(key)?;
        if value.is_none() && now.duration_since(inserted) >= MAL_NEGATIVE_TTL {
            self.entries.remove(key);
            self.order.retain(|k| k != key);
            return None;
        }
        Some(value)
    }

    fn insert(&mut self, key: String, value: Option<u64>, now: Instant) {
        if self.entries.insert(key.clone(), (value, now)).is_none() {
            self.order.push_back(key);
        }
        while self.entries.len() > MAL_CACHE_CAP {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            self.entries.remove(&oldest);
        }
    }
}

fn resolve_mal_id_cached(
    title: &str,
    season: Option<u32>,
    cache: &mut MalCache,
    lookup: impl FnOnce(&str, Option<u32>) -> Result<Option<u64>, &'static str>,
) -> Result<Option<u64>, &'static str> {
    let normalized = title.trim().to_ascii_lowercase();
    if normalized.is_empty() {
        return Ok(None);
    }
    let key = format!("{}:{normalized}", season.unwrap_or(1));
    if let Some(cached) = cache.get(&key, Instant::now()) {
        return Ok(cached);
    }
    let resolved = lookup(title, season)?;
    cache.insert(key, resolved, Instant::now());
    Ok(resolved)
}

fn fetch_jikan_mal_id(
    agent: &ureq::Agent,
    title: &str,
    season: Option<u32>,
) -> Result<Option<u64>, &'static str> {
    let encoded = percent_encode_query(title.trim());
    let url = format!("https://api.jikan.moe/v4/anime?q={encoded}&limit=10");

    let mut resp = agent
        .get(&url)
        .header("User-Agent", "neon-plugin/0.1")
        .call()
        .map_err(|_| "Anime index unavailable")?;
    if resp.status() == 429 {
        return Err("Anime index rate limited; try again");
    }
    if !resp.status().is_success() {
        return Err("Anime index unavailable");
    }
    let body = read_bounded_body(resp.body_mut().as_reader(), MAX_API_BODY)
        .ok_or("Anime index returned invalid data")?;
    Ok(select_mal_candidate(
        title,
        season,
        &parse_jikan_candidates(&body)?,
    ))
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
) -> Result<Vec<SkipInterval>, &'static str> {
    let url = aniskip_url(mal_id, episode, duration_secs);
    let mut resp = agent.get(&url).call().map_err(|_| "AniSkip unavailable")?;
    let found = match resp.status().as_u16() {
        200 => true,
        404 => false,
        429 => return Err("AniSkip rate limited; try again"),
        _ => return Err("AniSkip unavailable"),
    };
    let body = read_bounded_body(resp.body_mut().as_reader(), MAX_API_BODY)
        .ok_or("AniSkip returned invalid data")?;
    aniskip_for_duration(&body, Some(duration_secs), Some(found))
}

fn aniskip_url(mal_id: u64, episode: u32, duration_secs: f64) -> String {
    let mut url = format!(
        "https://api.aniskip.com/v2/skip-times/{mal_id}/{episode}?types[]=op&types[]=ed&types[]=recap"
    );
    if duration_secs.is_finite() && duration_secs > 0.0 {
        url.push_str(&format!("&episodeLength={duration_secs:.0}"));
    }
    url
}

fn skipdb_url(title: &neon_core::skip::skipdb::Title, duration_secs: f64) -> String {
    let mut url = format!(
        "https://api.skipdb.tv/api/segments?imdb_id={}&duration={duration_secs:.3}&adjust=none",
        title.imdb()
    );
    if let Some((season, episode)) = title.episode() {
        url.push_str(&format!("&season={season}&episode={episode}"));
    }
    url
}

fn fetch_skipdb(
    agent: &ureq::Agent,
    title: &neon_core::skip::skipdb::Title,
    duration_secs: f64,
) -> Result<neon_core::skip::skipdb::Report, &'static str> {
    read_skipdb_response(
        agent,
        &skipdb_url(title, duration_secs),
        title,
        duration_secs,
    )
}

fn read_skipdb_response(
    agent: &ureq::Agent,
    url: &str,
    title: &neon_core::skip::skipdb::Title,
    duration_secs: f64,
) -> Result<neon_core::skip::skipdb::Report, &'static str> {
    let mut response = agent.get(url).call().map_err(|error| match error {
        ureq::Error::Timeout(_) => "SkipDB lookup timed out",
        ureq::Error::Tls(_) | ureq::Error::Rustls(_) => "SkipDB secure connection failed",
        _ => "SkipDB unavailable",
    })?;
    match response.status().as_u16() {
        200 => (),
        403 => return Err("SkipDB access denied"),
        429 => return Err("SkipDB rate limited; try again"),
        _ => return Err("SkipDB unavailable"),
    }
    let body = read_bounded_body(response.body_mut().as_reader(), MAX_API_BODY)
        .ok_or("SkipDB returned invalid data")?;
    neon_core::skip::skipdb::parse(&body, title, duration_secs)
}

const MAX_SUBS: u64 = 8 * 1024 * 1024;

fn read_external_bytes(path: &str) -> Result<Vec<u8>, String> {
    if path.contains("://") {
        return Err("Remote subtitle tracks cannot be searched".into());
    }
    let local = Path::new(path).canonicalize().map_err(|e| e.to_string())?;
    let file = crate::state_io::open_read(&local).map_err(|e| e.to_string())?;
    if file.metadata().map_err(|e| e.to_string())?.len() > MAX_SUBS {
        return Err("Expected a subtitle file of at most 8 MiB".into());
    }
    read_sub_bytes(file)
}

pub(crate) fn external_subtitle_digest(path: &str) -> Option<[u8; 32]> {
    use sha2::{Digest, Sha256};
    Some(Sha256::digest(read_external_bytes(path).ok()?).into())
}

fn read_external(path: &str, expected: Option<[u8; 32]>) -> Result<Vec<SubtitleCue>, String> {
    use sha2::{Digest, Sha256};
    let bytes = read_external_bytes(path)?;
    let digest: [u8; 32] = Sha256::digest(&bytes).into();
    if expected != Some(digest) {
        return Err("Subtitle file changed · Search again".into());
    }
    Ok(parse_subtitles(&String::from_utf8_lossy(&bytes)))
}

fn read_sub_bytes(reader: impl Read) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    reader
        .take(MAX_SUBS + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > MAX_SUBS {
        return Err("Subtitles exceed 8 MiB".into());
    }
    Ok(bytes)
}

fn read_subs(reader: impl Read) -> Result<Vec<SubtitleCue>, String> {
    Ok(parse_subtitles(&String::from_utf8_lossy(&read_sub_bytes(
        reader,
    )?)))
}

#[test]
fn edited_external_subtitle_cannot_reuse_binary_identity_or_stale_cues() {
    let dir = std::env::temp_dir().join(format!("neon-search-edited-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let subtitle = dir.join("same.srt");
    let path = subtitle.to_str().unwrap();
    let initial = "1\n00:00:01,000 --> 00:00:02,000\nAlpha\n";
    let changed = "1\n00:00:01,000 --> 00:00:02,000\nBravo\n";
    assert_eq!(initial.len(), changed.len());
    std::fs::write(&subtitle, initial).unwrap();
    let old = external_subtitle_digest(path);
    assert_eq!(read_external(path, old).unwrap()[0].text, "Alpha");
    std::fs::write(&subtitle, changed).unwrap();
    let now = external_subtitle_digest(path);
    assert_ne!(old, now);
    assert!(read_external(path, old).is_err());
    assert_eq!(read_external(path, now).unwrap()[0].text, "Bravo");
    std::fs::remove_dir_all(&dir).unwrap();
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
    if media_path.contains("://") {
        return Err("Embedded subtitle search requires a local file".into());
    }
    let media = Path::new(media_path)
        .canonicalize()
        .ok()
        .filter(|path| path.is_file())
        .ok_or("Embedded subtitle search requires a local file")?;
    let map_arg = format!("0:{stream_index}");
    let ffmpeg = resolve_ffmpeg(mpv_dir);
    run_ffmpeg(
        Command::new(ffmpeg)
            .args([
                "-nostdin",
                "-v",
                "error",
                "-protocol_whitelist",
                "file,pipe",
                "-i",
            ])
            .arg(media)
            .args(["-map", &map_arg, "-f", "srt", "pipe:1"]),
        stop,
        45,
    )
}

fn run_ffmpeg_status(
    cmd: &mut Command,
    stop: &AtomicBool,
    timeout: u64,
    error_log: &Path,
) -> Result<(), String> {
    let stderr = crate::state_io::create_private(error_log)
        .map_err(|e| format!("Cannot create clip log: {e}"))?;
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::from(stderr))
        .spawn()
        .map_err(|e| format!("ffmpeg unavailable: {e}"))?;
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(status)) => {
                let detail = crate::state_io::read_text(error_log, 64 * 1024)
                    .ok()
                    .and_then(|text| {
                        text.lines()
                            .find(|line| !line.trim().is_empty())
                            .map(|line| {
                                line.chars()
                                    .filter(|c| !c.is_control())
                                    .take(180)
                                    .collect::<String>()
                            })
                    });
                return Err(detail.map_or_else(
                    || format!("ffmpeg exited with {status}"),
                    |detail| format!("ffmpeg exited with {status}: {detail}"),
                ));
            }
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

fn publish_clip_no_clobber(src: &Path, dest: &Path) -> std::io::Result<()> {
    crate::state_io::move_regular_vacant(src, dest)
}

fn clip_stamp(seconds: f64) -> String {
    format!("{seconds:.3}")
        .trim_end_matches('0')
        .trim_end_matches('.')
        .to_string()
}

fn export_ab_clip(
    media_path: &str,
    start_secs: f64,
    end_secs: f64,
    out_dir: &Path,
    mpv_dir: Option<&Path>,
    stop: &AtomicBool,
) -> Result<PathBuf, String> {
    if media_path.contains("://") || !Path::new(media_path).is_file() {
        return Err("A-B clip export requires a local file".into());
    }
    if !start_secs.is_finite()
        || !end_secs.is_finite()
        || start_secs < 0.0
        || end_secs <= start_secs
    {
        return Err("Invalid loop points".into());
    }
    std::fs::create_dir_all(out_dir).map_err(|e| format!("Cannot create clip directory: {e}"))?;

    let src = std::path::absolute(media_path).map_err(|e| format!("Invalid media path: {e}"))?;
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
    let mut stem = String::new();
    for ch in safe_stem.trim().chars() {
        if stem.len() + ch.len_utf8() > 160 {
            break;
        }
        stem.push(ch);
    }
    let stem = if stem.trim().is_empty() {
        "clip"
    } else {
        stem.trim()
    };
    let base_name = format!(
        "{}_{}-{}",
        stem,
        clip_stamp(start_secs),
        clip_stamp(end_secs)
    );
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let serial = NEXT.fetch_add(1, Ordering::Relaxed);
    let staging = out_dir.join(format!(".neon-clip-{}-{serial}", std::process::id()));
    #[cfg(unix)]
    let created = {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new().mode(0o700).create(&staging)
    };
    #[cfg(not(unix))]
    let created = std::fs::create_dir(&staging);
    created.map_err(|e| format!("Cannot stage clip: {e}"))?;
    struct PartialClip(PathBuf);
    impl Drop for PartialClip {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
            if let Some(parent) = self.0.parent() {
                let _ = std::fs::remove_file(parent.join("ffmpeg.log"));
                let _ = std::fs::remove_dir(parent);
            }
        }
    }
    let partial = PartialClip(staging.join("clip.mkv"));
    let ffmpeg = resolve_ffmpeg(mpv_dir);

    let mut cmd = Command::new(ffmpeg);
    cmd.args([
        "-n",
        "-nostdin",
        "-hide_banner",
        "-loglevel",
        "error",
        "-protocol_whitelist",
        "file,pipe",
        "-ss",
        &format!("{start_secs:.3}"),
        "-i",
    ])
    .arg(&src)
    .args([
        "-t",
        &format!("{:.3}", end_secs - start_secs),
        "-map",
        "0:v?",
        "-map",
        "0:a?",
        "-map",
        "0:s?",
        "-map",
        "0:t?",
        "-map_chapters",
        "-1",
        "-c",
        "copy",
        "-avoid_negative_ts",
        "make_zero",
    ])
    .arg(&partial.0);
    run_ffmpeg_status(&mut cmd, stop, 180, &staging.join("ffmpeg.log"))?;
    if !std::fs::symlink_metadata(&partial.0).is_ok_and(|m| m.is_file() && m.len() > 0)
        || stop.load(Ordering::Relaxed)
    {
        return Err("Clip export incomplete".into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&partial.0, std::fs::Permissions::from_mode(0o600))
            .map_err(|e| format!("Cannot protect exported clip: {e}"))?;
    }
    for index in 1..=1000 {
        let name = if index == 1 {
            format!("{base_name}.mkv")
        } else {
            format!("{base_name}_{index}.mkv")
        };
        let dest = out_dir.join(name);
        match publish_clip_no_clobber(&partial.0, &dest) {
            Ok(()) => return Ok(dest),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("Could not publish clip: {e}")),
        }
    }
    Err("No free clip filename".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn publish_clip_no_clobber_preserves_existing_and_moves_to_free_dest() {
        let dir =
            std::env::temp_dir().join(format!("neon-export-noclobber-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir(&dir).unwrap();
        let src = dir.join("staged.mkv");
        let existing = dir.join("clip_0-1.mkv");
        let next = dir.join("clip_0-1_2.mkv");
        std::fs::write(&src, "new").unwrap();
        std::fs::write(&existing, "prior").unwrap();
        let err = publish_clip_no_clobber(&src, &existing).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read_to_string(&existing).unwrap(), "prior");
        assert_eq!(std::fs::read_to_string(&src).unwrap(), "new");
        publish_clip_no_clobber(&src, &next).unwrap();
        assert_eq!(std::fs::read_to_string(&next).unwrap(), "new");
        assert_eq!(std::fs::read_to_string(&existing).unwrap(), "prior");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn clip_names_keep_requested_subsecond_boundaries() {
        assert_eq!(clip_stamp(0.), "0");
        assert_eq!(clip_stamp(1.05), "1.05");
        assert_eq!(clip_stamp(12.345), "12.345");
        assert_eq!(clip_stamp(2.), "2");
    }

    #[cfg(unix)]
    #[test]
    fn failed_encoder_cleans_staging_and_preserves_prior_clip() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("neon-export-failure-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let tool = dir.join("ffmpeg");
        std::fs::write(
            &tool,
            "#!/bin/sh\nfor arg do :; done\nprintf partial > \"$arg\"\nexit 1\n",
        )
        .unwrap();
        std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o700)).unwrap();
        let src = dir.join("video.mkv");
        std::fs::write(&src, "input").unwrap();
        let out = dir.join("out");
        std::fs::create_dir(&out).unwrap();
        let existing = out.join("video_0-1.mkv");
        std::fs::write(&existing, "prior").unwrap();
        let error = export_ab_clip(
            src.to_str().unwrap(),
            0.,
            1.,
            &out,
            Some(&dir),
            &AtomicBool::new(false),
        )
        .unwrap_err();
        assert!(error.contains("ffmpeg exited"));
        assert_eq!(std::fs::read_dir(out).unwrap().count(), 1);
        assert_eq!(std::fs::read_to_string(existing).unwrap(), "prior");
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn test_worker() -> (BackgroundWorker, Vec<Receiver<WorkerTask>>) {
        let (_results, rx) = mpsc::sync_channel(RESULT_QUEUE_CAP);
        let mut receivers = Vec::new();
        let tx = std::array::from_fn(|_| {
            let (sender, tasks) = mpsc::sync_channel(TASK_QUEUE_CAP);
            receivers.push(tasks);
            sender
        });
        (
            BackgroundWorker {
                tx: Some(tx),
                rx,
                handles: Vec::new(),
                stop: Arc::new(AtomicBool::new(false)),
                dropped: Arc::new(AtomicU64::new(0)),
            },
            receivers,
        )
    }

    #[test]
    fn full_task_queue_reports_drop_instead_of_swallowing_it() {
        let (worker, _receivers) = test_worker();
        for i in 0..TASK_QUEUE_CAP {
            assert!(worker.send(WorkerTask::ResolveHttpTitle {
                gen_id: i as u64,
                url: "https://example.com/a".to_string(),
            }));
        }
        assert!(!worker.send(WorkerTask::ResolveHttpTitle {
            gen_id: 99,
            url: "https://example.com/b".to_string(),
        }));
        assert_eq!(worker.dropped(), 1);
    }

    #[test]
    fn mal_cache_is_bounded_and_negative_entries_expire() {
        let mut cache = MalCache::default();
        let t0 = Instant::now();
        cache.insert("1:missing".to_string(), None, t0);
        assert_eq!(
            cache.get("1:missing", t0 + Duration::from_secs(599)),
            Some(None)
        );
        assert_eq!(cache.get("1:missing", t0 + MAL_NEGATIVE_TTL), None);
        cache.insert("1:found".to_string(), Some(42), t0);
        assert_eq!(
            cache.get("1:found", t0 + Duration::from_secs(86_400)),
            Some(Some(42))
        );
        for i in 0..(MAL_CACHE_CAP + 10) {
            cache.insert(format!("1:show {i}"), Some(i as u64), t0);
        }
        assert!(cache.entries.len() <= MAL_CACHE_CAP);
    }

    #[test]
    fn transient_lookup_errors_are_not_cached_as_missing_titles() {
        let mut cache = MalCache::default();
        assert_eq!(
            resolve_mal_id_cached("Show", None, &mut cache, |_, _| Err(
                "Anime index unavailable"
            )),
            Err("Anime index unavailable")
        );
        assert!(cache.entries.is_empty());
        assert_eq!(
            resolve_mal_id_cached("Show", None, &mut cache, |_, _| Ok(Some(123))),
            Ok(Some(123))
        );
        assert_eq!(
            resolve_mal_id_cached("Show", None, &mut cache, |_, _| panic!(
                "known title was not cached"
            )),
            Ok(Some(123))
        );
        assert_eq!(
            resolve_mal_id_cached("Not found", None, &mut cache, |_, _| Ok(None)),
            Ok(None)
        );
        assert_eq!(
            resolve_mal_id_cached("Not found", None, &mut cache, |_, _| panic!(
                "confirmed absence was not cached"
            )),
            Ok(None)
        );
    }

    #[test]
    fn skipdb_uses_explicit_identity_duration_and_never_requests_shifted_times() {
        let movie = neon_core::skip::skipdb::Title::new("tt0816692", None).unwrap();
        assert_eq!(
            skipdb_url(&movie, 10140.5),
            "https://api.skipdb.tv/api/segments?imdb_id=tt0816692&duration=10140.500&adjust=none"
        );
        let episode = neon_core::skip::skipdb::Title::new("tt0903747", Some((1, 2))).unwrap();
        assert_eq!(
            skipdb_url(&episode, 2820.),
            "https://api.skipdb.tv/api/segments?imdb_id=tt0903747&duration=2820.000&adjust=none&season=1&episode=2"
        );
    }

    #[test]
    fn real_http_skipdb_response_distinguishes_empty_malformed_and_service_errors() {
        use std::io::Write;
        use std::net::TcpListener;
        let title = neon_core::skip::skipdb::Title::new("tt0903747", Some((1, 1))).unwrap();
        let empty = r#"{"imdb_id":"tt0903747","season":1,"episode":1,"segments":{"intro":null,"recap":null,"outro":null,"preview":null}}"#;
        for (code, body, expected) in [
            (200, empty, None),
            (
                200,
                "<html>Error</html>",
                Some("SkipDB returned invalid data"),
            ),
            (403, "{}", Some("SkipDB access denied")),
            (429, "{}", Some("SkipDB rate limited; try again")),
            (503, "{}", Some("SkipDB unavailable")),
        ] {
            let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
            let address = listener.local_addr().unwrap();
            listener.set_nonblocking(true).unwrap();
            let server = thread::spawn(move || {
                let deadline = Instant::now() + Duration::from_secs(3);
                let mut connection = loop {
                    match listener.accept() {
                        Ok((connection, _)) => break connection,
                        Err(e)
                            if e.kind() == std::io::ErrorKind::WouldBlock
                                && Instant::now() < deadline =>
                        {
                            thread::sleep(Duration::from_millis(10))
                        }
                        Err(e) => panic!("test HTTP listener: {e}"),
                    }
                };
                connection
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                let mut request = [0; 4096];
                let received = connection.read(&mut request).unwrap();
                assert!(
                    std::str::from_utf8(&request[..received])
                        .unwrap()
                        .starts_with("GET /segments ")
                );
                write!(
                    connection,
                    "HTTP/1.1 {code} Test\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            });
            let agent = ureq::Agent::config_builder()
                .proxy(None)
                .http_status_as_error(false)
                .timeout_global(Some(Duration::from_secs(2)))
                .build()
                .new_agent();
            let result =
                read_skipdb_response(&agent, &format!("http://{address}/segments"), &title, 2820.);
            server.join().unwrap();
            if let Some(error) = expected {
                assert_eq!(result.unwrap_err(), error);
            } else {
                let report = result.unwrap();
                assert!(report.markers.is_empty());
                assert_eq!(report.unreported, 4);
            }
        }
    }

    #[test]
    fn aniskip_url_uses_v2_types_and_omits_unknown_length() {
        assert_eq!(
            aniskip_url(52991, 5, 1440.4),
            "https://api.aniskip.com/v2/skip-times/52991/5?types[]=op&types[]=ed&types[]=recap&episodeLength=1440"
        );
        assert_eq!(
            aniskip_url(52991, 5, 0.0),
            "https://api.aniskip.com/v2/skip-times/52991/5?types[]=op&types[]=ed&types[]=recap"
        );
    }

    #[test]
    fn full_result_queue_counts_the_drop_after_timeout() {
        let (res_tx, _res_rx) = mpsc::sync_channel(1);
        res_tx
            .try_send(WorkerResult::ClipExported {
                request: 1,
                result: Ok(PathBuf::from("a.mkv")),
            })
            .unwrap();
        let stop = AtomicBool::new(false);
        let dropped = AtomicU64::new(0);
        assert!(!send_result(
            &res_tx,
            WorkerResult::ClipExported {
                request: 2,
                result: Ok(PathBuf::from("b.mkv")),
            },
            &stop,
            &dropped,
            Duration::from_millis(30),
        ));
        assert_eq!(dropped.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn drop_joins_lanes_and_prevents_wakeup_after_unload() {
        struct WakeupProbe {
            unloaded: AtomicBool,
            after_unload: AtomicU64,
        }

        unsafe extern "C" fn probe_wakeup(raw: *mut std::ffi::c_void) {
            // SAFETY: raw points to WakeupProbe which outlives the BackgroundWorker.
            let probe = unsafe { &*(raw.cast::<WakeupProbe>()) };
            if probe.unloaded.load(Ordering::Acquire) {
                probe.after_unload.fetch_add(1, Ordering::Relaxed);
            }
        }

        let probe = Box::new(WakeupProbe {
            unloaded: AtomicBool::new(false),
            after_unload: AtomicU64::new(0),
        });
        let waker = MpvWakeup::from_test((&raw const *probe).cast_mut().cast(), probe_wakeup);
        let worker = BackgroundWorker::spawn(waker);
        for i in 0..TASK_QUEUE_CAP {
            let _ = worker.send(WorkerTask::ResolveHttpTitle {
                gen_id: i as u64,
                url: "https://example.com/clip.mkv".to_string(),
            });
        }
        drop(worker);
        probe.unloaded.store(true, Ordering::Release);
        thread::sleep(Duration::from_millis(20));
        assert_eq!(probe.after_unload.load(Ordering::Relaxed), 0);
    }
}
