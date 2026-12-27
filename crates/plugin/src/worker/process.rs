use std::io;
#[cfg(not(windows))]
use std::io::Read;
use std::process::{Child, ChildStdout, Command, ExitStatus};

#[cfg(unix)]
#[path = "../../../unix_process.rs"]
mod unix;

#[cfg(windows)]
#[path = "../../../windows_process.rs"]
mod windows;

pub struct Process {
    child: Child,
    finished: bool,
    #[cfg(windows)]
    job: windows::Job,
}

impl Process {
    pub fn spawn(cmd: &mut Command) -> io::Result<Self> {
        neon_core::child_env::strip_secrets(cmd, false);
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

    pub fn stdout(&mut self) -> Option<ChildStdout> {
        self.child.stdout.take()
    }

    pub fn exited(&mut self) -> io::Result<bool> {
        #[cfg(unix)]
        {
            match unix::observed_exit(self.child.id()) {
                Err(error) if error.raw_os_error() == Some(libc::ECHILD) => {
                    self.finished = true;
                    Err(error)
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => Ok(false),
                result => result,
            }
        }
        #[cfg(not(unix))]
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
        {
            unix::finish_child(&mut self.child)
        }
        #[cfg(windows)]
        {
            let terminated = self.job.terminate();
            let _ = self.child.kill();
            let status = self.child.wait();
            terminated?;
            status
        }
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        if !self.finished {
            let _ = self.finish();
        }
    }
}

pub fn prepare_stdout(stdout: &ChildStdout) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        let fd = stdout.as_raw_fd();
        // SAFETY: fd belongs to the live pipe; F_GETFL has no third argument.
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
        // SAFETY: F_SETFL accepts the updated integer descriptor status flags.
        if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
            return Err(io::Error::last_os_error());
        }
    }
    #[cfg(not(unix))]
    let _ = stdout;
    Ok(())
}

pub fn read_stdout(stdout: &mut ChildStdout, out: &mut [u8]) -> io::Result<usize> {
    #[cfg(windows)]
    {
        windows::read_available(stdout, out)
    }
    #[cfg(not(windows))]
    stdout.read(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use std::process::Stdio;
    use std::time::{Duration, Instant};

    const ROLE: &str = "NEON_TEST_PLUGIN_CHILD_ROLE";
    const DIRECTORY: &str = "NEON_TEST_PLUGIN_CHILD_DIRECTORY";

    fn fixture(role: &str, directory: &Path) -> Command {
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.args([
            "--exact",
            "worker::process::tests::fixture_child",
            "--nocapture",
        ])
        .env(ROLE, role)
        .env(DIRECTORY, directory)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
        cmd
    }

    #[test]
    fn fixture_child() {
        let Some(role) = std::env::var_os(ROLE) else {
            return;
        };
        let directory = std::path::PathBuf::from(std::env::var_os(DIRECTORY).unwrap());
        if role == "leader" {
            let mut child = fixture("writer", &directory).spawn().unwrap();
            let _ = child.wait();
        } else if role == "writer" {
            std::fs::write(directory.join("ready"), b"started").unwrap();
            let deadline = Instant::now() + Duration::from_secs(10);
            while !directory.join("trigger").is_file() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(5));
            }
            if directory.join("trigger").is_file() {
                std::fs::write(directory.join("late-write"), b"escaped").unwrap();
            }
        } else {
            panic!("unexpected fixture role");
        }
    }

    #[test]
    fn owned_process_cancellation_stops_a_started_grandchild() {
        let directory =
            std::env::temp_dir().join(format!("neon-plugin-job-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir(&directory).unwrap();
        let mut process = Process::spawn(&mut fixture("leader", &directory)).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !directory.join("ready").is_file() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            directory.join("ready").is_file(),
            "grandchild never started"
        );
        assert!(
            !directory.join("late-write").exists(),
            "fixture completed before cancellation"
        );
        process.finish().unwrap();
        std::fs::write(directory.join("trigger"), b"after cancellation").unwrap();
        std::thread::sleep(Duration::from_millis(900));
        assert!(
            !directory.join("late-write").exists(),
            "owned grandchild escaped cancellation"
        );
        std::fs::remove_dir_all(directory).unwrap();
    }
}
