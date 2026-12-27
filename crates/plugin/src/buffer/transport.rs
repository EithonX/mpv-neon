use super::storage::BLOCK;
use super::validation::{Failure, Identity, failure, validate};
use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

pub struct Origin {
    agent: ureq::Agent,
    url: String,
    identity: Option<Identity>,
}

impl Origin {
    pub fn new(url: String) -> Self {
        let agent = crate::http_transport::agent(
            ureq::Agent::config_builder()
                .max_redirects(0)
                .http_status_as_error(false)
                .timeout_global(Some(Duration::from_secs(5)))
                .timeout_connect(Some(Duration::from_secs(3)))
                .timeout_per_read(Some(Duration::from_secs(3)))
                .timeout_per_write(Some(Duration::from_secs(3)))
                .build(),
        );
        Self {
            agent,
            url,
            identity: None,
        }
    }
    pub fn shutdown_handle(&self) -> ureq::Agent {
        self.agent.clone()
    }
    pub fn size(&self) -> u64 {
        self.identity.as_ref().map_or(0, |id| id.size)
    }
    pub fn validator(&self) -> Option<&str> {
        self.identity.as_ref().map(|v| v.tag.as_str())
    }
    pub fn read(
        &mut self,
        index: u64,
        blocks: usize,
        stop: &AtomicBool,
    ) -> Result<Vec<u8>, Failure> {
        if stop.load(Ordering::Acquire) {
            return Err(Failure::Stopped);
        }
        let offset = index * BLOCK as u64;
        let requested = BLOCK * blocks;
        let mut end = offset + requested as u64 - 1;
        if let Some(id) = &self.identity {
            end = end.min(id.size - 1);
        }
        let mut request = self
            .agent
            .get(&self.url)
            .header("Accept-Encoding", "identity")
            .header("Range", format!("bytes={offset}-{end}"));
        if let Some(id) = &self.identity {
            request = request.header("If-Range", &id.tag);
        }
        let request = if self.identity.is_some() {
            request
                .config()
                .timeout_global(Some(Duration::from_secs(5 + 6 * blocks.min(4) as u64)))
                .build()
        } else {
            request
        };
        let interrupted = || {
            if stop.load(Ordering::Acquire) {
                Failure::Stopped
            } else {
                Failure::Transport
            }
        };
        let mut response = request.call().map_err(|_| interrupted())?;
        let status = response.status().as_u16();
        if status != 206 {
            if matches!(status, 408 | 429 | 500 | 502 | 503 | 504)
                && response.headers().get_all("retry-after").iter().count() > 1
            {
                return Err(Failure::Limited);
            }
            return Err(failure(status, response.headers().get("retry-after")));
        }
        let (id, len) = validate(
            response.headers(),
            offset,
            self.identity.as_ref(),
            requested,
        )?;
        let mut body = response.body_mut().as_reader();
        let mut data = vec![0; len];
        let mut received = 0;
        while received < len {
            if stop.load(Ordering::Acquire) {
                return Err(Failure::Stopped);
            }
            let end = (received + 32768).min(len);
            let n = body
                .read(&mut data[received..end])
                .map_err(|_| interrupted())?;
            if n == 0 {
                return Err(interrupted());
            }
            received += n;
        }
        if stop.load(Ordering::Acquire) {
            return Err(Failure::Stopped);
        }
        self.identity = Some(id);
        Ok(data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::{Arc, mpsc};
    use std::time::Instant;

    fn range_response(server: &TcpListener, start: usize, blocks: usize) -> TcpStream {
        let (mut stream, _) = server.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        stream
            .set_write_timeout(Some(Duration::from_secs(3)))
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
        assert!(found);
        drop(reader);
        write!(stream, "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {start}-{end}/{}\r\nETag: \"stable\"\r\nConnection: close\r\n\r\n", blocks * BLOCK, 8 * BLOCK).unwrap();
        stream
    }

    #[test]
    fn multi_block_prefetch_accepts_healthy_throttled_origin() {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/fixture.mkv", server.local_addr().unwrap());
        let worker = std::thread::spawn(move || {
            range_response(&server, 0, 1)
                .write_all(&vec![7; BLOCK])
                .unwrap();
            let mut stream = range_response(&server, BLOCK, 4);
            for _ in 0..16 {
                std::thread::sleep(Duration::from_millis(375));
                if stream.write_all(&vec![9; BLOCK / 4]).is_err() {
                    return;
                }
            }
        });
        let mut origin = Origin::new(url);
        let stop = AtomicBool::new(false);
        assert_eq!(origin.read(0, 1, &stop).unwrap().len(), BLOCK);
        let started = Instant::now();
        let result = origin.read(1, 4, &stop);
        worker.join().unwrap();
        let bytes = result.expect("steady origin must not time out due to grouped range size");
        assert!(started.elapsed() >= Duration::from_secs(5));
        assert_eq!(bytes.len(), 4 * BLOCK);
        assert!(bytes.iter().all(|&b| b == 9));
    }

    #[test]
    fn stalled_origin_respects_cancellation_without_waiting_for_full_budget() {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/fixture.mkv", server.local_addr().unwrap());
        let (ready_tx, ready_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            range_response(&server, 0, 1)
                .write_all(&vec![7; BLOCK])
                .unwrap();
            let mut stream = range_response(&server, BLOCK, 4);
            stream.write_all(&[9]).unwrap();
            ready_tx.send(()).unwrap();
            let _ = release_rx.recv_timeout(Duration::from_secs(10));
        });
        let mut origin = Origin::new(url);
        let stop = Arc::new(AtomicBool::new(false));
        assert_eq!(origin.read(0, 1, &stop).unwrap().len(), BLOCK);
        let signal = stop.clone();
        let cancel = std::thread::spawn(move || {
            ready_rx.recv_timeout(Duration::from_secs(3)).unwrap();
            std::thread::sleep(Duration::from_millis(150));
            signal.store(true, Ordering::Release);
        });
        let started = Instant::now();
        let result = origin.read(1, 4, &stop);
        release_tx.send(()).unwrap();
        cancel.join().unwrap();
        worker.join().unwrap();
        assert_eq!(result, Err(Failure::Stopped));
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn busy_retry_is_bounded_and_access_errors_never_spin() {
        assert_eq!(failure(503, Some(&"3".parse().unwrap())), Failure::Busy(3));
        assert_eq!(
            failure(503, Some(&"120".parse().unwrap())),
            Failure::Busy(120)
        );
        for value in ["601", "next week"] {
            assert_eq!(
                failure(503, Some(&value.parse().unwrap())),
                Failure::Limited
            );
        }
        assert_eq!(failure(429, None), Failure::Limited);
        assert_eq!(failure(403, None), Failure::Denied);
        assert_eq!(failure(410, None), Failure::Gone);
        assert_eq!(failure(200, None), Failure::Invalid);
    }
}
