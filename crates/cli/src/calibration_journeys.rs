use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::time::{Duration, Instant};

#[test]
#[ignore = "subprocess entry point for calibration journey tests"]
fn child() {
    use clap::Parser;
    use sha2::{Digest, Sha256};
    let args: Vec<_> = std::env::args_os()
        .skip_while(|arg| arg != "--")
        .skip(1)
        .collect();
    assert!(
        !args.is_empty(),
        "calibration child requires explicit test command"
    );
    let mut manifest =
        neon_core::manifest::Manifest::from_json_str(include_str!("../../../manifest.json"))
            .unwrap();
    let fixture_hash = hex::encode(Sha256::digest(b"//!HOOK LUMA\n"));
    for asset in &mut manifest.assets {
        if asset.kind == neon_core::manifest::AssetKind::Shader {
            asset.sha256 = fixture_hash.clone();
        }
    }
    super::calibrate::set_test_shader_pins(neon_core::shader_assets::ShaderPins::from_manifest(
        &manifest,
    ));
    let cli = super::Cli::parse_from(std::iter::once(std::ffi::OsString::from("neon")).chain(args));
    let status = super::run_cli(cli);
    let code = if status == std::process::ExitCode::SUCCESS {
        0
    } else if status == std::process::ExitCode::from(130) {
        130
    } else if status == std::process::ExitCode::from(143) {
        143
    } else {
        1
    };
    std::process::exit(code);
}

struct Fixture(PathBuf);

