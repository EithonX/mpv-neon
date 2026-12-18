#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::time::{Duration, Instant};

struct Fixture(PathBuf);

impl Fixture {
    fn new(name: &str) -> Self {
        let root =
            std::env::temp_dir().join(format!("neon-calibration-{name}-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        fs::create_dir(root.join("bin")).unwrap();
        let fixture = Self(root);
        fixture.tool("ffmpeg", "#!/bin/sh\nfor arg do :; done\ntouch \"$arg\"\n");
        assert!(fixture.run("apply").status.success());
        let path = fixture.0.join("install/neon.toml");
        let original = fs::read_to_string(&path).unwrap();
        let edited = original
            .lines()
            .map(|line| {
                if line.starts_with("calibrated_tier = ") {
                    "calibrated_tier = \"high\""
                } else {
                    line
                }
            })
            .collect::<Vec<_>>()
            .join("\n");
        fs::write(path, format!("{edited}\n")).unwrap();
        fixture
    }

    fn tool(&self, name: &str, script: &str) {
        let path = self.0.join("bin").join(name);
        fs::write(&path, script).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn command(&self, name: &str) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_neon"));
        let path = format!(
            "{}:{}",
            self.0.join("bin").display(),
            std::env::var("PATH").unwrap()
        );
        cmd.args(["--dir"])
            .arg(self.0.join("install"))
            .arg(name)
            .env("PATH", path)
            .env("NO_COLOR", "1");
        cmd
    }

    fn run(&self, name: &str) -> Output {
        self.command(name).output().unwrap()
    }

    fn config(&self) -> Vec<u8> {
        fs::read(self.0.join("install/neon.toml")).unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn escape_preserves_existing_configuration() {
    let f = Fixture::new("escape");
    f.tool(
        "mpv",
        r#"#!/bin/sh
for arg do
    case "$arg" in --script=*) script=${arg#--script=};; esac
done
out=$(sed -n 's/^local out_path = \[=\[\(.*\)\]=\]$/\1/p' "$script")
printf 'aborted\n' > "$out"
"#,
    );
    let before = f.config();
    let result = f.run("calibrate");
    assert_eq!(f.config(), before);
    assert_eq!(result.status.code(), Some(130));
    assert!(String::from_utf8_lossy(&result.stdout).contains("cancelled"));
}

#[test]
fn terminal_interrupt_stops_child_and_preserves_configuration() {
    let f = Fixture::new("interrupt");
    let marker = f.0.join("started");
    f.tool(
        "mpv",
        &format!(
            "#!/bin/sh\necho $$ > '{}'\nexec sleep 30\n",
            marker.display()
        ),
    );
    let before = f.config();
    let mut child = f.command("calibrate").spawn().unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !marker.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    if !marker.exists() {
        let _ = child.kill();
        let _ = child.wait();
        panic!("benchmark child did not start");
    }
    let pid = fs::read_to_string(marker).unwrap();
    assert!(
        Command::new("kill")
            .args(["-INT", &child.id().to_string()])
            .status()
            .unwrap()
            .success()
    );
    let status = child.wait().unwrap();
    let still_running = Command::new("kill")
        .args(["-0", pid.trim()])
        .output()
        .unwrap()
        .status
        .success();
    if still_running {
        let _ = Command::new("kill").args(["-KILL", pid.trim()]).status();
    }
    assert_eq!(f.config(), before);
    assert_eq!(status.code(), Some(130));
    assert!(!still_running);
}
