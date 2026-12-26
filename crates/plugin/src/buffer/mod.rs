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
}
pub struct Reader {
    api: stream::Registration,
    pending: Option<Pending>,
    active: Option<Arc<Shared>>,
    last: Option<Instant>,
    validator: Option<String>,
    cost_checked: Option<Instant>,
    constrained: bool,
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
        let (tx, rx) = mpsc::sync_channel(1);
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        if std::thread::Builder::new()
            .name("neon-first-range".into())
            .spawn(move || {
                let _ = tx.send(Prepared::prepare(url, &flag));
            })
            .is_err()
        {
            let _ = mpv.set_property_string("user-data/neon/disk-mode", "fallback");
            return self.api.resume(id);
        }
        self.pending = Some(Pending {
            hook: id,
            started: Instant::now(),
            stop,
            rx,
        });
    }
    pub fn tick(&mut self, mpv: &MpvHandle) {
        if let Some(p) = self.pending.take() {
            match p.rx.try_recv() {
                Err(mpsc::TryRecvError::Empty) if p.started.elapsed() < Duration::from_secs(5) => {
                    self.pending = Some(p);
                    return;
                }
                Ok(Some(prepared)) => {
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
                _ => p.stop.store(true, Ordering::Release),
            }
            let _ = mpv.set_property_string(
                "user-data/neon/disk-mode",
                if self.active.is_some() {
                    "active"
                } else {
                    "fallback"
                },
            );
            self.api.resume(p.hook);
        }
        if self
            .last
            .is_some_and(|t| t.elapsed() < Duration::from_secs(1))
        {
            return;
        }
        let Some(shared) = self.active.as_ref() else {
            return;
        };
        let Some(duration) = mpv
            .get_property_f64("duration")
            .filter(|v| v.is_finite() && *v > 0.)
        else {
            return;
        };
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
        let ahead = if paused || self.constrained {
            0
        } else {
            target(
                shared.size,
                duration,
                speed,
                mpv.get_property_f64("demuxer-cache-duration").unwrap_or(0.),
            )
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
            p.stop.store(true, Ordering::Release);
            self.api.resume(p.hook);
        }
        if let Some(s) = self.active.take() {
            s.cancel()
        }
        self.api.clear();
        self.last = None;
        self.cost_checked = None;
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
