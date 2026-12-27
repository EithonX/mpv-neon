use super::storage::{BLOCK, Storage};
use super::transport::Origin;
use super::validation::{Failure, MAX_RETRY_SECS};
use std::sync::{
    Arc, Condvar, Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};

const SLOW_DISK_IO: Duration = Duration::from_millis(150);
const FAST_DISK_IO: Duration = Duration::from_millis(20);
const FAST_DISK_SAMPLES: u8 = 8;

#[derive(Default)]
struct DiskPressure {
    reduced: bool,
    fast_samples: u8,
}

impl DiskPressure {
    fn observe(&mut self, bytes: usize, elapsed: Duration) {
        if elapsed > SLOW_DISK_IO {
            self.reduced = true;
            self.fast_samples = 0;
        } else if self.reduced {
            if elapsed > FAST_DISK_IO {
                self.fast_samples = 0;
            } else if bytes >= BLOCK / 2 {
                self.fast_samples += 1;
                if self.fast_samples >= FAST_DISK_SAMPLES {
                    self.reduced = false;
                    self.fast_samples = 0;
                }
            }
        }
    }
}

struct State {
    disk: Option<Storage>,
    tags: Vec<Option<u64>>,
    pos: u64,
    ahead: usize,
    hot: Option<(u64, Vec<u8>)>,
    failed: bool,
    reason: Option<&'static str>,
    prefetch_failure: Option<Failure>,
    prefetch_reduced: bool,
    retry_at: Option<Instant>,
    retrying: bool,
    pressure: DiskPressure,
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
        self.pressure = DiskPressure::default();
    }
    fn store(&mut self, block: u64, part: &[u8]) -> bool {
        let started = Instant::now();
        self.store_measured(block, part, || started.elapsed())
    }
    fn store_measured(
        &mut self,
        block: u64,
        part: &[u8],
        elapsed: impl FnOnce() -> Duration,
    ) -> bool {
        let slot = self.slot(block);
        self.tags[slot] = None;
        let Some(disk) = self.disk.as_mut() else {
            return false;
        };
        if disk.put(block, part).is_err() {
            self.retire_disk();
            return false;
        }
        self.pressure.observe(part.len(), elapsed());
        self.tags[slot] = Some(block);
        true
    }
    fn load(&mut self, block: u64, data: &mut [u8]) -> bool {
        let started = Instant::now();
        self.load_measured(block, data, || started.elapsed())
    }
    fn load_measured(
        &mut self,
        block: u64,
        data: &mut [u8],
        elapsed: impl FnOnce() -> Duration,
    ) -> bool {
        if self
            .disk
            .as_mut()
            .is_none_or(|disk| disk.get(block, data).is_err())
        {
            self.retire_disk();
            return false;
        }
        self.pressure.observe(data.len(), elapsed());
        true
    }
    fn request_blocks(&self, index: u64) -> usize {
        if index == self.current() || self.pressure.reduced || self.prefetch_reduced {
            return 1;
        }
        let remaining = (self.current() + self.ahead as u64 + 1).saturating_sub(index);
        (index..index + remaining.min(4))
            .take_while(|i| !self.cached(*i))
            .count()
            .max(1)
    }
    fn next(&self, size: u64) -> Option<u64> {
        let start = self.current();
        let count = if self.disk.is_none() || self.prefetch_failure.is_some() {
            0
        } else if self.pressure.reduced || self.prefetch_reduced {
            self.ahead.min(2)
        } else {
            self.ahead
        };
        let end = (start + count as u64 + 1).min(size.div_ceil(BLOCK as u64));
        (start..end).find(|&i| !self.cached(i))
    }
    fn note_retry_after(&mut self, failure: Failure) {
        if let Failure::Busy(seconds) = failure {
            let at = Instant::now() + Duration::from_secs(seconds);
            self.retry_at = Some(self.retry_at.map_or(at, |old| old.max(at)));
        }
    }
    fn fail(&mut self, failure: Failure) {
        self.failed = true;
        self.reason = Some(failure.reason());
        if failure == Failure::Invalid {
            self.hot = None;
            self.retire_disk();
        }
    }
}

