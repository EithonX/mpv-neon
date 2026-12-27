use std::io;
use std::process::{Child, ExitStatus};

pub fn observed_exit(pid: u32) -> io::Result<bool> {
    if pid <= 1 || pid > libc::pid_t::MAX as u32 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Invalid child PID",
        ));
    }
    let mut info = std::mem::MaybeUninit::<libc::siginfo_t>::zeroed();
    // SAFETY: waitid observes our direct child without releasing its PID.
    let rc = unsafe {
        libc::waitid(
            libc::P_PID,
            pid as libc::id_t,
            info.as_mut_ptr(),
            libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
        )
    };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: waitid succeeded; zero initialization also covers an empty observation.
    let info = unsafe { info.assume_init() };
    // macOS may report a stopped child despite WEXITED.
    Ok(unsafe { info.si_pid() } == pid as libc::pid_t
        && matches!(
            info.si_code,
            libc::CLD_EXITED | libc::CLD_KILLED | libc::CLD_DUMPED
        ))
}

fn observed_exit_retry(pid: u32) -> io::Result<bool> {
    for _ in 0..4 {
        match observed_exit(pid) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => (),
            result => return result,
        }
    }
    Err(io::Error::from(io::ErrorKind::Interrupted))
}

fn terminate_group(pid: u32) -> io::Result<()> {
    // Confirm the direct child is still waitable before addressing its group.
    observed_exit_retry(pid)?;
    // SAFETY: this is the unreaped leader of the private group established at spawn.
    if unsafe { libc::kill(-(pid as libc::pid_t), libc::SIGKILL) } == 0 {
        return Ok(());
    }
    let error = io::Error::last_os_error();
    if error.raw_os_error() == Some(libc::ESRCH) {
        return Ok(());
    }
    #[cfg(target_os = "macos")]
    if error.raw_os_error() == Some(libc::EPERM) {
        // XNU excludes zombies when signalling explicit process groups. An all-zombie
        // group can therefore return EPERM, even when its only member is our child.
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(100);
        loop {
            if observed_exit_retry(pid)? && macos_group_contains_only_leader(pid) {
                return Ok(());
            }
            if std::time::Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
    Err(error)
}

pub fn finish_child(child: &mut Child) -> io::Result<ExitStatus> {
    let pid = child.id();
    let terminated = terminate_group(pid);
    if terminated
        .as_ref()
        .is_err_and(|error| error.raw_os_error() == Some(libc::ECHILD))
    {
        return Err(terminated.unwrap_err());
    }
    // Never address the leader after another waiter has released it; when a group
    // signal fails, still terminate our direct child if we can prove it is waitable.
    if !observed_exit_retry(pid)?
        && let Err(error) = child.kill()
        && error.raw_os_error() != Some(libc::ESRCH)
    {
        return Err(terminated.err().unwrap_or(error));
    }
    let status = child.wait()?;
    terminated?;
    Ok(status)
}

#[cfg(target_os = "macos")]
fn macos_group_contains_only_leader(pid: u32) -> bool {
    let mut members = [0 as libc::pid_t; 2];
    // SAFETY: the live count buffer can hold two process IDs. The API enumerates
    // both live and zombie members; an incomplete/error result must not be accepted.
    let count = unsafe {
        libc::proc_listpgrppids(
            pid as libc::pid_t,
            members.as_mut_ptr().cast(),
            std::mem::size_of_val(&members) as i32,
        )
    };
    count == 1 && members[0] == pid as libc::pid_t
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    #[test]
    fn completed_group_leader_is_reaped_after_successful_cleanup() {
        let mut child = Command::new("sh")
            .args(["-c", "printf ok"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .process_group(0)
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        while !observed_exit(child.id()).unwrap() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(observed_exit(child.id()).unwrap());
        assert!(
            observed_exit(child.id()).unwrap(),
            "leader was prematurely reaped"
        );
        let mut stdout = child.stdout.take().unwrap();
        assert!(finish_child(&mut child).unwrap().success());
        let mut output = String::new();
        stdout.read_to_string(&mut output).unwrap();
        assert_eq!(output, "ok");
        assert_eq!(
            terminate_group(child.id()).unwrap_err().raw_os_error(),
            Some(libc::ECHILD)
        );
    }

    #[test]
    fn exited_leader_cleanup_still_terminates_pipe_holding_descendants() {
        let mut child = Command::new("sh")
            .args(["-c", "sleep 3 & printf ok; exit 0"])
            .stdout(Stdio::piped())
            .process_group(0)
            .spawn()
            .unwrap();
        let mut stdout = child.stdout.take().unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        while !observed_exit(child.id()).unwrap() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(observed_exit(child.id()).unwrap());
        let started = Instant::now();
        assert!(finish_child(&mut child).unwrap().success());
        let mut output = String::new();
        stdout.read_to_string(&mut output).unwrap();
        assert_eq!(output, "ok");
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "descendant held the pipe"
        );
    }

    #[test]
    fn stopped_child_is_not_a_completed_process() {
        let mut child = Command::new("sh")
            .args(["-c", "kill -STOP $$; exit 0"])
            .stdin(Stdio::null())
            .process_group(0)
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut stopped = false;
        while Instant::now() < deadline {
            let mut info = std::mem::MaybeUninit::<libc::siginfo_t>::zeroed();
            // SAFETY: inspect our direct child without reaping.
            let rc = unsafe {
                libc::waitid(
                    libc::P_PID,
                    child.id() as libc::id_t,
                    info.as_mut_ptr(),
                    libc::WSTOPPED | libc::WNOHANG | libc::WNOWAIT,
                )
            };
            if rc == 0 && unsafe { info.assume_init() }.si_code == libc::CLD_STOPPED {
                stopped = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let was_exited = observed_exit(child.id());
        let status = finish_child(&mut child).unwrap();
        assert!(stopped);
        assert!(!was_exited.unwrap());
        assert!(!status.success());
    }
}
