use super::storage::{BLOCK, Storage};
use super::transport::Origin;
use super::validation::Failure;
use std::sync::{
    Arc, Condvar, Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};

struct State {
    disk: Option<Storage>,
    tags: Vec<Option<u64>>,
    pos: u64,
    ahead: usize,
    hot: Option<(u64, Vec<u8>)>,
    failed: bool,
    reason: Option<&'static str>,
    retrying: bool,
    slow: bool,
    hits: u64,
    received: u64,
    sampled: Instant,
    rate: Option<f64>,
}
impl State {
    fn current(&self) -> u64 {
        self.pos / BLOCK as u64
    }
    fn slot(&self, index: u64) -> usize {
        (index % self.tags.len() as u64) as usize
    }
    fn cached(&self, index: u64) -> bool {
        self.hot.as_ref().is_some_and(|(i, _)| *i == index)
            || self.tags[self.slot(index)] == Some(index)
    }
    fn retire_disk(&mut self) {
        self.disk = None;
        self.tags.fill(None);
    }
    fn store(&mut self, block: u64, part: &[u8]) -> bool {
        let slot = self.slot(block);
        self.tags[slot] = None;
        let Some(disk) = self.disk.as_mut() else {
            return false;
        };
        let start = Instant::now();
        if disk.put(block, part).is_err() {
            self.retire_disk();
            return false;
        }
        if start.elapsed() > Duration::from_millis(150) {
            self.slow = true;
        }
        self.tags[slot] = Some(block);
        true
    }
    fn next(&self, size: u64) -> Option<u64> {
        let start = self.current();
        let count = if self.disk.is_none() {
            0
        } else if self.slow {
            self.ahead.min(2)
        } else {
            self.ahead
        };
        let end = (start + count as u64 + 1).min(size.div_ceil(BLOCK as u64));
        (start..end).find(|&i| !self.cached(i))
    }
}

pub struct Shared {
    state: Mutex<State>,
    ready: Condvar,
    stop: AtomicBool,
    pub size: u64,
}
pub struct Prepared {
    pub shared: Arc<Shared>,
    origin: Origin,
}

impl Prepared {
    pub fn prepare(url: String, stop: &AtomicBool) -> Option<Self> {
        let mut disk = Storage::open().ok()?;
        let mut origin = Origin::new(url);
        let first = origin.read(0, 1, stop).ok()?;
        let size = origin.size();
        if size <= BLOCK as u64 || stop.load(Ordering::Acquire) {
            return None;
        }
        let mut tags = vec![None; disk.slots];
        disk.put(0, &first).ok()?;
        tags[0] = Some(0);
        let state = State {
            disk: Some(disk),
            tags,
            pos: 0,
            ahead: 0,
            hot: None,
            failed: false,
            reason: None,
            retrying: false,
            slow: false,
            hits: 0,
            received: 0,
            sampled: Instant::now(),
            rate: None,
        };
        let shared = Arc::new(Shared {
            state: Mutex::new(state),
            ready: Condvar::new(),
            stop: AtomicBool::new(false),
            size,
        });
        Some(Self { shared, origin })
    }
    pub fn validator(&self) -> Option<&str> {
        self.origin.validator()
    }
    pub fn start(self) -> Option<Arc<Shared>> {
        let shared = self.shared.clone();
        std::thread::Builder::new()
            .name("neon-range".into())
            .spawn(move || {
                self.shared.pump(self.origin);
                self.shared.ready.notify_all();
            })
            .ok()?;
        Some(shared)
    }
}

