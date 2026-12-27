mod process;

use std::collections::{HashMap, VecDeque};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Condvar, Mutex};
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
    #[cfg(test)]
    Panic {
        request: u64,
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum Scope {
    Title,
    Skip,
    Extract,
    Discovery,
}

impl WorkerTask {
    fn route(&self) -> (usize, Option<Scope>) {
        match self {
            Self::ResolveHttpTitle { .. } => (0, Some(Scope::Title)),
            Self::LookupAniSkip { .. } | Self::LookupSkipDb { .. } => (0, Some(Scope::Skip)),
            Self::ExtractSubtitles { .. } => (1, Some(Scope::Extract)),
            Self::ExportAbClip { .. } => (2, None),
            Self::Discover { .. } => (3, Some(Scope::Discovery)),
            #[cfg(test)]
            Self::Panic { .. } => (3, Some(Scope::Discovery)),
        }
    }

    fn failure(&self) -> Option<WorkerResult> {
        const ERROR: &str = "Worker task failed · Try again";
        match self {
            Self::Discover { request, .. } => Some(WorkerResult::Discovered {
                request: *request,
                result: Err(ERROR),
            }),
            Self::LookupAniSkip { gen_id, .. } => Some(WorkerResult::AniSkip {
                gen_id: *gen_id,
                result: Err(ERROR),
            }),
            Self::LookupSkipDb { gen_id, .. } => Some(WorkerResult::SkipDb {
                gen_id: *gen_id,
                result: Err(ERROR),
            }),
            Self::ExtractSubtitles { gen_id, .. } => Some(WorkerResult::SubtitlesReady {
                gen_id: *gen_id,
                cues: Err(ERROR.into()),
            }),
            Self::ExportAbClip { request, .. } => Some(WorkerResult::ClipExported {
                request: *request,
                result: Err(ERROR.into()),
            }),
            Self::ResolveHttpTitle { .. } => None,
            #[cfg(test)]
            Self::Panic { request } => Some(WorkerResult::Discovered {
                request: *request,
                result: Err(ERROR),
            }),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Stamp {
    scope: Scope,
    load: u64,
    sequence: u64,
}

#[derive(Default)]
struct Gate {
    stop: AtomicBool,
    load: AtomicU64,
    latest: [AtomicU64; 4],
    active_http: Mutex<[Option<(Stamp, ureq::Agent)>; 4]>,
}

impl Gate {
    fn live(&self, stamp: Option<Stamp>) -> bool {
        !self.stop.load(Ordering::Acquire)
            && stamp.is_none_or(|s| {
                self.load.load(Ordering::Acquire) == s.load
                    && self.latest[s.scope as usize].load(Ordering::Acquire) == s.sequence
            })
    }

    fn invalidate(&self, scope: Scope) -> u64 {
        let sequence = self.latest[scope as usize]
            .fetch_add(1, Ordering::AcqRel)
            .wrapping_add(1);
        self.cancel_obsolete_http();
        sequence
    }

    fn register_http(
        &self,
        stamp: Option<Stamp>,
        agent: ureq::Agent,
    ) -> Result<ureq::Agent, &'static str> {
        let stamp = stamp.ok_or("Network task missing scope")?;
        let mut active = self
            .active_http
            .lock()
            .map_err(|_| "Network task unavailable")?;
        if !self.live(Some(stamp)) {
            return Err("Network task cancelled");
        }
        active[stamp.scope as usize] = Some((stamp, agent.clone()));
        Ok(agent)
    }

    fn clear_http(&self, stamp: Option<Stamp>) {
        if let Some(stamp) = stamp
            && let Ok(mut active) = self.active_http.lock()
            && active[stamp.scope as usize]
                .as_ref()
                .is_some_and(|(current, _)| *current == stamp)
        {
            active[stamp.scope as usize] = None;
        }
    }

    fn cancel_obsolete_http(&self) {
        let Ok(mut active) = self.active_http.lock() else {
            return;
        };
        for slot in active.iter_mut() {
            if slot
                .as_ref()
                .is_some_and(|(stamp, _)| !self.live(Some(*stamp)))
                && let Some((_, agent)) = slot.take()
            {
                agent.shutdown();
            }
        }
    }
}

struct Queued {
    task: WorkerTask,
    stamp: Option<Stamp>,
}

#[derive(Default)]
struct Lane {
    queue: Mutex<VecDeque<Queued>>,
    ready: Condvar,
}

impl Lane {
    fn take(&self, gate: &Gate) -> Option<Queued> {
        let mut queue = self.queue.lock().ok()?;
        loop {
            if gate.stop.load(Ordering::Acquire) {
                return None;
            }
            while let Some(item) = queue.pop_front() {
                if gate.live(item.stamp) {
                    return Some(item);
                }
            }
            queue = self.ready.wait(queue).ok()?;
        }
    }
}

pub struct BackgroundWorker {
    lanes: [Arc<Lane>; 4],
    rx: Receiver<WorkerResult>,
    handles: Vec<JoinHandle<()>>,
    gate: Arc<Gate>,
    dropped: Arc<AtomicU64>,
}

impl BackgroundWorker {
    pub fn spawn(waker: MpvWakeup) -> Self {
        let (results, rx) = mpsc::sync_channel(RESULT_QUEUE_CAP);
        let gate = Arc::new(Gate::default());
        let dropped = Arc::new(AtomicU64::new(0));
        let lanes: [Arc<Lane>; 4] = std::array::from_fn(|_| Arc::new(Lane::default()));
        let handles = lanes
            .iter()
            .map(|lane| {
                spawn_lane(
                    lane.clone(),
                    results.clone(),
                    waker,
                    gate.clone(),
                    dropped.clone(),
                )
            })
            .collect();
        Self {
            lanes,
            rx,
            handles,
            gate,
            dropped,
        }
    }

    pub fn send(&self, task: WorkerTask) -> bool {
        let (index, scope) = task.route();
        let lane = &self.lanes[index];
        if let Ok(mut queue) = lane.queue.lock() {
            queue.retain(|item| {
                self.gate.live(item.stamp)
                    && !scope
                        .is_some_and(|kind| item.stamp.is_some_and(|stamp| stamp.scope == kind))
            });
            if !self.gate.stop.load(Ordering::Acquire) && queue.len() < TASK_QUEUE_CAP {
                let stamp = scope.map(|scope| Stamp {
                    scope,
                    load: self.gate.load.load(Ordering::Acquire),
                    sequence: self.gate.invalidate(scope),
                });
                queue.push_back(Queued { task, stamp });
                lane.ready.notify_one();
                return true;
            }
        }
        self.dropped.fetch_add(1, Ordering::Relaxed);
        false
    }

    pub fn advance_load(&self, generation: u64) {
        self.gate.load.store(generation, Ordering::Release);
        self.gate.cancel_obsolete_http();
        self.prune();
    }

    fn cancel(&self, scope: Scope) {
        self.gate.invalidate(scope);
        self.prune();
    }

    pub fn cancel_discovery(&self) {
        self.cancel(Scope::Discovery);
    }
    pub fn cancel_subtitle_search(&self) {
        self.cancel(Scope::Extract);
    }
    pub fn cancel_skip_lookup(&self) {
        self.cancel(Scope::Skip);
    }

    fn prune(&self) {
        for lane in &self.lanes {
            if let Ok(mut queue) = lane.queue.lock() {
                queue.retain(|item| self.gate.live(item.stamp));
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

impl BackgroundWorker {
    pub fn begin_shutdown(&self) {
        self.gate.stop.store(true, Ordering::Release);
        self.gate.cancel_obsolete_http();
        for lane in &self.lanes {
            // Lock the same mutex used by Condvar::wait before waking to avoid a lost stop notification.
            if let Ok(mut queue) = lane.queue.lock() {
                queue.clear();
            }
            lane.ready.notify_all();
        }
    }
}

impl Drop for BackgroundWorker {
    fn drop(&mut self) {
        self.begin_shutdown();
        for handle in self.handles.drain(..) {
            let _ = handle.join();
        }
    }
}

fn send_result(
    res_tx: &SyncSender<WorkerResult>,
    mut result: WorkerResult,
    cancelled: &dyn Fn() -> bool,
    dropped: &AtomicU64,
    timeout: Duration,
) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if cancelled() {
            return false;
        }
        match res_tx.try_send(result) {
            Ok(()) => return true,
            Err(TrySendError::Full(returned)) => {
                result = returned;
                if Instant::now() >= deadline {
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
    lane: Arc<Lane>,
    res_tx: SyncSender<WorkerResult>,
    waker: MpvWakeup,
    gate: Arc<Gate>,
    dropped: Arc<AtomicU64>,
) -> JoinHandle<()> {
    thread::spawn(move || {
        let mut mal_id_cache = MalCache::default();
        while let Some(Queued { task, stamp }) = lane.take(&gate) {
            let cancelled = || !gate.live(stamp);
            if cancelled() {
                continue;
            }
            let timeout = if matches!(
                &task,
                WorkerTask::ExtractSubtitles { .. } | WorkerTask::ExportAbClip { .. }
            ) {
                5
            } else {
                2
            };
            let failure = task.failure();
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                execute_task(task, &mut mal_id_cache, &cancelled, &|agent| {
                    gate.register_http(stamp, agent)
                })
            }));
            gate.clear_http(stamp);
            let result = match result {
                Ok(value) => value,
                Err(_) => {
                    eprintln!("neon: background task failed unexpectedly");
                    mal_id_cache = MalCache::default();
                    failure
                }
            };
            if let Some(result) = result
                && send_result(
                    &res_tx,
                    result,
                    &cancelled,
                    &dropped,
                    Duration::from_secs(timeout),
                )
                && !cancelled()
            {
                waker.wakeup();
            }
        }
    })
}

fn execute_task(
    task: WorkerTask,
    mal_id_cache: &mut MalCache,
    cancelled: &dyn Fn() -> bool,
    register: &dyn Fn(ureq::Agent) -> Result<ureq::Agent, &'static str>,
) -> Option<WorkerResult> {
    Some(match task {
        WorkerTask::Discover { request, job } => WorkerResult::Discovered {
            request,
            result: crate::discovery::run(job, cancelled, register),
        },
        WorkerTask::ResolveHttpTitle { gen_id, url } => WorkerResult::HttpTitle {
            gen_id,
            title: resolve_http_title(&url)?,
        },
        WorkerTask::LookupAniSkip {
            gen_id,
            mal_id,
            anime_title,
            season,
            episode,
            duration_secs,
        } => {
            let result = (|| {
                let agent = register(metadata_agent()?)?;
                let id = match mal_id {
                    Some(id) => id,
                    None => resolve_mal_id_cached(
                        anime_title.as_deref().unwrap_or_default(),
                        season,
                        mal_id_cache,
                        |title, season| {
                            let result = fetch_jikan_mal_id(&agent, title, season);
                            if cancelled() {
                                Err("Lookup cancelled")
                            } else {
                                result
                            }
                        },
                    )?
                    .ok_or("Anime title not verified")?,
                };
                if cancelled() {
                    return Err("Lookup cancelled");
                }
                fetch_aniskip(&agent, id, episode, duration_secs)
            })();
            WorkerResult::AniSkip { gen_id, result }
        }
        WorkerTask::LookupSkipDb {
            gen_id,
            title,
            duration_secs,
        } => WorkerResult::SkipDb {
            gen_id,
            result: metadata_agent()
                .and_then(register)
                .and_then(|agent| fetch_skipdb(&agent, &title, duration_secs)),
        },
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
                extract_embedded_subs(&media_path, stream_index, mpv_dir.as_deref(), cancelled)
            };
            WorkerResult::SubtitlesReady { gen_id, cues }
        }
        WorkerTask::ExportAbClip {
            request,
            media_path,
            start_secs,
            end_secs,
            out_dir,
            mpv_dir,
        } => WorkerResult::ClipExported {
            request,
            result: export_ab_clip(
                &media_path,
                start_secs,
                end_secs,
                &out_dir,
                mpv_dir.as_deref(),
                cancelled,
            ),
        },
        #[cfg(test)]
        WorkerTask::Panic { .. } => panic!("fixture worker panic"),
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
    cancelled: &dyn Fn() -> bool,
    timeout: u64,
) -> Result<Vec<SubtitleCue>, String> {
    let mut child = process::Process::spawn(
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null()),
    )
    .map_err(|e| format!("ffmpeg unavailable: {e}"))?;
    let mut stdout = child.stdout().ok_or("ffmpeg stdout unavailable")?;
    process::prepare_stdout(&stdout).map_err(|e| e.to_string())?;
    let start = Instant::now();
    let mut data = Vec::new();
    let mut buf = [0u8; 16 * 1024];
    let mut eof = false;
    loop {
        if cancelled() || start.elapsed() >= Duration::from_secs(timeout) {
            return Err("ffmpeg stopped or timed out".into());
        }
        let exited = child.exited().map_err(|e| e.to_string())?;
        let mut progress = false;
        if !eof {
            match process::read_stdout(&mut stdout, &mut buf) {
                Ok(0) => eof = true,
                Ok(n) => {
                    if n as u64 > MAX_SUBS.saturating_sub(data.len() as u64) {
                        return Err("Subtitles exceed 8 MiB".into());
                    }
                    data.extend_from_slice(&buf[..n]);
                    progress = true;
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    if exited {
                        return Err("ffmpeg exited while its output pipe remained open".into());
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error.to_string()),
            }
        }
        if exited && eof {
            let status = child.finish().map_err(|e| e.to_string())?;
            if !status.success() {
                return Err(format!("ffmpeg exited with {status}"));
            }
            return Ok(parse_subtitles(&String::from_utf8_lossy(&data)));
        }
        if !progress {
            thread::sleep(Duration::from_millis(20));
        }
    }
}

fn extract_embedded_subs(
    media_path: &str,
    stream_index: usize,
    mpv_dir: Option<&Path>,
    cancelled: &dyn Fn() -> bool,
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
        cancelled,
        45,
    )
}

fn run_ffmpeg_status(
    cmd: &mut Command,
    cancelled: &dyn Fn() -> bool,
    timeout: u64,
    error_log: &Path,
) -> Result<(), String> {
    let stderr = crate::state_io::create_private(error_log)
        .map_err(|e| format!("Cannot create clip log: {e}"))?;
    let mut child = process::Process::spawn(
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::from(stderr)),
    )
    .map_err(|e| format!("ffmpeg unavailable: {e}"))?;
    let start = Instant::now();
    loop {
        if cancelled() || start.elapsed() >= Duration::from_secs(timeout) {
            return Err("ffmpeg stopped or timed out".into());
        }
        if child.exited().map_err(|e| e.to_string())? {
            let status = child.finish().map_err(|e| e.to_string())?;
            if status.success() {
                return Ok(());
            }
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
        thread::sleep(Duration::from_millis(20));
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
    cancelled: &dyn Fn() -> bool,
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
    run_ffmpeg_status(&mut cmd, cancelled, 180, &staging.join("ffmpeg.log"))?;
    if !std::fs::symlink_metadata(&partial.0).is_ok_and(|m| m.is_file() && m.len() > 0)
        || cancelled()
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
        let error =
            export_ab_clip(src.to_str().unwrap(), 0., 1., &out, Some(&dir), &|| false).unwrap_err();
        assert!(error.contains("ffmpeg exited"));
        assert_eq!(std::fs::read_dir(out).unwrap().count(), 1);
        assert_eq!(std::fs::read_to_string(existing).unwrap(), "prior");
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn test_worker() -> BackgroundWorker {
        let (_results, rx) = mpsc::sync_channel(RESULT_QUEUE_CAP);
        BackgroundWorker {
            lanes: std::array::from_fn(|_| Arc::new(Lane::default())),
            rx,
            handles: Vec::new(),
            gate: Arc::new(Gate::default()),
            dropped: Arc::new(AtomicU64::new(0)),
        }
    }

    #[test]
    fn obsolete_http_is_interrupted_and_next_task_keeps_healthy_deadline() {
        use std::io::Write;
        use std::net::TcpListener;
        let worker = test_worker();
        let gate = worker.gate.clone();
        let agent = || {
            ureq::Agent::config_builder()
                .proxy(None)
                .timeout_global(Some(Duration::from_secs(5)))
                .build()
                .new_agent()
        };
        for stalled_body in [false, true] {
            let server = TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("http://{}/fixture", server.local_addr().unwrap());
            let (ready_tx, ready_rx) = mpsc::channel();
            let (release_tx, release_rx) = mpsc::channel();
            let server = thread::spawn(move || {
                let (mut stream, _) = server.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                let mut request = [0; 4096];
                assert!(stream.read(&mut request).unwrap() > 0);
                if stalled_body {
                    stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\nConnection: close\r\n\r\nabc").unwrap();
                }
                ready_tx.send(()).unwrap();
                let _ = release_rx.recv_timeout(Duration::from_secs(6));
            });
            let stamp = Some(Stamp {
                scope: Scope::Discovery,
                load: 0,
                sequence: gate.latest[Scope::Discovery as usize].load(Ordering::Acquire),
            });
            let current = gate.register_http(stamp, agent()).unwrap();
            let call = thread::spawn(move || {
                current
                    .get(&url)
                    .call()
                    .and_then(|mut response| response.body_mut().read_to_string())
            });
            ready_rx.recv_timeout(Duration::from_secs(2)).unwrap();
            thread::sleep(Duration::from_millis(150));
            let started = Instant::now();
            worker.cancel_discovery();
            assert!(call.join().unwrap().is_err());
            let elapsed = started.elapsed();
            release_tx.send(()).unwrap();
            server.join().unwrap();
            assert!(elapsed < Duration::from_secs(1), "cancel took {elapsed:?}");
            assert!(
                gate.register_http(stamp, agent()).is_err(),
                "stale task cannot reopen HTTP"
            );
        }

        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/fixture", server.local_addr().unwrap());
        let server = thread::spawn(move || {
            let (mut stream, _) = server.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let mut request = [0; 4096];
            assert!(stream.read(&mut request).unwrap() > 0);
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\n")
                .unwrap();
            for byte in b"good" {
                thread::sleep(Duration::from_millis(350));
                stream.write_all(&[*byte]).unwrap();
            }
        });
        let stamp = Some(Stamp {
            scope: Scope::Discovery,
            load: 0,
            sequence: gate.latest[Scope::Discovery as usize].load(Ordering::Acquire),
        });
        let fresh = gate.register_http(stamp, agent()).unwrap();
        assert_eq!(
            fresh
                .get(&url)
                .call()
                .unwrap()
                .body_mut()
                .read_to_string()
                .unwrap(),
            "good"
        );
        gate.clear_http(stamp);
        server.join().unwrap();
    }

    #[test]
    fn full_task_queue_reports_drop_instead_of_swallowing_it() {
        let worker = test_worker();
        let clip = |request| WorkerTask::ExportAbClip {
            request,
            media_path: "fixture".into(),
            start_secs: 0.,
            end_secs: 1.,
            out_dir: PathBuf::from("fixture"),
            mpv_dir: None,
        };
        for i in 0..TASK_QUEUE_CAP {
            assert!(worker.send(clip(i as u64)));
        }
        assert!(!worker.send(clip(99)));
        assert_eq!(worker.dropped(), 1);
    }

    #[test]
    fn superseded_file_work_cannot_fill_queue_or_cancel_explicit_clip_exports() {
        let worker = test_worker();
        let title = |gen_id| WorkerTask::ResolveHttpTitle {
            gen_id,
            url: "https://example.com/a".into(),
        };
        assert!(worker.send(title(1)));
        let old = worker.lanes[0].take(&worker.gate).unwrap().stamp;
        for i in 0..100 {
            assert!(worker.send(title(i)));
        }
        assert!(!worker.gate.live(old));
        assert_eq!(worker.lanes[0].queue.lock().unwrap().len(), 1);
        let clip = WorkerTask::ExportAbClip {
            request: 1,
            media_path: "fixture".into(),
            start_secs: 0.,
            end_secs: 1.,
            out_dir: PathBuf::from("fixture"),
            mpv_dir: None,
        };
        assert!(worker.send(clip));
        worker.advance_load(1);
        assert!(worker.lanes[0].queue.lock().unwrap().is_empty());
        assert_eq!(worker.lanes[2].queue.lock().unwrap().len(), 1);
        assert!(worker.send(title(100)));
        assert!(
            worker
                .gate
                .live(worker.lanes[0].take(&worker.gate).unwrap().stamp)
        );
        assert_eq!(worker.dropped(), 0);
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
            &|| stop.load(Ordering::Acquire),
            &dropped,
            Duration::from_millis(30),
        ));
        assert_eq!(dropped.load(Ordering::Relaxed), 1);
    }

    #[cfg(unix)]
    #[test]
    fn worker_drop_does_not_wait_for_grandchild_inherited_stdout() {
        use std::os::unix::fs::PermissionsExt;
        unsafe extern "C" fn noop(_: *mut std::ffi::c_void) {}
        let dir =
            std::env::temp_dir().join(format!("neon-worker-grandchild-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let media = dir.join("fixture.mkv");
        std::fs::write(&media, b"fixture").unwrap();
        let started = dir.join("started");
        let ffmpeg = dir.join("ffmpeg");
        std::fs::write(
            &ffmpeg,
            format!(
                "#!/bin/sh\nsleep 2 &\n: > '{}'\nsleep 2\n",
                started.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&ffmpeg, std::fs::Permissions::from_mode(0o700)).unwrap();
        let worker = BackgroundWorker::spawn(MpvWakeup::from_test(std::ptr::null_mut(), noop));
        assert!(worker.send(WorkerTask::ExtractSubtitles {
            gen_id: 0,
            media_path: media.to_string_lossy().into_owned(),
            external_path: None,
            external_digest: None,
            stream_index: 0,
            is_bitmap: false,
            mpv_dir: Some(dir.clone()),
        }));
        let deadline = Instant::now() + Duration::from_secs(3);
        while !started.exists() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        assert!(started.exists(), "fixture subprocess never started");
        let now = Instant::now();
        drop(worker);
        let elapsed = now.elapsed();
        std::fs::remove_dir_all(dir).unwrap();
        assert!(
            elapsed < Duration::from_secs(1),
            "worker drop took {elapsed:?} after cancellation"
        );
    }

    #[cfg(unix)]
    #[test]
    fn successful_parent_with_inherited_pipe_is_not_a_complete_subtitle_result() {
        let mut cmd = Command::new("sh");
        cmd.args([
            "-c",
            "sleep 2 & printf '1\\n00:00:01,000 --> 00:00:02,000\\nAlpha\\n'; exit 0",
        ]);
        let now = Instant::now();
        let result = run_ffmpeg(&mut cmd, &|| false, 5);
        assert!(
            result.is_err(),
            "a descendant retaining the pipe is not a verified complete output"
        );
        assert!(now.elapsed() < Duration::from_secs(1));
    }

    #[cfg(unix)]
    #[test]
    fn bounded_subtitle_reader_accepts_complete_output_and_rejects_oversize() {
        let mut cmd = Command::new("sh");
        cmd.args([
            "-c",
            "printf '1\\n00:00:01,000 --> 00:00:02,000\\nAlpha\\n'",
        ]);
        assert_eq!(run_ffmpeg(&mut cmd, &|| false, 5).unwrap()[0].text, "Alpha");
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "head -c 8388609 /dev/zero"]);
        assert_eq!(
            run_ffmpeg(&mut cmd, &|| false, 5).unwrap_err(),
            "Subtitles exceed 8 MiB"
        );
    }

    #[test]
    fn panic_reports_task_failure_without_disabling_discovery_lane() {
        unsafe extern "C" fn noop(_: *mut std::ffi::c_void) {}
        let dir = std::env::temp_dir().join(format!("neon-worker-panic-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let subtitle = dir.join("fixture.srt");
        std::fs::write(&subtitle, "1\n00:00:01,000 --> 00:00:02,000\nAlpha\n").unwrap();
        let worker = BackgroundWorker::spawn(MpvWakeup::from_test(std::ptr::null_mut(), noop));
        assert!(worker.send(WorkerTask::Panic { request: 1 }));
        let result = |worker: &BackgroundWorker| {
            let deadline = Instant::now() + Duration::from_secs(2);
            loop {
                if let Some(result) = worker.try_recv() {
                    break result;
                }
                assert!(Instant::now() < deadline, "worker never completed");
                thread::sleep(Duration::from_millis(5));
            }
        };
        assert!(matches!(
            result(&worker),
            WorkerResult::Discovered {
                request: 1,
                result: Err("Worker task failed · Try again")
            }
        ));
        assert!(worker.send(WorkerTask::Discover {
            request: 2,
            job: crate::discovery::Job::Local(subtitle)
        }));
        assert!(matches!(
            result(&worker),
            WorkerResult::Discovered {
                request: 2,
                result: Ok(crate::discovery::Answer::Subtitle(_))
            }
        ));
        drop(worker);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn obsolete_inflight_extraction_is_killed_and_new_file_can_start() {
        use std::os::unix::fs::PermissionsExt;
        unsafe extern "C" fn noop(_: *mut std::ffi::c_void) {}
        let dir =
            std::env::temp_dir().join(format!("neon-worker-generation-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        for file in ["old.mkv", "new.mkv"] {
            std::fs::write(dir.join(file), b"fixture").unwrap();
        }
        let started = dir.join("started");
        let calls = dir.join("calls");
        let ffmpeg = dir.join("ffmpeg");
        std::fs::write(&ffmpeg,format!("#!/bin/sh\ncase \"$*\" in\n *old.mkv*) echo old >> '{}'; : > '{}'; sleep 2 & sleep 2;;\n *new.mkv*) echo new >> '{}'; printf '1\\n00:00:01,000 --> 00:00:02,000\\nNew\\n';;\nesac\n",calls.display(),started.display(),calls.display())).unwrap();
        std::fs::set_permissions(&ffmpeg, std::fs::Permissions::from_mode(0o700)).unwrap();
        let worker = BackgroundWorker::spawn(MpvWakeup::from_test(std::ptr::null_mut(), noop));
        let task = |name: &str, gen_id| WorkerTask::ExtractSubtitles {
            gen_id,
            media_path: dir.join(name).to_string_lossy().into_owned(),
            external_path: None,
            external_digest: None,
            stream_index: 0,
            is_bitmap: false,
            mpv_dir: Some(dir.clone()),
        };
        assert!(worker.send(task("old.mkv", 1)));
        let deadline = Instant::now() + Duration::from_secs(3);
        while !started.exists() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        assert!(started.exists());
        worker.advance_load(1);
        let now = Instant::now();
        assert!(worker.send(task("new.mkv", 3)));
        let deadline = now + Duration::from_secs(1);
        let result = loop {
            if let Some(result) = worker.try_recv() {
                break result;
            }
            assert!(
                Instant::now() < deadline,
                "new file waited behind obsolete extraction"
            );
            thread::sleep(Duration::from_millis(5));
        };
        match result {
            WorkerResult::SubtitlesReady {
                gen_id: 3,
                cues: Ok(cues),
            } => assert_eq!(cues[0].text, "New"),
            _ => panic!("obsolete result was published"),
        }
        assert_eq!(std::fs::read_to_string(&calls).unwrap(), "old\nnew\n");
        drop(worker);
        std::fs::remove_dir_all(dir).unwrap();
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
