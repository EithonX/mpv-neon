use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};

use ureq::unversioned::resolver::DefaultResolver;
use ureq::unversioned::transport::{
    Buffers, ConnectProxyConnector, ConnectionDetails, Connector, Either, LazyBuffers, NextTimeout,
    RustlsConnector, ShutdownHandle, Transport,
};
use ureq::{Agent, Error, ProxyProtocol, Timeout, config::Config};

const POLL_INTERVAL: Duration = Duration::from_millis(50);

// ureq's transport API is unversioned; review this chain when updating the locked dependency.
pub fn agent(config: Config) -> Agent {
    let connector =
        ().chain(ConnectProxyConnector::default())
            .chain(Tcp)
            .chain(RustlsConnector::default());
    Agent::with_parts(config, connector, DefaultResolver::default())
}

#[derive(Debug)]
struct Budget {
    start: Instant,
    limit: Option<Duration>,
    reason: Timeout,
}

impl Budget {
    fn new(start: Instant, timeout: NextTimeout) -> Self {
        Self {
            start,
            limit: (!timeout.after.is_not_happening()).then_some(*timeout.after),
            reason: timeout.reason,
        }
    }

    fn remaining(&self) -> Result<Option<Duration>, Error> {
        let left = self
            .limit
            .map(|limit| limit.saturating_sub(self.start.elapsed()));
        if left == Some(Duration::ZERO) {
            Err(Error::Timeout(self.reason))
        } else {
            Ok(left)
        }
    }
}

#[derive(Debug)]
struct Tcp;

impl<In: Transport> Connector<In> for Tcp {
    type Out = Either<In, SocketTransport>;

    fn connect(
        &self,
        details: &ConnectionDetails,
        chained: Option<In>,
    ) -> Result<Option<Self::Out>, Error> {
        if let Some(transport) = chained {
            return Ok(Some(Either::A(transport)));
        }
        if details.config.proxy().is_some_and(|proxy| {
            !matches!(proxy.protocol(), ProxyProtocol::Http | ProxyProtocol::Https)
                && !proxy.is_no_proxy(details.uri)
        }) {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Unsupported HTTP proxy protocol",
            )
            .into());
        }
        use ureq::unversioned::transport::time::Instant as TransportInstant;
        let start = match details.now {
            TransportInstant::Exact(start) => start,
            _ => Instant::now(),
        };
        let budget = Budget::new(start, details.timeout);
        // Keep ureq's address budget policy: earlier addresses get a larger
        // share, while a timeout never consumes the entire remaining pool.
        let weights = 2. - 0.5_f64.powi(details.addrs.len() as i32 - 1);
        let mut weight = 1.;
        let mut last = Error::Io(io::ErrorKind::ConnectionRefused.into());
        for addr in &details.addrs {
            let left = budget.remaining()?;
            let stream = if let Some(limit) = budget.limit {
                let share = limit
                    .mul_f64(weight / weights)
                    .max(Duration::from_millis(10))
                    .min(left.unwrap_or(limit));
                TcpStream::connect_timeout(addr, share)
            } else {
                TcpStream::connect(addr)
            };
            match stream {
                Ok(stream) => {
                    budget.remaining()?;
                    stream.set_nodelay(details.config.no_delay())?;
                    stream.set_nonblocking(true)?;
                    let socket = Arc::new(Socket {
                        stream,
                        stopped: AtomicBool::new(false),
                    });
                    (details.register_shutdown)(Arc::downgrade(&socket) as _)?;
                    return Ok(Some(Either::B(SocketTransport {
                        socket,
                        buffers: LazyBuffers::new(
                            details.config.input_buffer_size(),
                            details.config.output_buffer_size(),
                        ),
                    })));
                }
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                    ) =>
                {
                    weight *= 0.5;
                    last = Error::Timeout(Timeout::Connect);
                }
                Err(error) if retry_address(&error) => last = error.into(),
                Err(error) => return Err(error.into()),
            }
        }
        budget.remaining()?;
        Err(last)
    }
}

fn retry_address(error: &io::Error) -> bool {
    #[cfg(windows)]
    if error.raw_os_error() == Some(10013) {
        return true;
    }
    matches!(
        error.kind(),
        io::ErrorKind::ConnectionRefused
            | io::ErrorKind::HostUnreachable
            | io::ErrorKind::NetworkUnreachable
            | io::ErrorKind::NetworkDown
            | io::ErrorKind::AddrNotAvailable
    )
}

