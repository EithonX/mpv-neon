use std::io::{self, Read};
use std::process::{Child, ChildStderr, ChildStdout, Command, ExitStatus, Output, Stdio};
use std::time::{Duration, Instant};

#[cfg(windows)]
mod windows;

pub struct BoundedChild {
    child: Child,
    finished: bool,
    #[cfg(windows)]
    job: windows::Job,
}

impl BoundedChild {
    pub fn spawn(cmd: &mut Command) -> io::Result<Self> {
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }
        #[cfg(unix)]
        let child = cmd.spawn()?;
        #[cfg(windows)]
        let (child, job) = windows::Job::spawn(cmd)?;
        Ok(Self {
            child,
            finished: false,
            #[cfg(windows)]
            job,
        })
    }

    fn stdout(&mut self) -> Option<ChildStdout> {
        self.child.stdout.take()
    }

    fn stderr(&mut self) -> Option<ChildStderr> {
        self.child.stderr.take()
    }

    pub fn exited(&mut self) -> io::Result<bool> {
        #[cfg(unix)]
        {
            // Keep the leader unreaped until group termination, preventing PID reuse.
            let mut info = std::mem::MaybeUninit::<libc::siginfo_t>::zeroed();
            // SAFETY: waitid observes our direct child without reaping it.
            let rc = unsafe {
                libc::waitid(
                    libc::P_PID,
                    self.child.id() as libc::id_t,
                    info.as_mut_ptr(),
                    libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
                )
            };
            if rc != 0 {
                let error = io::Error::last_os_error();
                if error.raw_os_error() == Some(libc::ECHILD) {
                    self.finished = true;
                }
                return if error.kind() == io::ErrorKind::Interrupted {
                    Ok(false)
                } else {
                    Err(error)
                };
            }
            // SAFETY: successful waitid either fills the info or leaves its pid zero.
            Ok(unsafe { info.assume_init().si_pid() } != 0)
        }
        #[cfg(windows)]
        {
            Ok(self.child.try_wait()?.is_some())
        }
    }

    pub fn finish(&mut self) -> io::Result<ExitStatus> {
        if self.finished {
            return Err(io::Error::other("Child already released"));
        }
        self.finished = true;
        #[cfg(unix)]
        let terminated = {
            let pid = self.child.id();
            // SAFETY: this unreaped child leads its own process group.
            if pid > 1 && unsafe { libc::kill(-(pid as libc::pid_t), libc::SIGKILL) } != 0 {
                let error = io::Error::last_os_error();
                if error.raw_os_error() == Some(libc::ESRCH) {
                    Ok(())
                } else {
                    Err(error)
                }
            } else {
                Ok(())
            }
        };
        #[cfg(windows)]
        let terminated = self.job.terminate();
        let _ = self.child.kill();
        let status = self.child.wait();
        terminated?;
        status
    }
}

impl Drop for BoundedChild {
    fn drop(&mut self) {
        if !self.finished {
            let _ = self.finish();
        }
    }
}

pub fn run_output_timeout(cmd: &mut Command, timeout: Duration) -> io::Result<Output> {
    run_output_timeout_limited(cmd, timeout, 16 * 1024 * 1024)
}

#[cfg(unix)]
fn prepare(pipe: &impl std::os::fd::AsRawFd) -> io::Result<()> {
    let fd = pipe.as_raw_fd();
    // SAFETY: fd belongs to the live pipe; fcntl sets its nonblocking read mode.
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(unix)]
fn read_available(pipe: &mut impl Read, out: &mut [u8]) -> io::Result<usize> {
    pipe.read(out)
}

#[cfg(windows)]
use windows::read_available;

struct Capture<P> {
    pipe: P,
    bytes: Vec<u8>,
    eof: bool,
}

impl<P> Capture<P> {
    fn new(pipe: P) -> Self {
        Self {
            pipe,
            bytes: Vec::new(),
            eof: false,
        }
    }
}

