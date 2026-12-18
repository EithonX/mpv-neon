#![cfg(target_os = "linux")]

use std::fs;
use std::io::Write;
use std::process::Command;

fn seed_complete_install(root: &std::path::Path) {
    fs::create_dir_all(root.join("scripts/neon_ui")).unwrap();
    fs::write(root.join("neon.toml"), "schema_version = 1\n").unwrap();
    fs::write(root.join("mpv.conf"), "vo=gpu-next\n").unwrap();
    fs::write(root.join("input.conf"), "q quit\n").unwrap();
    fs::write(root.join("installed-versions.json"), "{\"files\":{}}").unwrap();
    fs::write(
        root.join(".neon-ownership.json"),
        "{\"schema_version\":1,\"config_files\":[\"mpv.conf\",\"input.conf\",\"installed-versions.json\"],\"runtime_files\":[]}",
    )
    .unwrap();
    let mut plugin = vec![0u8; 8192];
    plugin[..4].copy_from_slice(&[0x7f, b'E', b'L', b'F']);
    plugin[4] = 2;
    plugin[5] = 1;
    plugin[18..20].copy_from_slice(&62u16.to_le_bytes());
    fs::write(root.join("scripts/libneon.so"), plugin).unwrap();
    for name in ["main.lua", "pages.lua", "renderer.lua", "widgets.lua"] {
        fs::write(root.join("scripts/neon_ui").join(name), "-- ui").unwrap();
    }
}

fn append_marker(path: &std::path::Path) {
    for _ in 0..50 {
        match fs::OpenOptions::new().append(true).open(path) {
            Ok(mut file) => {
                file.write_all(b"new version marker").unwrap();
                return;
            }
            Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy => {
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            Err(e) => panic!("append marker: {e}"),
        }
    }
    panic!("append marker: executable stayed busy");
}

fn run_with_retry(
    mut attempt: impl FnMut() -> std::io::Result<std::process::Output>,
) -> std::process::Output {
    for _ in 0..50 {
        match attempt() {
            Ok(output) => return output,
            Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy => {
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            Err(e) => panic!("run neon: {e}"),
        }
    }
    panic!("run neon: executable stayed busy");
}

fn copy_with_retry(from: &std::path::Path, to: &std::path::Path) {
    for _ in 0..50 {
        match fs::copy(from, to) {
            Ok(_) => return,
            Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy => {
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            Err(e) => panic!("copy manager: {e}"),
        }
    }
    panic!("copy manager: executable stayed busy");
}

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
    seed_complete_install(&root);
    let run = |args: &[&str]| {
        let output = run_with_retry(|| {
            Command::new(&bin)
                .env("HOME", &home)
                .env("XDG_CONFIG_HOME", home.join("config"))
                .env("NO_COLOR", "1")
                .arg("--dir")
                .arg(&root)
                .args(args)
                .output()
        });
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    run(&["update", "--offline"]);
    append_marker(&bin);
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

#[test]
fn rollback_from_root_manager_restores_path_manager_for_default_install() {
    let base = std::env::temp_dir().join(format!("neon-path-default-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let home = base.join("home");
    let root = home.join("config/mpv");
    let bin = home.join(".local/bin/neon");
    fs::create_dir_all(bin.parent().unwrap()).unwrap();
    fs::create_dir_all(&root).unwrap();
    let original = fs::read(env!("CARGO_BIN_EXE_neon")).unwrap();
    fs::copy(env!("CARGO_BIN_EXE_neon"), &bin).unwrap();
    seed_complete_install(&root);
    let run = |exe: &std::path::Path, args: &[&str]| {
        let output = run_with_retry(|| {
            Command::new(exe)
                .env("HOME", &home)
                .env("XDG_CONFIG_HOME", home.join("config"))
                .env("NO_COLOR", "1")
                .args(args)
                .output()
        });
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    run(&bin, &["update", "--offline"]);
    copy_with_retry(&bin, &root.join("neon"));
    append_marker(&bin);
    run(&root.join("neon"), &["rollback"]);
    assert!(
        fs::read(&bin).unwrap() == original,
        "PATH manager did not roll back"
    );
    fs::remove_dir_all(base).unwrap();
}

#[test]
fn uninstall_from_root_manager_removes_path_manager_and_shell_entries() {
    let base = std::env::temp_dir().join(format!("neon-path-uninstall-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let home = base.join("home");
    let root = home.join("config/mpv");
    let bin = home.join(".local/bin/neon");
    fs::create_dir_all(bin.parent().unwrap()).unwrap();
    fs::create_dir_all(&root).unwrap();
    fs::copy(env!("CARGO_BIN_EXE_neon"), &bin).unwrap();
    seed_complete_install(&root);
    let run = |exe: &std::path::Path, args: &[&str]| {
        let output = run_with_retry(|| {
            Command::new(exe)
                .env("HOME", &home)
                .env("XDG_CONFIG_HOME", home.join("config"))
                .env("NO_COLOR", "1")
                .args(args)
                .output()
        });
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    run(&bin, &["update", "--offline"]);
    copy_with_retry(&bin, &root.join("neon"));
    fs::write(
        home.join(".bash_profile"),
        "export EDITOR=vim\nexport PATH=\"$HOME/.local/bin:$PATH\"\n",
    )
    .unwrap();
    let fish = home.join("config/fish/config.fish");
    fs::create_dir_all(fish.parent().unwrap()).unwrap();
    fs::write(
        &fish,
        "set -gx EDITOR vim\nfish_add_path \"$HOME/.local/bin\"\n",
    )
    .unwrap();
    run(&root.join("neon"), &["uninstall"]);
    assert!(!bin.exists(), "PATH manager was left behind");
    assert_eq!(
        fs::read_to_string(home.join(".bash_profile")).unwrap(),
        "export EDITOR=vim\n"
    );
    assert_eq!(fs::read_to_string(&fish).unwrap(), "set -gx EDITOR vim\n");
    fs::remove_dir_all(base).unwrap();
}
