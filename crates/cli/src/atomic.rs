use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use std::{fs, io};

const TOOLS: &[&str] = if cfg!(windows) {
    &["mpv.exe", "ffmpeg.exe", "yt-dlp.exe", "deno.exe"]
} else {
    &[]
};

pub fn lock(root: &Path) -> Result<fs::File, String> {
    fs::create_dir_all(root).map_err(|e| e.to_string())?;
    let file = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(root.join(".neon-manager"))
        .map_err(|e| e.to_string())?;
    file.try_lock()
        .map_err(|e| format!("Another Neon command may be running: {e}"))?;
    Ok(file)
}

pub fn verify_unlocked_for_uninstall(root: &Path, config: &Path) -> Result<(), String> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        let mut targets: Vec<PathBuf> = TOOLS.iter().map(|t| root.join(t)).collect();
        targets.push(config.join("scripts").join("neon.dll"));
        for path in targets {
            if path.is_file() {
                fs::OpenOptions::new()
                    .write(true)
                    .share_mode(0)
                    .open(&path)
                    .map_err(|e| {
                        format!(
                            "Close mpv and helpers before uninstalling ({}): {e}",
                            path.display()
                        )
                    })?;
            }
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (root, config);
    }
    Ok(())
}

fn stamp() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
}

pub fn staging(root: &Path) -> Result<PathBuf, String> {
    let path = root.join(format!(".neon-stage-{}", stamp()));
    fs::create_dir(&path).map_err(|e| e.to_string())?;
    Ok(path)
}

pub fn cleanup_removable_swaps(root: &Path, config: &Path) {
    let mut parents = vec![root.to_path_buf(), config.to_path_buf()];
    if let Ok(exe) = std::env::current_exe()
        && let Some(parent) = exe.parent()
        && !parents.iter().any(|p| p == parent)
    {
        parents.push(parent.to_path_buf());
    }
    for dir in parents {
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let p = entry.path();
            let is_swap = p
                .file_name()
                .and_then(|s| s.to_str())
                .is_some_and(|s| s.starts_with(".neon-swap-"));
            if is_swap && !p.is_symlink() && p.join(".removable").is_file() {
                let _ = fs::remove_dir_all(p);
            }
        }
    }
}

const MANAGED_ITEMS: &[&str] = &[
    "mpv.conf",
    "input.conf",
    "script-opts",
    "scripts",
    "shaders",
    "fonts",
    "installed-versions.json",
];

const MAX_SNAPSHOTS: usize = 3;

