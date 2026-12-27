#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::process::Command;

#[test]
fn production_calibration_rejects_unverified_shader_bytes_before_player_launch() {
    let root = std::env::temp_dir().join(format!(
        "neon-calibration-managed-integrity-{}",
        std::process::id()
    ));
    fs::create_dir(&root).unwrap();
    let install = root.join("install");
    let bin = root.join("bin");
    fs::create_dir_all(install.join("shaders")).unwrap();
    fs::create_dir(&bin).unwrap();
    let config = "schema_version=2\n";
    fs::write(install.join("neon.toml"), config).unwrap();
    let receipt = install.join("neon-calibration.json");
    fs::write(&receipt, "\"balanced\"").unwrap();
    let marker = root.join("player-called");
    let mpv = bin.join("mpv");
    fs::write(&mpv, format!("#!/bin/sh\ntouch '{}'\n", marker.display())).unwrap();
    fs::set_permissions(&mpv, fs::Permissions::from_mode(0o755)).unwrap();
    for name in ["CfL_Prediction_Lite.glsl", "ArtCNN_C4F16.glsl"] {
        fs::write(install.join("shaders").join(name), "//!HOOK LUMA\n").unwrap();
    }
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    let output = Command::new(env!("CARGO_BIN_EXE_neon"))
        .arg("--dir")
        .arg(&install)
        .arg("calibrate")
        .env("PATH", path)
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("Benchmark shaders missing or unverified"),
        "{output:?}"
    );
    assert!(!marker.exists());
    assert_eq!(
        fs::read_to_string(install.join("neon.toml")).unwrap(),
        config
    );
    assert_eq!(fs::read_to_string(receipt).unwrap(), "\"balanced\"");
    fs::remove_dir_all(root).unwrap();
}