#[cfg(unix)]
trait Pipe: Read + std::os::fd::AsRawFd {}
#[cfg(unix)]
impl<T: Read + std::os::fd::AsRawFd> Pipe for T {}
#[cfg(windows)]
trait Pipe: Read + std::os::windows::io::AsRawHandle {}
#[cfg(windows)]
impl<T: Read + std::os::windows::io::AsRawHandle> Pipe for T {}

impl<P: Pipe> Capture<P> {
    fn poll(&mut self, limit: usize) -> io::Result<bool> {
        if self.eof {
            return Ok(false);
        }
        let mut chunk = [0u8; 8192];
        match read_available(&mut self.pipe, &mut chunk) {
            Ok(0) => {
                self.eof = true;
                Ok(false)
            }
            Ok(len) => {
                if len > limit.saturating_sub(self.bytes.len()) {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "Process output exceeds limit",
                    ));
                }
                self.bytes.extend_from_slice(&chunk[..len]);
                Ok(true)
            }
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                ) =>
            {
                Ok(false)
            }
            Err(error) => Err(error),
        }
    }
}

pub fn run_output_timeout_limited(
    cmd: &mut Command,
    timeout: Duration,
    limit: usize,
) -> io::Result<Output> {
    let started = Instant::now();
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = BoundedChild::spawn(cmd)?;
    let mut stdout = Capture::new(child.stdout().ok_or(io::ErrorKind::BrokenPipe)?);
    let mut stderr = Capture::new(child.stderr().ok_or(io::ErrorKind::BrokenPipe)?);
    #[cfg(unix)]
    {
        prepare(&stdout.pipe)?;
        prepare(&stderr.pipe)?;
    }
    loop {
        if started.elapsed() >= timeout {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("timed out after {}s", timeout.as_secs()),
            ));
        }
        // Drain one bounded chunk from each stream per iteration to avoid pipe starvation.
        let read_stdout = stdout.poll(limit)?;
        let read_stderr = stderr.poll(limit)?;
        if child.exited()? && stdout.eof && stderr.eof {
            return Ok(Output {
                status: child.finish()?,
                stdout: stdout.bytes,
                stderr: stderr.bytes,
            });
        }
        if !read_stdout && !read_stderr {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn timed_out_process_cannot_hold_the_caller_with_inherited_pipes() {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "sleep 3 & wait"]);
        let started = Instant::now();
        let error = run_output_timeout(&mut cmd, Duration::from_millis(100)).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "timeout was extended by a descendant holding a pipe"
        );
    }

    #[test]
    fn successful_parent_exit_with_open_descendant_pipe_is_still_bounded() {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "sleep 2 & exit 0"]);
        let started = Instant::now();
        let error = run_output_timeout(&mut cmd, Duration::from_millis(100)).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(started.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn output_limit_stops_a_runaway_producer_before_deadline() {
        let mut cmd = Command::new("sh");
        cmd.args([
            "-c",
            "while :; do printf '012345678901234567890123456789'; done",
        ]);
        let started = Instant::now();
        let error = run_output_timeout_limited(&mut cmd, Duration::from_secs(3), 128).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "output cap was not enforced promptly"
        );
    }

    #[test]
    fn run_output_timeout_kills_hung_processes() {
        let mut cmd = Command::new("sleep");
        cmd.arg("5");
        let started = Instant::now();
        let err = run_output_timeout(&mut cmd, Duration::from_millis(100)).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
        assert!(started.elapsed() < Duration::from_secs(2));
        let mut cmd = Command::new("printf");
        cmd.arg("ok");
        let out = run_output_timeout(&mut cmd, Duration::from_secs(5)).unwrap();
        assert_eq!(out.stdout, b"ok");
    }
}

