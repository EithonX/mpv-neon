#![cfg(target_os = "linux")]

use std::fs;
use std::io::Write;
use std::process::Command;

#[test]
fn rollback_restores_manager_used_on_path() {
    let base = std::env::temp_dir().join(format!("neon-path-rollback-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let home = base.join("home");
    let root = home.join("mpv");
    let bin = home.join(".local/bin/neon");
    fs::create_dir_all(bin.parent().unwrap()).unwrap();
    fs::create_dir_all(&root).unwrap();
    let original = fs::read(env!("CARGO_BIN_EXE_neon")).unwrap();
    fs::copy(env!("CARGO_BIN_EXE_neon"), &bin).unwrap();
    fs::write(root.join("neon"), b"stale manager").unwrap();
    let run = |args: &[&str]| {
        let output = Command::new(&bin)
            .env("HOME", &home)
            .env("XDG_CONFIG_HOME", home.join("config"))
            .env("NO_COLOR", "1")
            .arg("--dir")
            .arg(&root)
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    run(&["update", "--offline"]);
    fs::OpenOptions::new()
        .append(true)
        .open(&bin)
        .unwrap()
        .write_all(b"new version marker")
        .unwrap();
    run(&["rollback"]);
    assert!(
        fs::read(&bin).unwrap() == original,
        "PATH manager did not roll back"
    );
    assert!(
        fs::read(root.join("neon")).unwrap() == original,
        "stale root manager was not synchronized"
    );
    fs::remove_dir_all(base).unwrap();
}