pub struct Shared {
    state: Mutex<State>,
    ready: Condvar,
    stop: AtomicBool,
    agent: Option<ureq::Agent>,
    worker: Mutex<Option<std::thread::JoinHandle<()>>>,
    pub size: u64,
}
pub struct Prepared {
    pub shared: Arc<Shared>,
    origin: Origin,
}

impl Prepared {
    pub fn prepare(origin: Origin, stop: &AtomicBool) -> Option<Self> {
        Self::prepare_with_storage(origin, stop, Storage::open().ok()?)
    }
    pub(super) fn prepare_with_storage(
        mut origin: Origin,
        stop: &AtomicBool,
        mut disk: Storage,
    ) -> Option<Self> {
        let first = origin.read(0, 1, stop).ok()?;
        let size = origin.size();
        if size <= BLOCK as u64 || stop.load(Ordering::Acquire) {
            return None;
        }
        let mut tags = vec![None; disk.slots];
        let started = Instant::now();
        disk.put(0, &first).ok()?;
        let mut pressure = DiskPressure::default();
        pressure.observe(first.len(), started.elapsed());
        tags[0] = Some(0);
        let state = State {
            disk: Some(disk),
            tags,
            pos: 0,
            ahead: 0,
            hot: None,
            failed: false,
            reason: None,
            prefetch_failure: None,
            prefetch_reduced: false,
            retry_at: None,
            retrying: false,
            pressure,
            hits: 0,
            received: 0,
            sampled: Instant::now(),
            rate: None,
        };
        let shared = Arc::new(Shared {
            state: Mutex::new(state),
            ready: Condvar::new(),
            stop: AtomicBool::new(false),
            agent: Some(origin.shutdown_handle()),
            worker: Mutex::new(None),
            size,
        });
        Some(Self { shared, origin })
    }
    pub fn validator(&self) -> Option<&str> {
        self.origin.validator()
    }
    pub fn start(self) -> Option<Arc<Shared>> {
        let shared = self.shared.clone();
        {
            let mut worker = shared.worker.lock().ok()?;
            if shared.stopped() {
                return None;
            }
            *worker = Some(
                std::thread::Builder::new()
                    .name("neon-range".into())
                    .spawn(move || {
                        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            self.shared.pump(self.origin)
                        }));
                        if result.is_err()
                            && let Ok(mut state) = self.shared.state.lock()
                        {
                            state.fail(Failure::Transport);
                        }
                        self.shared.ready.notify_all();
                    })
                    .ok()?,
            );
        }
        Some(shared)
    }
}