#[cfg(test)]
mod lifetime_tests {
    use super::*;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    const FIXTURE_ROLE: &str = "NEON_TEST_BOUNDED_PROCESS_ROLE";
    const FIXTURE_DIR: &str = "NEON_TEST_BOUNDED_PROCESS_DIR";
    const LEAF_DELAY: Duration = Duration::from_secs(4);

    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let dir = std::env::temp_dir().join(format!(
                "neon-bounded-child-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir(&dir).unwrap();
            Self(dir)
        }
        fn command(&self, role: &str) -> Command {
            fixture_command(role, &self.0)
        }
        fn ready(&self) {
            wait_ready(&self.0);
        }
        fn check_stopped(&self) {
            assert!(
                self.0.join("ready").is_file(),
                "descendant never executed fixture"
            );
            std::thread::sleep(LEAF_DELAY + Duration::from_millis(200));
            assert!(
                !self.0.join("escaped").exists(),
                "descendant kept running after caller finished"
            );
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn fixture_command(role: &str, dir: &Path) -> Command {
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.args([
            "--exact",
            "proc::lifetime_tests::descendant_fixture",
            "--nocapture",
        ])
        .env(FIXTURE_ROLE, role)
        .env(FIXTURE_DIR, dir);
        cmd
    }

    fn wait_ready(dir: &Path) {
        let deadline = Instant::now() + Duration::from_secs(3);
        while !dir.join("ready").is_file() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            dir.join("ready").is_file(),
            "descendant never reached fixture"
        );
    }

    #[test]
    #[allow(
        clippy::zombie_processes,
        reason = "Fixture intentionally exits or is killed before its child, testing outer process-tree ownership"
    )]
    fn descendant_fixture() {
        let Ok(role) = std::env::var(FIXTURE_ROLE) else {
            return;
        };
        let dir = PathBuf::from(std::env::var_os(FIXTURE_DIR).unwrap());
        if role == "leaf" {
            std::fs::write(dir.join("ready"), b"ready").unwrap();
            std::thread::sleep(LEAF_DELAY);
            std::fs::write(dir.join("escaped"), b"escaped").unwrap();
            return;
        }
        let _leaf = fixture_command("leaf", &dir).spawn().unwrap();
        wait_ready(&dir);
        match role.as_str() {
            "parent-exit" => (),
            "parent-limit" => {
                print!("{}", "x".repeat(8192));
                std::thread::sleep(Duration::from_secs(10));
            }
            "parent-wait" => std::thread::sleep(Duration::from_secs(10)),
            _ => panic!("invalid process fixture"),
        }
    }

    #[test]
    fn inherited_pipes_timeout_terminates_descendant_after_leader_exit() {
        let fixture = Fixture::new();
        let started = Instant::now();
        let err = run_output_timeout(&mut fixture.command("parent-exit"), Duration::from_secs(3))
            .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
        assert!(started.elapsed() < Duration::from_secs(4));
        fixture.check_stopped();
    }

    #[test]
    fn capped_output_terminates_tree_and_drains_both_pipes() {
        let fixture = Fixture::new();
        let err = run_output_timeout_limited(
            &mut fixture.command("parent-limit"),
            Duration::from_secs(5),
            1024,
        )
        .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        fixture.check_stopped();
    }

    #[test]
    fn owner_drop_cancels_only_its_tree() {
        let fixture = Fixture::new();
        let unrelated = Fixture::new();
        let unrelated_child = unrelated
            .command("leaf")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let child = BoundedChild::spawn(
            fixture
                .command("parent-wait")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null()),
        )
        .unwrap();
        fixture.ready();
        drop(child);
        fixture.check_stopped();
        let mut unrelated_child = unrelated_child;
        assert!(unrelated_child.wait().unwrap().success());
        assert!(
            unrelated.0.join("escaped").is_file(),
            "unrelated process was terminated"
        );
    }

    #[test]
    fn successful_leader_reaps_its_still_running_descendant() {
        let fixture = Fixture::new();
        let mut child = BoundedChild::spawn(
            fixture
                .command("parent-exit")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null()),
        )
        .unwrap();
        fixture.ready();
        let deadline = Instant::now() + Duration::from_secs(3);
        while !child.exited().unwrap() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(child.finish().unwrap().success());
        fixture.check_stopped();
    }
}