pub fn create_snapshot(root_dir: &Path, config_dir: &Path) -> Result<PathBuf, String> {
    let snaps_dir = root_dir.join("snapshots");
    std::fs::create_dir_all(&snaps_dir).map_err(|e| format!("create snapshots dir: {e}"))?;

    let snap_dir = snaps_dir.join(format!("snap-{}-{}", stamp(), std::process::id()));
    fs::create_dir(&snap_dir).map_err(|e| format!("create snapshot dir: {e}"))?;
    for tool in TOOLS {
        let src = root_dir.join(tool);
        if src.try_exists().map_err(|e| e.to_string())? {
            copy_recursive(&src, &snap_dir.join("runtime").join(tool))?;
        }
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    copy_recursive(&exe, &snap_dir.join("manager"))?;

    for item in MANAGED_ITEMS {
        let src = config_dir.join(item);
        if src.try_exists().map_err(|e| e.to_string())? {
            copy_recursive(&src, &snap_dir.join(item))?;
        }
    }

    let inventory = inventory(&snap_dir)?;
    fs::write(snap_dir.join("complete"), inventory).map_err(|e| e.to_string())?;
    Ok(snap_dir)
}

pub fn apply_staged_config(stage: &Path, root: &Path, config: &Path) -> Result<(), String> {
    commit(stage, root, config, false)?;
    let _ = prune_old_snapshots(&root.join("snapshots"), MAX_SNAPSHOTS);
    Ok(())
}

fn commit(stage: &Path, root: &Path, config: &Path, restore: bool) -> Result<(), String> {
    fs::create_dir_all(config).map_err(|e| e.to_string())?;
    let mut plan = Vec::new();
    for name in MANAGED_ITEMS {
        let src = stage.join(name);
        if restore || src.try_exists().map_err(|e| e.to_string())? {
            plan.push((src, config.join(name)));
        }
    }
    for name in TOOLS {
        let src = stage.join("runtime").join(name);
        if restore || src.try_exists().map_err(|e| e.to_string())? {
            plan.push((src, root.join(name)));
        }
    }
    if !restore && stage.join("neon.toml").is_file() {
        plan.push((stage.join("neon.toml"), config.join("neon.toml")));
    }
    let manager = stage.join("manager");
    if restore && !manager.is_file() {
        return Err("Snapshot lacks the matching CLI".into());
    }
    if manager.is_file() {
        plan.push((manager, std::env::current_exe().map_err(|e| e.to_string())?));
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        let current_exe = std::env::current_exe().ok();
        for (_, dst) in &plan {
            let path = if dst == &config.join("scripts") {
                dst.join("neon.dll")
            } else {
                dst.clone()
            };
            if current_exe.as_ref().is_some_and(|exe| exe == &path) {
                continue;
            }
            if path.is_file() {
                fs::OpenOptions::new()
                    .write(true)
                    .share_mode(0)
                    .open(&path)
                    .map_err(|e| format!("Close mpv and helpers: {}: {e}", path.display()))?;
            }
        }
    }
    swap(&plan)
}

fn swap(plan: &[(PathBuf, PathBuf)]) -> Result<(), String> {
    let id = stamp();
    let mut undo = Vec::new();
    let mut scratch = Vec::new();
    let result = (|| -> Result<(), String> {
        for (index, (src, dst)) in plan.iter().enumerate() {
            let parent = dst.parent().ok_or("Missing destination parent")?;
            let work = parent.join(format!(".neon-swap-{id}-{index}"));
            fs::create_dir(&work).map_err(|e| e.to_string())?;
            scratch.push(work.clone());
            let new = work.join("new");
            let old = work.join("old");
            let install = src.try_exists().map_err(|e| e.to_string())?;
            if install {
                copy_recursive(src, &new)?;
                #[cfg(unix)]
                if src.file_name().is_some_and(|n| n == "manager") {
                    use std::os::unix::fs::PermissionsExt;
                    fs::set_permissions(&new, fs::Permissions::from_mode(0o755))
                        .map_err(|e| e.to_string())?;
                }
            }
            match fs::rename(dst, &old) {
                Ok(()) => undo.push((old, dst.clone())),
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(format!("Close mpv and retry: {}: {e}", dst.display())),
            }
            if install {
                fs::rename(&new, dst).map_err(|e| format!("install {}: {e}", dst.display()))?;
                undo.push((dst.clone(), new));
            }
        }
        Ok(())
    })();
    if let Err(err) = &result {
        let mut failures = Vec::new();
        for (src, dst) in undo.into_iter().rev() {
            if let Err(e) = fs::rename(&src, &dst) {
                failures.push(format!("{} to {}: {e}", src.display(), dst.display()));
            }
        }
        if !failures.is_empty() {
            return Err(format!("{err}. Recovery required: {}", failures.join(", ")));
        }
    }
    for path in scratch {
        if fs::remove_dir_all(&path).is_err() && result.is_ok() {
            let _ = fs::write(path.join(".removable"), b"");
        }
    }
    result
}

fn inventory(dir: &Path) -> Result<Vec<u8>, String> {
    fn visit(dir: &Path, entries: &mut Vec<(PathBuf, String)>) -> Result<(), String> {
        for item in fs::read_dir(dir).map_err(|e| e.to_string())? {
            let path = item.map_err(|e| e.to_string())?.path();
            if path.is_symlink() {
                return Err("Snapshot contains a link".into());
            }
            if path.is_dir() {
                entries.push((path.clone(), String::new()));
                visit(&path, entries)?;
            } else {
                entries.push((path.clone(), crate::provision::digest(&path)?));
            }
        }
        Ok(())
    }
    let mut entries = Vec::new();
    visit(dir, &mut entries)?;
    let marker = dir.join("complete");
    entries.retain(|(path, _)| path != &marker);
    entries.sort();
    serde_json::to_vec(&entries).map_err(|e| e.to_string())
}

fn complete(path: &Path) -> bool {
    path.file_name()
        .and_then(|s| s.to_str())
        .is_some_and(|s| s.starts_with("snap-"))
        && !path.is_symlink()
        && path.join("complete").is_file()
}

pub fn list_snapshots(root_dir: &Path) -> Vec<PathBuf> {
    let snaps_dir = root_dir.join("snapshots");
    let Ok(entries) = std::fs::read_dir(snaps_dir) else {
        return Vec::new();
    };
    let mut dirs: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| complete(p))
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

    let expected = fs::read(chosen.join("complete")).map_err(|e| e.to_string())?;
    if inventory(&chosen)? != expected {
        return Err("Snapshot is incomplete or changed".into());
    }
    commit(&chosen, root_dir, config_dir, true)?;
    Ok(chosen)
}

fn prune_old_snapshots(snaps_dir: &Path, keep: usize) -> Result<(), String> {
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(snaps_dir)
        .map_err(|e| format!("read snapshots: {e}"))?
        .flatten()
        .map(|e| e.path())
        .filter(|p| complete(p))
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
    if src.is_symlink() {
        return Err(format!("Refusing symbolic link: {}", src.display()));
    }
    if src.is_dir() {
        std::fs::create_dir_all(dst).map_err(|e| format!("mkdir {}: {e}", dst.display()))?;
        for entry in fs::read_dir(src).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            let name = entry.file_name();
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
    fn later_failure_reverts_prior_renames() {
        let dir = staging(&std::env::temp_dir()).unwrap();
        let a = dir.join("a");
        let b = dir.join("b");
        fs::write(&a, "new").unwrap();
        fs::write(&b, "old").unwrap();
        let plan = [(a.clone(), b.clone()), (a, dir.join("absent/file"))];
        assert!(swap(&plan).is_err());
        assert_eq!(fs::read_to_string(b).unwrap(), "old");
        fs::remove_dir_all(dir).unwrap();
    }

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
        apply_staged_config(&stage, &base, &cfg).unwrap();

        assert_eq!(
            std::fs::read_to_string(cfg.join("mpv.conf")).unwrap(),
            "new-mpv-conf"
        );
        assert_eq!(
            std::fs::read_to_string(cfg.join("user.conf")).unwrap(),
            "my-custom-override"
        );

        let snap = list_snapshots(&base).pop().unwrap();
        assert_eq!(
            inventory(&snap).unwrap(),
            fs::read(snap.join("complete")).unwrap()
        );
        fs::remove_file(snap.join("manager")).unwrap();
        assert!(rollback(&base, &cfg, None).is_err());
        swap(&[(snap.join("mpv.conf"), cfg.join("mpv.conf"))]).unwrap();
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