impl Shared {
    pub fn cancel(&self) {
        if !self.stop.swap(true, Ordering::AcqRel)
            && let Some(agent) = &self.agent
        {
            agent.clone().shutdown();
        }
        self.ready.notify_all();
    }
    pub fn stop_and_join(&self) {
        self.cancel();
        let mut worker = self
            .worker
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(handle) = worker.take() {
            let _ = handle.join();
        }
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.retire_disk();
        state.hot = None;
    }
    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Acquire)
    }
    fn pump(&self, mut origin: Origin) {
        while !self.stopped() {
            let (index, blocks, speculative) = {
                let Ok(mut s) = self.state.lock() else { break };
                let Some(index) = s.next(self.size) else {
                    let _idle = self.ready.wait_timeout(s, Duration::from_millis(250));
                    continue;
                };
                if let Some(failure) = s.prefetch_failure.filter(|f| f.blocks_origin()) {
                    s.fail(failure);
                    self.ready.notify_all();
                    break;
                }
                if let Some(wait) = s
                    .retry_at
                    .and_then(|at| at.checked_duration_since(Instant::now()))
                {
                    s.retrying = true;
                    let Ok((mut s, _)) = self.ready.wait_timeout(s, wait) else {
                        return;
                    };
                    s.retrying = false;
                    continue;
                }
                s.retry_at = None;
                let speculative = index != s.current();
                let blocks = s.request_blocks(index);
                (index, blocks, speculative)
            };
            let mut result = origin.read(index, blocks, &self.stop);
            let mut retry_recorded = false;
            if !speculative {
                let mut wait_budget = Duration::from_secs(MAX_RETRY_SECS);
                for delay in [300, 1200, 3000] {
                    let Err(failure @ (Failure::Transport | Failure::Busy(_))) = result else {
                        break;
                    };
                    let Ok(mut state) = self.state.lock() else {
                        return;
                    };
                    state.note_retry_after(failure);
                    retry_recorded = true;
                    if self.stopped() || state.current() != index {
                        break;
                    }
                    let wait = state
                        .retry_at
                        .and_then(|at| at.checked_duration_since(Instant::now()))
                        .unwrap_or_default()
                        .max(Duration::from_millis(delay));
                    if wait > wait_budget {
                        result = Err(Failure::Limited);
                        break;
                    }
                    wait_budget = wait_budget.saturating_sub(wait);
                    state.retrying = true;
                    let Ok((mut state, _)) = self.ready.wait_timeout_while(state, wait, |s| {
                        !self.stopped() && s.current() == index
                    }) else {
                        return;
                    };
                    state.retrying = false;
                    if self.stopped() || state.current() != index {
                        break;
                    }
                    state.retry_at = None;
                    drop(state);
                    result = origin.read(index, 1, &self.stop);
                    retry_recorded = false;
                }
            }
            if self.stopped() {
                break;
            }
            let Ok(mut s) = self.state.lock() else { break };
            if matches!(result, Err(Failure::Invalid)) {
                s.fail(Failure::Invalid);
                self.ready.notify_all();
                break;
            }
            let data = match result {
                Ok(data) if s.next(self.size) == Some(index) => data,
                Ok(_) => continue,
                Err(failure) => {
                    if !retry_recorded {
                        s.note_retry_after(failure);
                    }
                    if speculative || s.current() != index {
                        if speculative
                            || failure.blocks_origin()
                            || matches!(failure, Failure::Busy(_))
                        {
                            s.prefetch_failure = Some(failure);
                        }
                        self.ready.notify_all();
                        continue;
                    }
                    s.fail(failure);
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
                s.hot = Some((index, data));
                if !speculative && s.prefetch_failure.take().is_some() {
                    s.prefetch_reduced = s.disk.is_some();
                }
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
                    let was_slow = s.pressure.reduced;
                    if !s.load(index, &mut data) {
                        self.ready.notify_all();
                        continue;
                    }
                    if was_slow && !s.pressure.reduced {
                        self.ready.notify_all();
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

    pub fn release_disk(&self) -> bool {
        let Ok(mut state) = self.state.try_lock() else {
            return false;
        };
        state.retire_disk();
        state.ahead = 0;
        self.ready.notify_all();
        true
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
                "metered":constrained,"ram_only":s.disk.is_none(), "slow":s.pressure.reduced, "failed":s.failed, "reason":s.reason, "retrying":s.retrying, "rate":s.rate,
                "prefetch_failure":s.prefetch_failure.map(Failure::reason),
                "prefetch_reduced":s.prefetch_reduced
            })
            .to_string(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check_speculative_error(
        status: u16,
        retry: &'static [&'static str],
        recover: bool,
        resume_prefetch: bool,
    ) {
        use std::io::{BufRead, BufReader, Write};
        use std::net::{TcpListener, TcpStream};
        use std::sync::mpsc;

        fn request(server: &TcpListener, start: usize, blocks: usize) -> TcpStream {
            let deadline = Instant::now() + Duration::from_secs(8);
            let mut stream = loop {
                match server.accept() {
                    Ok((stream, _)) => break stream,
                    Err(e)
                        if e.kind() == std::io::ErrorKind::WouldBlock
                            && Instant::now() < deadline =>
                    {
                        std::thread::sleep(Duration::from_millis(5))
                    }
                    Err(e) => panic!("expected range request: {e}"),
                }
            };
            stream.set_nonblocking(false).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            stream
                .set_write_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let end = start + blocks * BLOCK - 1;
            let mut reader = BufReader::new(&mut stream);
            let mut found = false;
            loop {
                let mut line = String::new();
                assert!(reader.read_line(&mut line).unwrap() > 0);
                if line == "\r\n" {
                    break;
                }
                found |= line.eq_ignore_ascii_case(&format!("range: bytes={start}-{end}\r\n"));
            }
            assert!(found, "expected {start}-{end}");
            drop(reader);
            stream
        }

        fn data(mut stream: TcpStream, start: usize, byte: u8) {
            write!(stream, "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {start}-{}/{}\r\nContent-Length: {BLOCK}\r\nETag: \"cut\"\r\nConnection: close\r\n\r\n", start + BLOCK - 1, 8 * BLOCK).unwrap();
            stream.write_all(&vec![byte; BLOCK]).unwrap();
        }

        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        server.set_nonblocking(true).unwrap();
        let url = format!("http://{}/fixture.mkv", server.local_addr().unwrap());
        let demand = Arc::new(AtomicBool::new(false));
        let server_demand = demand.clone();
        let (done_tx, done_rx) = mpsc::channel();
        let demand_offset = if retry == ["1"] || retry == ["120"] {
            2 * BLOCK
        } else {
            BLOCK
        };
        let (prefetched_tx, prefetched_rx) = mpsc::channel();
        let expiry_simulated = Arc::new(AtomicBool::new(false));
        let server_expiry = expiry_simulated.clone();
        let server_thread = std::thread::spawn(move || {
            data(request(&server, 0, 1), 0, 7);
            let mut stream = request(&server, BLOCK, 4);
            write!(
                stream,
                "HTTP/1.1 {status} Error\r\nContent-Length: 0\r\nConnection: close\r\n"
            )
            .unwrap();
            for value in retry {
                write!(stream, "Retry-After: {value}\r\n").unwrap();
            }
            let responded = Instant::now();
            stream.write_all(b"\r\n").unwrap();
            drop(stream);
            if recover {
                let response = request(&server, demand_offset, 1);
                assert!(
                    server_demand.load(Ordering::Acquire),
                    "speculative request retried without demand"
                );
                if retry == ["1"] {
                    assert!(
                        responded.elapsed() >= Duration::from_secs(1),
                        "Retry-After was bypassed"
                    );
                }
                if retry == ["120"] {
                    assert!(
                        server_expiry.load(Ordering::Acquire),
                        "long Retry-After bypassed"
                    );
                }
                data(response, demand_offset, 9);
                if resume_prefetch {
                    for step in 1..=2 {
                        let offset = demand_offset + step * BLOCK;
                        data(request(&server, offset, 1), offset, 8);
                    }
                    prefetched_tx.send(()).unwrap();
                }
            }
            done_rx.recv_timeout(Duration::from_secs(10)).unwrap();
            assert!(
                matches!(server.accept(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock),
                "unexpected additional origin request"
            );
        });

        let mut origin = Origin::new(url);
        let first = origin.read(0, 1, &AtomicBool::new(false)).unwrap();
        let dir = resume_prefetch.then(super::super::storage::fixture_dir);
        let disk = dir.as_ref().map_or_else(Storage::read_only_fixture, |dir| {
            Storage::open_at(dir, super::super::storage::fixture_space).unwrap()
        });
        let slots = if resume_prefetch { disk.slots } else { 8 };
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                disk: Some(disk),
                tags: vec![None; slots],
                pos: 0,
                ahead: 4,
                hot: Some((0, first)),
                failed: false,
                reason: None,
                prefetch_failure: None,
                prefetch_reduced: false,
                retry_at: None,
                retrying: false,
                pressure: DiskPressure::default(),
                hits: 0,
                received: 0,
                sampled: Instant::now(),
                rate: None,
            }),
            ready: Condvar::new(),
            stop: AtomicBool::new(false),
            agent: None,
            worker: Mutex::new(None),
            size: 8 * BLOCK as u64,
        });
        let pump = shared.clone();
        let worker = std::thread::spawn(move || pump.pump(origin));
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            {
                let state = shared.state.lock().unwrap();
                if state.failed || state.prefetch_failure.is_some() {
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        if status == 200 {
            assert_eq!(shared.read(&mut [0; 8]), -1);
            assert_eq!(shared.seek(0), -1);
            let final_status: serde_json::Value =
                serde_json::from_str(&shared.failure_status().unwrap()).unwrap();
            assert_eq!(final_status["reason"], "identity");
            shared.cancel();
            done_tx.send(()).unwrap();
            worker.join().unwrap();
            server_thread.join().unwrap();
            return;
        }
        // Allow enough time for an incorrectly scheduled 300 ms speculative retry.
        std::thread::sleep(Duration::from_millis(350));
        let deadline = Instant::now() + Duration::from_secs(1);
        let raw = loop {
            if let Some(raw) = shared.update(4, false) {
                break raw;
            }
            assert!(Instant::now() < deadline, "status unavailable");
            std::thread::sleep(Duration::from_millis(5));
        };
        let status_json: serde_json::Value = serde_json::from_str(&raw).unwrap();
        assert!(
            !status_json["prefetch_failure"].is_null(),
            "read-ahead failure not reported"
        );
        assert_eq!(
            status_json["failed"], false,
            "speculation terminated demanded playback"
        );
        assert!(shared.failure_status().is_none());
        let mut cached = [0; 8];
        assert_eq!(shared.read(&mut cached), 8);
        assert_eq!(cached, [7; 8]);
        demand.store(true, Ordering::Release);
        assert_eq!(shared.seek(demand_offset as i64), demand_offset as i64);
        let requested = shared.clone();
        let (tx, rx) = mpsc::channel();
        let reader = std::thread::spawn(move || {
            let mut buf = [0; 8];
            tx.send((requested.read(&mut buf), buf)).unwrap();
        });
        if retry == ["120"] {
            std::thread::sleep(Duration::from_millis(150));
            let mut state = shared.state.lock().unwrap();
            assert!(state.retrying);
            let remaining = state
                .retry_at
                .unwrap()
                .checked_duration_since(Instant::now())
                .unwrap();
            assert!(remaining > Duration::from_secs(118));
            assert!(
                rx.try_recv().is_err(),
                "demand completed before retry deadline"
            );
            expiry_simulated.store(true, Ordering::Release);
            state.retry_at = Some(Instant::now());
            shared.ready.notify_all();
        }
        let result = rx.recv_timeout(Duration::from_secs(8));
        if resume_prefetch {
            prefetched_rx.recv_timeout(Duration::from_secs(5)).unwrap();
            let deadline = Instant::now() + Duration::from_secs(2);
            loop {
                let state = shared.state.lock().unwrap();
                if state.cached((demand_offset / BLOCK + 2) as u64) {
                    assert!(state.prefetch_failure.is_none());
                    assert!(state.prefetch_reduced);
                    assert!(state.disk.is_some());
                    break;
                }
                drop(state);
                assert!(
                    Instant::now() < deadline,
                    "resumed read-ahead never stored data"
                );
                std::thread::sleep(Duration::from_millis(5));
            }
            let deadline = Instant::now() + Duration::from_secs(1);
            let raw = loop {
                if let Some(raw) = shared.update(4, false) {
                    break raw;
                }
                assert!(
                    Instant::now() < deadline,
                    "resumed read-ahead status unavailable"
                );
                std::thread::sleep(Duration::from_millis(5));
            };
            let status: serde_json::Value = serde_json::from_str(&raw).unwrap();
            assert_eq!(status["prefetch_reduced"], true);
            assert!(status["prefetch_failure"].is_null());
        }
        shared.cancel();
        done_tx.send(()).unwrap();
        worker.join().unwrap();
        reader.join().unwrap();
        server_thread.join().unwrap();
        if recover {
            assert_eq!(result.unwrap(), (8, [9; 8]));
            assert!(shared.failure_status().is_none());
        } else {
            assert_eq!(result.unwrap().0, -1);
            let final_status: serde_json::Value =
                serde_json::from_str(&shared.failure_status().unwrap()).unwrap();
            let expected = match status {
                403 => "denied",
                410 => "gone",
                _ => "limited",
            };
            assert_eq!(final_status["reason"], expected);
        }
        if let Some(dir) = dir {
            drop(shared);
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn speculative_transport_failure_recovers_on_single_demand() {
        check_speculative_error(503, &[], true, false);
    }

    #[test]
    fn speculative_rate_limit_honors_short_retry_after_for_demand() {
        check_speculative_error(429, &["1"], true, false);
    }

    #[test]
    fn healthy_demand_reactivates_writable_disk_read_ahead_at_single_block() {
        check_speculative_error(503, &[], true, true);
    }

    #[test]
    fn long_retry_after_expires_then_resumes_writable_read_ahead() {
        check_speculative_error(429, &["120"], true, true);
    }

    #[test]
    fn speculative_denial_gone_and_unbounded_rate_limit_wait_for_uncached_demand() {
        let cases: &[(u16, &[&str])] = &[
            (403, &[]),
            (410, &[]),
            (429, &[]),
            (429, &["601"]),
            (429, &["1", "120"]),
        ];
        for &(status, retry) in cases {
            check_speculative_error(status, retry, false, false);
        }
    }

    #[test]
    fn speculative_identity_mismatch_quarantines_cached_data() {
        check_speculative_error(200, &[], false, false);
    }

    #[test]
    fn disabling_disk_releases_lease_without_canceling_required_reads() {
        let dir = super::super::storage::fixture_dir();
        let mut disk = Storage::open_at(&dir, super::super::storage::fixture_space).unwrap();
        disk.put(1, &vec![9; BLOCK]).unwrap();
        let mut tags = vec![None; disk.slots];
        tags[1] = Some(1);
        let shared = Shared {
            state: Mutex::new(State {
                disk: Some(disk),
                tags,
                pos: 0,
                ahead: 4,
                hot: Some((0, vec![7; BLOCK])),
                failed: false,
                reason: None,
                prefetch_failure: None,
                prefetch_reduced: false,
                retry_at: None,
                retrying: false,
                pressure: DiskPressure::default(),
                hits: 0,
                received: 0,
                sampled: Instant::now(),
                rate: None,
            }),
            ready: Condvar::new(),
            stop: AtomicBool::new(false),
            agent: None,
            worker: Mutex::new(None),
            size: 3 * BLOCK as u64,
        };
        assert!(Storage::open_at(&dir, super::super::storage::fixture_space).is_err());
        assert!(shared.release_disk());
        let lease = Storage::open_at(&dir, super::super::storage::fixture_space).unwrap();
        let raw = shared.update(0, false).unwrap();
        let status: serde_json::Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(status["ram_only"], true);
        assert_eq!(status["ahead"], 0);
        assert!(!shared.stopped());
        let mut out = [0; 8];
        assert_eq!(shared.read(&mut out), 8);
        assert_eq!(out, [7; 8]);
        assert_eq!(shared.seek(BLOCK as i64), BLOCK as i64);
        {
            let state = shared.state.lock().unwrap();
            assert!(!state.cached(1));
            assert_eq!(state.next(shared.size), Some(1));
            assert_eq!(state.request_blocks(1), 1);
        }
        drop(lease);
        drop(shared);
        std::fs::remove_dir_all(dir).unwrap();
    }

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
            prefetch_failure: None,
            prefetch_reduced: false,
            retry_at: None,
            retrying: false,
            pressure: DiskPressure::default(),
            hits: 0,
            received: 0,
            sampled: Instant::now(),
            rate: None,
        };
        let shared = Shared {
            state: Mutex::new(state),
            ready: Condvar::new(),
            stop: AtomicBool::new(false),
            agent: None,
            worker: Mutex::new(None),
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
    fn stale_demand_transport_failure_does_not_pause_new_seek() {
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpListener;
        use std::sync::mpsc;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/fixture", listener.local_addr().unwrap());
        let (old_tx, old_rx) = mpsc::sync_channel(1);
        let (release_old_tx, release_old_rx) = mpsc::sync_channel(1);
        let (new_tx, new_rx) = mpsc::sync_channel(1);
        let (release_new_tx, release_new_rx) = mpsc::sync_channel(1);
        let server = std::thread::spawn(move || {
            for block in 0..3 {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                let mut reader = BufReader::new(&mut stream);
                let mut range = false;
                loop {
                    let mut line = String::new();
                    assert!(reader.read_line(&mut line).unwrap() > 0);
                    if line == "\r\n" {
                        break;
                    }
                    range |= line.eq_ignore_ascii_case(&format!(
                        "Range: bytes={}-{}\r\n",
                        block * BLOCK,
                        (block + 1) * BLOCK - 1
                    ));
                }
                assert!(range);
                drop(reader);
                if block == 1 {
                    old_tx.send(()).unwrap();
                    release_old_rx.recv_timeout(Duration::from_secs(3)).unwrap();
                    stream.write_all(b"HTTP/1.1 503 Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
                    continue;
                }
                if block == 2 {
                    new_tx.send(()).unwrap();
                    release_new_rx.recv_timeout(Duration::from_secs(3)).unwrap();
                }
                write!(stream,"HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {}-{}/{}\r\nContent-Length: {BLOCK}\r\nETag: \"same\"\r\nConnection: close\r\n\r\n",
                    block*BLOCK,(block+1)*BLOCK-1,4*BLOCK).unwrap();
                stream.write_all(&vec![7 + block as u8; BLOCK]).unwrap();
            }
        });
        let dir = super::super::storage::fixture_dir();
        let disk = Storage::open_at(&dir, super::super::storage::fixture_space).unwrap();
        let prepared =
            Prepared::prepare_with_storage(Origin::new(url), &AtomicBool::new(false), disk)
                .unwrap();
        let shared = prepared.start().unwrap();
        assert_eq!(shared.seek(BLOCK as i64), BLOCK as i64);
        old_rx.recv_timeout(Duration::from_secs(3)).unwrap();
        assert_eq!(shared.seek((2 * BLOCK) as i64), (2 * BLOCK) as i64);
        release_old_tx.send(()).unwrap();
        new_rx.recv_timeout(Duration::from_secs(3)).unwrap();
        {
            let state = shared.state.lock().unwrap();
            assert!(
                state.prefetch_failure.is_none(),
                "obsolete transport failure poisoned new seek"
            );
            assert!(!state.failed);
            assert!(!state.prefetch_reduced);
        }
        release_new_tx.send(()).unwrap();
        let reader = shared.clone();
        let (tx, rx) = mpsc::channel();
        let thread = std::thread::spawn(move || {
            let mut bytes = [0; 8];
            tx.send((reader.read(&mut bytes), bytes)).unwrap();
        });
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(3)).unwrap(),
            (8, [9; 8])
        );
        shared.stop_and_join();
        thread.join().unwrap();
        server.join().unwrap();
        drop(shared);
        std::fs::remove_dir_all(dir).unwrap();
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
                prefetch_failure: None,
                prefetch_reduced: false,
                retry_at: None,
                retrying: false,
                pressure: DiskPressure::default(),
                hits: 0,
                received: 0,
                sampled: Instant::now(),
                rate: None,
            }),
            ready: Condvar::new(),
            stop: AtomicBool::new(false),
            agent: None,
            worker: Mutex::new(None),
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
            prefetch_failure: None,
            prefetch_reduced: false,
            retry_at: None,
            retrying: false,
            pressure: DiskPressure::default(),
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
                prefetch_failure: None,
                prefetch_reduced: false,
                retry_at: None,
                retrying: false,
                pressure: DiskPressure::default(),
                hits: 0,
                received: 0,
                sampled: Instant::now(),
                rate: None,
            }),
            ready: Condvar::new(),
            stop: AtomicBool::new(false),
            agent: None,
            worker: Mutex::new(None),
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
                prefetch_failure: None,
                prefetch_reduced: false,
                retry_at: None,
                retrying: false,
                pressure: DiskPressure::default(),
                hits: 0,
                received: 0,
                sampled: Instant::now(),
                rate: None,
            }),
            ready: Condvar::new(),
            stop: AtomicBool::new(false),
            agent: None,
            worker: Mutex::new(None),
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
    fn transient_slow_disk_recovers_full_prefetch_after_fast_operations() {
        let dir = super::super::storage::fixture_dir();
        let disk = Storage::open_at(&dir, super::super::storage::fixture_space).unwrap();
        let mut s = State {
            tags: vec![None; disk.slots],
            disk: Some(disk),
            pos: 0,
            ahead: 8,
            hot: None,
            failed: false,
            reason: None,
            prefetch_failure: None,
            prefetch_reduced: false,
            retry_at: None,
            retrying: false,
            pressure: DiskPressure::default(),
            hits: 0,
            received: 0,
            sampled: Instant::now(),
            rate: None,
        };
        let data = vec![7; BLOCK];
        let size = 10 * BLOCK as u64;
        assert!(s.store_measured(0, &data, || Duration::from_millis(151)));
        assert!(s.pressure.reduced);
        assert_eq!(s.next(size), Some(1));
        assert_eq!(s.request_blocks(1), 1);
        for _ in 0..FAST_DISK_SAMPLES - 1 {
            assert!(s.store_measured(0, &data, || Duration::from_millis(5)));
        }
        assert!(s.pressure.reduced);
        assert!(s.store_measured(0, &data, || Duration::from_millis(50)));
        assert_eq!(s.pressure.fast_samples, 0);
        // A fast tail read is too small to establish full-block throughput.
        let mut tail = [0; 16];
        assert!(s.load_measured(0, &mut tail, || Duration::from_millis(1)));
        assert_eq!(tail, [7; 16]);
        assert_eq!(s.pressure.fast_samples, 0);
        for _ in 0..FAST_DISK_SAMPLES / 2 {
            assert!(s.store_measured(0, &data, || Duration::from_millis(5)));
            let mut decoded = vec![0; BLOCK];
            assert!(s.load_measured(0, &mut decoded, || Duration::from_millis(5)));
            assert_eq!(decoded, data);
        }
        assert!(!s.pressure.reduced);
        assert_eq!(s.request_blocks(1), 4);
        s.tags[1] = Some(1);
        s.tags[2] = Some(2);
        assert_eq!(s.next(size), Some(3));
        // Transport degradation is independent and still keeps requests small.
        s.prefetch_reduced = true;
        assert_eq!(s.next(size), None);
        assert_eq!(s.request_blocks(1), 1);
        drop(s);
        std::fs::remove_dir_all(dir).unwrap();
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
            prefetch_failure: None,
            prefetch_reduced: false,
            retry_at: None,
            retrying: false,
            pressure: DiskPressure {
                reduced: true,
                fast_samples: 0,
            },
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
