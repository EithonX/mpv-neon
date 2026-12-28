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
        r#"{"schema_version":1,"config_files":["mpv.conf","input.conf","installed-versions.json","scripts/libneon.so","scripts/neon_ui/main.lua","scripts/neon_ui/pages.lua","scripts/neon_ui/renderer.lua","scripts/neon_ui/widgets.lua","scripts/neon_ui/neon_i18n.lua"],"runtime_files":[]}"#,
    ).unwrap();
    let mut plugin = vec![0u8; 8192];
    plugin[..4].copy_from_slice(&[0x7f, b'E', b'L', b'F']);
    plugin[4] = 2;
    plugin[5] = 1;
    plugin[18..20].copy_from_slice(&62u16.to_le_bytes());
    fs::write(root.join("scripts/libneon.so"), plugin).unwrap();
    for name in [
        "main.lua",
        "pages.lua",
        "renderer.lua",
        "widgets.lua",
        "neon_i18n.lua",
    ] {
        fs::write(root.join("scripts/neon_ui").join(name), "-- ui").unwrap();
    }
}

#[test]
fn default_apps_and_purge_preview_preserve_existing_system_defaults_and_unrelated_files() {
    let base = std::env::temp_dir().join(format!("neon-default-apps-purge-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let home = base.join("home");
    let root = home.join("config/mpv");
    fs::create_dir_all(home.join(".local/share/applications")).unwrap();
    seed_complete_install(&root);
    fs::write(root.join("neon"), b"unverified manager fixture").unwrap();
    fs::write(root.join("user.conf"), b"volume=55").unwrap();
    fs::write(root.join("neon-history.jsonl"), b"viewing history").unwrap();
    fs::write(root.join("personal.mkv"), b"unrelated media").unwrap();
    fs::create_dir_all(root.join("cache/shaders")).unwrap();
    fs::write(
        root.join("cache/shaders/shader_0123456789abcdef"),
        b"generated shader",
    )
    .unwrap();
    fs::write(
        root.join("cache/shaders/loved-image.png"),
        b"unrelated cache contents",
    )
    .unwrap();
    let sentinel = home.join("keep-me");
    fs::write(&sentinel, b"do not follow links").unwrap();
    std::os::unix::fs::symlink(
        &sentinel,
        root.join("cache/shaders/shader_abcdef0123456789"),
    )
    .unwrap();

    let defaults = home.join("config/mimeapps.list");
    let before = b"[Default Applications]\nvideo/x-matroska=mpv.desktop\n";
    fs::write(&defaults, before).unwrap();
    let foreign = home.join(".local/share/applications/mpv.desktop");
    fs::write(&foreign, b"Unrelated mpv registration").unwrap();

    let exe = std::path::Path::new(env!("CARGO_BIN_EXE_neon"));
    let get = |args: &[&str]| {
        let mut full = vec!["--dir", root.to_str().unwrap()];
        full.extend_from_slice(args);
        let output = run_neon(exe, &home, &full);
        assert!(
            output.status.success(),
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    };
    let preview = get(&["uninstall", "--purge-user", "--dry-run"]);
    assert!(
        preview.contains("Preview only")
            && preview.contains("shader_0123456789abcdef")
            && preview.contains("user.conf"),
        "{preview}"
    );
    assert!(!preview.contains("shader_abcdef0123456789"));
    assert!(!root.join(".neon-manager").exists(), "preview wrote a lock");
    assert_eq!(fs::read(root.join("user.conf")).unwrap(), b"volume=55");
    assert_eq!(
        fs::read(root.join("cache/shaders/shader_0123456789abcdef")).unwrap(),
        b"generated shader"
    );

    let default = get(&["default-apps"]);
    assert!(default.contains("Your current defaults were not changed"));
    let desktop = home.join(".local/share/applications/neon.desktop");
    assert!(desktop.is_file());
    assert_eq!(fs::read(&defaults).unwrap(), before);
    let result = get(&["uninstall", "--purge-user", "--yes"]);
    assert!(
        result.contains("unverified") || result.contains("additional"),
        "{result}"
    );
    assert!(!root.join("user.conf").exists());
    assert!(!root.join("neon-history.jsonl").exists());
    assert!(!root.join("neon.toml").exists());
    assert!(!root.join("cache/shaders/shader_0123456789abcdef").exists());
    assert!(
        root.join("cache/shaders/shader_abcdef0123456789")
            .is_symlink()
    );
    assert_eq!(fs::read(&sentinel).unwrap(), b"do not follow links");
    assert_eq!(
        fs::read(root.join("cache/shaders/loved-image.png")).unwrap(),
        b"unrelated cache contents"
    );
    assert_eq!(
        fs::read(root.join("personal.mkv")).unwrap(),
        b"unrelated media"
    );
    assert_eq!(
        fs::read(root.join("neon")).unwrap(),
        b"unverified manager fixture"
    );
    assert!(root.join(".neon-manager").is_file());
    assert!(!desktop.exists());
    assert_eq!(fs::read(&defaults).unwrap(), before);
    assert_eq!(fs::read(&foreign).unwrap(), b"Unrelated mpv registration");
    fs::remove_dir_all(base).unwrap();
}

#[test]
fn dry_run_refuses_broken_install_without_recovering_or_creating_locks() {
    let base =
        std::env::temp_dir().join(format!("neon-purge-preview-broken-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let home = base.join("home");
    let root = base.join("install");
    fs::create_dir_all(&home).unwrap();
    seed_complete_install(&root);
    let exe = std::path::Path::new(env!("CARGO_BIN_EXE_neon"));
    let journal = root.join(".neon-tx.json");
    fs::write(&journal, b"broken journal fixture").unwrap();
    fs::write(root.join("user.conf"), b"volume=44").unwrap();
    let args = [
        "--dir",
        root.to_str().unwrap(),
        "uninstall",
        "--purge-user",
        "--dry-run",
    ];
    let pending = run_neon(exe, &home, &args);
    assert!(!pending.status.success());
    assert!(String::from_utf8_lossy(&pending.stderr).contains("incomplete"));
    assert_eq!(fs::read(&journal).unwrap(), b"broken journal fixture");
    assert!(!root.join(".neon-manager").exists());
    fs::remove_file(&journal).unwrap();

    let receipt = root.join(".neon-ownership.json");
    fs::write(&receipt, b"broken ownership fixture").unwrap();
    let malformed = run_neon(exe, &home, &args);
    assert!(!malformed.status.success());
    assert_eq!(fs::read(&receipt).unwrap(), b"broken ownership fixture");
    assert_eq!(fs::read(root.join("user.conf")).unwrap(), b"volume=44");
    assert!(root.join("scripts/libneon.so").is_file());
    assert!(!root.join(".neon-manager").exists());
    assert!(!root.join("install.log").exists());
    assert!(!home.join(".local/share/applications/neon.desktop").exists());
    fs::remove_dir_all(base).unwrap();
}

fn record_playback_fixture(root: &std::path::Path, source: &str, manager_digest: &str) {
    use sha2::Digest;
    let mut files = serde_json::Map::new();
    files.insert("neon".into(), serde_json::json!([source, manager_digest]));
    for relative in [
        "scripts/libneon.so",
        "scripts/neon_ui/main.lua",
        "scripts/neon_ui/pages.lua",
        "scripts/neon_ui/renderer.lua",
        "scripts/neon_ui/widgets.lua",
        "scripts/neon_ui/neon_i18n.lua",
    ] {
        let hash = hex::encode(sha2::Sha256::digest(fs::read(root.join(relative)).unwrap()));
        files.insert(relative.into(), serde_json::json!([source, hash]));
    }
    fs::write(
        root.join("installed-versions.json"),
        serde_json::json!({"files":files}).to_string(),
    )
    .unwrap();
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

fn run_neon(exe: &std::path::Path, home: &std::path::Path, args: &[&str]) -> std::process::Output {
    run_with_retry(|| {
        Command::new(exe)
            .env("HOME", home)
            .env("XDG_CONFIG_HOME", home.join("config"))
            .env("XDG_DATA_HOME", home.join(".local/share"))
            .env("NO_COLOR", "1")
            .args(args)
            .output()
    })
}

fn write_marker(bin: &std::path::Path, root: &std::path::Path, manager: &[u8]) {
    use sha2::Digest;
    let digest = hex::encode(sha2::Sha256::digest(manager));
    fs::write(
        bin.parent().unwrap().join(".neon-manager-owner"),
        format!(
            "schema=1\ninstall_root={}\nmanager_sha256={digest}\n",
            root.display()
        ),
    )
    .unwrap();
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
                .env("XDG_DATA_HOME", home.join(".local/share"))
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
    let settings =
        "schema_version = 2\n[updates]\nchannel = \"beta\"\n[subtitles]\nfont_size = 48\n";
    fs::write(root.join("neon.toml"), settings).unwrap();
    fs::write(root.join("user-input.conf"), "F11 show-text custom\n").unwrap();
    fs::write(root.join("neon-history.jsonl"), "history").unwrap();
    fs::write(root.join("neon-calibration.json"), "\"lite\"").unwrap();
    append_marker(&bin);
    run(&["rollback", "--yes"]);
    assert_eq!(
        fs::read_to_string(root.join("neon.toml")).unwrap(),
        settings
    );
    assert_eq!(
        fs::read_to_string(root.join("neon-history.jsonl")).unwrap(),
        "history"
    );
    assert_eq!(
        fs::read_to_string(root.join("neon-calibration.json")).unwrap(),
        "\"lite\""
    );
    assert!(
        fs::read_to_string(root.join("input.conf"))
            .unwrap()
            .contains("F11 show-text custom")
    );
    assert!(
        fs::read_to_string(root.join("mpv.conf"))
            .unwrap()
            .contains("sub-font-size=48")
    );
    assert!(
        fs::read(&bin).unwrap() == original,
        "PATH manager did not roll back"
    );
    let marker = fs::read_to_string(bin.parent().unwrap().join(".neon-manager-owner")).unwrap();
    use sha2::Digest;
    assert!(marker.contains(&format!(
        "manager_sha256={}",
        hex::encode(sha2::Sha256::digest(&original))
    )));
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
                .env("XDG_DATA_HOME", home.join(".local/share"))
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
    run(&root.join("neon"), &["rollback", "--yes"]);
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
                .env("XDG_DATA_HOME", home.join(".local/share"))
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
    let waiting = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(root.join(".neon-manager"))
        .unwrap();
    run(&root.join("neon"), &["uninstall", "--yes"]);
    assert!(root.join(".neon-manager").is_file());
    waiting.try_lock().unwrap();
    let contender = run_neon(
        std::path::Path::new(env!("CARGO_BIN_EXE_neon")),
        &home,
        &["--dir", root.to_str().unwrap(), "apply"],
    );
    assert!(!contender.status.success());
    assert!(
        String::from_utf8_lossy(&contender.stderr).contains("Another Neon command"),
        "{contender:?}"
    );
    waiting.unlock().unwrap();
    drop(waiting);
    assert!(!bin.exists(), "PATH manager was left behind");
    assert_eq!(
        fs::read_to_string(home.join(".bash_profile")).unwrap(),
        "export EDITOR=vim\n"
    );
    assert_eq!(fs::read_to_string(&fish).unwrap(), "set -gx EDITOR vim\n");
    fs::remove_dir_all(base).unwrap();
}

#[test]
fn uninstall_preserves_unrelated_path_manager_and_manual_path_entry() {
    let base = std::env::temp_dir().join(format!("neon-path-unrelated-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let home = base.join("home");
    let root = home.join("config/mpv");
    let bin = home.join(".local/bin/neon");
    fs::create_dir_all(bin.parent().unwrap()).unwrap();
    fs::create_dir_all(&root).unwrap();
    seed_complete_install(&root);
    copy_with_retry(
        std::path::Path::new(env!("CARGO_BIN_EXE_neon")),
        &root.join("neon"),
    );
    fs::write(&bin, "#!/bin/sh\necho unrelated-tool\n").unwrap();
    let profile = "export EDITOR=vim\nexport PATH=\"$HOME/.local/bin:$PATH\"\n";
    fs::write(home.join(".bashrc"), profile).unwrap();
    let output = run_neon(&root.join("neon"), &home, &["uninstall", "--yes"]);
    let bin_kept = fs::read_to_string(&bin).unwrap();
    let profile_kept = fs::read_to_string(home.join(".bashrc")).unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    fs::remove_dir_all(base).unwrap();
    assert!(output.status.success(), "{text}");
    assert_eq!(bin_kept, "#!/bin/sh\necho unrelated-tool\n");
    assert_eq!(profile_kept, profile);
    assert!(
        text.contains("not proven to belong to this installation"),
        "{text}"
    );
}

#[test]
fn uninstall_ignores_forged_receipt_claim_on_path_manager() {
    use sha2::Digest;
    let base = std::env::temp_dir().join(format!("neon-path-forged-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let home = base.join("home");
    let root = home.join("config/mpv");
    let bin = home.join(".local/bin/neon");
    fs::create_dir_all(bin.parent().unwrap()).unwrap();
    fs::create_dir_all(&root).unwrap();
    seed_complete_install(&root);
    copy_with_retry(
        std::path::Path::new(env!("CARGO_BIN_EXE_neon")),
        &root.join("neon"),
    );
    let unrelated = b"#!/bin/sh\necho unrelated-tool\n";
    fs::write(&bin, unrelated).unwrap();
    let digest = hex::encode(sha2::Sha256::digest(unrelated));
    fs::write(
        root.join(".neon-ownership.json"),
        format!(
            "{{\"schema_version\":1,\"config_files\":[\"mpv.conf\",\"input.conf\",\"installed-versions.json\"],\"runtime_files\":[],\"path_manager\":{{\"install_root\":\"{}\",\"manager_sha256\":\"{digest}\"}}}}",
            root.display()
        ),
    )
    .unwrap();
    let profile = "export PATH=\"$HOME/.local/bin:$PATH\"\n";
    fs::write(home.join(".bashrc"), profile).unwrap();
    let output = run_neon(&root.join("neon"), &home, &["uninstall", "--yes"]);
    let bin_kept = bin.is_file();
    let profile_kept = fs::read_to_string(home.join(".bashrc")).unwrap();
    fs::remove_dir_all(base).unwrap();
    assert!(output.status.success());
    assert!(
        bin_kept,
        "forged receipt authorized deleting the PATH manager"
    );
    assert_eq!(profile_kept, profile);
}

#[test]
fn uninstall_preserves_symlinked_path_manager() {
    let base = std::env::temp_dir().join(format!("neon-path-symlink-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let home = base.join("home");
    let root = home.join("config/mpv");
    let bin = home.join(".local/bin/neon");
    fs::create_dir_all(bin.parent().unwrap()).unwrap();
    fs::create_dir_all(&root).unwrap();
    seed_complete_install(&root);
    copy_with_retry(
        std::path::Path::new(env!("CARGO_BIN_EXE_neon")),
        &root.join("neon"),
    );
    std::os::unix::fs::symlink(root.join("neon"), &bin).unwrap();
    let profile = "export PATH=\"$HOME/.local/bin:$PATH\"\n";
    fs::write(home.join(".bashrc"), profile).unwrap();
    let output = run_neon(&root.join("neon"), &home, &["uninstall", "--yes"]);
    let link_kept = fs::symlink_metadata(&bin).is_ok_and(|meta| meta.file_type().is_symlink());
    let profile_kept = fs::read_to_string(home.join(".bashrc")).unwrap();
    fs::remove_dir_all(base).unwrap();
    assert!(output.status.success());
    assert!(link_kept, "symlinked PATH manager was removed");
    assert_eq!(profile_kept, profile);
}

#[test]
fn uninstall_preserves_path_manager_recorded_to_another_installation() {
    let base = std::env::temp_dir().join(format!("neon-path-two-installs-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let home = base.join("home");
    let root = home.join("config/mpv");
    let other = home.join("other-mpv");
    let bin = home.join(".local/bin/neon");
    fs::create_dir_all(bin.parent().unwrap()).unwrap();
    fs::create_dir_all(&root).unwrap();
    fs::create_dir_all(&other).unwrap();
    seed_complete_install(&root);
    seed_complete_install(&other);
    copy_with_retry(
        std::path::Path::new(env!("CARGO_BIN_EXE_neon")),
        &root.join("neon"),
    );
    copy_with_retry(
        std::path::Path::new(env!("CARGO_BIN_EXE_neon")),
        &other.join("neon"),
    );
    copy_with_retry(std::path::Path::new(env!("CARGO_BIN_EXE_neon")), &bin);
    write_marker(&bin, &other, &fs::read(&bin).unwrap());
    let profile = "export PATH=\"$HOME/.local/bin:$PATH\"\n";
    fs::write(home.join(".bashrc"), profile).unwrap();
    let output = run_neon(&root.join("neon"), &home, &["uninstall", "--yes"]);
    assert!(output.status.success());
    assert!(
        bin.is_file(),
        "another installation's PATH manager was removed"
    );
    assert_eq!(fs::read_to_string(home.join(".bashrc")).unwrap(), profile);
    let desktop = home.join(".local/share/applications/neon.desktop");
    fs::create_dir_all(desktop.parent().unwrap()).unwrap();
    fs::write(
        &desktop,
        format!(
            "[Desktop Entry]\nName=Neon\nGenericName=Media Player\nComment=Self-tuning mpv media player\nExec=mpv --player-operation-mode=pseudo-gui --idle=yes --force-window=yes \"--config-dir={}\" -- %U\nIcon=mpv\nTerminal=false\nType=Application\nCategories=AudioVideo;Video;Player;\nMimeType=video/x-matroska;video/mp4;video/webm;video/x-msvideo;video/quicktime;video/x-m4v;video/mp2t;video/x-flv;video/x-ms-wmv;audio/mpeg;audio/flac;audio/opus;audio/ogg;audio/mp4;audio/wav;audio/x-wav;\n",
            other.display()
        ),
    )
    .unwrap();
    let output = run_neon(
        &other.join("neon"),
        &home,
        &["--dir", other.to_str().unwrap(), "uninstall", "--yes"],
    );
    let bin_removed = !bin.exists();
    let marker_removed = !bin.parent().unwrap().join(".neon-manager-owner").exists();
    let desktop_kept = desktop.is_file();
    let profile_after = fs::read_to_string(home.join(".bashrc")).unwrap();
    fs::remove_dir_all(base).unwrap();
    assert!(output.status.success());
    assert!(bin_removed, "recorded owner's PATH manager was left behind");
    assert!(marker_removed, "ownership marker was left behind");
    assert!(desktop_kept, "unverified legacy desktop entry was removed");
    assert_eq!(profile_after, "");
}

#[test]
fn apply_against_empty_dir_preserves_shared_bin_backup() {
    let base = std::env::temp_dir().join(format!("neon-cleanup-empty-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let home = base.join("home");
    let empty = base.join("empty-install");
    let backup = home.join(".local/bin/.neon-swap-123-456-0");
    fs::create_dir_all(&backup).unwrap();
    fs::create_dir_all(&empty).unwrap();
    fs::write(backup.join("old"), "other-install-manager-backup").unwrap();
    let output = run_neon(
        std::path::Path::new(env!("CARGO_BIN_EXE_neon")),
        &home,
        &["--dir", empty.to_str().unwrap(), "apply"],
    );
    let backup_kept = fs::read_to_string(backup.join("old")).unwrap();
    let empty_untouched = fs::read_dir(&empty).unwrap().next().is_none();
    fs::remove_dir_all(base).unwrap();
    assert!(!output.status.success());
    assert_eq!(backup_kept, "other-install-manager-backup");
    assert!(
        empty_untouched,
        "apply against an empty dir created files there"
    );
}

#[test]
fn apply_against_installed_dir_preserves_shared_bin_backup() {
    let base = std::env::temp_dir().join(format!("neon-cleanup-installed-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let home = base.join("home");
    let root = home.join("config/mpv");
    let backup = home.join(".local/bin/.neon-swap-123-456-0");
    fs::create_dir_all(&backup).unwrap();
    fs::create_dir_all(&root).unwrap();
    seed_complete_install(&root);
    fs::write(backup.join("old"), "other-install-manager-backup").unwrap();
    let output = run_neon(
        std::path::Path::new(env!("CARGO_BIN_EXE_neon")),
        &home,
        &["apply"],
    );
    let backup_kept = fs::read_to_string(backup.join("old")).unwrap();
    fs::remove_dir_all(base).unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(backup_kept, "other-install-manager-backup");
}

#[test]
fn apply_uses_running_manager_compiler() {
    // Normal apply uses the executing manager, not an unrelated root-local binary.
    let base = std::env::temp_dir().join(format!("neon-running-manager-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let home = base.join("home");
    let root = home.join("mpv");
    let bin = home.join(".local/bin/neon");
    fs::create_dir_all(bin.parent().unwrap()).unwrap();
    fs::create_dir_all(&root).unwrap();
    copy_with_retry(std::path::Path::new(env!("CARGO_BIN_EXE_neon")), &bin);
    fs::write(root.join("neon"), b"different-staged-manager-bytes").unwrap();
    seed_complete_install(&root);

    let out = run_neon(&bin, &home, &["--dir", root.to_str().unwrap(), "apply"]);
    assert!(
        out.status.success(),
        "apply failed: stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let input_conf = fs::read_to_string(root.join("input.conf")).unwrap();
    assert!(
        input_conf.contains("MBTN_LEFT script-message neon-primary-click"),
        "running manager wrote its compiled bindings"
    );
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn migrate_edit_export_import_and_reject_invalid_edits() {
    let home = std::env::temp_dir().join(format!("neon-settings-{}", std::process::id()));
    let root = home.join("config/mpv");
    let file = root.join("neon.toml");
    let export = home.join("transfer.toml");
    let _ = fs::remove_dir_all(&home);
    seed_complete_install(&root);
    let original = include_str!("../src/legacy_v1_defaults.toml");
    fs::write(&file, original).unwrap();
    let run = |args: &[&str]| {
        let result = run_neon(
            std::path::Path::new(env!("CARGO_BIN_EXE_neon")),
            &home,
            args,
        );
        assert!(
            result.status.success(),
            "{args:?} {}",
            String::from_utf8_lossy(&result.stderr)
        );
    };
    run(&["config", "migrate"]);
    assert_eq!(fs::read_to_string(&file).unwrap(), original);
    run(&["config", "migrate", "--apply"]);
    assert_eq!(fs::read_to_string(&file).unwrap(), "schema_version = 2\n");
    assert!(root.join("neon-calibration.json").is_file());
    run(&["config", "set", "cache.disk_buffer", "true"]);
    assert!(
        fs::read_to_string(&file)
            .unwrap()
            .contains("disk_buffer = true")
    );
    run(&["config", "reset", "cache.disk_buffer"]);
    assert!(!fs::read_to_string(&file).unwrap().contains("disk_buffer"));
    run(&["config", "set", "subtitles.default_mode", "dual"]);
    run(&["config", "explain", "subtitles.default_mode"]);
    run(&["config", "export", export.to_str().unwrap()]);
    run(&["config", "reset", "subtitles.default_mode"]);
    let reset = fs::read_to_string(&file).unwrap();
    assert!(!reset.contains("dual"));
    run(&["config", "import", export.to_str().unwrap()]);
    assert_eq!(fs::read_to_string(&file).unwrap(), reset);
    run(&[
        "config",
        "import",
        export.to_str().unwrap(),
        "--apply",
        "--yes",
    ]);
    let updated = fs::read_to_string(&file).unwrap();
    assert!(updated.contains("dual"));
    run(&["config", "undo"]);
    assert_eq!(fs::read_to_string(&file).unwrap(), updated);
    run(&["config", "undo", "--apply"]);
    assert_eq!(fs::read_to_string(&file).unwrap(), reset);
    run(&["config", "undo", "--apply"]);
    assert_eq!(fs::read_to_string(&file).unwrap(), updated);
    assert_eq!(
        fs::read_to_string(root.join("neon.pre-migration.toml")).unwrap(),
        original
    );
    assert!(!root.join("snapshots").exists());
    assert!(
        !run_neon(
            std::path::Path::new(env!("CARGO_BIN_EXE_neon")),
            &home,
            &["config", "set", "subtitles.default_mode", "invalid"]
        )
        .status
        .success()
    );
    assert_eq!(fs::read_to_string(&file).unwrap(), updated);
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn compiler_handoff_rejects_future_settings_before_output() {
    let home = std::env::temp_dir().join(format!("neon-handoff-{}", std::process::id()));
    let _ = fs::remove_dir_all(&home);
    fs::create_dir_all(&home).unwrap();
    let run = || {
        run_neon(
            std::path::Path::new(env!("CARGO_BIN_EXE_neon")),
            &home,
            &["compile-bundle", home.to_str().unwrap()],
        )
    };
    fs::write(home.join("target-settings.toml"), "schema_version = 99").unwrap();
    assert!(!run().status.success());
    assert!(!home.join("mpv.conf").exists());
    fs::create_dir_all(home.join("scripts")).unwrap();
    fs::write(home.join("scripts/.thumbfast-upstream.inc"), "-- upstream").unwrap();
    fs::write(
        home.join("scripts/.pause-indicator-upstream.inc"),
        "-- upstream",
    )
    .unwrap();
    fs::write(home.join("target-settings.toml"), "schema_version = 2").unwrap();
    let result = run();
    assert!(result.status.success());
    assert_eq!(result.stdout.trim_ascii(), b"neon-compiled-v1");
    assert!(home.join("input.conf").is_file());
    assert_eq!(
        fs::read(home.join("scripts/thumbfast.lua")).unwrap(),
        include_bytes!("../src/thumbfast.lua")
    );
    assert_eq!(
        fs::read(home.join("scripts/pause_indicator_lite.lua")).unwrap(),
        include_bytes!("../src/pause_indicator_lite.lua")
    );
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn open_refreshes_before_spawning_and_private_ignores_cached_notice() {
    use std::os::unix::fs::PermissionsExt;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};
    let home = std::env::temp_dir().join(format!("neon-managed-open-{}", std::process::id()));
    let root = home.join("media config");
    seed_complete_install(&root);
    let bin = home.join("mpv");
    fs::write(
        &bin,
        r#"#!/bin/sh
if [ "$1" = --version ]; then
    printf 'mpv %s\n' "${NEON_TEST_MPV_VERSION:-0.42.0}"
    exit 0
fi
printf '%s\n' "$NEON_UPDATE_AVAILABLE" "$NEON_PRIVATE" > "$HOME/record.tmp"
printf 'credentials:%s:%s:%s:%s:%s:%s:%s\n' "${GITHUB_TOKEN-unset}" "${GH_TOKEN-unset}" "${NEON_OPENSUBTITLES_KEY-unset}" "${NEON_OPENSUBTITLES_TOKEN-unset}" "${NEON_SUBDL_KEY-unset}" "${NEON_ENV_CANARY-unset}" "${LANG-unset}" >> "$HOME/record.tmp"
printf '%s\n' "$@" >> "$HOME/record.tmp"
mv "$HOME/record.tmp" "$HOME/record"
"#,
    )
    .unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let a = "a".repeat(64);
    let b = "b".repeat(64);
    record_playback_fixture(&root, &a, &b);
    fs::write(
        root.join(".neon-check.json"),
        serde_json::json!({"installed":a,"candidate":b,"channel":"stable","checked":now})
            .to_string(),
    )
    .unwrap();
    let launch = |flags: &[&str], offline: bool| {
        let out = Command::new(env!("CARGO_BIN_EXE_neon"))
            .env_clear()
            .env("HOME", &home)
            .env("PATH", format!("{}:/usr/bin:/bin", home.display()))
            .env("GITHUB_TOKEN", "github-fixture")
            .env("GH_TOKEN", "gh-fixture")
            .env("NEON_OPENSUBTITLES_KEY", "opensubs-key-fixture")
            .env("NEON_OPENSUBTITLES_TOKEN", "opensubs-token-fixture")
            .env("NEON_SUBDL_KEY", "subdl-fixture")
            .env("NEON_ENV_CANARY", "keep-fixture")
            .env("LANG", "C")
            .env("NEON_OFFLINE", if offline { "1" } else { "0" })
            .arg("--dir")
            .arg(&root)
            .arg("open")
            .args(flags)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let record = home.join("record");
        for _ in 0..100 {
            if let Ok(output) = fs::read_to_string(&record) {
                fs::remove_file(record).unwrap();
                return output;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("mpv did not launch")
    };
    let raw = "schema_version = 2\n[hardware]\ntier = \"lite\"\n[audio]\nalang = [\"ja\"]\n";
    fs::write(root.join("neon.toml"), raw).unwrap();
    let normal = launch(&["--", "--file name.mkv"], false);
    assert!(normal.starts_with("1\n\n") && normal.ends_with("--\n--file name.mkv\n"));
    assert!(normal.contains("credentials:unset:unset:opensubs-key-fixture:opensubs-token-fixture:subdl-fixture:keep-fixture:C"));
    assert!(
        fs::read_to_string(root.join("mpv.conf"))
            .unwrap()
            .contains("alang=ja")
    );
    let private = launch(&["--private"], false);
    assert!(private.starts_with("\n1\n") && private.contains("--save-watch-history=no"));
    assert!(private.contains("credentials:unset:unset:unset:unset:unset:keep-fixture:C"));
    let offline = launch(&["--", "clip.mkv"], true);
    assert!(offline.contains("credentials:unset:unset:unset:unset:unset:keep-fixture:C"));

    let rejected_version = |version: &str| {
        let result = Command::new(env!("CARGO_BIN_EXE_neon"))
            .env_clear()
            .env("HOME", &home)
            .env("PATH", format!("{}:/usr/bin:/bin", home.display()))
            .env("NEON_TEST_MPV_VERSION", version)
            .args(["--dir", root.to_str().unwrap(), "open"])
            .output()
            .unwrap();
        assert!(!result.status.success(), "{result:?}");
        let error = String::from_utf8_lossy(&result.stderr);
        assert!(
            error.contains("mpv 0.42 or newer") && error.contains("--safe"),
            "{error}"
        );
        assert!(
            !home.join("record").exists(),
            "unsupported mpv was launched"
        );
    };
    rejected_version("0.40.0");
    rejected_version("git-build");

    let config_before = fs::read(root.join("mpv.conf")).unwrap();
    let rejected_launch = |relative: &str| {
        let rejected = Command::new(env!("CARGO_BIN_EXE_neon"))
            .env_clear()
            .env("HOME", &home)
            .env("PATH", format!("{}:/usr/bin:/bin", home.display()))
            .env("NEON_OFFLINE", "1")
            .args(["--dir", root.to_str().unwrap(), "open"])
            .output()
            .unwrap();
        let error = String::from_utf8_lossy(&rejected.stderr);
        assert!(!rejected.status.success(), "{rejected:?}");
        assert!(
            error.contains(relative) && error.contains("neon open --safe"),
            "{error}"
        );
        assert!(!home.join("record").exists());
        assert_eq!(fs::read(root.join("mpv.conf")).unwrap(), config_before);
    };
    let ui = root.join("scripts/neon_ui/main.lua");
    let original = fs::read(&ui).unwrap();
    fs::write(&ui, "-- modified").unwrap();
    rejected_launch("scripts/neon_ui/main.lua");
    assert_eq!(fs::read(&ui).unwrap(), b"-- modified");
    fs::write(ui, original).unwrap();
    let plugin = root.join("scripts/libneon.so");
    let original = fs::read(&plugin).unwrap();
    fs::remove_file(&plugin).unwrap();
    rejected_launch("scripts/libneon.so");
    let safe = launch(&["--safe"], true);
    assert!(safe.contains("--no-config") && safe.contains("Safe mode"));
    assert!(!plugin.exists());
    fs::write(plugin, original).unwrap();

    let editor = home.join("editor");
    fs::write(&editor, r#"#!/bin/sh
test -z "${GITHUB_TOKEN+x}${GH_TOKEN+x}${NEON_HISTORY_RESUME+x}${NEON_OPENSUBTITLES_KEY+x}${NEON_OPENSUBTITLES_TOKEN+x}${NEON_SUBDL_KEY+x}" || exit 1
test "$LANG" = C && test "$NEON_ENV_CANARY" = keep-fixture || exit 2
printf '%s' "$1" > "$HOME/editor-record"
"#).unwrap();
    fs::set_permissions(&editor, fs::Permissions::from_mode(0o755)).unwrap();
    let edit = Command::new(env!("CARGO_BIN_EXE_neon"))
        .env_clear()
        .env("HOME", &home)
        .env("PATH", "/usr/bin:/bin")
        .env("EDITOR", &editor)
        .env("LANG", "C")
        .env("NEON_ENV_CANARY", "keep-fixture")
        .env("GITHUB_TOKEN", "fixture")
        .env("GH_TOKEN", "fixture")
        .env("NEON_HISTORY_RESUME", "fixture")
        .env("NEON_OPENSUBTITLES_KEY", "fixture")
        .env("NEON_OPENSUBTITLES_TOKEN", "fixture")
        .env("NEON_SUBDL_KEY", "fixture")
        .args([
            "--dir",
            root.to_str().unwrap(),
            "config",
            "edit",
            "user.conf",
        ])
        .output()
        .unwrap();
    assert!(edit.status.success(), "{edit:?}");
    let edited = home.join("editor-record");
    for _ in 0..100 {
        if edited.is_file() {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(
        fs::read_to_string(edited).unwrap(),
        root.join("user.conf").to_str().unwrap()
    );
    fs::write(root.join("neon.toml"), "invalid = [").unwrap();
    let safe = launch(&["--safe"], false);
    assert!(
        safe.contains("--no-config")
            && safe.contains("credentials:unset:unset:unset:unset:unset:keep-fixture:C")
    );
    let movie = home.join("local.mkv");
    fs::write(&movie, "fixture").unwrap();
    let rejected = Command::new(env!("CARGO_BIN_EXE_neon"))
        .env_clear()
        .env("HOME", &home)
        .env("PATH", format!("{}:/usr/bin:/bin", home.display()))
        .arg("--dir")
        .arg(&root)
        .arg("open")
        .arg(&movie)
        .output()
        .unwrap();
    assert!(!rejected.status.success(), "{rejected:?}");
    assert!(String::from_utf8_lossy(&rejected.stderr).contains("neon open --safe"));
    assert!(!home.join("record").exists());
    let local = launch(&["--safe", movie.to_str().unwrap()], false);
    assert!(
        local.starts_with("\n1\n")
            && local.contains("--no-config")
            && local.contains("--save-watch-history=no")
            && local.contains("Safe mode")
    );
    assert_eq!(
        fs::read_to_string(root.join("neon.toml")).unwrap(),
        "invalid = ["
    );
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn unsupported_runtime_never_reports_installation_ready() {
    use std::os::unix::fs::PermissionsExt;
    let home = std::env::temp_dir().join(format!("neon-runtime-version-{}", std::process::id()));
    let _ = fs::remove_dir_all(&home);
    let fixture = home.join("fixture");
    let bundle = home.join("bundle");
    fs::create_dir_all(bundle.join("ui/neon_ui")).unwrap();
    seed_complete_install(&fixture);
    fs::copy(
        fixture.join("scripts/libneon.so"),
        bundle.join("libneon.so"),
    )
    .unwrap();
    for name in [
        "main.lua",
        "pages.lua",
        "renderer.lua",
        "widgets.lua",
        "neon_i18n.lua",
    ] {
        fs::copy(
            fixture.join("scripts/neon_ui").join(name),
            bundle.join("ui/neon_ui").join(name),
        )
        .unwrap();
    }
    let player = home.join("mpv");
    fs::write(
        &player,
        "#!/bin/sh\n[ \"$1\" = --version ] || exit 99\necho 'mpv v0.40.0'\n",
    )
    .unwrap();
    fs::set_permissions(&player, fs::Permissions::from_mode(0o700)).unwrap();
    for (name, offline) in [("online", false), ("offline", true)] {
        let root = home.join(name);
        let mut command = Command::new(env!("CARGO_BIN_EXE_neon"));
        command
            .env_clear()
            .env("HOME", &home)
            .env("PATH", format!("{}:/usr/bin:/bin", home.display()))
            .args([
                "--dir",
                root.to_str().unwrap(),
                "install",
                "--tier",
                "lite",
                "--bundle-dir",
                bundle.to_str().unwrap(),
                "--skip-calibrate",
            ]);
        if offline {
            command.arg("--offline");
        }
        let output = command.output().unwrap();
        assert!(!output.status.success(), "{output:?}");
        let details = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            details.contains("mpv 0.42 or newer") && !details.contains("Ready."),
            "{details}"
        );
        assert!(!root.join("neon.toml").exists());
        assert!(!root.join("installed-versions.json").exists());
        assert!(!root.join("scripts/libneon.so").exists());
    }
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn direct_install_over_existing_release_refuses_before_creating_lock() {
    let home = std::env::temp_dir().join(format!("neon-existing-install-{}", std::process::id()));
    let _ = fs::remove_dir_all(&home);
    let root = home.join("install");
    seed_complete_install(&root);
    let raw = "schema_version = 2\n[hardware]\ntier = \"high\"\n[updates]\nchannel = \"stable\"\n";
    fs::write(root.join("neon.toml"), raw).unwrap();
    let receipt = fs::read(root.join("installed-versions.json")).unwrap();
    let exe = std::path::Path::new(env!("CARGO_BIN_EXE_neon"));
    let run = || {
        run_neon(
            exe,
            &home,
            &[
                "--dir",
                root.to_str().unwrap(),
                "install",
                "--tier",
                "lite",
                "--channel",
                "beta",
            ],
        )
    };
    let result = run();
    assert!(!result.status.success(), "{result:?}");
    let error = String::from_utf8_lossy(&result.stderr);
    assert!(
        error.contains("neon update") && error.contains("neon repair"),
        "{error}"
    );
    assert_eq!(fs::read_to_string(root.join("neon.toml")).unwrap(), raw);
    assert_eq!(
        fs::read(root.join("installed-versions.json")).unwrap(),
        receipt
    );
    assert!(!root.join(".neon-manager").exists());
    assert!(!root.join("snapshots").exists());

    fs::remove_file(root.join("neon.toml")).unwrap();
    let result = run();
    assert!(!result.status.success(), "{result:?}");
    assert!(String::from_utf8_lossy(&result.stderr).contains("Restore your settings backup"));
    assert!(!root.join("neon.toml").exists());
    assert!(!root.join(".neon-manager").exists());
    fs::write(root.join(".neon-tx.json"), "{broken").unwrap();
    let result = run();
    assert!(!result.status.success(), "{result:?}");
    assert!(
        String::from_utf8_lossy(&result.stderr).contains("incomplete installation transaction")
    );
    assert_eq!(
        fs::read_to_string(root.join(".neon-tx.json")).unwrap(),
        "{broken"
    );
    assert!(!root.join(".neon-manager").exists());
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn selecting_uninstalled_quality_profile_preserves_preferences_and_config() {
    let home = std::env::temp_dir().join(format!("neon-profile-assets-{}", std::process::id()));
    let _ = fs::remove_dir_all(&home);
    let root = home.join("install");
    seed_complete_install(&root);
    let raw = "schema_version=2\n[hardware]\ntier=\"lite\"\n";
    fs::write(root.join("neon.toml"), raw).unwrap();
    let generated = fs::read(root.join("mpv.conf")).unwrap();
    let exe = std::path::Path::new(env!("CARGO_BIN_EXE_neon"));
    let result = run_neon(
        exe,
        &home,
        &[
            "--dir",
            root.to_str().unwrap(),
            "config",
            "set",
            "hardware.tier",
            "high",
        ],
    );
    assert!(!result.status.success(), "{result:?}");
    assert!(
        String::from_utf8_lossy(&result.stderr).contains("Run neon update online"),
        "{result:?}"
    );
    assert_eq!(fs::read_to_string(root.join("neon.toml")).unwrap(), raw);
    assert_eq!(fs::read(root.join("mpv.conf")).unwrap(), generated);
    assert!(!root.join("neon.previous.toml").exists());
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn schema_less_preferences_preview_transfer_edit_and_migrate_without_panics() {
    let home = std::env::temp_dir().join(format!("neon-schema-less-{}", std::process::id()));
    let root = home.join("config/mpv");
    let file = root.join("neon.toml");
    let export = home.join("transfer.toml");
    seed_complete_install(&root);
    let raw = "\u{feff}[hardware]\r\ncalibrated_tier='lite'\r\n[audio]\r\ndefault_volume=55\r\n";
    fs::write(&file, raw).unwrap();
    fs::write(root.join("neon-calibration.json"), "\"high\"").unwrap();
    let exe = std::path::Path::new(env!("CARGO_BIN_EXE_neon"));
    let run = |args: &[&str]| {
        let output = run_neon(exe, &home, args);
        assert!(output.status.success(), "{args:?} {output:?}");
        String::from_utf8(output.stdout).unwrap()
    };
    assert!(run(&["config", "show"]).contains("calibrated_tier = \"lite\""));
    let preview = run(&["config", "preview", "--json"]);
    let rows: Vec<serde_json::Value> = serde_json::from_str(&preview).unwrap();
    let tier = rows
        .iter()
        .find(|r| r["key"] == "hardware.calibrated_tier")
        .unwrap();
    assert_eq!(tier["effective"], "\"lite\"");
    assert_eq!(tier["release_default"], "\"balanced\"");
    assert_eq!(tier["source"], "user_pin");
    run(&["config", "export", export.to_str().unwrap()]);
    let portable = fs::read_to_string(&export).unwrap();
    assert!(portable.contains("schema_version = 2") && portable.contains("default_volume = 55"));
    assert!(!portable.contains("calibrated_tier"));
    assert_eq!(fs::read_to_string(&file).unwrap(), raw);
    run(&["config", "set", "audio.default_volume", "57"]);
    let edited = fs::read_to_string(&file).unwrap();
    assert!(edited.starts_with('\u{feff}') && edited.contains("default_volume=57"));
    assert!(!edited.contains("schema_version"));
    run(&["config", "migrate"]);
    assert_eq!(fs::read_to_string(&file).unwrap(), edited);
    run(&["config", "migrate", "--apply"]);
    assert_eq!(
        fs::read_to_string(root.join("neon.pre-migration.toml")).unwrap(),
        edited
    );
    assert!(
        fs::read_to_string(&file)
            .unwrap()
            .contains("default_volume = 57")
    );
    assert_eq!(
        fs::read_to_string(root.join("neon-calibration.json")).unwrap(),
        "\"lite\""
    );
    run(&[
        "config",
        "import",
        export.to_str().unwrap(),
        "--apply",
        "--yes",
    ]);
    assert!(
        fs::read_to_string(&file)
            .unwrap()
            .contains("default_volume = 55")
    );
    assert_eq!(
        fs::read_to_string(root.join("neon-calibration.json")).unwrap(),
        "\"lite\""
    );
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn import_replacement_requires_consent_before_mutating_the_installation() {
    let home = std::env::temp_dir().join(format!("neon-import-consent-{}", std::process::id()));
    let root = home.join("config/mpv");
    seed_complete_install(&root);
    let file = root.join("neon.toml");
    let previous = root.join("neon.previous.toml");
    let imported = home.join("preferences.toml");
    let original = "schema_version=2\n[audio]\ndefault_volume=42\n";
    let backup = "schema_version=2\n[audio]\ndefault_volume=33\n";
    fs::write(&file, original).unwrap();
    fs::write(&previous, backup).unwrap();
    fs::write(&imported, "schema_version=2\n[audio]\ndefault_volume=55\n").unwrap();
    let exe = std::path::Path::new(env!("CARGO_BIN_EXE_neon"));
    let preview = run_neon(
        exe,
        &home,
        &["config", "import", imported.to_str().unwrap()],
    );
    assert!(preview.status.success());
    let refused = run_neon(
        exe,
        &home,
        &["config", "import", imported.to_str().unwrap(), "--apply"],
    );
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("Confirmation required"));
    assert_eq!(fs::read_to_string(&file).unwrap(), original);
    assert_eq!(fs::read_to_string(&previous).unwrap(), backup);
    assert_eq!(
        fs::read_to_string(root.join("mpv.conf")).unwrap(),
        "vo=gpu-next\n"
    );
    assert!(!root.join(".neon-manager").exists());

    let accepted = run_neon(
        exe,
        &home,
        &[
            "config",
            "import",
            imported.to_str().unwrap(),
            "--apply",
            "--yes",
        ],
    );
    assert!(accepted.status.success(), "{accepted:?}");
    assert!(
        fs::read_to_string(&file)
            .unwrap()
            .contains("default_volume = 55")
    );
    assert_eq!(fs::read_to_string(&previous).unwrap(), original);
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn edited_legacy_template_requires_a_choice_before_migration_or_transfer() {
    let home = std::env::temp_dir().join(format!("neon-legacy-intent-{}", std::process::id()));
    let root = home.join("config/mpv");
    let file = root.join("neon.toml");
    let source = home.join("legacy-transfer.toml");
    let output = home.join("portable.toml");
    seed_complete_install(&root);
    let original = include_str!("../src/legacy_v1_defaults.toml")
        .replace("default_volume = 70", "default_volume = 55");
    fs::write(&file, &original).unwrap();
    fs::write(&source, &original).unwrap();
    let exe = std::path::Path::new(env!("CARGO_BIN_EXE_neon"));
    let run = |args: &[&str]| run_neon(exe, &home, args);
    let preview = run(&["config", "migrate"]);
    assert!(preview.status.success());
    let preview = String::from_utf8(preview.stdout).unwrap();
    assert!(
        preview.contains("default_volume = 55") && preview.contains("skip.aniskip: true → false")
    );
    assert!(preview.contains("hardware.battery_guard: true → false"));
    assert!(!preview.contains("aniskip = true"));
    for args in [
        vec!["config", "migrate", "--apply"],
        vec!["config", "export", output.to_str().unwrap()],
        vec![
            "config",
            "import",
            source.to_str().unwrap(),
            "--apply",
            "--yes",
        ],
    ] {
        let unsuccessful = run(&args);
        assert!(!unsuccessful.status.success(), "{args:?} {unsuccessful:?}");
        assert_eq!(fs::read_to_string(&file).unwrap(), original);
        assert!(!output.exists());
    }
    let inherited = run(&["config", "migrate", "--inherit-legacy-defaults", "--apply"]);
    assert!(inherited.status.success(), "{inherited:?}");
    let actual = fs::read_to_string(&file).unwrap();
    assert!(actual.contains("schema_version = 2") && actual.contains("default_volume = 55"));
    assert!(!actual.contains("aniskip") && !actual.contains("battery_guard"));
    assert_eq!(
        fs::read_to_string(root.join("neon.pre-migration.toml")).unwrap(),
        original
    );
    let explicit = run(&[
        "config",
        "import",
        source.to_str().unwrap(),
        "--preserve-legacy-values",
        "--apply",
        "--yes",
    ]);
    assert!(explicit.status.success(), "{explicit:?}");
    let disclosure = String::from_utf8_lossy(&explicit.stdout);
    assert!(
        disclosure.contains("Online skip lookups stay enabled")
            && disclosure.contains("neon config set skip.aniskip false")
    );
    let actual = fs::read_to_string(&file).unwrap();
    assert!(actual.contains("aniskip = true") && actual.contains("battery_guard = true"));
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn fresh_and_migrated_outputs_match_with_identical_pins() {
    let base = std::env::temp_dir().join(format!("neon-parity-{}", std::process::id()));
    let exe = std::path::Path::new(env!("CARGO_BIN_EXE_neon"));
    let mut outputs = Vec::new();
    for (name, initial) in [
        ("fresh", "schema_version = 2\n"),
        ("upgrade", include_str!("../src/legacy_v1_defaults.toml")),
    ] {
        let home = base.join(name);
        let root = home.join("config/mpv");
        seed_complete_install(&root);
        fs::write(root.join("neon.toml"), initial).unwrap();
        let run = |args: &[&str]| {
            let output = run_neon(exe, &home, args);
            assert!(output.status.success(), "{args:?} {output:?}");
            output.stdout
        };
        if name == "upgrade" {
            run(&["config", "migrate", "--apply"]);
        } else {
            fs::write(root.join("neon-calibration.json"), "\"balanced\"").unwrap();
        }
        run(&["config", "set", "subtitles.font_size", "46"]);
        let file = root.join("neon.toml");
        let before = fs::read(&file).unwrap();
        let preview = run(&["config", "preview", "--json"]);
        let rows: Vec<serde_json::Value> = serde_json::from_slice(&preview).unwrap();
        assert!(
            rows.iter()
                .any(|r| r["key"] == "subtitles.font_size" && r["source"] == "user_pin")
        );
        assert_eq!(before, fs::read(&file).unwrap());
        run(&["config", "reset", "subtitles.font_size"]);
        run(&["apply"]);
        outputs.push(
            [
                "mpv.conf",
                "input.conf",
                "script-opts/modernz.conf",
                "script-opts/thumbfast.conf",
            ]
            .map(|path| fs::read(root.join(path)).unwrap()),
        );
    }
    for (a, b) in outputs[0].iter().zip(&outputs[1]) {
        assert!(a == b, "fresh and migrated output differ");
    }
    fs::remove_dir_all(base).unwrap();
}

#[test]
fn custom_install_is_resolved_from_running_root_or_owned_path_manager() {
    use sha2::{Digest, Sha256};
    let base = std::env::temp_dir().join(format!("neon-custom-resolution-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let home = base.join("home");
    let root = base.join("Custom media player");
    fs::create_dir_all(&home).unwrap();
    seed_complete_install(&root);
    let manager = root.join("neon");
    copy_with_retry(std::path::Path::new(env!("CARGO_BIN_EXE_neon")), &manager);
    record_playback_fixture(
        &root,
        "fixture",
        &hex::encode(Sha256::digest(fs::read(&manager).unwrap())),
    );
    fs::write(
        root.join("neon.toml"),
        "schema_version=2\n[hardware]\ntier=\"lite\"\n",
    )
    .unwrap();
    let output = run_neon(&manager, &home, &["config", "path"]);
    assert!(output.status.success(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stdout).contains(root.to_str().unwrap()),
        "{output:?}"
    );
    // Launching from the resolved root must actually pass that same config
    // directory to mpv, rather than silently reopening the default config.
    use std::os::unix::fs::PermissionsExt;
    let player = home.join("mpv");
    fs::write(&player, r#"#!/bin/sh
if [ "$1" = --version ]; then
    echo "mpv 0.42.0"
    exit 0
fi
printf '%s\n' "$NEON_PRIVATE" "$NEON_DISK_BUFFER" "$NEON_ONLINE_PREVIEWS" "$@" > "$HOME/launch-record.tmp"
mv "$HOME/launch-record.tmp" "$HOME/launch-record"
"#).unwrap();
    fs::set_permissions(&player, fs::Permissions::from_mode(0o755)).unwrap();
    let output = Command::new(&manager)
        .env_clear()
        .env("HOME", &home)
        .env("PATH", format!("{}:/usr/bin:/bin", home.display()))
        .env("NEON_OFFLINE", "1")
        .env("NEON_PRIVATE", "1")
        .env("NEON_DISK_BUFFER", "1")
        .env("NEON_ONLINE_PREVIEWS", "1")
        .args(["open", "--", "file with spaces.mkv"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let record = home.join("launch-record");
    let output = (0..100)
        .find_map(|_| {
            if let Ok(value) = fs::read_to_string(&record) {
                Some(value)
            } else {
                std::thread::sleep(std::time::Duration::from_millis(20));
                None
            }
        })
        .expect("mpv invoked");
    assert!(output.starts_with("1\n\n\n"), "{output}");
    assert!(
        output.contains(&format!("--config-dir={}\n", root.display())),
        "{output}"
    );
    assert!(
        output.contains("--save-watch-history=no") && output.contains("--cache-on-disk=no"),
        "{output}"
    );
    assert!(output.ends_with("--\nfile with spaces.mkv\n"), "{output}");
    let bin = home.join(".local/bin/neon");
    fs::create_dir_all(bin.parent().unwrap()).unwrap();
    copy_with_retry(&manager, &bin);
    let digest = hex::encode(Sha256::digest(fs::read(&bin).unwrap()));
    fs::write(
        bin.parent().unwrap().join(".neon-manager-owner"),
        format!(
            "schema=1\ninstall_root={}\nmanager_sha256={digest}\n",
            root.display()
        ),
    )
    .unwrap();
    let output = run_neon(&bin, &home, &["config", "path"]);
    assert!(output.status.success(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stdout).contains(root.to_str().unwrap()),
        "{output:?}"
    );
    fs::remove_dir_all(base).unwrap();
}

#[test]
fn cli_check_and_apply_refuse_invalid_or_conflicting_transaction() {
    let base =
        std::env::temp_dir().join(format!("neon-cli-recovery-conflict-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let home = base.join("home");
    let root = base.join("install");
    fs::create_dir_all(&home).unwrap();
    seed_complete_install(&root);
    let exe = std::path::Path::new(env!("CARGO_BIN_EXE_neon"));
    let journal = root.join(".neon-tx.json");
    fs::create_dir(&journal).unwrap();
    let output = run_neon(exe, &home, &["--dir", root.to_str().unwrap(), "check"]);
    assert!(!output.status.success(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("incomplete"),
        "{output:?}"
    );
    fs::remove_dir(&journal).unwrap();
    let dst = root.join("mpv.conf");
    let scratch = root.join(".neon-swap-conflict-0");
    fs::create_dir(&scratch).unwrap();
    let old = scratch.join("old");
    fs::write(&old, "prior settings").unwrap();
    fs::write(scratch.join("new"), "managed configuration").unwrap();
    fs::write(&dst, "user's edit").unwrap();
    fs::write(
        &journal,
        serde_json::json!({
            "id": "conflict", "phase": "applying",
            "entries": [{"dst":dst,"backup":old,"had_existing":true,"installed_new":true}],
            "scratch_dirs":[scratch]
        })
        .to_string(),
    )
    .unwrap();
    let output = run_neon(exe, &home, &["--dir", root.to_str().unwrap(), "apply"]);
    assert!(!output.status.success(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("changed during the transaction"),
        "{output:?}"
    );
    assert_eq!(fs::read_to_string(&dst).unwrap(), "user's edit");
    assert_eq!(fs::read_to_string(&old).unwrap(), "prior settings");
    assert!(journal.is_file());
    fs::remove_dir_all(base).unwrap();
}

#[test]
fn interrupted_shared_manager_update_restores_marker_and_executable_together() {
    use sha2::{Digest, Sha256};
    let base = std::env::temp_dir().join(format!(
        "neon-shared-manager-recovery-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&base);
    let home = base.join("home");
    let root = base.join("install");
    fs::create_dir_all(&home).unwrap();
    seed_complete_install(&root);
    let bin = home.join(".local/bin/neon");
    let directory = bin.parent().unwrap();
    fs::create_dir_all(directory).unwrap();
    let marker = directory.join(".neon-manager-owner");
    let hash = |bytes: &[u8]| hex::encode(Sha256::digest(bytes));
    let old_text = format!(
        "schema=1\ninstall_root={}\nmanager_sha256={}\n",
        root.display(),
        hash(b"old manager")
    );
    let new_text = format!(
        "schema=1\ninstall_root={}\nmanager_sha256={}\n",
        root.display(),
        hash(b"new manager")
    );
    let manager_scratch = directory.join(".neon-swap-123-456-0");
    let marker_scratch = directory.join(".neon-swap-123-456-1");
    fs::create_dir(&manager_scratch).unwrap();
    fs::create_dir(&marker_scratch).unwrap();
    fs::write(&bin, b"new manager").unwrap();
    fs::write(manager_scratch.join("old"), b"old manager").unwrap();
    fs::write(marker_scratch.join("old"), &old_text).unwrap();
    fs::write(marker_scratch.join("new"), &new_text).unwrap();
    let journal = root.join(".neon-tx.json");
    fs::write(&journal, serde_json::json!({
        "id":"123-456","phase":"applying",
        "entries":[
            {"dst":bin,"backup":manager_scratch.join("old"),"had_existing":true,"installed_new":true,"installed_digest":hash(b"new manager")},
            {"dst":marker,"backup":marker_scratch.join("old"),"had_existing":true,"installed_new":true,"installed_digest":hash(new_text.as_bytes())}
        ],
        "scratch_dirs":[manager_scratch,marker_scratch]
    }).to_string()).unwrap();
    let output = run_neon(
        std::path::Path::new(env!("CARGO_BIN_EXE_neon")),
        &home,
        &["--dir", root.to_str().unwrap(), "apply"],
    );
    assert!(output.status.success(), "{output:?}");
    assert_eq!(fs::read_to_string(&bin).unwrap(), "old manager");
    assert_eq!(fs::read_to_string(&marker).unwrap(), old_text);
    assert!(!journal.exists());
    assert!(!manager_scratch.exists() && !marker_scratch.exists());
    fs::remove_dir_all(base).unwrap();
}

#[test]
fn unconfirmed_destructive_commands_never_create_a_lock_or_modify_files() {
    use std::process::Stdio;
    let home = std::env::temp_dir().join(format!("neon-confirmation-{}", std::process::id()));
    let _ = fs::remove_dir_all(&home);
    let root = home.join("install");
    seed_complete_install(&root);
    fs::write(root.join("user.conf"), "volume=65\n").unwrap();
    let exe = std::path::Path::new(env!("CARGO_BIN_EXE_neon"));
    let dir = root.to_str().unwrap();
    for args in [
        vec!["--dir", dir, "uninstall"],
        vec!["--dir", dir, "uninstall", "--purge-user"],
        vec!["--dir", dir, "config", "edit", "mpv.conf"],
    ] {
        let mut child = Command::new(exe)
            .env("HOME", &home)
            .env("NEON_NONINTERACTIVE", "1")
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let _ = child.stdin.take().unwrap().write_all(b"yes\npurge\n");
        let result = child.wait_with_output().unwrap();
        assert!(!result.status.success());
        assert!(String::from_utf8_lossy(&result.stderr).contains("Confirmation required."));
        assert!(!root.join(".neon-manager").exists());
        assert_eq!(
            fs::read_to_string(root.join("user.conf")).unwrap(),
            "volume=65\n"
        );
        assert!(root.join("mpv.conf").is_file());
        assert!(root.join("neon.toml").is_file());
    }
    let out = run_neon(exe, &home, &["--dir", dir, "config", "path", "mpv.conf"]);
    assert!(out.status.success());
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        root.join("mpv.conf").to_str().unwrap()
    );
    let out = run_neon(exe, &home, &["--dir", dir, "status", "--json"]);
    assert!(!out.status.success(), "{out:?}");
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["status"], "unverified_build");
    assert_eq!(report["managed_files_verified"], false);
    assert_eq!(report["available"], serde_json::Value::Null);
    assert!(!root.join(".neon-manager").exists());
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn invalid_journal_requires_reviewed_quarantine_and_preserves_recovery_bytes() {
    let base = std::env::temp_dir().join(format!("neon-invalid-journal-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let root = base.join("install");
    let home = base.join("home");
    fs::create_dir_all(&home).unwrap();
    seed_complete_install(&root);
    let exe = std::path::Path::new(env!("CARGO_BIN_EXE_neon"));
    let run = |args: &[&str]| {
        let mut all = vec!["--dir", root.to_str().unwrap()];
        all.extend(args);
        run_neon(exe, &home, &all)
    };
    let journal = root.join(".neon-tx.json");
    let backup = root.join(".neon-swap-fixture-0/old");
    fs::create_dir_all(backup.parent().unwrap()).unwrap();
    fs::write(&backup, "previous bytes").unwrap();
    let current = fs::read(root.join("mpv.conf")).unwrap();

    for invalid in [
        b"".as_slice(),
        b"{broken",
        br#"{"id":"fixture","phase":"wrong","entries":[],"scratch_dirs":[]}"#,
    ] {
        fs::write(&journal, invalid).unwrap();
        assert!(!run(&["update", "--offline"]).status.success());
        assert!(!run(&["recover", "journal"]).status.success());
        assert_eq!(fs::read(&journal).unwrap(), invalid);
        let result = run(&["recover", "journal", "--yes"]);
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        use sha2::Digest;
        let digest = hex::encode(sha2::Sha256::digest(invalid));
        let preserved = root.join(format!(".neon-tx.quarantined-{digest}.json"));
        assert_eq!(fs::read(preserved).unwrap(), invalid);
        assert!(!journal.exists());
        assert_eq!(fs::read(&backup).unwrap(), b"previous bytes");
        assert_eq!(fs::read(root.join("mpv.conf")).unwrap(), current);
    }

    fs::write(&journal, b"{broken").unwrap();
    assert!(!run(&["recover", "journal", "--yes"]).status.success());
    assert_eq!(fs::read(&journal).unwrap(), b"{broken");
    fs::remove_file(&journal).unwrap();

    // A syntactically valid committed record with a missing destination cannot
    // safely prove completion. Quarantine must retain its last-known backup.
    let missing = root.join("mpv.conf");
    fs::remove_file(&missing).unwrap();
    let damaged = serde_json::json!({
        "id":"fixture","phase":"committed",
        "entries":[{"dst":missing,"backup":backup,"had_existing":true,"installed_new":true,
            "installed_digest": "a".repeat(64)}],
        "scratch_dirs":[backup.parent().unwrap()]
    })
    .to_string();
    fs::write(&journal, &damaged).unwrap();
    assert!(!run(&["update", "--offline"]).status.success());
    assert!(run(&["recover", "journal", "--yes"]).status.success());
    assert_eq!(fs::read(&backup).unwrap(), b"previous bytes");
    assert!(!missing.exists());
    fs::write(&missing, &current).unwrap();

    fs::write(
        &journal,
        br#"{"id":"fixture","phase":"committed","entries":[],"scratch_dirs":[]}"#,
    )
    .unwrap();
    assert!(!run(&["recover", "journal", "--yes"]).status.success());
    assert!(journal.exists());
    let update = run(&["update", "--offline"]);
    assert!(
        update.status.success(),
        "{}",
        String::from_utf8_lossy(&update.stderr)
    );
    assert!(!journal.exists());
    assert_eq!(fs::read(&backup).unwrap(), b"previous bytes");
    fs::remove_dir_all(base).unwrap();
}

#[test]
fn missing_ownership_receipt_never_adopts_unverified_named_assets() {
    let base = std::env::temp_dir().join(format!("neon-missing-ownership-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let root = base.join("install");
    let home = base.join("home");
    fs::create_dir_all(&home).unwrap();
    seed_complete_install(&root);
    let exe = std::path::Path::new(env!("CARGO_BIN_EXE_neon"));
    let run = |args: &[&str]| {
        let mut all = vec!["--dir", root.to_str().unwrap()];
        all.extend(args);
        run_neon(exe, &home, &all)
    };
    let ownership = root.join(".neon-ownership.json");
    let modernz = root.join("scripts/modernz.lua");
    let font = root.join("fonts/modernz-icons.ttf");
    let confirmed = root.join("scripts/pause_indicator_lite.lua");
    fs::create_dir_all(font.parent().unwrap()).unwrap();
    fs::write(&modernz, "-- user's ModernZ").unwrap();
    fs::write(&font, "user font").unwrap();
    fs::write(&confirmed, "-- verified previously installed asset").unwrap();
    use sha2::Digest;
    let digest = hex::encode(sha2::Sha256::digest(fs::read(&confirmed).unwrap()));
    fs::write(
        root.join("installed-versions.json"),
        serde_json::json!({"files":{"scripts/pause_indicator_lite.lua":["fixture",digest]}})
            .to_string(),
    )
    .unwrap();
    fs::remove_file(&ownership).unwrap();
    for args in [
        &["apply"][..],
        &["uninstall", "--yes"][..],
        &["recover", "ownership"][..],
    ] {
        let result = run(args);
        assert!(!result.status.success(), "{result:?}");
        assert!(!ownership.exists());
    }
    let recover = run(&["recover", "ownership", "--yes"]);
    assert!(
        recover.status.success(),
        "{}",
        String::from_utf8_lossy(&recover.stderr)
    );
    let record: serde_json::Value = serde_json::from_slice(&fs::read(&ownership).unwrap()).unwrap();
    assert_eq!(
        record["config_files"],
        serde_json::json!([
            "installed-versions.json",
            "scripts/pause_indicator_lite.lua"
        ])
    );
    let apply = run(&["apply"]);
    assert!(
        apply.status.success(),
        "{}",
        String::from_utf8_lossy(&apply.stderr)
    );
    let record = fs::read_to_string(&ownership).unwrap();
    assert!(!record.contains("scripts/modernz.lua"));
    assert!(!record.contains("fonts/modernz-icons.ttf"));
    let uninstall = run(&["uninstall", "--yes"]);
    assert!(
        uninstall.status.success(),
        "{}",
        String::from_utf8_lossy(&uninstall.stderr)
    );
    assert!(!confirmed.exists());
    assert_eq!(fs::read(&modernz).unwrap(), b"-- user's ModernZ");
    assert_eq!(fs::read(&font).unwrap(), b"user font");
    fs::remove_dir_all(base).unwrap();
}

#[test]
fn uninstall_preflights_shell_profile_edits_and_preserves_non_utf8_bytes() {
    use std::os::unix::fs::PermissionsExt;
    let base = std::env::temp_dir().join(format!(
        "neon-uninstall-profile-bytes-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&base);
    let home = base.join("home");
    let root = home.join("config/mpv");
    let manager = home.join(".local/bin/neon");
    fs::create_dir_all(manager.parent().unwrap()).unwrap();
    fs::copy(env!("CARGO_BIN_EXE_neon"), &manager).unwrap();
    write_marker(&manager, &root, &fs::read(&manager).unwrap());
    seed_complete_install(&root);

    let profile = home.join(".bashrc");
    let body = b"# preserve invalid byte \xff\nexport PATH=\"$HOME/.local/bin:$PATH\"\n# end \xfe";
    fs::write(&profile, body).unwrap();
    fs::set_permissions(&profile, fs::Permissions::from_mode(0o444)).unwrap();
    let denied = run_neon(&manager, &home, &["uninstall", "--yes"]);
    assert!(!denied.status.success(), "{denied:?}");
    assert!(root.join(".neon-ownership.json").exists());
    assert!(root.join("mpv.conf").exists() && root.join("input.conf").exists());
    assert_eq!(fs::read(&profile).unwrap(), body);
    fs::set_permissions(&profile, fs::Permissions::from_mode(0o644)).unwrap();
    let result = run_neon(&manager, &home, &["uninstall", "--yes"]);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(!root.join("mpv.conf").exists());
    assert_eq!(
        fs::read(&profile).unwrap(),
        b"# preserve invalid byte \xff\n# end \xfe"
    );
    fs::remove_dir_all(base).unwrap();
}
