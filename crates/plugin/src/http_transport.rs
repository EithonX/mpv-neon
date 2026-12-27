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

    fn wait_ready(
        &self,
        budget: &Budget,
        mut poll: impl FnMut(i32) -> io::Result<bool>,
    ) -> Result<(), Error> {
        loop {
            let slice = self
                .check(budget)?
                .map_or(POLL_INTERVAL, |left| left.min(POLL_INTERVAL));
            let millis = slice.as_millis().max(1) as i32;
            match poll(millis) {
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
                    self.wait_ready(&budget, |millis| poll_socket(&self.stream, false, millis))?
                }
                Err(error) => return Err(error.into()),
            }
        }
    }

    fn write_all(&self, buffer: &[u8], timeout: NextTimeout) -> Result<(), Error> {
        self.write_all_with(
            buffer,
            timeout,
            |bytes| (&self.stream).write(bytes),
            |millis| poll_socket(&self.stream, true, millis),
        )
    }

    fn write_all_with(
        &self,
        mut buffer: &[u8],
        timeout: NextTimeout,
        mut write: impl FnMut(&[u8]) -> io::Result<usize>,
        mut poll: impl FnMut(i32) -> io::Result<bool>,
    ) -> Result<(), Error> {
        let budget = Budget::new(Instant::now(), timeout.for_write());
        while !buffer.is_empty() {
            self.check(&budget)?;
            match write(buffer) {
                Ok(0) => return Err(io::Error::from(io::ErrorKind::WriteZero).into()),
                Ok(count) => buffer = &buffer[count..],
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    self.wait_ready(&budget, &mut poll)?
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

    fn connected() -> (Arc<Socket>, TcpStream) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let stream = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (peer, _) = listener.accept().unwrap();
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

    #[test]
    fn blocked_write_is_cancelled_without_replaying_partial_bytes() {
        let (socket, _peer) = connected();
        let payload = b"0123456789";
        let mut delivered = Vec::new();
        let mut writes = 0;
        let mut polls = 0;
        let result = socket.write_all_with(
            payload,
            timeout(Duration::from_secs(5), Timeout::Global),
            |bytes| {
                writes += 1;
                match writes {
                    1 => {
                        assert_eq!(bytes, payload);
                        delivered.extend_from_slice(&bytes[..3]);
                        Ok(3)
                    }
                    2 => {
                        assert_eq!(bytes, &payload[3..]);
                        Err(io::ErrorKind::Interrupted.into())
                    }
                    3 => {
                        assert_eq!(bytes, &payload[3..]);
                        Err(io::ErrorKind::WouldBlock.into())
                    }
                    4 => {
                        assert_eq!(bytes, &payload[3..]);
                        delivered.extend_from_slice(&bytes[..2]);
                        Ok(2)
                    }
                    5 => {
                        assert_eq!(bytes, &payload[5..]);
                        Err(io::ErrorKind::WouldBlock.into())
                    }
                    _ => panic!("write attempted after cancellation"),
                }
            },
            |millis| {
                assert!((1..=50).contains(&millis));
                polls += 1;
                match polls {
                    1 => Ok(true),
                    2 => {
                        socket.shutdown();
                        Ok(false)
                    }
                    _ => panic!("poll attempted after cancellation"),
                }
            },
        );
        assert!(
            matches!(result, Err(Error::Io(error)) if error.kind() == io::ErrorKind::ConnectionAborted)
        );
        assert_eq!((writes, polls), (5, 2));
        assert_eq!(delivered, &payload[..5]);
    }

    #[test]
    fn partial_writes_deliver_all_bytes_in_order() {
        let (socket, _peer) = connected();
        let payload = b"abcdefghijk";
        let mut delivered = Vec::new();
        let mut writes = 0;
        let mut polls = 0;
        socket
            .write_all_with(
                payload,
                timeout(Duration::from_secs(5), Timeout::Global),
                |bytes| {
                    writes += 1;
                    assert_eq!(bytes, &payload[delivered.len()..]);
                    if writes == 2 {
                        return Err(io::ErrorKind::WouldBlock.into());
                    }
                    let count = bytes.len().min(3);
                    delivered.extend_from_slice(&bytes[..count]);
                    Ok(count)
                },
                |_| {
                    polls += 1;
                    Ok(true)
                },
            )
            .unwrap();
        assert_eq!((writes, polls), (5, 1));
        assert_eq!(delivered, payload);
    }

    #[test]
    fn zero_byte_write_is_an_error() {
        let (socket, _peer) = connected();
        let result = socket.write_all_with(
            b"data",
            timeout(Duration::from_secs(5), Timeout::Global),
            |_| Ok(0),
            |_| panic!("poll after zero byte write"),
        );
        assert!(
            matches!(result, Err(Error::Io(error)) if error.kind() == io::ErrorKind::WriteZero)
        );
    }

    #[test]
    fn readiness_does_not_override_cancellation() {
        let (socket, _peer) = connected();
        let mut writes = 0;
        let result = socket.write_all_with(
            b"data",
            timeout(Duration::from_secs(5), Timeout::Global),
            |_| {
                writes += 1;
                assert_eq!(writes, 1, "write attempted after cancellation");
                Err(io::ErrorKind::WouldBlock.into())
            },
            |_| {
                socket.shutdown();
                Ok(true)
            },
        );
        assert!(
            matches!(result, Err(Error::Io(error)) if error.kind() == io::ErrorKind::ConnectionAborted)
        );
        assert_eq!(writes, 1);
    }

    #[test]
    fn expired_write_budget_prevents_io() {
        let (socket, _peer) = connected();
        let mut per_write = timeout(Duration::from_secs(5), Timeout::Global);
        per_write.per_write = Some(Duration::ZERO.into());
        assert!(matches!(
            socket.write_all_with(
                b"data",
                per_write,
                |_| panic!("write after deadline"),
                |_| panic!("poll after deadline"),
            ),
            Err(Error::Timeout(Timeout::PerWrite))
        ));
    }

    #[test]
    fn healthy_socket_write_delivers_all_bytes_in_order() {
        let (socket, mut peer) = connected();
        peer.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let payload: Vec<u8> = (0..128 * 1024)
            .scan(0x7f4a7c15_u32, |state, _| {
                *state ^= *state << 13;
                *state ^= *state >> 17;
                *state ^= *state << 5;
                Some(state.to_le_bytes()[0])
            })
            .collect();
        let receiver = thread::spawn(move || {
            let mut received = Vec::new();
            peer.read_to_end(&mut received).unwrap();
            received
        });
        socket
            .write_all(&payload, timeout(Duration::from_secs(5), Timeout::Global))
            .unwrap();
        drop(socket);
        assert!(receiver.join().unwrap() == payload, "payload mismatch");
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
