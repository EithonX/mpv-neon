use std::io::{self, Read};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

pub fn run_output_timeout(cmd: &mut Command, timeout: Duration) -> io::Result<Output> {
    run_output_timeout_limited(cmd, timeout, 16 * 1024 * 1024)
}

fn read_bounded(mut pipe: impl Read, limit: usize) -> io::Result<Vec<u8>> {
    let mut output = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        let len = pipe.read(&mut chunk)?;
        if len == 0 {
            return Ok(output);
        }
        if len > limit.saturating_sub(output.len()) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Process output exceeds limit",
            ));
        }
        output.extend_from_slice(&chunk[..len]);
    }
}

fn terminate(child: &mut std::process::Child) {
    #[cfg(unix)]
    {
        let pid = child.id();
        if pid > 1 {
            // SAFETY: a live child spawned below is the leader of its own process group.
            unsafe {
                libc::kill(-(pid as libc::pid_t), libc::SIGKILL);
            }
        }
    }
    let _ = child.kill();
    let _ = child.wait();
}

pub fn run_output_timeout_limited(
    cmd: &mut Command,
    timeout: Duration,
    limit: usize,
) -> io::Result<Output> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    let mut child = cmd.spawn()?;
    let stdout_pipe = child.stdout.take().ok_or(io::ErrorKind::BrokenPipe)?;
    let stderr_pipe = child.stderr.take().ok_or(io::ErrorKind::BrokenPipe)?;
    let mut stdout_thread = Some(std::thread::spawn(move || read_bounded(stdout_pipe, limit)));
    let mut stderr_thread = Some(std::thread::spawn(move || read_bounded(stderr_pipe, limit)));
    let started = Instant::now();
    let mut status = None;
    let mut stdout = None;
    let mut stderr = None;
    loop {
        for (slot, thread) in [
            (&mut stdout, &mut stdout_thread),
            (&mut stderr, &mut stderr_thread),
        ] {
            if thread
                .as_ref()
                .is_some_and(std::thread::JoinHandle::is_finished)
            {
                match thread
                    .take()
                    .expect("reader finished")
                    .join()
                    .map_err(|_| io::ErrorKind::Other.into())
                    .and_then(|result| result)
                {
                    Ok(bytes) => *slot = Some(bytes),
                    Err(error) => {
                        if status.is_none() {
                            terminate(&mut child);
                        }
                        return Err(error);
                    }
                }
            }
        }
        if status.is_none() {
            match child.try_wait() {
                Ok(result) => status = result,
                Err(error) => {
                    terminate(&mut child);
                    return Err(error);
                }
            }
        }
        if let (Some(status), Some(_), Some(_)) = (status, stdout.as_ref(), stderr.as_ref()) {
            let stdout = stdout.take().ok_or(io::ErrorKind::BrokenPipe)?;
            let stderr = stderr.take().ok_or(io::ErrorKind::BrokenPipe)?;
            return Ok(Output {
                status,
                stdout,
                stderr,
            });
        }
        if started.elapsed() >= timeout {
            if status.is_none() {
                terminate(&mut child);
            }
            // A descendant can inherit the pipes even after the direct child exits.
            // Never block the caller by joining a reader that has not finished.
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("timed out after {}s", timeout.as_secs()),
            ));
        }
        std::thread::sleep(Duration::from_millis(10));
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