impl Shared {
    pub fn cancel(&self) {
        self.stop.store(true, Ordering::Release);
        self.ready.notify_all();
    }
    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Acquire)
    }
    fn pump(&self, mut origin: Origin) {
        while !self.stopped() {
            let (index, blocks) = {
                let Ok(s) = self.state.lock() else { break };
                let Some(index) = s.next(self.size) else {
                    let _idle = self.ready.wait_timeout(s, Duration::from_millis(250));
                    continue;
                };
                let remaining = (s.current() + s.ahead as u64 + 1).saturating_sub(index);
                let blocks = if index == s.current() || s.slow {
                    1
                } else {
                    (index..index + remaining.min(4))
                        .take_while(|i| !s.cached(*i))
                        .count()
                        .max(1)
                };
                (index, blocks)
            };
            let mut blocks = blocks;
            let mut result = origin.read(index, blocks, &self.stop);
            for delay in [300, 1200, 3000] {
                let wait = match result {
                    Err(Failure::Transport) => Duration::from_millis(delay),
                    Err(Failure::Busy(seconds)) => {
                        Duration::from_secs(seconds).max(Duration::from_millis(delay))
                    }
                    _ => break,
                };
                let Ok(mut state) = self.state.lock() else {
                    return;
                };
                state.retrying = true;
                let Ok((mut state, _)) = self.ready.wait_timeout_while(state, wait, |s| {
                    !self.stopped() && s.next(self.size) == Some(index)
                }) else {
                    return;
                };
                state.retrying = false;
                if self.stopped() || state.next(self.size) != Some(index) {
                    break;
                }
                drop(state);
                blocks = 1;
                result = origin.read(index, blocks, &self.stop);
            }
            if self.stopped() {
                break;
            }
            let Ok(mut s) = self.state.lock() else { break };
            // An invalid range or changed validator invalidates the whole stream,
            // including blocks cached before a seek replaced the request.
            if matches!(result, Err(Failure::Invalid)) {
                s.failed = true;
                s.reason = Some("identity");
                s.hot = None;
                s.retire_disk();
                self.ready.notify_all();
                break;
            }
            if s.next(self.size) != Some(index) {
                continue;
            }
            let data = match result {
                Ok(data) => data,
                Err(failure) => {
                    s.failed = true;
                    s.reason = Some(match failure {
                        Failure::Invalid => "identity",
                        Failure::Gone => "gone",
                        Failure::Denied => "denied",
                        Failure::Limited | Failure::Busy(_) => "limited",
                        Failure::Transport | Failure::Stopped => "transport",
                    });
                    self.ready.notify_all();
                    break;
                }
            };
            s.received = s.received.saturating_add(data.len() as u64);
            for (relative, part) in data.chunks(BLOCK).enumerate() {
                let block = index + relative as u64;
                if self.stopped() {
                    return;
                }
                if !s.store(block, part) {
                    break;
                }
            }
            if index == s.current() && blocks == 1 {
                s.hot = Some((index, data))
            }
            self.ready.notify_all();
        }
    }
    pub fn seek(&self, offset: i64) -> i64 {
        if offset < 0 || offset as u64 > self.size || self.stopped() {
            return -1;
        }
        let Ok(mut s) = self.state.lock() else {
            return -1;
        };
        if s.reason == Some("identity") {
            return -1;
        }
        s.pos = offset as u64;
        self.ready.notify_all();
        offset
    }
    pub fn read(&self, out: &mut [u8]) -> i64 {
        let Ok(mut s) = self.state.lock() else {
            return -1;
        };
        loop {
            if self.stopped() || s.reason == Some("identity") {
                return -1;
            }
            if s.pos == self.size || out.is_empty() {
                return 0;
            }
            let index = s.current();
            if s.cached(index) {
                if s.hot.as_ref().is_none_or(|(i, _)| *i != index) {
                    let len = (self.size - index * BLOCK as u64).min(BLOCK as u64) as usize;
                    let mut data = s.hot.take().map_or_else(Vec::new, |(_, d)| d);
                    data.resize(len, 0);
                    let start = Instant::now();
                    if s.disk
                        .as_mut()
                        .is_none_or(|disk| disk.get(index, &mut data).is_err())
                    {
                        s.retire_disk();
                        self.ready.notify_all();
                        continue;
                    }
                    if start.elapsed() > Duration::from_millis(150) {
                        s.slow = true;
                    }
                    s.hot = Some((index, data));
                    s.hits += 1;
                }
                let offset = (s.pos % BLOCK as u64) as usize;
                let Some((_, data)) = &s.hot else { return -1 };
                let n = out.len().min(data.len() - offset);
                out[..n].copy_from_slice(&data[offset..offset + n]);
                s.pos += n as u64;
                if s.current() != index {
                    self.ready.notify_all()
                }
                return n as i64;
            }
            if s.failed {
                return -1;
            }
            self.ready.notify_all();
            let Ok((next, _)) = self.ready.wait_timeout(s, Duration::from_millis(100)) else {
                return -1;
            };
            s = next;
        }
    }
    pub fn failure_status(&self) -> Option<String> {
        let state = self.state.lock().ok()?;
        if !state.failed {
            return None;
        }
        Some(
            serde_json::json!({
                "ahead": 0, "limit": state.tags.len(), "hits": state.hits,
                "ram_only": state.disk.is_none(), "failed": true, "reason": state.reason
            })
            .to_string(),
        )
    }

    pub fn update(&self, target: usize, constrained: bool) -> Option<String> {
        let mut s = self.state.try_lock().ok()?;
        let ahead = target.min(s.tags.len() * 4 / 5);
        if s.ahead != ahead {
            s.ahead = ahead;
            self.ready.notify_all()
        }
        let count = (s.current() + 1..s.current() + s.tags.len() as u64)
            .take_while(|i| s.cached(*i))
            .count();
        let end = ((s.current() + 1 + count as u64) * BLOCK as u64).min(self.size);
        let start = ((s.current() + 1) * BLOCK as u64).min(self.size);
        let elapsed = s.sampled.elapsed().as_secs_f64();
        if elapsed >= 0.75 {
            s.rate = Some(s.received as f64 / elapsed);
            s.sampled = Instant::now();
            s.received = 0;
        }
        Some(
            serde_json::json!({
                "ahead":end-start, "limit":s.tags.len(), "hits":s.hits,
                "metered":constrained,"ram_only":s.disk.is_none(), "slow":s.slow, "failed":s.failed, "reason":s.reason, "retrying":s.retrying, "rate":s.rate
            })
            .to_string(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proven_identity_change_blocks_even_cached_data() {
        let state = State {
            disk: None,
            tags: vec![None; 4],
            pos: 0,
            ahead: 0,
            hot: Some((0, vec![7; BLOCK])),
            failed: true,
            reason: Some("identity"),
            retrying: false,
            slow: false,
            hits: 0,
            received: 0,
            sampled: Instant::now(),
            rate: None,
        };
        let shared = Shared {
            state: Mutex::new(state),
            ready: Condvar::new(),
            stop: AtomicBool::new(false),
            size: 3 * BLOCK as u64,
        };
        let mut out = [0; 8];
        assert_eq!(shared.read(&mut out), -1);
        assert_eq!(shared.seek(0), -1);
        shared.cancel();
        let status: serde_json::Value =
            serde_json::from_str(&shared.failure_status().unwrap()).unwrap();
        assert_eq!(status["failed"], true);
        assert_eq!(status["reason"], "identity");
    }

    #[test]
    fn changed_origin_is_fatal_even_if_seek_replaces_inflight_demand() {
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpListener;
        use std::sync::mpsc;
        let server = TcpListener::bind("127.0.0.1:0").expect("test origin must bind");
        let url = format!("http://{}/fixture.mkv", server.local_addr().unwrap());
        let (received_tx, received_rx) = mpsc::sync_channel(1);
        let (respond_tx, respond_rx) = mpsc::sync_channel(1);
        let origin_thread = std::thread::spawn(move || {
            for block in 0..2 {
                let (mut stream, _) = server.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                let mut headers = Vec::new();
                let mut reader = BufReader::new(&mut stream);
                loop {
                    let mut line = String::new();
                    assert!(reader.read_line(&mut line).unwrap() > 0);
                    if line == "\r\n" {
                        break;
                    }
                    headers.push(line.to_ascii_lowercase());
                }
                drop(reader);
                let pos = block * BLOCK;
                assert!(
                    headers
                        .iter()
                        .any(|line| line == &format!("range: bytes={pos}-{}\r\n", pos + BLOCK - 1))
                );
                if block == 1 {
                    received_tx.send(()).unwrap();
                    respond_rx.recv_timeout(Duration::from_secs(3)).unwrap();
                }
                write!(stream, "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {pos}-{}/{}\r\nContent-Length: {BLOCK}\r\nETag: \"{}\"\r\nConnection: close\r\n\r\n",
                    pos+BLOCK-1,3*BLOCK, if block == 0 { "first" } else { "changed" }).unwrap();
                let _ = stream.write_all(&vec![7; BLOCK]);
            }
        });
        let stop = AtomicBool::new(false);
        let mut origin = Origin::new(url);
        let first = origin.read(0, 1, &stop).unwrap();
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                disk: None,
                tags: vec![None; 4],
                pos: BLOCK as u64,
                ahead: 0,
                hot: Some((0, first)),
                failed: false,
                reason: None,
                retrying: false,
                slow: false,
                hits: 0,
                received: 0,
                sampled: Instant::now(),
                rate: None,
            }),
            ready: Condvar::new(),
            stop: AtomicBool::new(false),
            size: 3 * BLOCK as u64,
        });
        let pump = shared.clone();
        let worker = std::thread::spawn(move || pump.pump(origin));
        received_rx.recv_timeout(Duration::from_secs(3)).unwrap();
        assert_eq!(shared.seek(0), 0);
        respond_tx.send(()).unwrap();
        origin_thread.join().unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline && !shared.state.lock().unwrap().failed {
            std::thread::sleep(Duration::from_millis(5));
        }
        let (failed, reason, quarantined) = {
            let s = shared.state.lock().unwrap();
            (s.failed, s.reason, s.hot.is_none())
        };
        shared.cancel();
        worker.join().unwrap();
        assert!(failed, "stale range response hid changed identity");
        assert_eq!(reason, Some("identity"));
        assert!(quarantined);
    }

    #[test]
    fn failed_write_discards_slots_and_continues_from_hot_block() {
        let mut s = State {
            disk: Some(Storage::read_only_fixture()),
            tags: vec![Some(0), Some(1), Some(2), None],
            pos: 0,
            ahead: 3,
            hot: Some((0, vec![7; BLOCK])),
            failed: false,
            reason: None,
            retrying: false,
            slow: false,
            hits: 0,
            received: 0,
            sampled: Instant::now(),
            rate: None,
        };
        let size = 60_000_000_000;
        assert_eq!(s.next(size), Some(3));
        assert!(!s.store(3, &[42; 128]));
        assert!(s.disk.is_none());
        assert!(!s.failed);
        assert_eq!(s.next(size), None);
        s.pos = BLOCK as u64;
        assert_eq!(s.next(size), Some(1));
        s.pos = 40 << 30;
        assert_eq!(s.next(size), Some(40960));
        s.hot = Some((40960, vec![9; BLOCK]));
        assert_eq!(s.next(size), None);
    }

    #[test]
    fn x26_x27_x29_tiny_cancel_and_seek_demand_priority() {
        let tiny = Arc::new(Shared {
            state: Mutex::new(State {
                disk: None,
                tags: vec![None; 4],
                pos: 10,
                ahead: 2,
                hot: None,
                failed: false,
                reason: None,
                retrying: false,
                slow: false,
                hits: 0,
                received: 0,
                sampled: Instant::now(),
                rate: None,
            }),
            ready: Condvar::new(),
            stop: AtomicBool::new(false),
            size: 10,
        });
        let mut buf = [0u8; 8];
        assert_eq!(tiny.read(&mut buf), 0);

        let blocked = Arc::new(Shared {
            state: Mutex::new(State {
                disk: Some(Storage::read_only_fixture()),
                tags: vec![Some(5), Some(6), None, None],
                pos: 0,
                ahead: 3,
                hot: None,
                failed: false,
                reason: None,
                retrying: false,
                slow: false,
                hits: 0,
                received: 0,
                sampled: Instant::now(),
                rate: None,
            }),
            ready: Condvar::new(),
            stop: AtomicBool::new(false),
            size: 10 * BLOCK as u64,
        });
        assert_eq!(blocked.seek((2 * BLOCK) as i64), (2 * BLOCK) as i64);
        assert_eq!(blocked.seek((3 * BLOCK) as i64), (3 * BLOCK) as i64);
        assert_eq!(blocked.state.lock().unwrap().next(blocked.size), Some(3));

        let reader_ref = blocked.clone();
        let waiter = std::thread::spawn(move || {
            let mut out = [0u8; 16];
            reader_ref.read(&mut out)
        });
        std::thread::sleep(Duration::from_millis(20));
        blocked.cancel();
        assert_eq!(waiter.join().unwrap(), -1);
    }

    #[test]
    fn x32_slow_disk_caps_prefetch_to_single_demand_block() {
        let s = State {
            disk: Some(Storage::read_only_fixture()),
            tags: vec![None; 8],
            pos: 0,
            ahead: 6,
            hot: Some((0, vec![0; 1])),
            failed: false,
            reason: None,
            retrying: false,
            slow: true,
            hits: 0,
            received: 0,
            sampled: Instant::now(),
            rate: None,
        };
        assert_eq!(s.next(8 * BLOCK as u64), Some(1));
        assert_eq!(s.next(2 * BLOCK as u64), Some(1));
        let mut s_full = s;
        s_full.tags[1] = Some(1);
        s_full.tags[2] = Some(2);
        assert_eq!(s_full.next(8 * BLOCK as u64), None);
    }
}
