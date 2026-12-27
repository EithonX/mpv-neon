mod reader;
mod storage;
mod stream;
mod transport;
mod validation;

use crate::mpv_abi::MpvHandle;
use reader::{Prepared, Shared};
use std::ffi::c_void;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use std::time::{Duration, Instant};
use transport::Origin;

const STATUS: &str = "user-data/neon/disk";
fn nonce() -> Result<u128, getrandom::Error> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes)?;
    Ok(u128::from_le_bytes(bytes))
}
fn eligible(url: &str) -> bool {
    if url.len() > 4096 || url.contains(['?', '#', '@', '\\']) || url.chars().any(char::is_control)
    {
        return false;
    }
    let Ok(uri) = url.parse::<ureq::http::Uri>() else {
        return false;
    };
    matches!(uri.scheme_str(), Some("https" | "http"))
        && uri.host().is_some()
        && !uri
            .path()
            .rsplit_once('/')
            .is_some_and(|(dirs, _)| dirs.split('/').any(|s| s.len() >= 96))
        && uri.path().rsplit_once('.').is_some_and(|(_, ext)| {
            ext.eq_ignore_ascii_case("mkv") || ext.eq_ignore_ascii_case("mp4")
        })
}
fn candidate(mpv: &MpvHandle) -> Option<String> {
    let url = mpv.get_property_string("path")?;
    if !eligible(&url)
        || mpv.get_property_string("stream-open-filename").as_ref() != Some(&url)
        || [
            "http-header-fields",
            "http-proxy",
            "referrer",
            "cookies-file",
            "stream-lavf-o",
            "tls-ca-file",
            "tls-cert-file",
            "tls-key-file",
        ]
        .iter()
        .any(|name| mpv.get_property_string(name).is_some_and(|s| !s.is_empty()))
        || ["cookies", "cache-on-disk", "prefetch-playlist"]
            .iter()
            .any(|name| mpv.get_property_flag(name) == Some(true))
        || mpv.get_property_string("cache").as_deref() == Some("no")
        || ["user-agent", "cache-on-disk", "cache", "demuxer-max-bytes"]
            .iter()
            .any(|name| {
                ["set-from-commandline", "set-locally"].iter().any(|flag| {
                    mpv.get_property_flag(&format!("option-info/{name}/{flag}")) == Some(true)
                })
            })
    {
        return None;
    }
    Some(url)
}