#[derive(Debug)]
struct Socket {
    stream: TcpStream,
    stopped: AtomicBool,
}

impl Socket {
    fn check(&self, budget: &Budget) -> Result<Option<Duration>, Error> {
        if self.stopped.load(Ordering::Acquire) {
            return Err(io::Error::from(io::ErrorKind::ConnectionAborted).into());
        }
        budget.remaining()
    }

    fn check_cancelled(&self) -> Result<(), Error> {
        if self.stopped.load(Ordering::Acquire) {
            Err(io::Error::from(io::ErrorKind::ConnectionAborted).into())
        } else {
            Ok(())
        }
    }

    fn wait_ready(&self, budget: &Budget, write: bool) -> Result<(), Error> {
        loop {
            let slice = self
                .check(budget)?
                .map_or(POLL_INTERVAL, |left| left.min(POLL_INTERVAL));
            let millis = slice.as_millis().max(1) as i32;
            match poll_socket(&self.stream, write, millis) {
                Ok(true) => {
                    self.check(budget)?;
                    return Ok(());
                }
                Ok(false) => {}
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => return Err(error.into()),
            }
        }
    }

    fn read(&self, buffer: &mut [u8], timeout: NextTimeout) -> Result<usize, Error> {
        let budget = Budget::new(Instant::now(), timeout.for_read());
        loop {
            self.check(&budget)?;
            match (&self.stream).read(buffer) {
                Ok(count) => {
                    self.check_cancelled()?;
                    return Ok(count);
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    self.wait_ready(&budget, false)?
                }
                Err(error) => return Err(error.into()),
            }
        }
    }

    fn write_all(&self, mut buffer: &[u8], timeout: NextTimeout) -> Result<(), Error> {
        let budget = Budget::new(Instant::now(), timeout.for_write());
        while !buffer.is_empty() {
            self.check(&budget)?;
            match (&self.stream).write(buffer) {
                Ok(0) => return Err(io::Error::from(io::ErrorKind::WriteZero).into()),
                Ok(count) => buffer = &buffer[count..],
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    self.wait_ready(&budget, true)?
                }
                Err(error) => return Err(error.into()),
            }
        }
        self.check_cancelled()
    }
}

impl ShutdownHandle for Socket {
    fn shutdown(&self) {
        self.stopped.store(true, Ordering::Release);
    }
}

struct SocketTransport {
    socket: Arc<Socket>,
    buffers: LazyBuffers,
}

impl std::fmt::Debug for SocketTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SocketTransport").finish_non_exhaustive()
    }
}

impl Transport for SocketTransport {
    fn buffers(&mut self) -> &mut dyn Buffers {
        &mut self.buffers
    }

    fn transmit_output(&mut self, amount: usize, timeout: NextTimeout) -> Result<(), Error> {
        self.socket
            .write_all(&self.buffers.output()[..amount], timeout)
    }

    fn await_input(&mut self, timeout: NextTimeout) -> Result<bool, Error> {
        let count = self.socket.read(self.buffers.input_append_buf(), timeout)?;
        self.buffers.input_appended(count);
        Ok(count > 0)
    }

    fn is_open(&mut self) -> bool {
        !self.socket.stopped.load(Ordering::Acquire)
            && self
                .socket
                .stream
                .peek(&mut [0u8; 1])
                .is_err_and(|error| error.kind() == io::ErrorKind::WouldBlock)
    }
}

#[cfg(unix)]
fn poll_socket(stream: &TcpStream, write: bool, millis: i32) -> io::Result<bool> {
    use std::os::fd::AsRawFd;
    let mut fd = libc::pollfd {
        fd: stream.as_raw_fd(),
        events: if write { libc::POLLOUT } else { libc::POLLIN },
        revents: 0,
    };
    // SAFETY: one initialized pollfd for a live socket and finite timeout.
    let result = unsafe { libc::poll(&mut fd, 1, millis) };
    if result < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(result != 0)
    }
}

