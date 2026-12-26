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
            break;
        }
        let remaining = limit.saturating_add(1).saturating_sub(output.len());
        output.extend_from_slice(&chunk[..len.min(remaining)]);
    }
    if output.len() > limit {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Process output exceeds limit",
        ));
    }
    Ok(output)
}

pub fn run_output_timeout_limited(
    cmd: &mut Command,
    timeout: Duration,
    limit: usize,
) -> io::Result<Output> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn()?;
    let stdout_pipe = child.stdout.take().ok_or(io::ErrorKind::BrokenPipe)?;
    let stderr_pipe = child.stderr.take().ok_or(io::ErrorKind::BrokenPipe)?;
    let stdout_thread = std::thread::spawn(move || read_bounded(stdout_pipe, limit));
    let stderr_thread = std::thread::spawn(move || read_bounded(stderr_pipe, limit));
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if started.elapsed() < timeout => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = stdout_thread.join();
                let _ = stderr_thread.join();
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!("timed out after {}s", timeout.as_secs()),
                ));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = stdout_thread.join();
                let _ = stderr_thread.join();
                return Err(e);
            }
        }
    };
    Ok(Output {
        status,
        stdout: stdout_thread.join().map_err(|_| io::ErrorKind::Other)??,
        stderr: stderr_thread.join().map_err(|_| io::ErrorKind::Other)??,
    })
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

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