struct Pending {
    hook: u64,
    started: Instant,
    stop: Arc<AtomicBool>,
    rx: mpsc::Receiver<Option<Prepared>>,
    agent: ureq::Agent,
    worker: std::thread::JoinHandle<()>,
}
impl Pending {
    fn start(
        hook: u64,
        origin: Origin,
        prepare: impl FnOnce(Origin, &AtomicBool) -> Option<Prepared> + Send + 'static,
    ) -> std::io::Result<Self> {
        let (tx, rx) = mpsc::sync_channel(1);
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let agent = origin.shutdown_handle();
        let worker = std::thread::Builder::new()
            .name("neon-first-range".into())
            .spawn(move || {
                let _ = tx.send(prepare(origin, &flag));
            })?;
        Ok(Self {
            hook,
            started: Instant::now(),
            stop,
            rx,
            agent,
            worker,
        })
    }
    fn cancel(&self) {
        self.stop.store(true, Ordering::Release);
        self.agent.clone().shutdown();
    }
}
pub struct Reader {
    api: stream::Registration,
    pending: Option<Pending>,
    active: Option<Arc<Shared>>,
    last: Option<Instant>,
    validator: Option<String>,
    cost_checked: Option<Instant>,
    constrained: bool,
    release_disk: bool,
    disk_released: bool,
}
impl Reader {
    pub fn install(handle: *mut c_void, enabled: bool, configured: bool) -> Option<Self> {
        if !enabled
            || !std::env::var("NEON_DISK_BUFFER").map_or(configured, |s| s == "1")
            || ["NEON_PRIVATE", "NEON_METERED", "NEON_OFFLINE"]
                .iter()
                .any(|v| std::env::var(v).as_deref() == Ok("1"))
        {
            return None;
        }
        Some(Self {
            api: stream::Registration::new(handle)?,
            pending: None,
            active: None,
            last: None,
            validator: None,
            cost_checked: None,
            constrained: false,
            release_disk: false,
            disk_released: false,
        })
    }
    pub fn loading(&self) -> bool {
        self.pending.is_some()
    }
    pub fn begin(&mut self, mpv: &MpvHandle, id: u64) {
        self.reset();
        let _ = mpv.set_property_string(STATUS, "");
        if mpv.get_property_flag("user-data/neon/retrying") != Some(true) {
            self.validator = None;
        }
        let _ = mpv.set_property_string(
            "user-data/neon/disk-identity",
            if self.validator.is_some() {
                "unverified"
            } else {
                ""
            },
        );
        let _ = mpv.set_property_string("user-data/neon/disk-mode", "bypass");
        let Some(url) = candidate(mpv) else {
            return self.api.resume(id);
        };
        let _ = mpv.set_property_string("user-data/neon/disk-mode", "checking");
        match Pending::start(id, Origin::new(url), Prepared::prepare) {
            Ok(pending) => self.pending = Some(pending),
            Err(_) => {
                let _ = mpv.set_property_string("user-data/neon/disk-mode", "fallback");
                self.api.resume(id);
            }
        }
    }
    pub fn tick(&mut self, mpv: &MpvHandle) {
        if let Some(p) = self.pending.take() {
            match p.rx.try_recv() {
                Err(mpsc::TryRecvError::Empty) if p.started.elapsed() < Duration::from_secs(5) => {
                    self.pending = Some(p);
                    return;
                }
                Ok(Some(prepared)) if mpv.get_property_string("cache").as_deref() != Some("no") => {
                    let tag = prepared.validator().map(str::to_owned);
                    let changed = self.validator.is_some() && self.validator != tag;
                    let shared = prepared.shared.clone();
                    if let Some(uri) = self.api.offer(prepared) {
                        if mpv.set_property_string("stream-open-filename", &uri) < 0 {
                            self.api.clear()
                        } else {
                            self.active = Some(shared);
                            self.validator = tag;
                            let _ = mpv.set_property_string("file-local-options/cache", "yes");
                            let _ = mpv.set_property_string(
                                "user-data/neon/disk-identity",
                                if changed { "changed" } else { "matched" },
                            );
                        }
                    }
                }
                _ => p.cancel(),
            }
            let _ = p.worker.join();
            let _ = mpv.set_property_string(
                "user-data/neon/disk-mode",
                if self.active.is_some() {
                    "active"
                } else if mpv.get_property_string("cache").as_deref() == Some("no") {
                    "bypass"
                } else {
                    "fallback"
                },
            );
            self.api.resume(p.hook);
        }
        let Some(shared) = self.active.as_ref() else {
            return;
        };
        if !self.release_disk && mpv.get_property_string("cache").as_deref() == Some("no") {
            self.release_disk = true;
        }
        if self.release_disk && !self.disk_released && shared.release_disk() {
            self.disk_released = true;
            self.last = None;
        }
        if self
            .last
            .is_some_and(|t| t.elapsed() < Duration::from_secs(1))
        {
            return;
        }
        let duration = mpv
            .get_property_f64("duration")
            .filter(|v| v.is_finite() && *v > 0.);
        let speed = mpv.get_property_f64("speed").unwrap_or(1.);
        let paused = mpv.get_property_flag("pause") == Some(true)
            && mpv.get_property_flag("paused-for-cache") != Some(true);
        if self
            .cost_checked
            .is_none_or(|t| t.elapsed() >= Duration::from_secs(10))
        {
            self.cost_checked = Some(Instant::now());
            self.constrained = std::env::var("NEON_METERED").as_deref() != Ok("0")
                && crate::connectivity::constrained();
        }
        let ahead = if self.release_disk || paused || self.constrained {
            0
        } else {
            duration.map_or(0, |duration| {
                target(
                    shared.size,
                    duration,
                    speed,
                    mpv.get_property_f64("demuxer-cache-duration").unwrap_or(0.),
                )
            })
        };
        if let Some(status) = shared.update(ahead, self.constrained) {
            let _ = mpv.set_property_string(STATUS, &status);
            self.last = Some(Instant::now());
        }
    }
    pub fn end_file(&mut self, mpv: &MpvHandle) {
        let failure = self
            .active
            .as_ref()
            .and_then(|shared| shared.failure_status());
        self.reset();
        let _ = mpv.set_property_string(STATUS, failure.as_deref().unwrap_or(""));
        if failure.is_some() {
            let _ = mpv.set_property_string("user-data/neon/disk-mode", "failed");
            mpv.show_text("Network buffer interrupted", 2500);
        }
    }
    pub fn reset(&mut self) {
        if let Some(p) = self.pending.take() {
            p.cancel();
            let _ = p.worker.join();
            drop(p.rx);
            self.api.resume(p.hook);
        }
        if let Some(s) = self.active.take() {
            s.stop_and_join()
        }
        self.api.clear();
        self.last = None;
        self.cost_checked = None;
        self.release_disk = false;
        self.disk_released = false;
    }
}
impl Drop for Reader {
    fn drop(&mut self) {
        self.reset()
    }
}
fn target(size: u64, duration: f64, speed: f64, ram_sec: f64) -> usize {
    let demand = (90. * speed.clamp(0.25, 4.) - ram_sec.max(0.)).max(0.);
    ((size as f64 / duration) * demand / storage::BLOCK as f64)
        .ceil()
        .clamp(0., 1024.) as usize
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stalled_first_and_active_ranges_join_and_release_lease_for_next_media() {
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpListener;
        let dir = storage::fixture_dir();
        let make_storage = || storage::Storage::open_at(&dir, storage::fixture_space).unwrap();
        for phase in [0, 1] {
            let server = TcpListener::bind("127.0.0.1:0").unwrap();
            let origin = Origin::new(format!(
                "http://{}/fixture.mkv",
                server.local_addr().unwrap()
            ));
            let (ready_tx, ready_rx) = mpsc::channel();
            let (release_tx, release_rx) = mpsc::channel();
            let server = std::thread::spawn(move || {
                for block in 0..=phase {
                    let (mut stream, _) = server.accept().unwrap();
                    stream
                        .set_read_timeout(Some(Duration::from_secs(2)))
                        .unwrap();
                    let mut reader = BufReader::new(&mut stream);
                    let mut found = false;
                    loop {
                        let mut line = String::new();
                        assert!(reader.read_line(&mut line).unwrap() > 0);
                        if line == "\r\n" {
                            break;
                        }
                        found |= line.eq_ignore_ascii_case(&format!(
                            "Range: bytes={}-{}\r\n",
                            block * storage::BLOCK,
                            (block + 1) * storage::BLOCK - 1
                        ));
                    }
                    assert!(found);
                    drop(reader);
                    write!(stream, "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {}-{}/{}\r\nETag: \"stable\"\r\nConnection: close\r\n\r\n", storage::BLOCK, block*storage::BLOCK, (block+1)*storage::BLOCK-1, 3*storage::BLOCK).unwrap();
                    if block != phase {
                        stream.write_all(&vec![7; storage::BLOCK]).unwrap();
                    } else {
                        stream.write_all(&[9]).unwrap();
                        ready_tx.send(()).unwrap();
                        let _ = release_rx.recv_timeout(Duration::from_secs(6));
                    }
                }
            });
            let disk = make_storage();
            let pending = Pending::start(1, origin, move |origin, flag| {
                Prepared::prepare_with_storage(origin, flag, disk)
            })
            .unwrap();
            if phase == 0 {
                ready_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                std::thread::sleep(Duration::from_millis(150));
                assert!(storage::Storage::open_at(&dir, storage::fixture_space).is_err());
                let start = Instant::now();
                pending.cancel();
                pending.worker.join().unwrap();
                assert!(pending.rx.try_recv().unwrap().is_none());
                drop(pending.rx);
                assert!(
                    start.elapsed() < Duration::from_secs(1),
                    "first range join took {:?}",
                    start.elapsed()
                );
                drop(make_storage());
            } else {
                let prepared = pending
                    .rx
                    .recv_timeout(Duration::from_secs(2))
                    .unwrap()
                    .unwrap();
                pending.worker.join().unwrap();
                let shared = prepared.start().unwrap();
                assert_eq!(shared.seek(storage::BLOCK as i64), storage::BLOCK as i64);
                ready_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                std::thread::sleep(Duration::from_millis(150));
                let start = Instant::now();
                // Keep a stream-cookie equivalent alive: the next media must still acquire the lease.
                let cookie = shared.clone();
                shared.stop_and_join();
                assert!(
                    start.elapsed() < Duration::from_secs(1),
                    "active range join took {:?}",
                    start.elapsed()
                );
                drop(make_storage());
                assert_eq!(cookie.read(&mut [0; 16]), -1);
                cookie.stop_and_join();
            }
            release_tx.send(()).unwrap();
            server.join().unwrap();
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn direct_files_only() {
        assert!(eligible("https://cdn.example/movie.MKV"));
        assert!(!eligible(&format!(
            "https://cdn.example/p/{}/movie.mkv",
            "a".repeat(100)
        )));
        assert!(eligible(&format!(
            "https://cdn.example/media/{}.mkv",
            "a".repeat(114)
        )));
        for path in [
            "https://example/movie.mp4?sig=123",
            "https://u:p@example/a.mkv",
            "file:///a.mkv",
            "https://example/list.m3u8",
            "https://example/live",
            "neonbuf://a",
        ] {
            assert!(!eligible(path))
        }
    }
    #[test]
    fn accounts_for_ram_runway_and_speed() {
        assert_eq!(target(60_000_000_000, 7200., 1., 20.), 557);
        assert_eq!(target(60_000_000_000, 7200., 1.5, 20.), 914);
        assert_eq!(target(60_000_000_000, 7200., 1., 99.), 0);
    }

    #[test]
    fn x20_signed_urls_bypass_disk_buffer_and_never_persist_history() {
        for url in [
            "https://cdn.example/show-cut-b.mkv?token=secret123",
            "https://cdn.example/show-cut-b.mp4?sig=abc&exp=999",
        ] {
            assert!(!eligible(url));
            assert!(crate::history::local_path(url).is_none());
        }
    }
}