#[cfg(windows)]
fn poll_socket(stream: &TcpStream, write: bool, millis: i32) -> io::Result<bool> {
    use std::os::windows::io::AsRawSocket;
    use windows_sys::Win32::Networking::WinSock::{
        POLLRDNORM, POLLWRNORM, WSAGetLastError, WSAPOLLFD, WSAPoll,
    };
    let mut fd = WSAPOLLFD {
        fd: stream.as_raw_socket() as usize,
        events: if write { POLLWRNORM } else { POLLRDNORM },
        revents: 0,
    };
    // SAFETY: one initialized WSAPOLLFD for a live connected socket and finite timeout.
    let result = unsafe { WSAPoll(&mut fd, 1, millis) };
    if result < 0 {
        Err(io::Error::from_raw_os_error(unsafe { WSAGetLastError() }))
    } else {
        Ok(result != 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::sync::mpsc;
    use std::thread;

    #[cfg(unix)]
    fn limit_buffer(socket: &impl std::os::fd::AsRawFd, receive: bool) {
        let bytes = 4096_i32;
        let option = if receive {
            libc::SO_RCVBUF
        } else {
            libc::SO_SNDBUF
        };
        // SAFETY: socket is live and bytes is a valid integer option value.
        let result = unsafe {
            libc::setsockopt(
                socket.as_raw_fd(),
                libc::SOL_SOCKET,
                option,
                (&raw const bytes).cast(),
                std::mem::size_of_val(&bytes) as libc::socklen_t,
            )
        };
        assert_eq!(result, 0, "setsockopt: {}", io::Error::last_os_error());
    }

    #[cfg(windows)]
    fn limit_buffer(socket: &impl std::os::windows::io::AsRawSocket, receive: bool) {
        use windows_sys::Win32::Networking::WinSock::{
            SO_RCVBUF, SO_SNDBUF, SOL_SOCKET, WSAGetLastError, setsockopt,
        };
        let bytes = 4096_i32;
        let option = if receive { SO_RCVBUF } else { SO_SNDBUF };
        // SAFETY: socket is live and bytes is a valid integer option value.
        let result = unsafe {
            setsockopt(
                socket.as_raw_socket() as usize,
                SOL_SOCKET,
                option,
                (&raw const bytes).cast(),
                std::mem::size_of_val(&bytes) as i32,
            )
        };
        assert_eq!(
            result,
            0,
            "setsockopt: {}",
            io::Error::from_raw_os_error(unsafe { WSAGetLastError() })
        );
    }

    fn connected() -> (Arc<Socket>, TcpStream) {
        connected_with_limits(false)
    }

    fn connected_with_limits(limited: bool) -> (Arc<Socket>, TcpStream) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        if limited {
            limit_buffer(&listener, true);
        }
        let stream = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (peer, _) = listener.accept().unwrap();
        if limited {
            limit_buffer(&stream, false);
            limit_buffer(&peer, true);
        }
        stream.set_nonblocking(true).unwrap();
        (
            Arc::new(Socket {
                stream,
                stopped: AtomicBool::new(false),
            }),
            peer,
        )
    }

    fn timeout(duration: Duration, reason: Timeout) -> NextTimeout {
        NextTimeout {
            after: duration.into(),
            reason,
            ..NextTimeout::default()
        }
    }

    #[test]
    fn cancellation_does_not_depend_on_os_shutdown_waking_an_inflight_read() {
        let (socket, _peer) = connected();
        let current = socket.clone();
        let worker = thread::spawn(move || {
            current.read(
                &mut [0; 16],
                timeout(Duration::from_secs(5), Timeout::Global),
            )
        });
        thread::sleep(Duration::from_millis(150));
        assert!(!worker.is_finished());
        let started = Instant::now();
        // Simulate the reported Winsock behavior: the cancellation flag changes
        // but there is no kernel socket shutdown to interrupt the waiting I/O.
        socket.stopped.store(true, Ordering::Release);
        assert!(
            matches!(worker.join().unwrap(), Err(Error::Io(error)) if error.kind()==io::ErrorKind::ConnectionAborted)
        );
        assert!(started.elapsed() < Duration::from_secs(1));
    }

    fn wait_for_backpressure<T>(socket: &Socket, worker: &thread::JoinHandle<T>) {
        let deadline = Instant::now() + Duration::from_secs(2);
        while poll_socket(&socket.stream, true, 50).unwrap() {
            assert!(!worker.is_finished(), "write finished before backpressure");
            assert!(
                Instant::now() < deadline,
                "socket never became non-writable"
            );
            thread::sleep(Duration::from_millis(5));
        }
        assert!(
            !worker.is_finished(),
            "write was not pending at backpressure"
        );
    }

    #[test]
    fn blocked_write_is_cancelled_without_replaying_partial_bytes() {
        let (socket, mut peer) = connected_with_limits(true);
        peer.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        // A nonperiodic payload detects replay even at common buffer boundaries.
        let payload = Arc::new(
            (0..16 * 1024 * 1024)
                .scan(0x7f4a7c15_u32, |state, _| {
                    *state ^= *state << 13;
                    *state ^= *state >> 17;
                    *state ^= *state << 5;
                    Some(state.to_le_bytes()[0])
                })
                .collect::<Vec<_>>(),
        );
        let current = socket.clone();
        let data = payload.clone();
        let (result_tx, result_rx) = mpsc::sync_channel(1);
        let worker = thread::spawn(move || {
            let _ = result_tx
                .send(current.write_all(&data, timeout(Duration::from_secs(5), Timeout::Global)));
        });
        wait_for_backpressure(&socket, &worker);
        // Drain enough data for multiple small-buffer writes, then stop the peer
        // and observe backpressure again before cancelling.
        let mut received = vec![0; 64 * 1024];
        peer.read_exact(&mut received).unwrap();
        assert!(
            received.as_slice() == &payload[..received.len()],
            "partial write prefix mismatch"
        );
        wait_for_backpressure(&socket, &worker);
        let started = Instant::now();
        socket.stopped.store(true, Ordering::Release);
        let result = result_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("blocked write did not cancel");
        assert!(
            matches!(result, Err(Error::Io(error)) if error.kind()==io::ErrorKind::ConnectionAborted)
        );
        worker.join().unwrap();
        assert!(started.elapsed() < Duration::from_secs(1));
        drop(socket);
        peer.read_to_end(&mut received).unwrap();
        assert!(
            received.len() < payload.len(),
            "cancelled write delivered entire payload"
        );
        assert!(
            received.as_slice() == &payload[..received.len()],
            "partial bytes were replayed or corrupted"
        );
    }

    #[test]
    fn readiness_poll_never_replaces_the_real_read_deadline() {
        let (socket, mut peer) = connected();
        let producer = thread::spawn(move || {
            thread::sleep(Duration::from_millis(350));
            peer.write_all(b"healthy").unwrap();
            thread::sleep(Duration::from_secs(1));
        });
        let mut bytes = [0; 16];
        let mut per_read = timeout(Duration::from_secs(5), Timeout::Global);
        per_read.per_read = Some(Duration::from_millis(700).into());
        let len = socket.read(&mut bytes, per_read).unwrap();
        assert_eq!(&bytes[..len], b"healthy");
        let started = Instant::now();
        assert!(matches!(
            socket.read(&mut bytes, per_read),
            Err(Error::Timeout(Timeout::PerRead))
        ));
        assert!((Duration::from_millis(650)..Duration::from_secs(2)).contains(&started.elapsed()));
        producer.join().unwrap();
    }

    #[test]
    fn configured_connect_proxy_is_used_and_cancellation_reaches_its_socket() {
        let proxy = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let proxy_addr = proxy.local_addr().unwrap();
        let (ready_tx, ready_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let server = thread::spawn(move || {
            let (mut stream, _) = proxy.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let mut request = Vec::new();
            let mut byte = [0];
            while !request.ends_with(b"\r\n\r\n") && request.len() < 4096 {
                assert_eq!(stream.read(&mut byte).unwrap(), 1);
                request.push(byte[0]);
            }
            let request = String::from_utf8(request).unwrap();
            assert!(
                request.starts_with("CONNECT 127.0.0.1:9 HTTP/1.1"),
                "{request:?}"
            );
            ready_tx.send(()).unwrap();
            let _ = release_rx.recv_timeout(Duration::from_secs(6));
        });
        let proxy_url = format!("http://{proxy_addr}");
        let proxy = ureq::Proxy::new(&proxy_url).unwrap();
        let config = Agent::config_builder()
            .proxy(Some(proxy))
            .timeout_global(Some(Duration::from_secs(5)))
            .build();
        let current = agent(config);
        let client = current.clone();
        let worker = thread::spawn(move || client.get("https://127.0.0.1:9/fixture").call());
        ready_rx.recv_timeout(Duration::from_secs(3)).unwrap();
        thread::sleep(Duration::from_millis(150));
        let started = Instant::now();
        current.shutdown();
        assert!(worker.join().unwrap().is_err());
        let elapsed = started.elapsed();
        release_tx.send(()).unwrap();
        server.join().unwrap();
        assert!(
            elapsed < Duration::from_secs(1),
            "CONNECT cancellation took {elapsed:?}"
        );
    }
}