impl Fixture {
    fn new(name: &str) -> Self {
        let root =
            std::env::temp_dir().join(format!("neon-calibration-{name}-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        fs::create_dir(root.join("bin")).unwrap();
        let fixture = Self(root);
        fixture.tool(
            "ffmpeg",
            "#!/bin/sh\nfor arg do :; done\nprintf x > \"$arg\"\n",
        );
        fs::create_dir_all(fixture.0.join("install")).unwrap();
        fs::write(
            fixture.0.join("install/neon.toml"),
            "schema_version = 1\n[hardware]\ncalibrated_tier = \"high\"\n",
        )
        .unwrap();
        assert!(fixture.run("apply").status.success());
        fixture
    }

    fn tool(&self, name: &str, script: &str) {
        let path = self.0.join("bin").join(name);
        fs::write(&path, script).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn command(&self, name: &str) -> Command {
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.args([
            "--exact",
            "calibration_journeys::child",
            "--ignored",
            "--nocapture",
            "--",
        ]);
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

    fn shaders(&self) {
        let dir = self.0.join("install/shaders");
        fs::create_dir_all(&dir).unwrap();
        for name in [
            "CfL_Prediction_Lite.glsl",
            "ArtCNN_C4F16.glsl",
            "CfL_Prediction.glsl",
            "ArtCNN_C4F32.glsl",
        ] {
            fs::write(dir.join(name), "//!HOOK LUMA\n").unwrap();
        }
    }

    fn mpv_result(&self, body: &str) {
        let filter = r#"
if grep -Eq '^(balanced|high|lite) ' "$out"; then
    tier=$(sed -n 's/^local phase_tier = \[=\[\(.*\)\]=\]$/\1/p' "$script")
    fps=$(sed -n 's/^local phase_fps = //p' "$script")
    printf '%s %s\n' "$tier" "$fps" >> "$(dirname "$0")/phase-log"
    awk -v tier="$tier" -v fps="$fps" '
        $1=="fast" { rate=60; next }
        $1==tier && (rate==60 ? fps==60 : fps==24) { print $0, $2; found=1 }
        END { if (!found) print "unmeasured fixture phase unavailable" }
    ' "$out" > "$out.phase"
    mv "$out.phase" "$out"
fi
"#;
        self.tool(
            "mpv",
            &format!(
                "#!/bin/sh\ntouch '{}'\nfor arg do\n    case \"$arg\" in --script=*) script=${{arg#--script=}};; esac\ndone\nout=$(sed -n 's/^local out_path = \\[=\\[\\(.*\\)\\]=\\]$/\\1/p' \"$script\")\n{body}\n{filter}\n",
                self.0.join("mpv-called").display()
            ),
        );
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
    f.shaders();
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
    assert!(String::from_utf8_lossy(&result.stderr).contains("cancelled"));
}

#[test]
fn terminal_interrupt_stops_child_and_preserves_configuration() {
    let f = Fixture::new("interrupt");
    f.shaders();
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
    let pid = pid.trim();
    let mut still_running = true;
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        let zombie = fs::read_to_string(format!("/proc/{pid}/stat"))
            .is_ok_and(|stat| stat.rsplit(") ").next().is_some_and(|s| s.starts_with('Z')));
        still_running = !zombie
            && Command::new("kill")
                .args(["-0", pid])
                .output()
                .unwrap()
                .status
                .success();
        if !still_running {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    if still_running {
        let _ = Command::new("kill").args(["-KILL", pid.trim()]).status();
    }
    assert_eq!(f.config(), before);
    assert_eq!(status.code(), Some(130));
    assert!(!still_running);
}

#[test]
fn early_quit_after_start_preserves_existing_configuration() {
    let f = Fixture::new("early-quit");
    f.shaders();
    f.mpv_result("printf 'started\\n' > \"$out\"");
    let before = f.config();
    let result = f.run("calibrate");
    assert_eq!(f.config(), before);
    assert_eq!(result.status.code(), Some(130));
    assert!(String::from_utf8_lossy(&result.stderr).contains("cancelled"));
}

#[test]
fn missing_shaders_skip_benchmark_window() {
    let f = Fixture::new("missing-shaders");
    f.mpv_result(
        "printf 'lite 4.0 0 40 1920 1080 gpu-next vulkan 1 1280 720 3 0 4.0 0 1\\n' > \"$out\"",
    );
    let before = f.config();
    let result = f.run("calibrate");
    assert_eq!(result.status.code(), Some(1));
    assert_eq!(f.config(), before);
    assert!(!f.0.join("mpv-called").exists());
    assert!(String::from_utf8_lossy(&result.stderr).contains("Benchmark shaders missing"));
}

#[test]
fn corrupt_config_fails_before_benchmark_window() {
    let f = Fixture::new("corrupt-config");
    f.shaders();
    fs::write(f.0.join("install/neon.toml"), "not = [valid\n").unwrap();
    f.mpv_result("printf 'aborted\\n' > \"$out\"");
    let before = f.config();
    let result = f.run("calibrate");
    assert_eq!(result.status.code(), Some(1));
    assert!(!f.0.join("mpv-called").exists());
    assert_eq!(f.config(), before);
}

#[test]
fn empty_sample_skips_benchmark_window() {
    let f = Fixture::new("empty-sample");
    f.shaders();
    f.tool("ffmpeg", "#!/bin/sh\nfor arg do :; done\n: > \"$arg\"\n");
    f.mpv_result("printf 'balanced 10.0 0 40 1920 1080 gpu-next vulkan 1 1280 720 9 0 10.0 0 1\\nlite 4.0 0 40 1920 1080 gpu-next vulkan 1 1280 720 3 0 4.0 0 1\\n' > \"$out\"");
    let before = f.config();
    let result = f.run("calibrate");
    assert_eq!(result.status.code(), Some(1));
    assert_eq!(f.config(), before);
    assert!(!f.0.join("mpv-called").exists());
    assert!(String::from_utf8_lossy(&result.stderr).contains("Sample generation failed"));
}

#[test]
fn unverified_shader_passes_leave_the_previous_calibration_untouched() {
    let f = Fixture::new("shader-failure");
    f.shaders();
    f.mpv_result("printf 'balanced 4.0 0 40 1920 1080 gpu-next vulkan 1 1280 720 3 1 4.0 0 1\\nlite 4.0 0 40 1920 1080 gpu-next vulkan 1 1280 720 3 0 4.0 0 1\\n' > \"$out\"");
    let before = f.config();
    let result = f.run("calibrate");
    assert_eq!(result.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(
        stderr.contains("Shader passes could not be confirmed"),
        "{stderr}"
    );
    assert_eq!(f.config(), before);
}

#[test]
fn unsustained_lite_baseline_does_not_replace_previous_calibration() {
    let f = Fixture::new("lite-missed-deadline");
    f.shaders();
    f.mpv_result("printf 'balanced 45.0 3 40 1920 1080 gpu-next vulkan 1 1280 720 9 0 50 0 1\\nlite 43.0 3 40 1920 1080 gpu-next vulkan 1 1280 720 3 0 49 0 1\\n' > \"$out\"");
    let before = f.config();
    let result = f.run("calibrate");
    assert_eq!(result.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&result.stderr)
            .contains("Lite baseline missed the 24 fps deadline")
    );
    assert_eq!(f.config(), before);
}

#[test]
fn impossible_samples_are_rejected() {
    let f = Fixture::new("impossible-samples");
    f.shaders();
    f.mpv_result("printf 'lite 4.0 0 999 1920 1080 gpu-next vulkan 1 1280 720 3 0 4.0 0 1\\nbalanced 10.0 0 999 1920 1080 gpu-next vulkan 1 1280 720 9 0 10.0 0 1\\n' > \"$out\"");
    let before = f.config();
    let result = f.run("calibrate");
    assert_eq!(result.status.code(), Some(1));
    assert_eq!(f.config(), before);
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(stderr.contains("benchmark data invalid"), "{stderr}");
    assert!(!stderr.contains("balanced 10.0ms"), "{stderr}");
}

#[test]
fn terminal_interrupt_reaps_child_process_tree() {
    let f = Fixture::new("interrupt-tree");
    f.shaders();
    let marker = f.0.join("grandchild");
    f.tool(
        "mpv",
        &format!(
            "#!/bin/sh\nsleep 30 &\necho $! > '{}'\nwait\n",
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
        panic!("benchmark grandchild did not start");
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
    let pid = pid.trim();
    let mut still_running = true;
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        let zombie = fs::read_to_string(format!("/proc/{pid}/stat"))
            .is_ok_and(|stat| stat.rsplit(") ").next().is_some_and(|s| s.starts_with('Z')));
        still_running = !zombie
            && Command::new("kill")
                .args(["-0", pid])
                .output()
                .unwrap()
                .status
                .success();
        if !still_running {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    if still_running {
        let _ = Command::new("kill").args(["-KILL", pid.trim()]).status();
    }
    assert_eq!(f.config(), before);
    assert_eq!(status.code(), Some(130));
    assert!(!still_running);
}

#[test]
fn empty_result_on_clean_exit_preserves_existing_configuration() {
    let f = Fixture::new("empty-result");
    f.shaders();
    f.mpv_result(": > \"$out\"");
    let before = f.config();
    let result = f.run("calibrate");
    assert_eq!(f.config(), before);
    assert_eq!(result.status.code(), Some(130));
    assert!(String::from_utf8_lossy(&result.stderr).contains("cancelled"));
}

#[test]
fn clamped_window_leaves_previous_calibration_untouched() {
    let f = Fixture::new("clamped");
    f.shaders();
    let before = f.config();
    f.mpv_result("printf 'window 1366 768 1\\n' > \"$out\"");
    let result = f.run("calibrate");
    assert_eq!(result.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&result.stderr).contains("1366x768"));
    assert_eq!(before, f.config());
}

#[test]
fn smaller_window_retries_with_a_distinct_source_and_preserves_scaling() {
    let f = Fixture::new("compact-session");
    f.shaders();
    let dir = f.0.join("install");
    fs::write(dir.join("neon.toml"), "schema_version = 2\n").unwrap();
    let normal = "balanced 5 0 40 1200 675 gpu-next vulkan 1 854 480 9 0 7 0 1\nlite 2 0 40 1200 675 gpu-next vulkan 1 854 480 3 0 4 0 1";
    f.mpv_result(&format!(
        r#"if grep -q 'source_width,source_height=854,480' "$script"; then
printf '{normal}\nfast\n{normal}\n' > "$out"
else
printf 'window 1200 675 1\n' > "$out"
fi"#
    ));
    let result = f.run("calibrate");
    assert!(result.status.success(), "{result:?}");
    let profile = neon_core::workload::Workload::load(&dir).unwrap();
    assert_eq!(profile.source, [854, 480]);
    assert_eq!(
        profile.limit([854, 480], [1200, 675], 24., "vulkan"),
        Some(profile.cinema)
    );
    assert_eq!(
        profile.limit([1920, 1080], [1920, 1080], 24., "vulkan"),
        None
    );
}

#[test]
fn schema_two_retains_independent_rates_across_apply_and_interrupted_retest() {
    let f = Fixture::new("workload-record");
    f.shaders();
    let dir = f.0.join("install");
    let raw = "schema_version = 2\n# keep this comment\n";
    fs::write(dir.join("neon.toml"), raw).unwrap();
    let normal = "balanced 5 0 40 1920 1080 gpu-next vulkan 1 1280 720 9 0 7 0 1\nlite 2 0 40 1920 1080 gpu-next vulkan 1 1280 720 3 0 4 0 1";
    let fast = normal.replace("9 0 7", "9 0 18");
    f.mpv_result(&format!("printf '{normal}\\nfast\\n{fast}\\n' > \"$out\""));
    let result = f.run("calibrate");
    assert!(result.status.success(), "{result:?}");
    assert!(f.run("apply").status.success());
    let profile = neon_core::workload::Workload::load(&dir).unwrap();
    assert_eq!(profile.cinema.as_str(), "balanced");
    assert_eq!(profile.fast.as_str(), "lite");
    assert_eq!(f.config(), raw.as_bytes());
    let record = dir.join("neon-calibration.json");
    let original = fs::read(&record).unwrap();
    f.mpv_result("printf 'aborted' > \"$out\"");
    f.run("calibrate");
    assert_eq!(fs::read(&record).unwrap(), original);
    let broken = normal.replace("9 0 7", "9 1 7");
    f.mpv_result(&format!("printf '{normal}\nfast\n{broken}\n' > \"$out\""));
    f.run("calibrate");
    assert_eq!(fs::read(&record).unwrap(), original);
    f.mpv_result(&format!("printf '{broken}\nfast\n{normal}\n' > \"$out\""));
    f.run("calibrate");
    assert_eq!(fs::read(&record).unwrap(), original);
    fs::copy(&record, dir.join("neon-battery.json")).unwrap();
    assert!(neon_core::workload::Workload::load_battery(&dir).is_some());
    fs::create_dir_all(dir.join("fonts")).unwrap();
    fs::write(dir.join("fonts/test.ttf"), "changed").unwrap();
    assert!(neon_core::workload::Workload::load(&dir).is_some());
    fs::write(dir.join("shaders/ArtCNN_C4F16.glsl"), "changed").unwrap();
    assert!(neon_core::workload::Workload::load(&dir).is_none());
}

#[test]
fn compact_measured_when_normal_workload_misses_deadline() {
    let f = Fixture::new("compact-after-normal");
    f.shaders();
    let dir = f.0.join("install");
    fs::write(dir.join("neon.toml"), "schema_version = 2\n").unwrap();
    let normal = "balanced 43 0 40 1920 1080 gpu-next vulkan 1 1280 720 9 0 45 0 1\nlite 4 0 40 1920 1080 gpu-next vulkan 1 1280 720 3 0 5 0 1";
    let compact = "balanced 22 0 40 1920 1080 gpu-next vulkan 1 854 480 9 0 27 0 1\nhigh 55 0 12 1920 1080 gpu-next vulkan 1 854 480 12 0 55 0 0\nlite 3 0 40 1920 1080 gpu-next vulkan 1 854 480 3 0 4 0 1";
    let chroma = "balanced 10 0 40 1920 1080 gpu-next vulkan 1 1280 720 5 0 12 0 1\nhigh 55 0 12 1920 1080 gpu-next vulkan 1 1280 720 6 0 55 0 0\nlite 4 0 40 1920 1080 gpu-next vulkan 1 1280 720 3 0 5 0 1";
    f.mpv_result(&format!(
        r#"if grep -Fq 'local workload_mode = [=[chroma]=]' "$script"; then
printf '{chroma}\nfast\n{chroma}\n' > "$out"
elif grep -q 'source_width,source_height=854,480' "$script"; then
printf '{compact}\nfast\n{compact}\n' > "$out"
else
printf '{normal}\nfast\n{normal}\n' > "$out"
fi"#
    ));
    let result = f.run("calibrate");
    assert!(result.status.success(), "{result:?}");
    use neon_core::{
        config::HardwareTier,
        workload::{Workload, WorkloadMode},
    };
    let profile = Workload::load(&dir).unwrap();
    assert_eq!(
        profile.source,
        [1280, 720],
        "do not overwrite a real 720p measurement"
    );
    assert_eq!(profile.cinema, HardwareTier::Lite);
    assert_eq!(profile.fast, HardwareTier::Lite);
    assert_eq!(
        profile.limit([1280, 720], [1920, 1080], 24., "vulkan"),
        Some(HardwareTier::Lite)
    );
    assert_eq!(profile.additional.len(), 2);
    let compact = profile
        .additional
        .iter()
        .find(|r| r.mode == WorkloadMode::SdAnimeUpscale)
        .unwrap();
    assert_eq!(compact.source, [854, 480]);
    assert_eq!(compact.cinema, HardwareTier::Balanced);
    assert_eq!(compact.fast, HardwareTier::Lite);
    assert_eq!(
        compact.limit([716, 428], [1806, 1080], 24., "vulkan"),
        Some(HardwareTier::Balanced)
    );
    assert_eq!(
        compact.limit([1280, 720], [1920, 1080], 24., "vulkan"),
        None
    );
    let chroma = profile
        .additional
        .iter()
        .find(|r| r.mode == WorkloadMode::ChromaUpscale720p)
        .unwrap();
    assert_eq!(chroma.source, [1280, 720]);
    assert_eq!(chroma.cinema, HardwareTier::Balanced);
    assert_eq!(chroma.fast, HardwareTier::Balanced);
    assert_eq!(profile.maximum_tier(), HardwareTier::Balanced);
    let output = String::from_utf8_lossy(&result.stderr);
    assert!(
        output.contains("rejected") && output.contains("720p") && output.contains("SD anime"),
        "{output}"
    );
}

#[test]
fn uncertain_shader_startup_is_reported_as_partial_not_measured_failure() {
    let f = Fixture::new("uncertain-shader-startup");
    f.shaders();
    let dir = f.0.join("install");
    fs::write(dir.join("neon.toml"), "schema_version = 2\n").unwrap();
    f.mpv_result(r#"
if grep -Fq 'local phase_tier = [=[balanced]=]' "$script"; then
    printf 'unmeasured renderer reported a shader error during startup\n' > "$out"
else
    printf 'lite 4 0 60 1920 1080 gpu-next vulkan 1 1280 720 3 0 5 0 1\nfast\nlite 4 0 60 1920 1080 gpu-next vulkan 1 1280 720 3 0 5 0 1\n' > "$out"
fi"#);
    let result = f.run("calibrate");
    assert!(result.status.success(), "{result:?}");
    let profile = neon_core::workload::Workload::load(&dir).unwrap();
    assert_eq!(profile.cinema, neon_core::config::HardwareTier::Lite);
    assert_eq!(profile.fast, neon_core::config::HardwareTier::Lite);
    assert_eq!(profile.fast_qualified, Some(true));
    let out = format!(
        "{}{}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(
        out.contains("Partial calibration applied")
            && out.contains("renderer reported a shader error during startup")
            && out.contains("unmeasured upper tiers have not been rejected"),
        "{out}"
    );
}

#[test]
fn failed_optional_phases_do_not_create_measurements() {
    use neon_core::{
        config::HardwareTier,
        workload::{CALIBRATION_MATRIX, Workload},
    };
    let f = Fixture::new("optional-failure");
    f.shaders();
    let dir = f.0.join("install");
    fs::write(dir.join("neon.toml"), "schema_version = 2\n").unwrap();
    let normal = "balanced 43 0 40 1920 1080 gpu-next vulkan 1 1280 720 9 0 45 0 1\nlite 4 0 40 1920 1080 gpu-next vulkan 1 1280 720 3 0 5 0 1";
    f.mpv_result(&format!(
        r#"if grep -Fq 'local workload_mode = [=[standard]=]' "$script"; then
printf '{normal}\nfast\n{normal}\n' > "$out"
else
printf 'invalid\n' > "$out"
fi"#
    ));
    let result = f.run("calibrate");
    assert!(result.status.success(), "{result:?}");
    let p = Workload::load(&dir).unwrap();
    assert_eq!(p.source, [1280, 720]);
    assert_eq!(p.cinema, HardwareTier::Lite);
    assert!(p.additional.is_empty());
    assert!(!dir.join(CALIBRATION_MATRIX).exists());
    let output = String::from_utf8_lossy(&result.stderr);
    assert!(
        output.contains("Not measured")
            && output.contains("chroma-upscale-720p")
            && output.contains("sd-anime-upscale"),
        "{output}"
    );
}

#[test]
fn optional_cancellation_keeps_previous_receipts_and_fresh_measures_win_on_retry() {
    use neon_core::{
        config::HardwareTier,
        workload::{CALIBRATION_MATRIX, Workload, WorkloadMode},
    };
    let f = Fixture::new("optional-cancel");
    f.shaders();
    let dir = f.0.join("install");
    let raw = "schema_version = 2\n";
    fs::write(dir.join("neon.toml"), raw).unwrap();
    let prior = "balanced 5 0 40 1920 1080 gpu-next vulkan 1 1280 720 9 0 6 0 1\nlite 3 0 40 1920 1080 gpu-next vulkan 1 1280 720 3 0 4 0 1";
    f.mpv_result(&format!("printf '{prior}\nfast\n{prior}\n' > \"$out\""));
    assert!(f.run("calibrate").status.success());
    let prior_chroma = "balanced 5 0 40 1920 1080 gpu-next vulkan 1 1280 720 5 0 6 0 1\nhigh 7 0 40 1920 1080 gpu-next vulkan 1 1280 720 6 0 8 0 1\nlite 3 0 40 1920 1080 gpu-next vulkan 1 1280 720 3 0 4 0 1";
    f.mpv_result(&format!(
        "printf '{prior_chroma}\nfast\n{prior_chroma}\n' > \"$out\""
    ));
    assert!(
        f.command("calibrate")
            .args(["--workload", "chroma-upscale-720p"])
            .output()
            .unwrap()
            .status
            .success()
    );
    let old_base = fs::read(dir.join("neon-calibration.json")).unwrap();
    let old_matrix = fs::read(dir.join(CALIBRATION_MATRIX)).unwrap();
    let normal = "balanced 43 0 40 1920 1080 gpu-next vulkan 1 1280 720 9 0 45 0 1\nlite 4 0 40 1920 1080 gpu-next vulkan 1 1280 720 3 0 5 0 1";
    let chroma = "balanced 10 0 40 1920 1080 gpu-next vulkan 1 1280 720 5 0 12 0 1\nhigh 55 0 12 1920 1080 gpu-next vulkan 1 1280 720 6 0 55 0 0\nlite 4 0 40 1920 1080 gpu-next vulkan 1 1280 720 3 0 5 0 1";
    let scenario = |chroma: &str, sd: &str| {
        format!(
            r#"if grep -Fq 'local workload_mode = [=[chroma]=]' "$script"; then
printf '{chroma}\nfast\n{chroma}\n' > "$out"
elif grep -q 'source_width,source_height=854,480' "$script"; then
printf '{sd}\n' > "$out"
else
printf '{normal}\nfast\n{normal}\n' > "$out"
fi"#
        )
    };
    f.mpv_result(&scenario(chroma, "aborted"));
    let result = f.run("calibrate");
    assert_eq!(result.status.code(), Some(130));
    assert_eq!(
        fs::read(dir.join("neon-calibration.json")).unwrap(),
        old_base
    );
    assert_eq!(fs::read(dir.join(CALIBRATION_MATRIX)).unwrap(), old_matrix);
    assert_eq!(f.config(), raw.as_bytes());

    f.mpv_result(&scenario(chroma, "invalid"));
    let result = f.run("calibrate");
    assert!(result.status.success(), "{result:?}");
    let p = Workload::load(&dir).unwrap();
    assert_eq!(p.cinema, HardwareTier::Lite);
    assert_eq!(p.additional.len(), 1);
    assert_eq!(p.additional[0].mode, WorkloadMode::ChromaUpscale720p);
    assert_eq!(
        p.additional[0].cinema,
        HardwareTier::Balanced,
        "fresh measured cap must replace prior High"
    );
    assert_eq!(f.config(), raw.as_bytes());

    let valid_matrix = fs::read(dir.join(CALIBRATION_MATRIX)).unwrap();
    f.mpv_result(&scenario("invalid", "invalid"));
    let result = f.run("calibrate");
    assert!(result.status.success(), "{result:?}");
    let output = String::from_utf8_lossy(&result.stderr);
    assert!(
        output.contains("Not measured") && output.contains("Retained"),
        "{output}"
    );
    assert_eq!(
        fs::read(dir.join(CALIBRATION_MATRIX)).unwrap(),
        valid_matrix
    );
}

#[test]
fn tight_balanced_is_saved_without_claiming_a_failed_fast_baseline() {
    use neon_core::config::HardwareTier;
    let f = Fixture::new("tight-measurement");
    f.shaders();
    let dir = f.0.join("install");
    fs::write(dir.join("neon.toml"), "schema_version = 2\n").unwrap();
    let cinema = "balanced 40 0 40 1920 1080 gpu-next vulkan 1 1280 720 9 0 40.5 0 1\nlite 3 0 40 1920 1080 gpu-next vulkan 1 1280 720 3 0 4 0 1";
    let fast = "balanced 18 0 40 1920 1080 gpu-next vulkan 1 1280 720 9 0 19 0 0\nlite 17 0 40 1920 1080 gpu-next vulkan 1 1280 720 3 0 18 0 0";
    f.mpv_result(&format!("printf '{cinema}\nfast\n{fast}\n' > \"$out\""));
    let result = f.run("calibrate");
    assert!(result.status.success(), "{result:?}");
    let profile = neon_core::workload::Workload::load(&dir).unwrap();
    assert_eq!(profile.cinema, HardwareTier::Balanced);
    assert!(profile.cinema_tight);
    assert_eq!(profile.fast, HardwareTier::Lite);
    assert_eq!(profile.fast_qualified, Some(false));
    assert_eq!(
        profile.limit([1280, 720], [1920, 1080], 24., "vulkan"),
        Some(HardwareTier::Balanced)
    );
    assert_eq!(
        profile.limit([1280, 720], [1920, 1080], 25., "vulkan"),
        None
    );
    assert!(String::from_utf8_lossy(&result.stderr).contains("tight margin"));
    assert!(String::from_utf8_lossy(&result.stderr).contains("safety cap"));
}

#[test]
fn targeted_measurement_preserves_primary_receipt_and_cancellation_preserves_matrix() {
    use neon_core::{
        config::HardwareTier,
        workload::{CALIBRATION_MATRIX, Workload, WorkloadMode},
    };
    let f = Fixture::new("targeted-matrix");
    f.shaders();
    let dir = f.0.join("install");
    fs::write(dir.join("neon.toml"), "schema_version = 2\n").unwrap();
    let normal = "balanced 5 0 40 1920 1080 gpu-next vulkan 1 1280 720 9 0 7 0 1\\nlite 2 0 40 1920 1080 gpu-next vulkan 1 1280 720 3 0 4 0 1";
    f.mpv_result(&format!(
        "printf '{normal}\\nfast\\n{normal}\\n' > \"$out\""
    ));
    assert!(f.run("calibrate").status.success());
    let primary = dir.join("neon-calibration.json");
    let original = fs::read(&primary).unwrap();
    let target = "balanced 5 0 40 1920 1080 gpu-next vulkan 1 1920 1080 9 0 7 0 1\\nhigh 8 0 40 1920 1080 gpu-next vulkan 1 1920 1080 12 0 10 0 1\\nlite 2 0 40 1920 1080 gpu-next vulkan 1 1920 1080 3 0 4 0 1";
    f.mpv_result(&format!(
        "printf '{target}\\nfast\\n{target}\\n' > \"$out\""
    ));
    let run = || {
        f.command("calibrate")
            .args(["--workload", "native-1080p"])
            .output()
            .unwrap()
    };
    let result = run();
    assert!(result.status.success(), "{result:?}");
    let matrix_file = dir.join(CALIBRATION_MATRIX);
    let matrix_bytes = fs::read(&matrix_file).unwrap();
    assert_eq!(fs::read(&primary).unwrap(), original);
    let p = Workload::load(&dir).unwrap();
    assert_eq!(p.cinema, HardwareTier::Balanced);
    assert_eq!(p.maximum_tier(), HardwareTier::High);
    assert_eq!(p.additional.len(), 1);
    assert_eq!(p.additional[0].mode, WorkloadMode::Native1080p);
    assert_eq!(
        p.additional[0].limit([1920, 1080], [1920, 1080], 24., "vulkan"),
        Some(HardwareTier::High)
    );
    f.mpv_result("printf 'aborted\\n' > \"$out\"");
    assert_eq!(run().status.code(), Some(130));
    assert_eq!(fs::read(&primary).unwrap(), original);
    assert_eq!(fs::read(&matrix_file).unwrap(), matrix_bytes);
    f.mpv_result("printf 'window 1280 720 1\\n' > \"$out\"");
    assert!(!run().status.success());
    assert_eq!(fs::read(&primary).unwrap(), original);
    assert_eq!(fs::read(&matrix_file).unwrap(), matrix_bytes);
    assert!(f.run("apply").status.success());
    assert_eq!(fs::read(&matrix_file).unwrap(), matrix_bytes);
}

#[test]
fn unverified_high_chain_cannot_be_reported_as_measured() {
    let f = Fixture::new("unverified-high-result");
    f.shaders();
    let dir = f.0.join("install");
    fs::write(dir.join("neon.toml"), "schema_version=2\n").unwrap();
    fs::write(dir.join("shaders/ArtCNN_C4F32.glsl"), "//!HOOK MODIFIED\n").unwrap();
    let rows = "balanced 5 0 40 1920 1080 gpu-next vulkan 1 1280 720 9 0 7 0 1\\nhigh 6 0 40 1920 1080 gpu-next vulkan 1 1280 720 12 0 8 0 1\\nlite 2 0 40 1920 1080 gpu-next vulkan 1 1280 720 3 0 4 0 1";
    f.mpv_result(&format!("printf '{rows}\\nfast\\n{rows}\\n' > \"$out\""));
    let result = f.run("calibrate");
    assert!(result.status.success(), "{result:?}");
    let profile = neon_core::workload::Workload::load(&dir).unwrap();
    assert_eq!(profile.cinema, neon_core::config::HardwareTier::Balanced);
    assert!(
        !fs::read_to_string(f.0.join("bin/phase-log"))
            .unwrap()
            .contains("high")
    );
}
