use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const PRESERVED_FILES: &[&str] = &[
    "neon.toml",
    "user.conf",
    "user-input.conf",
    "watch-history",
    "neon-state.json",
];

const MANAGED_ITEMS: &[&str] = &[
    "mpv.conf",
    "input.conf",
    "script-opts",
    "scripts",
    "shaders",
    "fonts",
];

const MAX_SNAPSHOTS: usize = 3;

pub fn create_snapshot(root_dir: &Path, config_dir: &Path) -> Result<PathBuf, String> {
    let snaps_dir = root_dir.join("snapshots");
    std::fs::create_dir_all(&snaps_dir).map_err(|e| format!("create snapshots dir: {e}"))?;

    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let snap_dir = snaps_dir.join(format!("snap-{stamp}"));
    std::fs::create_dir_all(&snap_dir).map_err(|e| format!("create snapshot dir: {e}"))?;

    for item in MANAGED_ITEMS {
        let src = config_dir.join(item);
        if src.exists() {
            copy_recursive(&src, &snap_dir.join(item))?;
        }
    }

    prune_old_snapshots(&snaps_dir, MAX_SNAPSHOTS)?;
    Ok(snap_dir)
}

pub fn apply_staged_config(staging_dir: &Path, config_dir: &Path) -> Result<(), String> {
    std::fs::create_dir_all(config_dir).map_err(|e| format!("create config dir: {e}"))?;
    let entries = std::fs::read_dir(staging_dir).map_err(|e| format!("read staging dir: {e}"))?;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if PRESERVED_FILES.contains(&name_str.as_ref()) {
            continue;
        }
        let dest = config_dir.join(&name);
        if entry.path().is_dir() {
            copy_recursive(&entry.path(), &dest)?;
        } else {
            if let Some(parent) = dest.parent() {
                std::fs::create_dir_all(parent).map_err(|e| format!("mkdir: {e}"))?;
            }
            std::fs::copy(entry.path(), &dest).map_err(|e| format!("copy staged file: {e}"))?;
        }
    }
    Ok(())
}

pub fn list_snapshots(root_dir: &Path) -> Vec<PathBuf> {
    let snaps_dir = root_dir.join("snapshots");
    let Ok(entries) = std::fs::read_dir(snaps_dir) else {
        return Vec::new();
    };
    let mut dirs: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort();
    dirs
}

pub fn rollback(
    root_dir: &Path,
    config_dir: &Path,
    target_name: Option<&str>,
) -> Result<PathBuf, String> {
    let snaps = list_snapshots(root_dir);
    let chosen = match target_name {
        Some(name) => snaps
            .into_iter()
            .find(|p| p.file_name().and_then(|n| n.to_str()) == Some(name))
            .ok_or_else(|| format!("Snapshot '{name}' not found"))?,
        None => snaps
            .into_iter()
            .last()
            .ok_or_else(|| "No snapshots available to roll back".to_string())?,
    };

    for item in MANAGED_ITEMS {
        let snap_item = chosen.join(item);
        if snap_item.exists() {
            let dest = config_dir.join(item);
            if dest.is_dir() {
                let _ = std::fs::remove_dir_all(&dest);
            } else if dest.is_file() {
                let _ = std::fs::remove_file(&dest);
            }
            copy_recursive(&snap_item, &dest)?;
        }
    }
    Ok(chosen)
}

/// Performs the Windows-safe rename dance so a running binary can replace itself.
pub fn replace_self_binary(staged_binary: &Path, current_exe: &Path) -> Result<(), String> {
    let backup = if cfg!(target_os = "windows") {
        current_exe.with_extension("exe.old")
    } else {
        current_exe.with_extension("old")
    };
    if backup.exists() {
        let _ = std::fs::remove_file(&backup);
    }
    std::fs::rename(current_exe, &backup)
        .map_err(|e| format!("Failed to move running binary aside: {e}"))?;
    if let Err(e) = std::fs::copy(staged_binary, current_exe) {
        let _ = std::fs::rename(&backup, current_exe);
        return Err(format!("Failed to install updated binary: {e}"));
    }
    Ok(())
}

fn prune_old_snapshots(snaps_dir: &Path, keep: usize) -> Result<(), String> {
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(snaps_dir)
        .map_err(|e| format!("read snapshots: {e}"))?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort();
    while dirs.len() > keep {
        if let Some(oldest) = dirs.first().cloned() {
            let _ = std::fs::remove_dir_all(oldest);
            dirs.remove(0);
        }
    }
    Ok(())
}

fn copy_recursive(src: &Path, dst: &Path) -> Result<(), String> {
    if src.is_dir() {
        std::fs::create_dir_all(dst).map_err(|e| format!("mkdir {}: {e}", dst.display()))?;
        for entry in std::fs::read_dir(src)
            .map_err(|e| format!("readdir: {e}"))?
            .flatten()
        {
            let name = entry.file_name();
            if PRESERVED_FILES.contains(&name.to_string_lossy().as_ref()) {
                continue;
            }
            copy_recursive(&entry.path(), &dst.join(name))?;
        }
    } else {
        if let Some(parent) = dst.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("mkdir: {e}"))?;
        }
        std::fs::copy(src, dst)
            .map_err(|e| format!("copy {} -> {}: {e}", src.display(), dst.display()))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_and_rollback_preserve_user_files() {
        let base = std::env::temp_dir().join(format!("neon-atomic-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let cfg = base.join("config");
        let stage = base.join("staging");
        std::fs::create_dir_all(&cfg).unwrap();
        std::fs::create_dir_all(&stage).unwrap();

        std::fs::write(cfg.join("mpv.conf"), "old-mpv-conf").unwrap();
        std::fs::write(cfg.join("user.conf"), "my-custom-override").unwrap();
        std::fs::write(stage.join("mpv.conf"), "new-mpv-conf").unwrap();
        std::fs::write(stage.join("user.conf"), "should-never-overwrite").unwrap();

        create_snapshot(&base, &cfg).unwrap();
        apply_staged_config(&stage, &cfg).unwrap();

        assert_eq!(
            std::fs::read_to_string(cfg.join("mpv.conf")).unwrap(),
            "new-mpv-conf"
        );
        assert_eq!(
            std::fs::read_to_string(cfg.join("user.conf")).unwrap(),
            "my-custom-override"
        );

        rollback(&base, &cfg, None).unwrap();
        assert_eq!(
            std::fs::read_to_string(cfg.join("mpv.conf")).unwrap(),
            "old-mpv-conf"
        );
        assert_eq!(
            std::fs::read_to_string(cfg.join("user.conf")).unwrap(),
            "my-custom-override"
        );

        let _ = std::fs::remove_dir_all(&base);
    }
}
