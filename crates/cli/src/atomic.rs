use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use std::{fs, io};

use serde::{Deserialize, Serialize};

const TOOLS: &[&str] = if cfg!(windows) {
    &["mpv.exe", "ffmpeg.exe", "yt-dlp.exe", "deno.exe"]
} else {
    &[]
};

const SHARED_SUBDIRS: &[&str] = &["script-opts", "scripts", "shaders", "fonts"];
const KNOWN_SCRIPT_OPTS: &[&str] = &[
    "modernz.conf",
    "thumbfast.conf",
    "pause_indicator_lite.conf",
    "console.conf",
];
const TOP_LEVEL_FILES: &[&str] = &[
    "mpv.conf",
    "input.conf",
    "installed-versions.json",
    "neon-calibration.json",
    "neon-battery.json",
];
const OWNERSHIP_FILE: &str = ".neon-ownership.json";
const JOURNAL_FILE: &str = ".neon-tx.json";
pub(crate) const PATH_MANAGER_MARKER: &str = ".neon-manager-owner";
pub(crate) const PATH_MANAGER_LOCK: &str = ".neon-path-manager.lock";
pub(crate) const ROOT_MANAGER_LOCK: &str = ".neon-manager";
const MAX_SNAPSHOTS: usize = 3;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnershipReceipt {
    pub schema_version: u32,
    pub config_files: Vec<String>,
    pub runtime_files: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct JournalEntry {
    dst: PathBuf,
    backup: PathBuf,
    had_existing: bool,
    installed_new: bool,
    #[serde(default)]
    installed_digest: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct TransactionJournal {
    id: String,
    phase: String,
    entries: Vec<JournalEntry>,
    scratch_dirs: Vec<PathBuf>,
}

pub fn manager_filename() -> &'static str {
    if cfg!(windows) { "neon.exe" } else { "neon" }
}

fn path_manager() -> Option<(PathBuf, PathBuf)> {
    #[cfg(unix)]
    {
        let home = crate::platform::env_absolute_path("HOME")?;
        let manager = home.join(".local/bin/neon");
        Some((home, manager))
    }
    #[cfg(not(unix))]
    {
        None
    }
}

fn manager_destination(root: &Path) -> PathBuf {
    managed_path_manager(root).unwrap_or_else(|| root.join(manager_filename()))
}

// A valid marker can identify the managed PATH location even when its bytes
// need repairing. Uninstall still requires the stronger hash ownership proof.
pub(crate) fn managed_path_manager(root: &Path) -> Option<PathBuf> {
    let (home, _) = path_manager()?;
    let status = path_manager_status(root, true)?;
    if validate_destination_ancestors(&home, &status.manager).is_err()
        || regular_file_metadata(&status.manager).is_err()
    {
        return None;
    }
    if status.owned
        || matches!(read_path_manager_marker(&status.marker),
        PathManagerMarker::Recorded(recorded_root, _) if same_install_root(&recorded_root, root))
    {
        return Some(status.manager);
    }
    None
}

#[derive(Debug, PartialEq, Eq)]
pub struct PathManagerStatus {
    pub manager: PathBuf,
    pub marker: PathBuf,
    pub present: bool,
    pub owned: bool,
}

enum PathManagerMarker {
    Absent,
    Recorded(PathBuf, String),
    Invalid,
}

fn read_path_manager_marker(marker: &Path) -> PathManagerMarker {
    let meta = match fs::symlink_metadata(marker) {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return PathManagerMarker::Absent,
        Err(_) => return PathManagerMarker::Invalid,
    };
    if meta.is_symlink() || !meta.is_file() || meta.len() > 8192 {
        return PathManagerMarker::Invalid;
    }
    let Ok(content) = read_regular_text(marker, 8192) else {
        return PathManagerMarker::Invalid;
    };
    let mut schema = None;
    let mut install_root = None;
    let mut manager_sha256 = None;
    for line in content.lines() {
        if let Some(value) = line.strip_prefix("schema=") {
            if schema.replace(value).is_some() {
                return PathManagerMarker::Invalid;
            }
        } else if let Some(value) = line.strip_prefix("install_root=") {
            if value.chars().any(char::is_control)
                || install_root.replace(PathBuf::from(value)).is_some()
            {
                return PathManagerMarker::Invalid;
            }
        } else if let Some(value) = line.strip_prefix("manager_sha256=") {
            if manager_sha256.replace(value.to_string()).is_some() {
                return PathManagerMarker::Invalid;
            }
        } else if !line.is_empty() {
            return PathManagerMarker::Invalid;
        }
    }
    match (schema, install_root, manager_sha256) {
        (Some("1"), Some(root), Some(digest))
            if root.is_absolute()
                && digest.len() == 64
                && digest.bytes().all(|b| b.is_ascii_hexdigit()) =>
        {
            PathManagerMarker::Recorded(root, digest.to_ascii_lowercase())
        }
        _ => PathManagerMarker::Invalid,
    }
}

fn same_install_root(a: &Path, b: &Path) -> bool {
    let canonical = |path: &Path| path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    canonical(a) == canonical(b)
}

pub fn path_manager_status(root: &Path, receipt_present: bool) -> Option<PathManagerStatus> {
    let (home, manager) = path_manager()?;
    let marker = manager.parent().map_or_else(
        || PathBuf::from(PATH_MANAGER_MARKER),
        |parent| parent.join(PATH_MANAGER_MARKER),
    );
    let present = fs::symlink_metadata(&manager).is_ok();
    let recorded = read_path_manager_marker(&marker);
    let owned = match &recorded {
        PathManagerMarker::Recorded(recorded_root, digest) => {
            same_install_root(recorded_root, root)
                && validate_destination_ancestors(&home, &manager).is_ok()
                && (!present
                    || (fs::symlink_metadata(&manager)
                        .is_ok_and(|meta| !meta.is_symlink() && meta.is_file())
                        && crate::provision::digest(&manager)
                            .is_ok_and(|actual| &actual == digest)))
        }
        PathManagerMarker::Invalid => false,
        PathManagerMarker::Absent => {
            present
                && validate_destination_ancestors(&home, &manager).is_ok()
                && fs::symlink_metadata(&manager)
                    .is_ok_and(|meta| !meta.is_symlink() && meta.is_file())
                && (matches!(
                    (std::env::current_exe(), manager.canonicalize()),
                    (Ok(current), Ok(expected)) if current == expected
                ) || (receipt_present
                    && fs::symlink_metadata(root.join(manager_filename()))
                        .is_ok_and(|meta| !meta.is_symlink() && meta.is_file())
                    && matches!(
                        (
                            crate::provision::digest(&manager),
                            crate::provision::digest(&root.join(manager_filename())),
                        ),
                        (Ok(actual), Ok(installed)) if actual == installed
                    )))
        }
    };
    Some(PathManagerStatus {
        manager,
        marker,
        present,
        owned,
    })
}

fn marker_content(root: &Path, digest: &str) -> Result<String, String> {
    let root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let text = root.to_str().ok_or("PATH manager location must be UTF-8")?;
    if text.chars().any(char::is_control) {
        return Err("PATH manager location contains a control character".into());
    }
    Ok(format!(
        "schema=1\ninstall_root={text}\nmanager_sha256={digest}\n"
    ))
}

fn write_path_manager_marker(root: &Path, digest: &str) -> Result<(), String> {
    let (home, manager) = path_manager().ok_or("No home directory for PATH manager")?;
    validate_destination_ancestors(&home, &manager)?;
    if regular_file_metadata(&manager)
        .map_err(|e| e.to_string())?
        .is_none()
    {
        return Err("Missing PATH manager".into());
    }
    write_atomic_in(
        &home,
        &manager.with_file_name(PATH_MANAGER_MARKER),
        marker_content(root, digest)?.as_bytes(),
    )
}

pub(crate) fn running_path_manager_root(exe: &Path) -> Result<Option<PathBuf>, String> {
    let Some((home, manager)) = path_manager() else {
        return Ok(None);
    };
    if manager.canonicalize().ok().as_deref() != Some(exe) {
        return Ok(None);
    }
    let marker = manager
        .parent()
        .ok_or("Missing PATH manager directory")?
        .join(PATH_MANAGER_MARKER);
    match read_path_manager_marker(&marker) {
        PathManagerMarker::Absent if shared_manager_pending(&manager)? => {
            Err("Incomplete shared PATH manager transaction; recover using --dir".into())
        }
        PathManagerMarker::Absent => Ok(None),
        PathManagerMarker::Recorded(root, hash)
            if validate_destination_ancestors(&home, &manager).is_ok()
                && crate::provision::digest(&manager).is_ok_and(|actual| actual == hash) =>
        {
            Ok(Some(root))
        }
        _ => Err(
            "PATH manager ownership could not be verified; pass --dir to identify the installation"
                .into(),
        ),
    }
}

pub fn record_path_manager_ownership(root: &Path) {
    let Ok(Some(_lock)) = lock_shared_path_manager(false) else {
        return;
    };
    let Some(status) = path_manager_status(root, false) else {
        return;
    };
    if !status.present || !status.owned || shared_manager_pending(&status.manager) != Ok(false) {
        return;
    }
    // Adopt a genuinely unmarked legacy PATH manager, but never bless modified
    // bytes or rewrite the marker outside a normal release transaction.
    if matches!(
        read_path_manager_marker(&status.marker),
        PathManagerMarker::Absent
    ) && let Ok(digest) = crate::provision::digest(&status.manager)
        && let Err(e) = write_path_manager_marker(root, &digest)
    {
        crate::ui::phase_warn("PATH", &e);
    }
}

pub fn has_transaction_journal(root: &Path) -> bool {
    !matches!(fs::symlink_metadata(root.join(JOURNAL_FILE)), Err(e) if e.kind() == io::ErrorKind::NotFound)
}

fn destination_root<'a>(
    root: &'a Path,
    target: &Path,
    home: &'a Option<(PathBuf, PathBuf)>,
) -> &'a Path {
    match home {
        Some((base, manager))
            if target == manager || target == manager.with_file_name(PATH_MANAGER_MARKER) =>
        {
            base
        }
        _ => root,
    }
}

pub fn ownership_path(config_dir: &Path) -> PathBuf {
    config_dir.join(OWNERSHIP_FILE)
}

pub fn load_ownership(config_dir: &Path) -> Result<Option<OwnershipReceipt>, String> {
    let path = ownership_path(config_dir);
    let meta = match fs::symlink_metadata(&path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("read {}: {e}", path.display())),
    };
    if meta.is_symlink() || !meta.is_file() || meta.len() > 1_048_576 {
        return Err(format!(
            "ownership receipt {} is not a regular file within the size limit; refusing to guess which files Neon owns",
            path.display()
        ));
    }
    let raw =
        read_regular_text(&path, 1_048_576).map_err(|e| format!("read {}: {e}", path.display()))?;
    let receipt: OwnershipReceipt = serde_json::from_str(&raw).map_err(|e| {
        format!(
            "ownership receipt {} is corrupt ({e}); refusing to guess which files Neon owns",
            path.display()
        )
    })?;
    if receipt.schema_version != 1 {
        return Err(format!(
            "ownership receipt {} has unsupported schema {}; refusing to guess which files Neon owns",
            path.display(),
            receipt.schema_version
        ));
    }
    let mut seen = BTreeSet::new();
    let duplicate = receipt
        .config_files
        .iter()
        .chain(&receipt.runtime_files)
        .any(|rel| !seen.insert(rel.to_ascii_lowercase()));
    if duplicate
        || receipt.config_files.len() + receipt.runtime_files.len() > 4096
        || receipt.config_files.iter().any(|rel| {
            !is_safe_relative_path(rel)
                || !(TOP_LEVEL_FILES.contains(&rel.as_str())
                    || rel.split_once('/').is_some_and(|(top, rest)| {
                        SHARED_SUBDIRS.contains(&top) && !rest.is_empty()
                    }))
        })
        || receipt
            .runtime_files
            .iter()
            .any(|rel| !TOOLS.contains(&rel.as_str()))
    {
        return Err(format!(
            "Ownership receipt {} contains invalid managed paths; no files were changed",
            path.display()
        ));
    }
    Ok(Some(receipt))
}

pub fn require_install_ownership(config: &Path) -> Result<Option<OwnershipReceipt>, String> {
    let receipt = load_ownership(config)?;
    if receipt.is_none()
        && regular_file_metadata(&config.join("installed-versions.json"))
            .map_err(|e| e.to_string())?
            .is_some()
    {
        return Err("Ownership receipt is missing. Run neon recover ownership to review a conservative reconstruction; no files were changed.".into());
    }
    Ok(receipt)
}

#[derive(Debug, PartialEq, Eq)]
pub struct OwnershipRecovery {
    receipt: OwnershipReceipt,
    versions_digest: String,
    pub unverified: Vec<String>,
}

impl OwnershipRecovery {
    pub fn count(&self) -> usize {
        self.receipt.config_files.len() + self.receipt.runtime_files.len()
    }
}

pub fn inspect_ownership_recovery(
    paths: &crate::platform::InstallPaths,
) -> Result<OwnershipRecovery, String> {
    let config = &paths.config_dir;
    if load_ownership(config)?.is_some() {
        return Err("Ownership receipt already exists; nothing to reconstruct.".into());
    }
    let versions_path = config.join("installed-versions.json");
    let versions_digest = crate::provision::digest(&versions_path)?;
    let versions = crate::provision::Versions::read_receipt(paths)?
        .ok_or("Installed versions receipt is missing; no ownership can be reconstructed.")?;
    let mut receipt = OwnershipReceipt {
        schema_version: 1,
        config_files: vec!["installed-versions.json".into()],
        runtime_files: Vec::new(),
    };
    let mut unverified = Vec::new();
    for rel in known_managed_files(config) {
        if rel == "installed-versions.json" {
            continue;
        }
        let path = config.join(&rel);
        validate_destination_ancestors(&paths.root_dir, &path)?;
        let verified = versions.recorded_digest(&rel).is_some_and(|expected| {
            crate::provision::digest(&path)
                .is_ok_and(|actual| actual.eq_ignore_ascii_case(expected))
        }) || ((matches!(rel.as_str(), "mpv.conf" | "input.conf")
            || KNOWN_SCRIPT_OPTS
                .iter()
                .any(|name| rel == format!("script-opts/{name}")))
            && crate::launch::verified_generated_file(&path));
        if verified {
            receipt.config_files.push(rel);
        } else {
            unverified.push(rel);
        }
    }
    for name in TOOLS {
        let path = paths.root_dir.join(name);
        if regular_file_metadata(&path)
            .map_err(|e| e.to_string())?
            .is_none()
        {
            continue;
        }
        if versions.recorded_digest(name).is_some_and(|expected| {
            crate::provision::digest(&path)
                .is_ok_and(|actual| actual.eq_ignore_ascii_case(expected))
        }) {
            receipt.runtime_files.push((*name).into());
        } else {
            unverified.push((*name).into());
        }
    }
    receipt.config_files.sort();
    receipt.runtime_files.sort();
    unverified.sort();
    if crate::provision::digest(&versions_path)? != versions_digest {
        return Err("Installed versions changed while reviewing ownership; retry.".into());
    }
    Ok(OwnershipRecovery {
        receipt,
        versions_digest,
        unverified,
    })
}

pub fn restore_reviewed_ownership(
    paths: &crate::platform::InstallPaths,
    expected: &OwnershipRecovery,
) -> Result<(), String> {
    if inspect_ownership_recovery(paths)? != *expected {
        return Err("Ownership evidence changed during review; retry.".into());
    }
    let dest = ownership_path(&paths.config_dir);
    let stage = staging(&paths.root_dir)?;
    let _cleanup = crate::Cleanup(stage.clone());
    let source = stage.join(OWNERSHIP_FILE);
    let bytes = serde_json::to_vec_pretty(&expected.receipt).map_err(|e| e.to_string())?;
    write_atomic(&source, &bytes)?;
    rename_vacant(&source, &dest).map_err(|e| format!("Restore ownership receipt: {e}"))?;
    sync_dir(&paths.config_dir);
    Ok(())
}

pub fn known_managed_files(config_dir: &Path) -> Vec<String> {
    let mut known: BTreeSet<String> = TOP_LEVEL_FILES
        .iter()
        .map(std::string::ToString::to_string)
        .collect();
    for name in KNOWN_SCRIPT_OPTS {
        known.insert(format!("script-opts/{name}"));
    }
    for name in ["neon.dll", "libneon.so", "libneon.dylib"] {
        known.insert(format!("scripts/{name}"));
    }
    for &(_, adapter, _) in crate::provision::SCRIPT_ADAPTERS {
        known.insert(adapter.into());
    }
    if let Ok(manifest) =
        neon_core::manifest::Manifest::from_json_str(crate::provision::EMBEDDED_MANIFEST)
    {
        known.extend(manifest.assets.iter().map(|a| a.dest.clone()));
    }
    known.extend(essential_bundle_files(
        crate::platform::InstallPaths::resolve(Some(config_dir)).plugin_filename,
    ));
    known
        .into_iter()
        .filter(|rel| config_dir.join(rel).is_file())
        .collect()
}

pub fn has_install_marker(root_dir: &Path, config_dir: &Path) -> bool {
    if ownership_path(config_dir).is_file() {
        return true;
    }
    if config_dir.join("installed-versions.json").is_file()
        && (config_dir.join("mpv.conf").is_file() || config_dir.join("neon.toml").is_file())
    {
        return true;
    }
    let _ = root_dir;
    false
}

pub fn sync_dir(dir: &Path) {
    #[cfg(unix)]
    {
        if let Ok(handle) = fs::File::open(dir) {
            let _ = handle.sync_all();
        }
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
    }
}

pub fn write_atomic(path: &Path, data: &[u8]) -> Result<(), String> {
    let root = path
        .parent()
        .ok_or_else(|| format!("Missing parent directory for {}", path.display()))?;
    write_atomic_in(root, path, data)
}

fn unlinked_directory(path: &Path) -> Result<(), String> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            #[cfg(windows)]
            let redirected = {
                use std::os::windows::fs::MetadataExt;
                meta.file_attributes() & 0x400 != 0
            };
            #[cfg(not(windows))]
            let redirected = meta.is_symlink();
            if redirected || !meta.is_dir() {
                return Err(format!(
                    "Refusing redirected or blocked directory: {}",
                    path.display()
                ));
            }
            Ok(())
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("Inspect {}: {e}", path.display())),
    }
}

pub fn write_atomic_in(root: &Path, path: &Path, data: &[u8]) -> Result<(), String> {
    let parent = path
        .parent()
        .ok_or_else(|| format!("Missing parent directory for {}", path.display()))?;
    unlinked_directory(root)?;
    validate_destination_ancestors(root, path)?;
    let original = regular_file_metadata(path).map_err(|e| e.to_string())?;
    fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
    unlinked_directory(root)?;
    validate_destination_ancestors(root, path)?;

    let canonical_parent = parent.canonicalize().map_err(|e| e.to_string())?;
    #[cfg(unix)]
    let directory = {
        use std::os::unix::fs::OpenOptionsExt;
        fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY)
            .open(parent)
            .map_err(|e| e.to_string())?
    };
    #[cfg(windows)]
    let directory = crate::windows_directory::DirectoryIdentity::capture(parent)
        .map_err(|e| format!("Cannot identify write directory: {e}"))?;
    let check_parent = || -> Result<(), String> {
        unlinked_directory(root)?;
        validate_destination_ancestors(root, path)?;
        if parent.canonicalize().as_ref().ok() != Some(&canonical_parent) {
            return Err("Write directory changed; retry.".into());
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let before = directory.metadata().map_err(|e| e.to_string())?;
            let current = fs::symlink_metadata(parent).map_err(|e| e.to_string())?;
            if current.is_symlink()
                || (before.dev(), before.ino()) != (current.dev(), current.ino())
            {
                return Err("Write directory changed; retry.".into());
            }
        }
        #[cfg(windows)]
        if crate::windows_directory::DirectoryIdentity::capture(parent)
            .as_ref()
            .ok()
            != Some(&directory)
        {
            return Err("Write directory changed; retry.".into());
        }
        Ok(())
    };

    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("neon-file");
    let temp = parent.join(format!(
        ".{name}.neon-tmp-{}-{}",
        stamp(),
        std::process::id()
    ));
    check_parent()?;
    let mut file = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&temp)
        .map_err(|e| format!("create temp {}: {e}", temp.display()))?;
    let result = (|| -> Result<(), String> {
        use std::io::Write;
        file.write_all(data)
            .map_err(|e| format!("write {}: {e}", temp.display()))?;
        #[cfg(unix)]
        if let Some(meta) = &original {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(fs::Permissions::from_mode(
                meta.permissions().mode() & 0o7777,
            ))
            .map_err(|e| format!("chmod {}: {e}", temp.display()))?;
        }
        file.sync_all()
            .map_err(|e| format!("fsync {}: {e}", temp.display()))?;
        drop(file);
        check_parent()?;
        let current = regular_file_metadata(path).map_err(|e| e.to_string())?;
        if current.is_some() != original.is_some() {
            return Err("Write destination appeared or disappeared; retry.".into());
        }
        #[cfg(unix)]
        if let (Some(before), Some(after)) = (&original, &current) {
            use std::os::unix::fs::MetadataExt;
            if (before.dev(), before.ino()) != (after.dev(), after.ino()) {
                return Err("Write destination was replaced; retry.".into());
            }
        }
        fs::rename(&temp, path)
            .map_err(|e| format!("rename {} -> {}: {e}", temp.display(), path.display()))?;
        sync_dir(parent);
        Ok(())
    })();
    if result.is_err() && check_parent().is_ok() {
        let _ = fs::remove_file(&temp);
    }
    result
}

pub struct ManagerLock(fs::File);

impl Drop for ManagerLock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

#[cfg(windows)]
impl ManagerLock {
    fn clear_cleanup_token(&self) -> Result<(), String> {
        use std::io::{Read, Seek, SeekFrom};

        let mut file = &self.0;
        file.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
        let mut bytes = Vec::new();
        file.take(129)
            .read_to_end(&mut bytes)
            .map_err(|e| format!("Read manager lock: {e}"))?;
        if bytes.len() > 128
            || !std::str::from_utf8(&bytes).ok().is_some_and(|text| {
                text.strip_prefix("cleanup:").is_some_and(|token| {
                    token.split_once('-').is_some_and(|(stamp, pid)| {
                        stamp.parse::<u128>().is_ok() && pid.parse::<u32>().is_ok()
                    })
                })
            })
        {
            return Ok(());
        }
        self.0
            .set_len(0)
            .and_then(|()| self.0.sync_all())
            .map_err(|e| format!("Clear pending manager cleanup: {e}"))
    }

    pub(crate) fn prepare_cleanup_token(&self) -> Result<String, String> {
        use std::io::{Seek, SeekFrom, Write};

        let token = format!("cleanup:{}-{}", stamp(), std::process::id());
        let mut file = &self.0;
        if file.metadata().map_err(|e| e.to_string())?.len() != 0 {
            return Err("Unexpected manager lock contents; self-cleanup was not scheduled".into());
        }
        file.seek(SeekFrom::Start(0))
            .and_then(|_| file.write_all(token.as_bytes()))
            .and_then(|()| file.sync_all())
            .map_err(|e| format!("Prepare pending manager cleanup: {e}"))?;
        Ok(token)
    }
}

pub fn lock(root: &Path) -> Result<ManagerLock, String> {
    fs::create_dir_all(root).map_err(|e| format!("mkdir {}: {e}", root.display()))?;
    let guard = lock_file(&root.join(ROOT_MANAGER_LOCK))?;
    #[cfg(windows)]
    guard.clear_cleanup_token()?;
    Ok(guard)
}

pub(crate) fn lock_file(path: &Path) -> Result<ManagerLock, String> {
    regular_file_metadata(path).map_err(|e| e.to_string())?;
    let mut options = fs::OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x00200000);
        if path
            .file_name()
            .is_some_and(|name| name == ROOT_MANAGER_LOCK)
        {
            options.share_mode(0x1 | 0x2);
        }
    }
    let file = options
        .open(path)
        .map_err(|e| format!("open {}: {e}", path.display()))?;
    let meta = file.metadata().map_err(|e| e.to_string())?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return Err("Refusing redirected manager lock".into());
        }
    }
    if !meta.is_file() {
        return Err("Refusing non-file manager lock".into());
    }
    file.try_lock()
        .map_err(|e| format!("Another Neon command may be running: {e}"))?;
    Ok(ManagerLock(file))
}

pub fn lock_shared_path_manager(create: bool) -> Result<Option<ManagerLock>, String> {
    let Some((home, manager)) = path_manager() else {
        return Ok(None);
    };
    let directory = manager.parent().ok_or("Missing PATH manager directory")?;
    let lock = directory.join(PATH_MANAGER_LOCK);
    validate_destination_ancestors(&home, &lock)?;
    if !directory.exists() && !create {
        return Ok(None);
    }
    fs::create_dir_all(directory).map_err(|e| format!("create PATH manager directory: {e}"))?;
    lock_file(&lock).map(Some)
}

fn shared_manager_pending(manager: &Path) -> Result<bool, String> {
    let directory = manager.parent().ok_or("Missing PATH manager directory")?;
    for entry in fs::read_dir(directory).map_err(|e| format!("read PATH manager directory: {e}"))? {
        let path = entry.map_err(|e| e.to_string())?.path();
        if path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|name| name.starts_with(".neon-swap-") && is_orphan_name(name))
            && !path.join(".removable").is_file()
        {
            return Ok(true);
        }
    }
    Ok(false)
}

fn requested_path_manager(root: &Path, publish: bool) -> Option<PathBuf> {
    if let Some(existing) = managed_path_manager(root) {
        return Some(existing);
    }
    if !publish {
        return None;
    }
    let (home, manager) = path_manager()?;
    let marker = manager.with_file_name(PATH_MANAGER_MARKER);
    (validate_destination_ancestors(&home, &manager).is_ok()
        && matches!(regular_file_metadata(&manager), Ok(None))
        && matches!(read_path_manager_marker(&marker), PathManagerMarker::Absent))
    .then_some(manager)
}

pub(crate) fn regular_file_metadata(path: &Path) -> io::Result<Option<fs::Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            #[cfg(windows)]
            let redirected = {
                use std::os::windows::fs::MetadataExt;
                meta.file_attributes() & 0x400 != 0
            };
            #[cfg(not(windows))]
            let redirected = meta.is_symlink();
            if redirected || !meta.is_file() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("Expected a regular unlinked file: {}", path.display()),
                ));
            }
            Ok(Some(meta))
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

pub(crate) fn open_regular_read(path: &Path) -> io::Result<fs::File> {
    if regular_file_metadata(path)?.is_none() {
        return Err(io::ErrorKind::NotFound.into());
    }
    let mut opts = fs::OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        opts.custom_flags(0x00200000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    let file = opts.open(path)?;
    let meta = file.metadata()?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return Err(io::ErrorKind::InvalidInput.into());
        }
    }
    if !meta.is_file() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(file)
}

pub(crate) fn read_regular_text(path: &Path, limit: u64) -> io::Result<String> {
    use std::io::Read;
    let file = open_regular_read(path)?;
    if file.metadata()?.len() > limit {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "File exceeds size limit",
        ));
    }
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "File exceeds size limit",
        ));
    }
    String::from_utf8(bytes).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

// The destination is intentionally absent during a swap. Ordinary rename
// replaces a file that another process creates in this interval on Unix.
#[cfg(target_os = "linux")]
fn rename_vacant(src: &Path, dst: &Path) -> io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let src = std::ffi::CString::new(src.as_os_str().as_bytes())?;
    let dst = std::ffi::CString::new(dst.as_os_str().as_bytes())?;
    // SAFETY: both C strings are valid for the syscall and are not retained.
    let rc = unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            libc::AT_FDCWD,
            src.as_ptr(),
            libc::AT_FDCWD,
            dst.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(target_os = "macos")]
fn rename_vacant(src: &Path, dst: &Path) -> io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let src = std::ffi::CString::new(src.as_os_str().as_bytes())?;
    let dst = std::ffi::CString::new(dst.as_os_str().as_bytes())?;
    // SAFETY: both paths are valid C strings for the duration of this call.
    let rc = unsafe { libc::renamex_np(src.as_ptr(), dst.as_ptr(), libc::RENAME_EXCL) };
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(windows)]
fn rename_vacant(src: &Path, dst: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn MoveFileExW(src: *const u16, dst: *const u16, flags: u32) -> i32;
    }
    let src: Vec<u16> = src
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let dst: Vec<u16> = dst
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: both paths are NUL-terminated and no replacement flag is passed.
    let rc = unsafe { MoveFileExW(src.as_ptr(), dst.as_ptr(), 0) };
    if rc != 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn rename_vacant(_src: &Path, _dst: &Path) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "No non-replacing rename for this platform",
    ))
}

fn valid_config_destination(config: &Path, path: &Path) -> bool {
    let Ok(relative) = path.strip_prefix(config) else {
        return false;
    };
    let Some(first) = relative.components().next() else {
        return false;
    };
    if !relative
        .components()
        .all(|part| matches!(part, std::path::Component::Normal(_)))
    {
        return false;
    }
    let Some(first) = first.as_os_str().to_str() else {
        return false;
    };
    if relative.components().count() == 1 {
        TOP_LEVEL_FILES.contains(&first)
            || [
                OWNERSHIP_FILE,
                "neon.toml",
                "neon.previous.toml",
                "neon.pre-migration.toml",
                neon_core::workload::CALIBRATION_MATRIX,
                neon_core::workload::BATTERY_MATRIX,
            ]
            .contains(&first)
    } else {
        SHARED_SUBDIRS.contains(&first)
    }
}

fn validate_journal(
    root: &Path,
    config: &Path,
    journal: &TransactionJournal,
) -> Result<(), String> {
    let invalid = || {
        "Invalid transaction journal; no files were changed. Keep the journal and backups for recovery".to_string()
    };
    if !matches!(
        journal.phase.as_str(),
        "applying" | "committed" | "recovered"
    ) || journal.id.is_empty()
        || journal.id.len() > 64
        || !journal
            .id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        || journal.entries.len() > 4096
        || journal.entries.len() != journal.scratch_dirs.len()
    {
        return Err(invalid());
    }
    let home_manager = path_manager();
    let mut destinations = BTreeSet::new();
    for (index, (entry, scratch)) in journal
        .entries
        .iter()
        .zip(&journal.scratch_dirs)
        .enumerate()
    {
        let dst = &entry.dst;
        if !destinations.insert(dst.clone()) {
            return Err(invalid());
        }
        let is_root_file = dst.parent() == Some(root)
            && dst
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|name| TOOLS.contains(&name) || name == manager_filename());
        let scope = destination_root(root, dst, &home_manager);
        let is_path_manager = home_manager
            .as_ref()
            .is_some_and(|(_, manager)| dst == manager);
        let is_path_marker = home_manager
            .as_ref()
            .is_some_and(|(_, manager)| dst == &manager.with_file_name(PATH_MANAGER_MARKER));
        let is_user_scaffold = dst == &config.join("user.conf")
            && !entry.had_existing
            && entry.installed_new
            && entry.installed_digest.as_deref()
                == Some(crate::settings::content_sha256("").as_str())
            && regular_file_metadata(&entry.backup)
                .map_err(|_| invalid())?
                .is_none();
        if !is_root_file
            && !is_path_manager
            && !is_path_marker
            && !is_user_scaffold
            && !valid_config_destination(config, dst)
        {
            return Err(invalid());
        }
        let expected = dst
            .parent()
            .ok_or_else(invalid)?
            .join(format!(".neon-swap-{}-{index}", journal.id));
        if scratch != &expected || entry.backup != scratch.join("old") {
            return Err(invalid());
        }
        if is_path_manager || is_path_marker {
            let (_, manager) = home_manager.as_ref().ok_or_else(invalid)?;
            let marker = manager.with_file_name(PATH_MANAGER_MARKER);
            if matches!(read_path_manager_marker(&marker), PathManagerMarker::Recorded(other, _) if !same_install_root(root, &other))
            {
                return Err(
                    "PATH manager belongs to another installation; keep recovery backups".into(),
                );
            }
            if is_path_marker {
                let paired = journal
                    .entries
                    .iter()
                    .find(|e| e.dst == *manager && e.installed_new)
                    .and_then(|e| e.installed_digest.as_deref())
                    .ok_or_else(invalid)?;
                if !entry.installed_new || entry.installed_digest.is_none() {
                    return Err(invalid());
                }
                for candidate in [scratch.join("new"), scratch.join("discarded"), dst.clone()] {
                    if crate::provision::digest(&candidate).ok().as_deref()
                        == entry.installed_digest.as_deref()
                        && !matches!(read_path_manager_marker(&candidate), PathManagerMarker::Recorded(owner, sha) if same_install_root(root, &owner) && sha == paired)
                    {
                        return Err(invalid());
                    }
                }
                if matches!(read_path_manager_marker(&entry.backup), PathManagerMarker::Recorded(other, _) if !same_install_root(root, &other))
                {
                    return Err(invalid());
                }
            }
        }
        validate_destination_ancestors(scope, dst)?;
        validate_destination_ancestors(scope, &entry.backup)?;
        let new_path = scratch.join("new");
        let discarded = scratch.join("discarded");
        for file in [dst, &entry.backup, &new_path, &discarded] {
            regular_file_metadata(file).map_err(|_| invalid())?;
        }
        if entry.installed_digest.as_ref().is_some_and(|hash| {
            !entry.installed_new || hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit())
        }) {
            return Err(invalid());
        }
        let dst_exists = fs::symlink_metadata(dst).is_ok();
        let backup_exists = fs::symlink_metadata(&entry.backup).is_ok();
        let new_exists = fs::symlink_metadata(&new_path).is_ok();
        let legacy_displaced = dst.with_file_name(format!(
            ".neon-recovered-{}-{index}-{}",
            journal.id,
            dst.file_name().unwrap_or_default().to_string_lossy()
        ));
        let discarded_exists = fs::symlink_metadata(&discarded).is_ok()
            || (entry.installed_digest.is_none()
                && regular_file_metadata(&legacy_displaced)
                    .map_err(|_| invalid())?
                    .is_some());
        let inconsistent = match journal.phase.as_str() {
            "committed" => {
                (entry.installed_new && !dst_exists)
                    || (!entry.installed_new && entry.had_existing && dst_exists && backup_exists)
            }
            "recovered" => backup_exists && !dst_exists,
            _ => {
                entry.had_existing
                    && !backup_exists
                    && !discarded_exists
                    && if entry.installed_new {
                        !new_exists
                    } else {
                        !dst_exists
                    }
            }
        };
        if inconsistent {
            return Err(invalid());
        }
        if journal.phase == "applying" && dst_exists {
            let conflicts = (backup_exists && (new_exists || !entry.installed_new))
                || ((backup_exists || (!entry.had_existing && entry.installed_new))
                    && !new_exists
                    && entry.installed_digest.as_ref().is_some_and(|expected| {
                        crate::provision::digest(dst).as_ref() != Ok(expected)
                    }));
            if conflicts {
                return Err(format!(
                    "A file changed during the transaction: {}. Current file, journal and recovery backup were preserved; resolve the conflict before retrying.",
                    dst.display()
                ));
            }
        }
    }
    Ok(())
}

#[derive(PartialEq, Eq)]
pub struct JournalQuarantine {
    digest: String,
    pub destination: PathBuf,
}

pub fn inspect_journal_quarantine(
    paths: &crate::platform::InstallPaths,
) -> Result<JournalQuarantine, String> {
    use sha2::{Digest, Sha256};
    use std::io::Read;

    let journal = paths.root_dir.join(JOURNAL_FILE);
    let file =
        open_regular_read(&journal).map_err(|e| format!("Cannot read transaction journal: {e}"))?;
    let mut bytes = Vec::new();
    file.take(4_194_305)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() > 4_194_304 {
        return Err("Transaction journal exceeds the review limit. Move it to a backup location manually; do not delete it.".into());
    }
    if serde_json::from_slice::<TransactionJournal>(&bytes)
        .is_ok_and(|data| validate_journal(&paths.root_dir, &paths.config_dir, &data).is_ok())
    {
        return Err(
            "The journal is structurally recoverable. Run neon update to recover it normally."
                .into(),
        );
    }
    let digest = hex::encode(Sha256::digest(&bytes));
    let destination = paths
        .root_dir
        .join(format!(".neon-tx.quarantined-{digest}.json"));
    if regular_file_metadata(&destination)
        .map_err(|e| e.to_string())?
        .is_some()
    {
        return Err(format!(
            "Quarantine destination already exists at {}. Existing journal was not changed.",
            destination.display()
        ));
    }
    Ok(JournalQuarantine {
        digest,
        destination,
    })
}

pub fn quarantine_reviewed_journal(
    paths: &crate::platform::InstallPaths,
    expected: &JournalQuarantine,
) -> Result<(), String> {
    if inspect_journal_quarantine(paths)? != *expected {
        return Err("Transaction journal changed during review; retry.".into());
    }
    rename_vacant(&paths.root_dir.join(JOURNAL_FILE), &expected.destination)
        .map_err(|e| format!("Cannot quarantine transaction journal: {e}"))?;
    sync_dir(&paths.root_dir);
    Ok(())
}

pub fn recover_interrupted_transaction(root_dir: &Path) -> Result<bool, String> {
    let config = crate::platform::InstallPaths::resolve(Some(root_dir)).config_dir;
    let journal_path = root_dir.join(JOURNAL_FILE);
    let meta = match fs::symlink_metadata(&journal_path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(format!("read journal {}: {e}", journal_path.display())),
    };
    if meta.is_symlink() || !meta.is_file() || meta.len() > 4_194_304 {
        return Err(format!(
            "Invalid transaction journal {}; no files were changed. Run neon recover journal to review quarantine.",
            journal_path.display()
        ));
    }
    let raw = read_regular_text(&journal_path, 4_194_304)
        .map_err(|e| format!("read journal {}: {e}", journal_path.display()))?;
    let journal: TransactionJournal = serde_json::from_str(&raw).map_err(|e| {
        format!(
            "parse journal {}: {e}. Run neon recover journal to review quarantine.",
            journal_path.display()
        )
    })?;
    validate_destination_ancestors(root_dir, &ownership_path(&config))?;
    let _player_guard = lock_closed_player(&config, "recovering an interrupted update")?;
    let has_shared = path_manager().is_some_and(|(_, manager)| {
        journal.entries.iter().any(|entry| {
            entry.dst == manager || entry.dst == manager.with_file_name(PATH_MANAGER_MARKER)
        })
    });
    let _shared_lock = if has_shared {
        lock_shared_path_manager(false)?
    } else {
        None
    };
    recover_journal(root_dir, &config, journal).map_err(|e| {
        format!(
            "{e}. If normal recovery cannot proceed, run neon recover journal to review quarantine."
        )
    })
}

fn recover_journal(
    root_dir: &Path,
    config: &Path,
    mut journal: TransactionJournal,
) -> Result<bool, String> {
    let journal_path = root_dir.join(JOURNAL_FILE);
    validate_journal(root_dir, config, &journal)?;
    if journal.phase == "applying" {
        let mut failures = Vec::new();
        for (index, (entry, scratch)) in journal
            .entries
            .iter()
            .zip(&journal.scratch_dirs)
            .enumerate()
            .rev()
        {
            let discarded = scratch.join("discarded");
            // Older journals don't know the installed digest. Preserve a displaced
            // file outside transaction scratch rather than assuming it's our bytes.
            let displaced = if entry.installed_digest.is_none() {
                entry.dst.with_file_name(format!(
                    ".neon-recovered-{}-{index}-{}",
                    journal.id,
                    entry.dst.file_name().unwrap_or_default().to_string_lossy()
                ))
            } else {
                discarded.clone()
            };
            if fs::symlink_metadata(&entry.backup).is_ok() {
                if fs::symlink_metadata(&entry.dst).is_ok() {
                    if fs::symlink_metadata(&displaced).is_ok() {
                        failures.push(format!(
                            "both {} and {} exist",
                            entry.dst.display(),
                            displaced.display()
                        ));
                        continue;
                    }
                    if let Err(e) = rename_vacant(&entry.dst, &displaced) {
                        failures.push(format!("set aside {}: {e}", entry.dst.display()));
                        continue;
                    }
                }
                if let Some(parent) = entry.dst.parent() {
                    let _ = fs::create_dir_all(parent);
                }
                if let Err(e) = rename_vacant(&entry.backup, &entry.dst) {
                    failures.push(format!(
                        "restore {} -> {}: {e}",
                        entry.backup.display(),
                        entry.dst.display()
                    ));
                } else if let Some(parent) = entry.dst.parent() {
                    sync_dir(parent);
                }
            } else if !entry.had_existing
                && entry.installed_new
                && !scratch.join("new").exists()
                && fs::symlink_metadata(&entry.dst).is_ok()
                && fs::symlink_metadata(&discarded).is_err()
                && fs::symlink_metadata(&displaced).is_err()
            {
                if let Err(e) = rename_vacant(&entry.dst, &displaced) {
                    failures.push(format!("cleanup {}: {e}", entry.dst.display()));
                } else if let Some(parent) = entry.dst.parent() {
                    sync_dir(parent);
                }
            }
            sync_dir(scratch);
        }
        if !failures.is_empty() {
            return Err(format!(
                "Interrupted transaction recovery failed: {}",
                failures.join(", ")
            ));
        }
        journal.phase = "recovered".to_string();
        let bytes = serde_json::to_vec_pretty(&journal)
            .map_err(|e| format!("serialize recovered transaction: {e}"))?;
        write_atomic(&journal_path, &bytes)
            .map_err(|e| format!("Could not finish recovery; backups kept: {e}"))?;
    }

    for dir in &journal.scratch_dirs {
        if dir.exists() && fs::remove_dir_all(dir).is_err() {
            let _ = fs::write(dir.join(".removable"), b"");
        }
    }
    fs::remove_file(&journal_path).map_err(|e| {
        format!("Recovery completed, but the transaction journal could not be cleared: {e}")
    })?;
    sync_dir(root_dir);
    Ok(true)
}

pub fn verify_unlocked_for_uninstall(
    root: &Path,
    config: &Path,
) -> Result<Option<ManagerLock>, String> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        let mut targets: Vec<PathBuf> = TOOLS.iter().map(|t| root.join(t)).collect();
        for name in ["neon-state.json", "neon-history.jsonl", "neon.toml"] {
            targets.push(config.join(name));
        }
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
    let _ = root;
    lock_closed_player(config, "uninstalling")
}

pub fn lock_closed_player(config: &Path, action: &str) -> Result<Option<ManagerLock>, String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let directory = fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY)
            .open(config)
            .map_err(|e| format!("Cannot open configuration directory: {e}"))?;
        directory
            .try_lock()
            .map_err(|e| format!("Close all Neon player windows before {action}: {e}"))?;
        Ok(Some(ManagerLock(directory)))
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        let Some(metadata) = fs::symlink_metadata(config)
            .map(Some)
            .or_else(|error| {
                if error.kind() == io::ErrorKind::NotFound {
                    Ok(None)
                } else {
                    Err(error)
                }
            })
            .map_err(|e| format!("Cannot inspect configuration directory: {e}"))?
        else {
            return Ok(None);
        };
        use std::os::windows::fs::MetadataExt;
        if !metadata.is_dir() || metadata.file_attributes() & 0x400 != 0 {
            return Err("Refusing redirected or blocked configuration directory".into());
        }
        let session = crate::windows_session::open(config)
            .map_err(|e| format!("Cannot secure player session: {e}"))?;
        session
            .try_lock()
            .map_err(|e| format!("Close all Neon player windows before {action}: {e}"))?;
        let guard = ManagerLock(session);
        let plugin = config.join("scripts/neon.dll");
        if regular_file_metadata(&plugin)
            .map_err(|e| e.to_string())?
            .is_some()
        {
            fs::OpenOptions::new()
                .write(true)
                .share_mode(0)
                .open(&plugin)
                .map_err(|e| format!("Close all Neon player windows before {action}: {e}"))?;
        }
        Ok(Some(guard))
    }
}

pub(crate) fn stamp() -> u128 {
    static LAST: std::sync::Mutex<u128> = std::sync::Mutex::new(0);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let mut last = LAST
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    *last = now.max(last.saturating_add(1));
    *last
}

fn create_private_dir(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new().mode(0o700).create(path)
    }
    #[cfg(not(unix))]
    fs::create_dir(path)
}

pub fn staging(root: &Path) -> Result<PathBuf, String> {
    let path = root.join(format!(".neon-stage-{}-{}", stamp(), std::process::id()));
    create_private_dir(&path).map_err(|e| format!("mkdir {}: {e}", path.display()))?;
    Ok(path)
}

fn all_digits(value: &str) -> bool {
    !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit())
}

pub(crate) fn is_orphan_name(name: &str) -> bool {
    if let Some(rest) = name.strip_prefix(".neon-stage-") {
        let parts: Vec<&str> = rest.split('-').collect();
        return (parts.len() == 1 || parts.len() == 2) && parts.iter().all(|part| all_digits(part));
    }
    if let Some(rest) = name.strip_prefix(".neon-swap-") {
        let parts: Vec<&str> = rest.split('-').collect();
        return parts.len() == 3 && parts.iter().all(|part| all_digits(part));
    }
    false
}

fn snapshot_key(name: &str) -> Option<(u128, u32)> {
    let (time, pid) = name.strip_prefix("snap-")?.split_once('-')?;
    if !all_digits(time) || !all_digits(pid) {
        return None;
    }
    Some((time.parse().ok()?, pid.parse().ok()?))
}

fn is_snapshot_name(name: &str) -> bool {
    snapshot_key(name).is_some()
}

fn snapshot_path_key(path: &Path) -> Option<(u128, u32)> {
    snapshot_key(path.file_name()?.to_str()?)
}

fn create_snapshot_directory(directory: &Path, observed_clock: u128) -> Result<PathBuf, String> {
    let mut next = observed_clock;
    for entry in fs::read_dir(directory).map_err(|e| format!("Read snapshot directory: {e}"))? {
        let entry = entry.map_err(|e| e.to_string())?;
        if let Some((stamp, _)) = snapshot_path_key(&entry.path()) {
            next = next.max(stamp.checked_add(1).ok_or("Snapshot numbering exhausted")?);
        }
    }
    for _ in 0..64 {
        let candidate = directory.join(format!("snap-{next}-{}", std::process::id()));
        match create_private_dir(&candidate) {
            Ok(()) => return Ok(candidate),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                next = next.checked_add(1).ok_or("Snapshot numbering exhausted")?;
            }
            Err(error) => return Err(format!("Create snapshot directory: {error}")),
        }
    }
    Err("Snapshot naming conflict; retry.".into())
}

pub fn cleanup_removable_swaps(root: &Path, config: &Path) -> Result<(), String> {
    let mut parents = vec![root.to_path_buf(), config.to_path_buf()];
    for sub in SHARED_SUBDIRS {
        parents.push(config.join(sub));
    }
    parents.sort();
    parents.dedup();
    let mut failures = Vec::new();
    for dir in parents {
        if dir != root && dir != config && dir.is_symlink() {
            continue;
        }
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) if e.kind() == io::ErrorKind::NotADirectory => continue,
            Err(e) => {
                failures.push(format!("read {}: {e}", dir.display()));
                continue;
            }
        };
        for entry in entries.flatten() {
            let p = entry.path();
            let orphan = p
                .file_name()
                .and_then(|s| s.to_str())
                .is_some_and(is_orphan_name);
            if orphan
                && !p.is_symlink()
                && p.is_dir()
                && fs::read_dir(&p).is_ok_and(|mut entries| entries.next().is_none())
                && let Err(e) = fs::remove_dir(&p)
                && e.kind() != io::ErrorKind::NotFound
            {
                failures.push(format!("remove {}: {e}", p.display()));
            }
        }
    }
    let snaps_dir = root.join("snapshots");
    match fs::symlink_metadata(&snaps_dir) {
        Ok(meta) if meta.is_symlink() || !meta.is_dir() => {
            failures.push(format!(
                "refusing redirected snapshots directory: {}",
                snaps_dir.display()
            ));
        }
        Ok(_) => {
            if let Ok(entries) = fs::read_dir(&snaps_dir) {
                for entry in entries.flatten() {
                    let p = entry.path();
                    let incomplete = p
                        .file_name()
                        .and_then(|s| s.to_str())
                        .is_some_and(is_snapshot_name)
                        && !complete(&p);
                    if incomplete
                        && !p.is_symlink()
                        && p.is_dir()
                        && fs::read_dir(&p).is_ok_and(|mut entries| entries.next().is_none())
                        && let Err(e) = fs::remove_dir(&p)
                        && e.kind() != io::ErrorKind::NotFound
                    {
                        failures.push(format!("remove {}: {e}", p.display()));
                    }
                }
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => failures.push(format!("read {}: {e}", snaps_dir.display())),
    }
    if failures.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "could not remove orphaned staging/snapshot data: {}",
            failures.join(", ")
        ))
    }
}

pub(crate) fn collect_relative_files(
    base: &Path,
    rel_prefix: &Path,
    out: &mut Vec<String>,
) -> Result<(), String> {
    let dir = base.join(rel_prefix);
    if !dir.exists() {
        return Ok(());
    }
    if dir.is_symlink() {
        return Err(format!("Refusing symbolic link: {}", dir.display()));
    }
    for entry in fs::read_dir(&dir).map_err(|e| format!("readdir {}: {e}", dir.display()))? {
        let entry = entry.map_err(|e| format!("readdir {}: {e}", dir.display()))?;
        let path = entry.path();
        if path.is_symlink() {
            return Err(format!("Refusing symbolic link: {}", path.display()));
        }
        let next_rel = rel_prefix.join(entry.file_name());
        if path.is_dir() {
            collect_relative_files(base, &next_rel, out)?;
        } else {
            let normalized = next_rel
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/");
            if !is_safe_relative_path(&normalized)
                || regular_file_metadata(&path)
                    .map_err(|e| e.to_string())?
                    .is_none()
            {
                return Err(format!("Invalid staged file: {}", path.display()));
            }
            out.push(normalized);
        }
    }
    Ok(())
}

pub(crate) fn portable_component(part: &str) -> bool {
    if part.is_empty()
        || part.ends_with(['.', ' '])
        || part.chars().any(char::is_control)
        || part.contains(['<', '>', ':', '"', '|', '?', '*', '\\', '/'])
    {
        return false;
    }
    let stem = part
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end_matches(' ')
        .to_ascii_uppercase();
    if matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) {
        return false;
    }
    for prefix in ["COM", "LPT"] {
        if let Some(suffix) = stem.strip_prefix(prefix)
            && matches!(
                suffix,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        {
            return false;
        }
    }
    true
}

pub(crate) fn is_safe_relative_path(rel: &str) -> bool {
    if rel.is_empty() || rel.len() > 512 || rel.contains('\\') || rel.chars().any(char::is_control)
    {
        return false;
    }
    let p = Path::new(rel);
    if p.is_absolute() {
        return false;
    }
    let mut parts = Vec::new();
    for component in p.components() {
        let std::path::Component::Normal(part) = component else {
            return false;
        };
        let Some(part) = part.to_str() else {
            return false;
        };
        if !portable_component(part) {
            return false;
        }
        parts.push(part);
    }
    !parts.is_empty() && parts.join("/") == rel
}

pub(crate) fn validate_destination_ancestors(root: &Path, target: &Path) -> Result<(), String> {
    let relative = target
        .strip_prefix(root)
        .map_err(|_| format!("Path outside install directory: {}", target.display()))?;
    let mut current = root.to_path_buf();
    for component in relative.parent().into_iter().flat_map(Path::components) {
        if !matches!(component, std::path::Component::Normal(_)) {
            return Err(format!("Invalid install path: {}", target.display()));
        }
        current.push(component);
        match fs::symlink_metadata(&current) {
            Ok(meta) => {
                #[cfg(windows)]
                let redirected = {
                    use std::os::windows::fs::MetadataExt;
                    meta.file_attributes() & 0x400 != 0
                };
                #[cfg(not(windows))]
                let redirected = meta.is_symlink();
                if redirected || !meta.is_dir() {
                    return Err(format!(
                        "Refusing redirected or blocked directory: {}",
                        current.display()
                    ));
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("Could not inspect {}: {e}", current.display())),
        }
    }
    Ok(())
}

fn essential_bundle_files(plugin: &str) -> Vec<String> {
    let mut files = vec![format!("scripts/{plugin}")];
    files.extend(
        [
            "main.lua",
            "pages.lua",
            "renderer.lua",
            "widgets.lua",
            "neon_i18n.lua",
        ]
        .map(|name| format!("scripts/neon_ui/{name}")),
    );
    files
}

pub fn create_snapshot(root_dir: &Path, config_dir: &Path) -> Result<PathBuf, String> {
    let ownership = require_install_ownership(config_dir)?;
    let snaps_dir = root_dir.join("snapshots");
    if let Ok(meta) = fs::symlink_metadata(&snaps_dir)
        && (meta.is_symlink() || !meta.is_dir())
    {
        return Err(format!(
            "Refusing redirected snapshots directory: {}",
            snaps_dir.display()
        ));
    }
    fs::create_dir_all(&snaps_dir).map_err(|e| format!("create snapshots dir: {e}"))?;

    let snap_dir = create_snapshot_directory(&snaps_dir, stamp())?;
    for tool in TOOLS {
        let src = root_dir.join(tool);
        if ownership
            .as_ref()
            .is_some_and(|receipt| receipt.runtime_files.iter().any(|name| name == tool))
            && regular_file_metadata(&src)
                .map_err(|e| e.to_string())?
                .is_some()
        {
            copy_file_synced(&src, &snap_dir.join("runtime").join(tool))?;
        }
    }
    let installed_manager = manager_destination(root_dir);
    let root_manager = root_dir.join(manager_filename());
    let current_exe =
        std::env::current_exe().map_err(|e| format!("locate current executable: {e}"))?;
    // A valid root copy is preferable to a damaged or different PATH copy.
    // A damaged receipt is copied for diagnostics but cannot qualify for rollback.
    let versions =
        crate::provision::Versions::read_receipt_at(&config_dir.join("installed-versions.json"))
            .ok()
            .flatten();
    let expected = versions.as_ref().and_then(|v| v.recorded_digest("neon"));
    let candidates = [&root_manager, &installed_manager, &current_exe];
    let matching = expected.and_then(|expected| {
        candidates.into_iter().find(|candidate| {
            crate::provision::digest(candidate)
                .is_ok_and(|actual| actual.eq_ignore_ascii_case(expected))
        })
    });
    let manager_src = if let Some(matching) = matching {
        matching
    } else if regular_file_metadata(&installed_manager)
        .map_err(|e| e.to_string())?
        .is_some()
    {
        &installed_manager
    } else if regular_file_metadata(&root_manager)
        .map_err(|e| e.to_string())?
        .is_some()
    {
        &root_manager
    } else {
        &current_exe
    };
    copy_file_synced(manager_src, &snap_dir.join("manager"))?;

    if let Some(receipt) = ownership {
        for rel in &receipt.config_files {
            if !is_safe_relative_path(rel) {
                continue;
            }
            let src = config_dir.join(rel);
            validate_destination_ancestors(config_dir, &src)?;
            match fs::symlink_metadata(&src) {
                Ok(meta) if meta.is_file() => {
                    copy_file_synced(&src, &snap_dir.join(rel))?;
                }
                Ok(_) => {
                    return Err(format!(
                        "Expected a managed file, found something else: {}",
                        src.display()
                    ));
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(format!("stat {}: {e}", src.display())),
            }
        }
        let receipt_src = ownership_path(config_dir);
        if receipt_src.is_file() {
            copy_file_synced(&receipt_src, &snap_dir.join(OWNERSHIP_FILE))?;
        }
    } else {
        for rel in known_managed_files(config_dir) {
            copy_file_synced(&config_dir.join(&rel), &snap_dir.join(&rel))?;
        }
    }

    // Older ownership receipts could omit core bundle files. Capture those
    // exact known Neon paths, never arbitrary user scripts, so rollback cannot
    // mix a snapshot manager with the current release's plugin or UI.
    if has_install_marker(root_dir, config_dir) {
        let plugin = crate::platform::InstallPaths::resolve(Some(root_dir)).plugin_filename;
        for rel in essential_bundle_files(plugin) {
            let src = config_dir.join(&rel);
            let dst = snap_dir.join(&rel);
            validate_destination_ancestors(config_dir, &src)?;
            if regular_file_metadata(&dst)
                .map_err(|e| e.to_string())?
                .is_none()
                && versions
                    .as_ref()
                    .and_then(|receipt| receipt.recorded_digest(&rel))
                    .is_some_and(|expected| {
                        crate::provision::digest(&src)
                            .is_ok_and(|actual| actual.eq_ignore_ascii_case(expected))
                    })
            {
                copy_file_synced(&src, &dst)?;
            }
        }
    }

    let neon_toml = config_dir.join("neon.toml");
    match fs::symlink_metadata(&neon_toml) {
        Ok(meta) if meta.is_file() => {
            copy_file_synced(&neon_toml, &snap_dir.join("neon.toml"))?;
        }
        Ok(_) => {
            return Err(format!(
                "Expected a config file, found something else: {}",
                neon_toml.display()
            ));
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("stat {}: {e}", neon_toml.display())),
    }

    let inventory_bytes = inventory(&snap_dir)?;
    write_atomic(&snap_dir.join("complete"), &inventory_bytes)?;
    Ok(snap_dir)
}

#[cfg(test)]
pub fn apply_staged_config(stage: &Path, root: &Path, config: &Path) -> Result<(), String> {
    apply_staged_config_with_guard(stage, root, config, None)
}

#[cfg(test)]
pub fn apply_staged_config_with_guard(
    stage: &Path,
    root: &Path,
    config: &Path,
    expected_toml_sha256: Option<&str>,
) -> Result<(), String> {
    commit(stage, root, config, false, expected_toml_sha256, None)
}

pub fn apply_staged_config_with_revision(
    stage: &Path,
    root: &Path,
    config: &Path,
    expected_toml_sha256: &str,
    expected_bindings_sha256: &str,
) -> Result<(), String> {
    commit(
        stage,
        root,
        config,
        false,
        Some(expected_toml_sha256),
        Some(expected_bindings_sha256),
    )
}

pub fn prune_after_snapshot(root: &Path, protected: &Path) -> Result<(), String> {
    prune_old_snapshots(
        &root.join("snapshots"),
        MAX_SNAPSHOTS,
        &[protected.to_path_buf()],
    )
    .map_err(|e| format!("Changes applied, but pruning snapshots failed: {e}"))
}

fn commit(
    stage: &Path,
    root: &Path,
    config: &Path,
    restore: bool,
    expected_toml_sha256: Option<&str>,
    expected_bindings_sha256: Option<&str>,
) -> Result<(), String> {
    validate_destination_ancestors(root, &ownership_path(config))?;
    fs::create_dir_all(config).map_err(|e| format!("mkdir {}: {e}", config.display()))?;
    let prev_receipt = require_install_ownership(config)?;
    let mut new_config_files: BTreeSet<String> = BTreeSet::new();
    let mut plan: Vec<(Option<PathBuf>, PathBuf)> = Vec::new();

    for name in TOP_LEVEL_FILES {
        let src = stage.join(name);
        if src.is_file() {
            new_config_files.insert((*name).to_string());
            plan.push((Some(src), config.join(name)));
        } else if restore
            && prev_receipt
                .as_ref()
                .is_some_and(|receipt| receipt.config_files.iter().any(|rel| rel == name))
        {
            plan.push((None, config.join(name)));
        }
    }

    for sub in SHARED_SUBDIRS {
        let mut staged_files = Vec::new();
        collect_relative_files(stage, Path::new(sub), &mut staged_files)?;
        staged_files.sort();
        for rel in staged_files {
            let src = stage.join(&rel);
            let target = config.join(&rel);
            if sub != &"script-opts"
                && regular_file_metadata(&target)
                    .map_err(|e| e.to_string())?
                    .is_some()
                && !prev_receipt
                    .as_ref()
                    .is_some_and(|old| old.config_files.contains(&rel))
            {
                let actual = crate::provision::digest(&target)?;
                let verified = if prev_receipt.is_none() {
                    actual == crate::provision::digest(&src)?
                } else {
                    crate::provision::Versions::read_receipt_at(
                        &config.join("installed-versions.json"),
                    )?
                    .as_ref()
                    .and_then(|versions| versions.recorded_digest(&rel))
                    .is_some_and(|hash| actual.eq_ignore_ascii_case(hash))
                };
                if !verified {
                    return Err(format!(
                        "Unverified file would be adopted or replaced: {}. Move or back it up before retrying.",
                        target.display()
                    ));
                }
            }
            new_config_files.insert(rel);
            plan.push((Some(src), target));
        }
    }

    let config_only = !restore && !stage.join("installed-versions.json").is_file();
    if let Some(prev) = &prev_receipt {
        for old_rel in &prev.config_files {
            if !is_safe_relative_path(old_rel) || new_config_files.contains(old_rel) {
                continue;
            }
            let top = old_rel.split('/').next().unwrap_or("");
            let unrelated_script_opt = config_only
                && top == "script-opts"
                && !old_rel
                    .strip_prefix("script-opts/")
                    .is_some_and(|name| KNOWN_SCRIPT_OPTS.contains(&name));
            let is_staged_group = SHARED_SUBDIRS.contains(&top)
                && (restore || stage.join(top).exists())
                && !unrelated_script_opt;
            let is_top_managed = TOP_LEVEL_FILES.contains(&old_rel.as_str()) && restore;
            if is_staged_group || is_top_managed {
                plan.push((None, config.join(old_rel)));
            } else {
                new_config_files.insert(old_rel.clone());
            }
        }
    }

    let mut new_runtime_files: BTreeSet<String> = BTreeSet::new();
    let staged_versions = if TOOLS.is_empty() {
        None
    } else {
        crate::provision::Versions::read_receipt_at(&stage.join("installed-versions.json"))?
    };
    for name in TOOLS {
        let src = stage.join("runtime").join(name);
        let target = root.join(name);
        let was_owned = prev_receipt
            .as_ref()
            .is_some_and(|receipt| receipt.runtime_files.iter().any(|old| old == name));
        let existing = regular_file_metadata(&target)
            .map_err(|e| e.to_string())?
            .is_some();
        if src.is_file() {
            if existing && !was_owned {
                let actual = crate::provision::digest(&target)?;
                let verified = if prev_receipt.is_none() {
                    actual == crate::provision::digest(&src)?
                } else {
                    crate::provision::Versions::read_receipt_at(
                        &config.join("installed-versions.json"),
                    )?
                    .as_ref()
                    .and_then(|versions| versions.recorded_digest(name))
                    .is_some_and(|hash| actual.eq_ignore_ascii_case(hash))
                };
                if !verified {
                    return Err(format!(
                        "Unverified runtime would be adopted or replaced: {}. Move or back it up before retrying.",
                        target.display()
                    ));
                }
            }
            new_runtime_files.insert((*name).to_string());
            plan.push((Some(src), target));
        } else if restore && was_owned {
            plan.push((None, target));
        } else if existing
            && (was_owned
                || (prev_receipt.is_none()
                    && staged_versions
                        .as_ref()
                        .and_then(|receipt| receipt.recorded_digest(name))
                        .is_some_and(|expected| {
                            crate::provision::digest(&target)
                                .is_ok_and(|actual| actual.eq_ignore_ascii_case(expected))
                        })))
        {
            new_runtime_files.insert((*name).to_string());
        }
    }

    if !restore && stage.join("neon.toml").is_file() {
        for name in ["neon.previous.toml", "neon.pre-migration.toml", "neon.toml"] {
            if stage.join(name).is_file() {
                plan.push((Some(stage.join(name)), config.join(name)));
            }
        }
    }

    for name in [
        neon_core::workload::CALIBRATION_MATRIX,
        neon_core::workload::BATTERY_MATRIX,
    ] {
        let src = stage.join(name);
        if regular_file_metadata(&src)
            .map_err(|e| e.to_string())?
            .is_some()
        {
            plan.push((Some(src), config.join(name)));
        }
    }

    let user_scaffold = stage.join("user.conf");
    let personal_config = config.join("user.conf");
    if !restore
        && regular_file_metadata(&personal_config)
            .map_err(|e| e.to_string())?
            .is_none()
        && let Some(metadata) = regular_file_metadata(&user_scaffold).map_err(|e| e.to_string())?
    {
        if metadata.len() != 0 {
            return Err("Refusing to install nonempty staged personal configuration.".into());
        }
        plan.push((Some(user_scaffold), personal_config));
    }

    let receipt = OwnershipReceipt {
        schema_version: 1,
        config_files: new_config_files.into_iter().collect(),
        runtime_files: new_runtime_files.into_iter().collect(),
    };
    let receipt_bytes = serde_json::to_vec_pretty(&receipt)
        .map_err(|e| format!("serialize ownership receipt: {e}"))?;
    let staged_receipt = stage.join(OWNERSHIP_FILE);
    write_atomic(&staged_receipt, &receipt_bytes)?;
    plan.push((Some(staged_receipt), ownership_path(config)));

    let manager = stage.join("manager");
    if restore && !manager.is_file() {
        return Err("Snapshot lacks the matching CLI".into());
    }
    let mut _shared_lock = None;
    if manager.is_file() {
        let publish = !restore && stage.join(".publish-path-manager").is_file();
        if requested_path_manager(root, publish).is_some() {
            _shared_lock = lock_shared_path_manager(publish)?;
        }
        let target = if _shared_lock.is_some() {
            requested_path_manager(root, publish)
        } else {
            None
        };
        let root_manager = root.join(manager_filename());
        plan.push((Some(manager.clone()), root_manager.clone()));
        if let Some(target) = target
            && target != root_manager
        {
            if shared_manager_pending(&target)? {
                return Err("An incomplete PATH manager transaction is present; recover its installation before retrying".into());
            }
            let digest = crate::provision::digest(&manager)?;
            let marker = stage.join("path-manager-owner");
            write_atomic(&marker, marker_content(root, &digest)?.as_bytes())?;
            plan.push((Some(manager), target.clone()));
            plan.push((Some(marker), target.with_file_name(PATH_MANAGER_MARKER)));
        } else if publish {
            crate::ui::phase_warn(
                "PATH",
                "Existing shared manager was kept; use the manager in this install directory",
            );
        }
    }

    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        let current_exe = std::env::current_exe().ok();
        for (_, dst) in &plan {
            let is_self = current_exe.as_ref().is_some_and(|exe| {
                same_install_root(exe, dst)
                    || exe
                        .to_string_lossy()
                        .eq_ignore_ascii_case(&dst.to_string_lossy())
            });
            if is_self {
                continue;
            }
            if dst.is_file()
                && let Err(e) = fs::OpenOptions::new().write(true).share_mode(0).open(dst)
            {
                let busy = matches!(e.raw_os_error(), Some(32 | 33));
                return Err(if busy {
                    format!("Close mpv and helpers: {}: {e}", dst.display())
                } else {
                    format!("Cannot write {}: {e}", dst.display())
                });
            }
        }
    }

    let mut seen_destinations = BTreeSet::new();
    plan.retain(|(_, dst)| seen_destinations.insert(dst.clone()));
    let home_manager = path_manager();
    for (_, target) in &plan {
        validate_destination_ancestors(destination_root(root, target, &home_manager), target)?;
        regular_file_metadata(target).map_err(|e| e.to_string())?;
    }
    let toml_guard = expected_toml_sha256.map(|digest| (config.join("neon.toml"), digest));
    swap_with_journal_guarded(
        root,
        config,
        &plan,
        toml_guard.as_ref().map(|(p, d)| (p.as_path(), *d)),
        expected_bindings_sha256,
    )?;
    for sub in SHARED_SUBDIRS {
        prune_empty_dirs(&config.join(sub), &config.join(sub));
    }
    Ok(())
}

pub fn prune_empty_dirs(dir: &Path, stop_at: &Path) {
    if !dir.is_dir() || dir.is_symlink() {
        return;
    }
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir() && !p.is_symlink() {
                prune_empty_dirs(&p, stop_at);
            }
        }
    }
    if dir != stop_at && fs::read_dir(dir).is_ok_and(|mut it| it.next().is_none()) {
        let _ = fs::remove_dir(dir);
    }
}

#[cfg(test)]
fn swap_with_journal(
    root_dir: &Path,
    config: &Path,
    plan: &[(Option<PathBuf>, PathBuf)],
    expected_digest: Option<(&Path, &str)>,
) -> Result<(), String> {
    swap_with_journal_guarded(root_dir, config, plan, expected_digest, None)
}

fn verify_binding_revision(config: &Path, expected: Option<&str>) -> Result<(), String> {
    let Some(expected) = expected else {
        return Ok(());
    };
    let bindings = config.join("user-input.conf");
    let unchanged = if expected.is_empty() {
        matches!(regular_file_metadata(&bindings), Ok(None))
    } else {
        crate::settings::read(&bindings)
            .is_ok_and(|raw| crate::settings::content_sha256(&raw) == expected)
    };
    if unchanged {
        Ok(())
    } else {
        Err("User input overrides changed during apply; retry from the updated file.".into())
    }
}

fn swap_with_journal_guarded(
    root_dir: &Path,
    config: &Path,
    plan: &[(Option<PathBuf>, PathBuf)],
    expected_digest: Option<(&Path, &str)>,
    expected_bindings: Option<&str>,
) -> Result<(), String> {
    verify_binding_revision(config, expected_bindings)?;
    let mut destinations = BTreeSet::new();
    if plan
        .iter()
        .any(|(_, dst)| !destinations.insert(dst.clone()))
    {
        return Err("Transaction plan contains a duplicate destination".into());
    }
    fs::create_dir_all(root_dir).map_err(|e| format!("mkdir {}: {e}", root_dir.display()))?;
    let id = format!("{}-{}", stamp(), std::process::id());
    let mut entries = Vec::with_capacity(plan.len());
    let mut scratch = Vec::with_capacity(plan.len());
    let mut staged_new: Vec<Option<PathBuf>> = Vec::with_capacity(plan.len());

    let stage_res = (|| -> Result<(), String> {
        for (index, (src_opt, dst)) in plan.iter().enumerate() {
            let parent = dst.parent().ok_or("Missing destination parent")?;
            fs::create_dir_all(parent).map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
            let work = parent.join(format!(".neon-swap-{id}-{index}"));
            create_private_dir(&work).map_err(|e| format!("mkdir {}: {e}", work.display()))?;
            scratch.push(work.clone());
            let new_path = work.join("new");
            let backup_path = work.join("old");
            let had_existing = regular_file_metadata(dst)
                .map_err(|e| format!("stat {}: {e}", dst.display()))?
                .is_some();
            let user_scaffold = dst == &config.join("user.conf");
            if user_scaffold && (had_existing || src_opt.is_none()) {
                return Err(
                    "Personal configuration appeared during apply. Retry without replacing it."
                        .into(),
                );
            }
            let installed_new = if let Some(src) = src_opt {
                copy_recursive(src, &new_path)?;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let mode = if src.file_name().is_some_and(|n| n == "manager") {
                        Some(0o755)
                    } else if had_existing {
                        Some(
                            fs::symlink_metadata(dst)
                                .map_err(|e| e.to_string())?
                                .permissions()
                                .mode()
                                & 0o777,
                        )
                    } else {
                        None
                    };
                    if let Some(mode) = mode {
                        fs::set_permissions(&new_path, fs::Permissions::from_mode(mode))
                            .map_err(|e| format!("chmod {}: {e}", new_path.display()))?;
                    }
                }
                true
            } else {
                false
            };
            let installed_digest = if installed_new {
                Some(crate::provision::digest(&new_path)?)
            } else {
                None
            };
            if user_scaffold
                && installed_digest.as_deref() != Some(crate::settings::content_sha256("").as_str())
            {
                return Err("Refusing to install nonempty personal configuration.".into());
            }
            sync_dir(&work);
            sync_dir(parent);
            staged_new.push(if installed_new { Some(new_path) } else { None });
            entries.push(JournalEntry {
                dst: dst.clone(),
                backup: backup_path,
                had_existing,
                installed_new,
                installed_digest,
            });
        }
        verify_binding_revision(config, expected_bindings)?;
        Ok(())
    })();

    if let Err(err) = stage_res {
        for dir in &scratch {
            let _ = fs::remove_dir_all(dir);
        }
        return Err(err);
    }

    let journal_path = root_dir.join(JOURNAL_FILE);
    let mut journal = TransactionJournal {
        id,
        phase: "applying".to_string(),
        entries: entries.clone(),
        scratch_dirs: scratch.clone(),
    };
    let journal_bytes = match serde_json::to_vec_pretty(&journal) {
        Ok(bytes) => bytes,
        Err(e) => {
            for dir in &scratch {
                let _ = fs::remove_dir_all(dir);
            }
            return Err(format!("serialize transaction journal: {e}"));
        }
    };
    if let Err(err) = write_atomic(&journal_path, &journal_bytes) {
        for dir in &scratch {
            let _ = fs::remove_dir_all(dir);
        }
        return Err(err);
    }

    let result = (|| -> Result<(), String> {
        for (entry, new_opt) in entries.iter().zip(staged_new.iter()) {
            let guard_digest = expected_digest
                .filter(|(path, _)| *path == entry.dst.as_path())
                .map(|(_, digest)| digest);
            let exists = regular_file_metadata(&entry.dst)
                .map_err(|e| e.to_string())?
                .is_some();
            if exists != entry.had_existing {
                return Err(format!(
                    "File appeared or disappeared during apply: {}. Retry.",
                    entry.dst.display()
                ));
            }
            if entry.had_existing && guard_digest == Some("") {
                return Err("Settings appeared during apply; retry from the updated file.".into());
            }
            if entry.had_existing {
                rename_vacant(&entry.dst, &entry.backup)
                    .map_err(|e| format!("Close mpv and retry: {}: {e}", entry.dst.display()))?;
                if let Some(expected) = guard_digest
                    && !crate::provision::digest(&entry.backup)?.eq_ignore_ascii_case(expected)
                {
                    return Err(
                        "Settings changed during apply; retry from the updated file.".into(),
                    );
                }
            } else if guard_digest.is_some_and(|digest| !digest.is_empty()) {
                return Err("Settings changed during apply; retry from the updated file.".into());
            }
            if let Some(new_path) = new_opt {
                if entry.had_existing {
                    crate::launch::preserve_output(&entry.dst, &entry.backup, new_path)?;
                }
                rename_vacant(new_path, &entry.dst)
                    .map_err(|e| format!("install {}: {e}", entry.dst.display()))?;
            }
            if let Some(parent) = entry.backup.parent() {
                sync_dir(parent);
            }
            if let Some(parent) = entry.dst.parent() {
                sync_dir(parent);
            }
        }
        if let Some((path, expected)) = expected_digest {
            let target = entries.iter().find(|entry| entry.dst == path);
            let unchanged = if expected.is_empty() {
                if let Some(entry) = target {
                    !entry.had_existing
                } else {
                    regular_file_metadata(path)
                        .map_err(|e| e.to_string())?
                        .is_none()
                }
            } else {
                let verify = target.map_or(path, |entry| entry.backup.as_path());
                crate::provision::digest(verify)
                    .is_ok_and(|digest| digest.eq_ignore_ascii_case(expected))
            };
            if !unchanged {
                return Err("Settings changed during apply; retry from the updated file.".into());
            }
        }
        verify_binding_revision(config, expected_bindings)?;
        Ok(())
    })();

    if let Err(err) = result {
        return match recover_journal(root_dir, config, journal) {
            Ok(_) => Err(err),
            Err(recovery) => Err(format!("{err}. Recovery required: {recovery}")),
        };
    }
    journal.phase = "committed".to_string();
    let bytes = serde_json::to_vec_pretty(&journal)
        .map_err(|e| format!("serialize committed transaction: {e}"))?;
    write_atomic(&journal_path, &bytes)
        .map_err(|e| format!("Could not finish transaction; backups kept for recovery: {e}"))?;

    for path in scratch {
        if fs::remove_dir_all(&path).is_err() {
            let _ = fs::write(path.join(".removable"), b"");
        }
    }
    fs::remove_file(&journal_path).map_err(|e| format!("Changes applied, but the transaction journal could not be cleared. Recover before retrying: {e}"))?;
    sync_dir(root_dir);
    Ok(())
}

fn inventory_entries(dir: &Path) -> Result<Vec<(String, String)>, String> {
    fn visit(base: &Path, dir: &Path, entries: &mut Vec<(String, String)>) -> Result<(), String> {
        for item in fs::read_dir(dir).map_err(|e| format!("readdir {}: {e}", dir.display()))? {
            let path = item
                .map_err(|e| format!("readdir {}: {e}", dir.display()))?
                .path();
            if path.is_symlink() {
                return Err("Snapshot contains a link".into());
            }
            let rel = path
                .strip_prefix(base)
                .map_err(|e| format!("inventory path {}: {e}", path.display()))?
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/");
            if path.is_dir() {
                validate_destination_ancestors(base, &path.join("entry"))?;
                entries.push((rel, String::new()));
                visit(base, &path, entries)?;
            } else if rel != "complete" {
                entries.push((rel, crate::provision::digest(&path)?));
            }
        }
        Ok(())
    }
    let mut entries = Vec::new();
    visit(dir, dir, &mut entries)?;
    entries.sort();
    Ok(entries)
}

fn inventory(dir: &Path) -> Result<Vec<u8>, String> {
    serde_json::to_vec(&inventory_entries(dir)?)
        .map_err(|e| format!("serialize inventory of {}: {e}", dir.display()))
}

fn verify_snapshot(dir: &Path) -> Result<(), String> {
    verify_snapshot_from(dir, dir)
}

fn verify_snapshot_from(dir: &Path, inventory_origin: &Path) -> Result<(), String> {
    verified_snapshot_inventory(dir, inventory_origin).map(|_| ())
}

fn verified_snapshot_inventory(
    dir: &Path,
    inventory_origin: &Path,
) -> Result<Vec<(String, String)>, String> {
    let raw = read_regular_text(&dir.join("complete"), 4_194_304)
        .map_err(|e| format!("read {}: {e}", dir.join("complete").display()))?;
    let stored: Vec<(String, String)> =
        serde_json::from_str(&raw).map_err(|_| "Snapshot is incomplete or changed".to_string())?;
    let prefix = format!("{}/", inventory_origin.to_string_lossy().replace('\\', "/"));
    let mut normalized: Vec<(String, String)> = stored
        .into_iter()
        .map(|(path, hash)| {
            let path = path.replace('\\', "/");
            let rel = path.strip_prefix(&prefix).unwrap_or(&path).to_string();
            (rel, hash)
        })
        .filter(|(path, _)| path != "complete")
        .collect();
    normalized.sort();
    if normalized != inventory_entries(dir)? {
        return Err("Snapshot is incomplete or changed".into());
    }
    let plugin = crate::platform::InstallPaths::resolve(Some(dir)).plugin_filename;
    let plugin_path = dir.join("scripts").join(plugin);
    if !crate::native_binary_ok(&plugin_path) {
        return Err(format!("Snapshot lacks a native {plugin}"));
    }
    for rel in essential_bundle_files(plugin)
        .into_iter()
        .chain(["manager".into()])
    {
        if !regular_file_metadata(&dir.join(&rel))
            .is_ok_and(|meta| meta.is_some_and(|m| m.len() > 0))
        {
            return Err(format!("Snapshot lacks {rel}"));
        }
    }
    if let Some(versions) =
        crate::provision::Versions::read_receipt_at(&dir.join("installed-versions.json"))?
    {
        versions.verify_snapshot(dir, plugin)?;
    }
    Ok(normalized)
}

fn complete(path: &Path) -> bool {
    path.file_name()
        .and_then(|s| s.to_str())
        .is_some_and(is_snapshot_name)
        && !path.is_symlink()
        && !path.join("complete").is_symlink()
        && path.join("complete").is_file()
}

fn remove_verified_snapshot(path: &Path) -> Result<(), String> {
    let entries = verified_snapshot_inventory(path, path)?;
    let mut directories = Vec::new();
    for (rel, digest) in entries {
        let file = path.join(rel);
        if digest.is_empty() {
            directories.push(file);
            continue;
        }
        validate_destination_ancestors(path, &file)?;
        if crate::provision::digest(&file)? != digest {
            return Err(format!(
                "Snapshot changed before removal: {}",
                file.display()
            ));
        }
        fs::remove_file(&file).map_err(|e| format!("remove {}: {e}", file.display()))?;
    }
    fs::remove_file(path.join("complete")).map_err(|e| e.to_string())?;
    for dir in directories.into_iter().rev() {
        if fs::read_dir(&dir).is_ok_and(|mut entries| entries.next().is_none()) {
            fs::remove_dir(&dir).map_err(|e| e.to_string())?;
        }
    }
    if fs::read_dir(path).is_ok_and(|mut entries| entries.next().is_none()) {
        fs::remove_dir(path).map_err(|e| e.to_string())?;
    }
    Ok(())
}

pub(crate) fn remove_verified_snapshots(root: &Path) -> Result<(), String> {
    let directory = root.join("snapshots");
    validate_destination_ancestors(root, &directory.join("entry"))?;
    for path in list_snapshots(root) {
        if validate_destination_ancestors(root, &path.join("entry")).is_ok()
            && verify_snapshot(&path).is_ok()
        {
            remove_verified_snapshot(&path)?;
        }
    }
    if fs::read_dir(&directory).is_ok_and(|mut entries| entries.next().is_none()) {
        fs::remove_dir(directory).map_err(|e| e.to_string())?;
    }
    Ok(())
}

pub fn list_snapshots(root_dir: &Path) -> Vec<PathBuf> {
    let snaps_dir = root_dir.join("snapshots");
    if snaps_dir.is_symlink() {
        return Vec::new();
    }
    let Ok(entries) = fs::read_dir(snaps_dir) else {
        return Vec::new();
    };
    let mut dirs: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| complete(p))
        .collect();
    dirs.sort_by_key(|path| snapshot_path_key(path));
    dirs
}

pub(crate) fn select_rollback_snapshot(
    root_dir: &Path,
    target_name: Option<&str>,
) -> Result<PathBuf, String> {
    let snaps = list_snapshots(root_dir);
    let chosen = if let Some(name) = target_name {
        let chosen = snaps
            .into_iter()
            .find(|p| p.file_name().and_then(|n| n.to_str()) == Some(name))
            .ok_or_else(|| format!("Snapshot '{name}' not found"))?;
        verify_snapshot(&chosen)?;
        chosen
    } else {
        let mut failures = Vec::new();
        let mut verified = None;
        for candidate in snaps.into_iter().rev() {
            match verify_snapshot(&candidate) {
                Ok(()) => {
                    verified = Some(candidate);
                    break;
                }
                Err(e) => failures.push(format!("{}: {e}", candidate.display())),
            }
        }
        if let Some(chosen) = verified {
            chosen
        } else if failures.is_empty() {
            return Err("No snapshots available to roll back".into());
        } else {
            return Err(format!("No usable snapshot. {}", failures.join("; ")));
        }
    };
    Ok(chosen)
}

pub fn rollback(
    root_dir: &Path,
    config_dir: &Path,
    target_name: Option<&str>,
    prepare: impl FnOnce(&Path) -> Result<(), String>,
) -> Result<PathBuf, String> {
    let _player_guard = lock_closed_player(config_dir, "rolling back")?;
    require_install_ownership(config_dir)?;
    let chosen = select_rollback_snapshot(root_dir, target_name)?;
    let stage = staging(root_dir)?;
    let _cleanup = crate::Cleanup(stage.clone());
    copy_recursive(&chosen, &stage)?;
    verify_snapshot_from(&stage, &chosen)?;
    let live = || {
        Ok::<_, String>((
            crate::settings::read(&config_dir.join("neon.toml"))?,
            crate::launch::UpdateInputs::capture(config_dir)?,
        ))
    };
    let before = live()?;
    for name in [
        "neon.toml",
        "neon-calibration.json",
        "neon-battery.json",
        neon_core::workload::CALIBRATION_MATRIX,
        neon_core::workload::BATTERY_MATRIX,
        "input.conf",
        "mpv.conf",
        "script-opts/modernz.conf",
        "script-opts/thumbfast.conf",
    ] {
        match fs::remove_file(stage.join(name)) {
            Ok(()) => (),
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(format!("prepare rollback {name}: {e}")),
        }
    }
    prepare(&stage)?;
    if let Some(versions) =
        crate::provision::Versions::read_receipt_at(&stage.join("installed-versions.json"))?
    {
        let plugin = crate::platform::InstallPaths::resolve(Some(root_dir)).plugin_filename;
        versions.verify_snapshot(&stage, plugin)?;
    }
    if stage.join("neon.toml").exists() || before != live()? {
        return Err("Settings changed during rollback. Retry.".into());
    }
    let mut protected = vec![chosen.clone()];
    if load_ownership(config_dir).is_ok() && has_install_marker(root_dir, config_dir) {
        let pre = create_snapshot(root_dir, config_dir)?;
        protected.push(pre);
    }
    if before != live()? {
        return Err("Settings changed during rollback. Retry.".into());
    }
    let expected = crate::settings::content_sha256(&before.0);
    commit(
        &stage,
        root_dir,
        config_dir,
        true,
        Some(&expected),
        Some(&before.1.binding_digest()),
    )?;
    prune_old_snapshots(&root_dir.join("snapshots"), MAX_SNAPSHOTS, &protected).map_err(|e| {
        format!(
            "restored {}, but pruning snapshots failed: {e}",
            chosen.display()
        )
    })?;
    Ok(chosen)
}

fn prune_old_snapshots(snaps_dir: &Path, keep: usize, protected: &[PathBuf]) -> Result<(), String> {
    if let Ok(meta) = fs::symlink_metadata(snaps_dir)
        && (meta.is_symlink() || !meta.is_dir())
    {
        return Err(format!(
            "refusing redirected snapshots directory: {}",
            snaps_dir.display()
        ));
    }
    let entries = match fs::read_dir(snaps_dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("read snapshots {}: {e}", snaps_dir.display())),
    };
    let mut dirs = Vec::new();
    for entry in entries {
        let path = entry
            .map_err(|e| format!("readdir {}: {e}", snaps_dir.display()))?
            .path();
        if complete(&path) && verify_snapshot(&path).is_ok() {
            dirs.push(path);
        } else if path
            .file_name()
            .and_then(|s| s.to_str())
            .is_some_and(is_snapshot_name)
            && !path.is_symlink()
            && path.is_dir()
            && !protected.contains(&path)
            && fs::read_dir(&path).is_ok_and(|mut entries| entries.next().is_none())
        {
            fs::remove_dir(&path)
                .map_err(|e| format!("remove empty snapshot {}: {e}", path.display()))?;
        }
    }
    dirs.sort_by_key(|path| snapshot_path_key(path));
    while dirs.len() > keep {
        let Some(oldest) = dirs.iter().find(|p| !protected.contains(p)).cloned() else {
            break;
        };
        remove_verified_snapshot(&oldest)?;
        dirs.retain(|p| p != &oldest);
    }
    Ok(())
}

pub(crate) fn copy_file_synced(src: &Path, dst: &Path) -> Result<(), String> {
    if src.is_symlink() {
        return Err(format!("Refusing symbolic link: {}", src.display()));
    }
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("mkdir: {e}"))?;
    }
    let mut reader = open_regular_read(src).map_err(|e| format!("open {}: {e}", src.display()))?;
    let mut options = fs::OpenOptions::new();
    options.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        options.mode(
            reader
                .metadata()
                .map_err(|e| e.to_string())?
                .permissions()
                .mode()
                & 0o777,
        );
    }
    let mut writer = options
        .open(dst)
        .map_err(|e| format!("create {}: {e}", dst.display()))?;
    io::copy(&mut reader, &mut writer)
        .map_err(|e| format!("copy {} -> {}: {e}", src.display(), dst.display()))?;
    writer
        .sync_all()
        .map_err(|e| format!("fsync {}: {e}", dst.display()))?;
    Ok(())
}

fn copy_recursive(src: &Path, dst: &Path) -> Result<(), String> {
    if src.is_symlink() {
        return Err(format!("Refusing symbolic link: {}", src.display()));
    }
    if src.is_dir() {
        fs::create_dir_all(dst).map_err(|e| format!("mkdir {}: {e}", dst.display()))?;
        for entry in fs::read_dir(src).map_err(|e| format!("readdir {}: {e}", src.display()))? {
            let entry = entry.map_err(|e| format!("readdir {}: {e}", src.display()))?;
            let name = entry.file_name();
            copy_recursive(&entry.path(), &dst.join(name))?;
        }
    } else {
        copy_file_synced(src, dst)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn player_session_lock_is_shared_by_players_and_exclusive_for_mutations() {
        let base = staging(&std::env::temp_dir()).unwrap();
        let other = base.join("other");
        fs::create_dir(&other).unwrap();
        let a = crate::windows_session::open(&base).unwrap();
        let b = crate::windows_session::open(&base).unwrap();
        a.try_lock_shared().unwrap();
        b.try_lock_shared().unwrap();
        assert!(lock_closed_player(&base, "updating").is_err());
        assert!(verify_unlocked_for_uninstall(&base, &base).is_err());
        drop(lock_closed_player(&other, "updating").unwrap());
        a.unlock().unwrap();
        drop(a);
        assert!(lock_closed_player(&base, "updating").is_err());
        b.unlock().unwrap();
        drop(b);
        let manager = lock_closed_player(&base, "updating").unwrap().unwrap();
        assert!(
            crate::windows_session::open(&base)
                .unwrap()
                .try_lock_shared()
                .is_err()
        );
        assert!(fs::remove_file(base.join(crate::windows_session::NAME)).is_err());
        drop(manager);
        let reopened = crate::windows_session::open(&base).unwrap();
        reopened.try_lock_shared().unwrap();
        reopened.unlock().unwrap();
        drop(reopened);
        fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn manager_releases_lock_while_a_duplicate_handle_survives() {
        let dir = staging(&std::env::temp_dir()).unwrap();
        let held = lock(&dir).unwrap();
        let duplicate = held.0.try_clone().unwrap();
        assert!(lock(&dir).is_err());
        drop(held);
        drop(lock(&dir).unwrap());
        drop(duplicate);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn later_failure_reverts_prior_renames() {
        let dir = staging(&std::env::temp_dir()).unwrap();
        let a = dir.join("a");
        let b = dir.join("b");
        fs::write(&a, "new").unwrap();
        fs::write(&b, "old").unwrap();
        let blocked = dir.join("blocked-file");
        fs::write(&blocked, "not-a-dir").unwrap();
        let plan = [
            (Some(a.clone()), b.clone()),
            (Some(a), blocked.join("child")),
        ];
        assert!(swap_with_journal(&dir, &dir, &plan, None).is_err());
        assert_eq!(fs::read_to_string(b).unwrap(), "old");
        assert!(!dir.join(JOURNAL_FILE).exists());
        fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn atomic_write_refuses_linked_destination_and_nested_parent() {
        let base = staging(&std::env::temp_dir()).unwrap();
        let scope = base.join("scope");
        let outside = base.join("outside");
        fs::create_dir(&scope).unwrap();
        fs::create_dir(&outside).unwrap();
        let original = outside.join("protected");
        fs::write(&original, "keep").unwrap();
        std::os::unix::fs::symlink(&original, scope.join("link")).unwrap();
        assert!(write_atomic(&scope.join("link"), b"overwrite").is_err());
        assert!(scope.join("link").is_symlink());
        std::os::unix::fs::symlink(&outside, scope.join("redirect")).unwrap();
        assert!(write_atomic_in(&scope, &scope.join("redirect/new-file"), b"unexpected").is_err());
        assert!(write_atomic(&scope.join("redirect/protected"), b"overwrite").is_err());
        assert_eq!(fs::read(&original).unwrap(), b"keep");
        assert!(!outside.join("new-file").exists());
        fs::remove_dir_all(base).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn write_atomic_preserves_existing_mode() {
        use std::os::unix::fs::PermissionsExt;
        let base = std::env::temp_dir().join(format!("neon-write-mode-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let path = base.join("rc");
        fs::write(&path, "old").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        write_atomic(&path, b"new").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "new");
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn supplemental_calibration_is_transactional_but_not_manager_owned() {
        let base =
            std::env::temp_dir().join(format!("neon-calibration-companion-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let cfg = base.join("portable_config");
        let stage = base.join("staging");
        fs::create_dir_all(&cfg).unwrap();
        fs::create_dir_all(&stage).unwrap();
        let name = neon_core::workload::CALIBRATION_MATRIX;
        fs::write(cfg.join("neon-calibration.json"), "legacy").unwrap();
        fs::write(stage.join(name), "supplemental").unwrap();
        apply_staged_config(&stage, &base, &cfg).unwrap();
        assert_eq!(fs::read(cfg.join(name)).unwrap(), b"supplemental");
        assert_eq!(
            fs::read(cfg.join("neon-calibration.json")).unwrap(),
            b"legacy"
        );
        assert!(
            !load_ownership(&cfg)
                .unwrap()
                .unwrap()
                .config_files
                .iter()
                .any(|f| f == name)
        );
        fs::remove_file(stage.join(name)).unwrap();
        apply_staged_config(&stage, &base, &cfg).unwrap();
        assert_eq!(fs::read(cfg.join(name)).unwrap(), b"supplemental");
        fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn empty_personal_scaffold_is_created_without_manager_ownership() {
        let base = std::env::temp_dir().join(format!("neon-scaffold-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let cfg = base.join("portable_config");
        let stage = base.join("staging");
        fs::create_dir_all(&cfg).unwrap();
        fs::create_dir_all(&stage).unwrap();
        fs::write(stage.join("user.conf"), "").unwrap();
        fs::write(stage.join("mpv.conf"), "managed").unwrap();
        apply_staged_config(&stage, &base, &cfg).unwrap();
        let personal = cfg.join("user.conf");
        assert_eq!(fs::read_to_string(&personal).unwrap(), "");
        assert!(
            !load_ownership(&cfg)
                .unwrap()
                .unwrap()
                .config_files
                .iter()
                .any(|f| f == "user.conf")
        );
        fs::write(&personal, "volume=42").unwrap();
        apply_staged_config(&stage, &base, &cfg).unwrap();
        assert_eq!(fs::read_to_string(&personal).unwrap(), "volume=42");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn personal_scaffold_rolls_back_on_failure_and_never_replaces_user_data() {
        let base =
            std::env::temp_dir().join(format!("neon-scaffold-rollback-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let cfg = base.join("portable_config");
        let stage = base.join("staging");
        fs::create_dir_all(&cfg).unwrap();
        fs::create_dir_all(&stage).unwrap();
        let personal = cfg.join("user.conf");
        let toml = cfg.join("neon.toml");
        fs::write(stage.join("user.conf"), "").unwrap();
        fs::write(&toml, "original").unwrap();
        fs::write(stage.join("neon.toml"), "replacement").unwrap();
        let plan = [
            (Some(stage.join("user.conf")), personal.clone()),
            (Some(stage.join("neon.toml")), toml.clone()),
        ];
        assert!(swap_with_journal(&base, &cfg, &plan, Some((&toml, &"0".repeat(64)))).is_err());
        assert!(!personal.exists());
        assert_eq!(fs::read_to_string(&toml).unwrap(), "original");
        assert!(!base.join(JOURNAL_FILE).exists());
        fs::write(&personal, "volume=42").unwrap();
        let expected = crate::settings::content_sha256("original");
        assert!(swap_with_journal(&base, &cfg, &plan, Some((&toml, &expected))).is_err());
        assert_eq!(fs::read_to_string(&personal).unwrap(), "volume=42");
        assert_eq!(fs::read_to_string(&toml).unwrap(), "original");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn snapshot_and_rollback_preserve_user_files() {
        let base = std::env::temp_dir().join(format!("neon-atomic-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let cfg = base.join("config");
        let stage = base.join("staging");
        fs::create_dir_all(cfg.join("scripts")).unwrap();
        fs::create_dir_all(stage.join("scripts")).unwrap();

        fs::write(cfg.join("mpv.conf"), "old-mpv-conf").unwrap();
        fs::write(cfg.join("user.conf"), "my-custom-override").unwrap();
        fs::write(cfg.join("scripts/user_script.lua"), "-- keep me").unwrap();
        fs::write(stage.join("mpv.conf"), "new-mpv-conf").unwrap();
        fs::write(stage.join("user.conf"), "should-never-overwrite").unwrap();
        fs::write(stage.join("scripts/neon_managed.lua"), "-- neon").unwrap();

        create_snapshot(&base, &cfg).unwrap();
        apply_staged_config(&stage, &base, &cfg).unwrap();

        assert_eq!(
            fs::read_to_string(cfg.join("mpv.conf")).unwrap(),
            "new-mpv-conf"
        );
        assert_eq!(
            fs::read_to_string(cfg.join("user.conf")).unwrap(),
            "my-custom-override"
        );
        assert_eq!(
            fs::read_to_string(cfg.join("scripts/user_script.lua")).unwrap(),
            "-- keep me"
        );
        assert!(cfg.join("scripts/neon_managed.lua").is_file());
        let receipt = load_ownership(&cfg)
            .expect("receipt loads")
            .expect("ownership receipt created");
        assert!(
            receipt
                .config_files
                .contains(&"scripts/neon_managed.lua".to_string())
        );
        assert!(
            !receipt
                .config_files
                .contains(&"scripts/user_script.lua".to_string())
        );

        let snap = list_snapshots(&base).pop().unwrap();
        assert_eq!(
            inventory(&snap).unwrap(),
            fs::read(snap.join("complete")).unwrap()
        );
        fs::remove_file(snap.join("manager")).unwrap();
        assert!(rollback(&base, &cfg, None, |_| panic!("invalid snapshot")).is_err());
        swap_with_journal(
            &base,
            &cfg,
            &[(Some(snap.join("mpv.conf")), cfg.join("mpv.conf"))],
            None,
        )
        .unwrap();
        assert_eq!(
            fs::read_to_string(cfg.join("mpv.conf")).unwrap(),
            "old-mpv-conf"
        );
        assert_eq!(
            fs::read_to_string(cfg.join("user.conf")).unwrap(),
            "my-custom-override"
        );

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn config_only_preserves_unrelated_receipt_options_until_release_cleanup() {
        let base = std::env::temp_dir().join(format!("neon-option-scope-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let cfg = base.join("config");
        let stage = base.join("staging");
        fs::create_dir_all(cfg.join("script-opts")).unwrap();
        fs::create_dir_all(stage.join("script-opts")).unwrap();
        let unrelated = "script-opts/other.conf";
        let generated = "script-opts/thumbfast.conf";
        let unowned = "script-opts/my.conf";
        fs::write(cfg.join(unrelated), "keep existing owned bytes").unwrap();
        fs::write(cfg.join(generated), "obsolete generated settings").unwrap();
        fs::write(cfg.join(unowned), "personal settings").unwrap();
        fs::write(stage.join("script-opts/modernz.conf"), "generated").unwrap();
        fs::write(
            ownership_path(&cfg),
            serde_json::to_vec_pretty(&OwnershipReceipt {
                schema_version: 1,
                config_files: vec![unrelated.into(), generated.into()],
                runtime_files: vec![],
            })
            .unwrap(),
        )
        .unwrap();

        apply_staged_config(&stage, &base, &cfg).unwrap();
        assert_eq!(
            fs::read_to_string(cfg.join(unrelated)).unwrap(),
            "keep existing owned bytes"
        );
        assert!(!cfg.join(generated).exists());
        assert_eq!(
            fs::read_to_string(cfg.join(unowned)).unwrap(),
            "personal settings"
        );
        let receipt = load_ownership(&cfg).unwrap().unwrap();
        assert!(receipt.config_files.contains(&unrelated.into()));
        assert!(!receipt.config_files.contains(&generated.into()));
        assert!(!receipt.config_files.contains(&unowned.into()));

        let snapshot = create_snapshot(&base, &cfg).unwrap();
        fs::write(stage.join("installed-versions.json"), r#"{"files":{}}"#).unwrap();
        apply_staged_config(&stage, &base, &cfg).unwrap();
        assert!(!cfg.join(unrelated).exists());
        assert_eq!(
            fs::read_to_string(snapshot.join(unrelated)).unwrap(),
            "keep existing owned bytes"
        );
        assert_eq!(
            fs::read_to_string(cfg.join(unowned)).unwrap(),
            "personal settings"
        );
        let receipt = load_ownership(&cfg).unwrap().unwrap();
        assert!(!receipt.config_files.contains(&unrelated.into()));
        assert!(!receipt.config_files.contains(&unowned.into()));
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn corrupt_receipt_blocks_snapshot_and_commit() {
        let base =
            std::env::temp_dir().join(format!("neon-corrupt-receipt-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let cfg = base.join("config");
        let stage = base.join("staging");
        fs::create_dir_all(cfg.join("scripts")).unwrap();
        fs::create_dir_all(&stage).unwrap();
        fs::write(cfg.join("mpv.conf"), "old").unwrap();
        fs::write(cfg.join("scripts/user.lua"), "-- keep").unwrap();
        fs::write(ownership_path(&cfg), "{not json").unwrap();
        fs::write(stage.join("mpv.conf"), "new").unwrap();
        assert!(create_snapshot(&base, &cfg).is_err());
        assert!(apply_staged_config(&stage, &base, &cfg).is_err());
        assert_eq!(fs::read_to_string(cfg.join("mpv.conf")).unwrap(), "old");
        assert!(cfg.join("scripts/user.lua").is_file());
        let _ = fs::remove_dir_all(&base);
    }

    #[cfg(unix)]
    #[test]
    fn commit_refuses_to_write_below_symlinked_directory() {
        let base = std::env::temp_dir().join(format!("neon-commit-link-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let cfg = base.join("config");
        let stage = base.join("staging");
        let external = base.join("external");
        fs::create_dir_all(&cfg).unwrap();
        fs::create_dir_all(stage.join("script-opts")).unwrap();
        fs::create_dir_all(&external).unwrap();
        fs::write(external.join("modernz.conf"), "preserve").unwrap();
        fs::write(stage.join("script-opts/modernz.conf"), "replacement").unwrap();
        std::os::unix::fs::symlink(&external, cfg.join("script-opts")).unwrap();
        let result = apply_staged_config(&stage, &base, &cfg);
        let content = fs::read_to_string(external.join("modernz.conf")).unwrap();
        let _ = fs::remove_dir_all(&base);
        assert!(result.is_err());
        assert_eq!(content, "preserve");
    }

    #[test]
    fn missing_ownership_blocks_snapshot_until_explicit_verified_reconstruction() {
        let base = std::env::temp_dir().join(format!("neon-legacy-snap-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let cfg = base.join("config");
        fs::create_dir_all(cfg.join("scripts/neon_ui")).unwrap();
        fs::create_dir_all(cfg.join("shaders")).unwrap();
        fs::write(cfg.join("mpv.conf"), "old").unwrap();
        let ui = cfg.join("scripts/neon_ui/main.lua");
        fs::write(&ui, "-- ui").unwrap();
        fs::write(cfg.join("installed-versions.json"), serde_json::json!({"files":{"scripts/neon_ui/main.lua":["fixture",crate::provision::digest(&ui).unwrap()]}}).to_string()).unwrap();
        fs::write(cfg.join("scripts/modernz.lua"), "-- keep unverified").unwrap();
        fs::write(cfg.join("scripts/user_custom.lua"), "-- keep").unwrap();
        fs::write(cfg.join("shaders/user_custom.glsl"), "// keep").unwrap();
        assert!(create_snapshot(&base, &cfg).is_err());
        assert!(!base.join("snapshots").exists());
        let paths = crate::platform::InstallPaths {
            config_dir: cfg.clone(),
            ..crate::platform::InstallPaths::resolve(Some(&base))
        };
        let plan = inspect_ownership_recovery(&paths).unwrap();
        restore_reviewed_ownership(&paths, &plan).unwrap();
        let snap = create_snapshot(&base, &cfg).unwrap();
        assert!(snap.join("scripts/neon_ui/main.lua").is_file());
        assert!(!snap.join("scripts/modernz.lua").exists());
        assert!(!snap.join("scripts/user_custom.lua").exists());
        assert!(!snap.join("shaders/user_custom.glsl").exists());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn unverified_component_collision_never_adopts_even_matching_new_bytes() {
        let base = staging(&std::env::temp_dir()).unwrap();
        let cfg = base.join("config");
        let next = base.join("next");
        for dir in [&cfg, &next] {
            fs::create_dir_all(dir.join("scripts")).unwrap();
            fs::write(dir.join("scripts/modernz.lua"), "-- same existing bytes").unwrap();
        }
        fs::write(cfg.join("installed-versions.json"), r#"{"files":{}}"#).unwrap();
        fs::write(
            ownership_path(&cfg),
            r#"{"schema_version":1,"config_files":["installed-versions.json"],"runtime_files":[]}"#,
        )
        .unwrap();
        for candidate in ["-- same existing bytes", "-- different release bytes"] {
            fs::write(next.join("scripts/modernz.lua"), candidate).unwrap();
            let error = apply_staged_config(&next, &base, &cfg).unwrap_err();
            assert!(error.contains("Unverified file"), "{error}");
            assert_eq!(
                fs::read_to_string(cfg.join("scripts/modernz.lua")).unwrap(),
                "-- same existing bytes"
            );
            assert!(!has_transaction_journal(&base));
        }
        let receipt = load_ownership(&cfg).unwrap().unwrap();
        assert_eq!(receipt.config_files, vec!["installed-versions.json"]);
        fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn manager_swap_targets_install_root() {
        let base = std::env::temp_dir().join(format!("neon-manager-root-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let cfg = base.join("config");
        let stage = base.join("staging");
        fs::create_dir_all(&cfg).unwrap();
        fs::create_dir_all(&stage).unwrap();
        fs::write(stage.join("mpv.conf"), "conf").unwrap();
        fs::write(stage.join("manager"), "new-manager").unwrap();
        apply_staged_config(&stage, &base, &cfg).unwrap();
        assert_eq!(
            fs::read_to_string(base.join(manager_filename())).unwrap(),
            "new-manager"
        );
        let snap = create_snapshot(&base, &cfg).unwrap();
        assert_eq!(
            fs::read_to_string(snap.join("manager")).unwrap(),
            "new-manager"
        );
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn rollback_skips_snapshot_whose_bytes_disagree_with_release_receipt() {
        let base =
            std::env::temp_dir().join(format!("neon-receipt-snapshot-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let cfg = base.join("config");
        fs::create_dir_all(cfg.join("scripts/neon_ui")).unwrap();
        fs::write(cfg.join("neon.toml"), "schema_version = 2").unwrap();
        fs::write(cfg.join("mpv.conf"), "old-conf").unwrap();
        fs::write(base.join(manager_filename()), "release-manager").unwrap();
        let plugin = if cfg!(windows) {
            "neon.dll"
        } else if cfg!(target_os = "macos") {
            "libneon.dylib"
        } else {
            "libneon.so"
        };
        let key = format!("scripts/{plugin}");
        let mut records = serde_json::Map::new();
        let source = "release";
        records.insert(
            "neon".into(),
            serde_json::json!([source, crate::settings::content_sha256("release-manager")]),
        );
        let mut names = vec![key.clone()];
        for name in [
            "main.lua",
            "pages.lua",
            "renderer.lua",
            "widgets.lua",
            "neon_i18n.lua",
        ] {
            names.push(format!("scripts/neon_ui/{name}"));
        }
        let plugin_bytes = crate::tests::native_plugin_bytes();
        for name in &names {
            let bytes = if *name == key {
                plugin_bytes.as_slice()
            } else {
                b"old-release"
            };
            fs::write(cfg.join(name), bytes).unwrap();
            records.insert(
                name.clone(),
                serde_json::json!([source, crate::provision::digest(&cfg.join(name)).unwrap()]),
            );
        }
        fs::write(
            cfg.join("installed-versions.json"),
            serde_json::json!({"files":records}).to_string(),
        )
        .unwrap();
        names.extend(["mpv.conf".into(), "installed-versions.json".into()]);
        fs::write(
            ownership_path(&cfg),
            serde_json::json!({"schema_version":1,"config_files":names,"runtime_files":[]})
                .to_string(),
        )
        .unwrap();
        let good = create_snapshot(&base, &cfg).unwrap();
        assert!(verify_snapshot(&good).is_ok());
        let mut damaged_bytes = plugin_bytes.clone();
        damaged_bytes.push(1);
        fs::write(cfg.join(&key), &damaged_bytes).unwrap();
        let bad = create_snapshot(&base, &cfg).unwrap();
        // Even a fresh, internally consistent inventory cannot bless damaged release bytes.
        assert_eq!(
            inventory(&bad).unwrap(),
            fs::read(bad.join("complete")).unwrap()
        );
        let error = verify_snapshot(&bad).unwrap_err();
        assert!(error.contains(&key), "{error}");
        assert!(
            rollback(
                &base,
                &cfg,
                bad.file_name().and_then(|n| n.to_str()),
                |_| panic!("invalid snapshot selected")
            )
            .is_err()
        );
        assert_eq!(fs::read(cfg.join(&key)).unwrap(), damaged_bytes);
        let chosen = rollback(&base, &cfg, None, |stage| {
            fs::write(stage.join("mpv.conf"), "rebuilt").unwrap();
            Ok(())
        })
        .unwrap();
        assert_eq!(chosen, good);
        assert_eq!(fs::read(cfg.join(&key)).unwrap(), plugin_bytes);
        fs::write(bad.join("personal.txt"), "keep").unwrap();
        remove_verified_snapshots(&base).unwrap();
        assert!(!good.exists());
        assert_eq!(
            fs::read_to_string(bad.join("personal.txt")).unwrap(),
            "keep"
        );
        fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn rollback_preserves_neon_toml_and_snapshots_current_state() {
        let base = std::env::temp_dir().join(format!("neon-rollback-toml-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let cfg = base.join("config");
        fs::create_dir_all(&cfg).unwrap();
        fs::write(cfg.join("mpv.conf"), "old-conf").unwrap();
        fs::write(cfg.join("installed-versions.json"), r#"{"files":{}}"#).unwrap();
        fs::write(
            cfg.join("neon.toml"),
            "channel = \"beta\"\ntier = \"high\"\n",
        )
        .unwrap();
        fs::write(base.join(manager_filename()), "old-manager").unwrap();
        let plugin = crate::platform::InstallPaths::resolve(Some(&base)).plugin_filename;
        fs::create_dir_all(cfg.join("scripts/neon_ui")).unwrap();
        fs::write(
            cfg.join("scripts").join(plugin),
            crate::tests::native_plugin_bytes(),
        )
        .unwrap();
        for rel in essential_bundle_files(plugin).into_iter().skip(1) {
            fs::write(cfg.join(rel), "-- ui").unwrap();
        }
        let mut config_files = essential_bundle_files(plugin);
        config_files.extend(["mpv.conf".into(), "installed-versions.json".into()]);
        fs::write(
            ownership_path(&cfg),
            serde_json::json!({"schema_version":1,"config_files":config_files,"runtime_files":[]})
                .to_string(),
        )
        .unwrap();
        let snap = create_snapshot(&base, &cfg).unwrap();
        let complete = fs::read_to_string(snap.join("complete")).unwrap();
        assert!(
            !complete.contains(&base.to_string_lossy().to_string()),
            "inventory must be relative: {complete}"
        );
        let mut old_inventory: Vec<(String, String)> = serde_json::from_str(&complete).unwrap();
        for (path, _) in &mut old_inventory {
            *path = snap.join(&*path).to_string_lossy().into_owned();
        }
        fs::write(
            snap.join("complete"),
            serde_json::to_vec(&old_inventory).unwrap(),
        )
        .unwrap();
        assert!(verify_snapshot(&snap).is_ok());
        fs::write(cfg.join("mpv.conf"), "new-conf").unwrap();
        fs::write(
            cfg.join("neon.toml"),
            "channel = \"stable\"\ntier = \"lite\"\n",
        )
        .unwrap();
        fs::write(base.join(manager_filename()), "new-manager").unwrap();
        let reject = rollback(&base, &cfg, None, |_| Err("unsupported pin".into()));
        assert_eq!(reject.unwrap_err(), "unsupported pin");
        assert_eq!(
            fs::read_to_string(cfg.join("mpv.conf")).unwrap(),
            "new-conf"
        );
        assert_eq!(list_snapshots(&base).len(), 1);
        let restored = rollback(&base, &cfg, None, |stage| {
            assert!(!stage.join("neon.toml").exists());
            fs::write(stage.join("mpv.conf"), "target-conf").unwrap();
            Ok(())
        })
        .unwrap();
        verify_snapshot(&snap).unwrap();
        assert_eq!(restored, snap);
        assert_eq!(
            fs::read_to_string(cfg.join("mpv.conf")).unwrap(),
            "target-conf"
        );
        assert!(
            fs::read_to_string(cfg.join("neon.toml"))
                .unwrap()
                .contains("stable")
        );
        assert_eq!(
            fs::read_to_string(base.join(manager_filename())).unwrap(),
            "old-manager"
        );
        let snaps = list_snapshots(&base);
        assert_eq!(snaps.len(), 2, "pre-rollback snapshot kept");
        let pre = snaps.iter().find(|p| *p != &snap).unwrap();
        assert!(
            fs::read_to_string(pre.join("neon.toml"))
                .unwrap()
                .contains("stable")
        );
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn snapshot_allocation_and_pruning_survive_clock_rollback() {
        let root = staging(&std::env::temp_dir()).unwrap();
        let snaps = root.join("snapshots");
        fs::create_dir(&snaps).unwrap();
        let plugin = crate::platform::InstallPaths::resolve(Some(&root)).plugin_filename;
        let complete_fixture = |path: &Path| {
            fs::create_dir_all(path.join("scripts/neon_ui")).unwrap();
            for rel in essential_bundle_files(plugin) {
                let data = if rel == format!("scripts/{plugin}") {
                    crate::tests::native_plugin_bytes()
                } else {
                    b"-- fixture".to_vec()
                };
                fs::write(path.join(rel), data).unwrap();
            }
            fs::write(path.join("manager"), "manager").unwrap();
            fs::write(path.join("complete"), inventory(path).unwrap()).unwrap();
            assert!(verify_snapshot(path).is_ok());
        };
        let oldest = snaps.join("snap-9-1");
        let latest = snaps.join("snap-100-1");
        complete_fixture(&oldest);
        complete_fixture(&latest);
        let after_rollback = create_snapshot_directory(&snaps, 1).unwrap();
        assert_eq!(snapshot_path_key(&after_rollback).unwrap().0, 101);
        complete_fixture(&after_rollback);
        assert_eq!(
            list_snapshots(&root),
            vec![oldest.clone(), latest.clone(), after_rollback.clone()]
        );
        prune_old_snapshots(&snaps, 2, std::slice::from_ref(&after_rollback)).unwrap();
        assert!(!oldest.exists());
        assert!(latest.exists() && after_rollback.exists());

        let manually_numbered = snaps.join("snap-2-1");
        complete_fixture(&manually_numbered);
        prune_old_snapshots(&snaps, 2, std::slice::from_ref(&manually_numbered)).unwrap();
        assert!(manually_numbered.exists() && after_rollback.exists());
        assert!(!latest.exists());
        assert!(stamp() < stamp());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn orphan_cleanup_and_prune_errors_surface() {
        let base = std::env::temp_dir().join(format!("neon-orphans-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let cfg = base.join("config");
        fs::create_dir_all(base.join(".neon-stage-123")).unwrap();
        fs::create_dir_all(cfg.join(".neon-swap-123-456-0")).unwrap();
        fs::create_dir_all(base.join("snapshots/snap-123-456")).unwrap();
        fs::create_dir_all(base.join("snapshots/snap-123-457")).unwrap();
        fs::write(base.join("snapshots/snap-123-457/complete"), "[]").unwrap();
        fs::create_dir_all(base.join("user-dir")).unwrap();
        cleanup_removable_swaps(&base, &cfg).unwrap();
        assert!(!base.join(".neon-stage-123").exists());
        assert!(!cfg.join(".neon-swap-123-456-0").exists());
        assert!(!base.join("snapshots/snap-123-456").exists());
        assert!(base.join("snapshots/snap-123-457").is_dir());
        assert!(base.join("user-dir").is_dir());
        let not_a_dir = base.join("file");
        fs::write(&not_a_dir, "x").unwrap();
        assert!(prune_old_snapshots(&not_a_dir, MAX_SNAPSHOTS, &[]).is_err());
        assert!(prune_old_snapshots(&base.join("missing"), MAX_SNAPSHOTS, &[]).is_ok());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn recovery_rejects_external_destination_and_scratch_before_mutation() {
        let base = std::env::temp_dir().join(format!("neon-journal-scope-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let root = base.join("install");
        let external = base.join("external");
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(&external).unwrap();
        let config = crate::platform::InstallPaths::resolve(Some(&root)).config_dir;
        fs::create_dir_all(&config).unwrap();
        let managed = config.join("mpv.conf");
        let outside = external.join("user.txt");
        fs::write(&managed, "managed").unwrap();
        fs::write(&outside, "keep").unwrap();
        let scratch = config.join(".neon-swap-123-0");
        fs::create_dir_all(&scratch).unwrap();
        let mut journal = TransactionJournal {
            id: "123".into(),
            phase: "applying".into(),
            entries: vec![JournalEntry {
                dst: managed.clone(),
                backup: scratch.join("old"),
                had_existing: false,
                installed_new: true,
                installed_digest: None,
            }],
            scratch_dirs: vec![external.clone()],
        };
        let journal_path = root.join(JOURNAL_FILE);
        write_atomic(&journal_path, &serde_json::to_vec(&journal).unwrap()).unwrap();
        assert!(recover_interrupted_transaction(&root).is_err());
        assert_eq!(fs::read_to_string(&managed).unwrap(), "managed");
        assert_eq!(fs::read_to_string(&outside).unwrap(), "keep");
        journal.entries[0].dst = outside.clone();
        journal.entries[0].backup = external.join(".neon-swap-123-0/old");
        journal.scratch_dirs = vec![external.join(".neon-swap-123-0")];
        write_atomic(&journal_path, &serde_json::to_vec(&journal).unwrap()).unwrap();
        assert!(recover_interrupted_transaction(&root).is_err());
        assert_eq!(fs::read_to_string(&outside).unwrap(), "keep");
        assert!(journal_path.is_file());
        fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn recovers_interrupted_applying_transaction_from_journal() {
        let base =
            std::env::temp_dir().join(format!("neon-journal-recover-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();

        let config = crate::platform::InstallPaths::resolve(Some(&base)).config_dir;
        let existing_dst = config.join("mpv.conf");
        let new_only_dst = config.join("shaders/new-asset.glsl");
        let scratch = config.join(".neon-swap-crash-0");
        let second_scratch = config.join("shaders/.neon-swap-crash-1");
        fs::create_dir_all(&scratch).unwrap();
        fs::create_dir_all(&second_scratch).unwrap();
        let backup = scratch.join("old");

        // Simulate a crash mid-swap: old mpv.conf moved to backup, new mpv.conf and new-asset installed.
        fs::write(&backup, "previous-mpv-conf").unwrap();
        fs::write(&existing_dst, "half-applied-mpv-conf").unwrap();
        fs::write(&new_only_dst, "orphan-new-file").unwrap();

        let journal = TransactionJournal {
            id: "crash".to_string(),
            phase: "applying".to_string(),
            entries: vec![
                JournalEntry {
                    dst: existing_dst.clone(),
                    backup,
                    had_existing: true,
                    installed_new: true,
                    installed_digest: None,
                },
                JournalEntry {
                    dst: new_only_dst.clone(),
                    backup: second_scratch.join("old"),
                    had_existing: false,
                    installed_new: true,
                    installed_digest: None,
                },
            ],
            scratch_dirs: vec![scratch.clone(), second_scratch.clone()],
        };
        write_atomic(
            &base.join(JOURNAL_FILE),
            &serde_json::to_vec_pretty(&journal).unwrap(),
        )
        .unwrap();

        assert!(recover_interrupted_transaction(&base).unwrap());
        assert_eq!(
            fs::read_to_string(&existing_dst).unwrap(),
            "previous-mpv-conf"
        );
        assert!(!new_only_dst.exists());
        assert!(!scratch.exists());
        assert!(!base.join(JOURNAL_FILE).exists());

        let _ = fs::remove_dir_all(&base);
    }

    fn journal_case(name: &str) -> (PathBuf, PathBuf, PathBuf) {
        let base = std::env::temp_dir().join(format!("neon-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let config = crate::platform::InstallPaths::resolve(Some(&base)).config_dir;
        fs::create_dir_all(&config).unwrap();
        let dst = config.join("mpv.conf");
        (base, config, dst)
    }

    fn write_journal(root: &Path, journal: &TransactionJournal) {
        write_atomic(
            &root.join(JOURNAL_FILE),
            &serde_json::to_vec_pretty(journal).unwrap(),
        )
        .unwrap();
    }

    #[test]
    fn non_replacing_rename_never_clobbers_existing_file() {
        let (base, _, dst) = journal_case("rename-vacant");
        let src = base.join("src");
        fs::write(&dst, "user").unwrap();
        fs::write(&src, "manager").unwrap();
        assert!(rename_vacant(&src, &dst).is_err());
        assert_eq!(fs::read_to_string(&dst).unwrap(), "user");
        assert_eq!(fs::read_to_string(&src).unwrap(), "manager");
        fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn recovery_preserves_new_edits_instead_of_overwriting_them() {
        for staged_new in [true, false] {
            let (base, config, dst) = journal_case(if staged_new {
                "recovery-new-file"
            } else {
                "recovery-edited-file"
            });
            let scratch = config.join(".neon-swap-conflict-0");
            fs::create_dir_all(&scratch).unwrap();
            let old = scratch.join("old");
            fs::write(&old, "prior contents").unwrap();
            fs::write(&dst, "user changed it").unwrap();
            if staged_new {
                fs::write(scratch.join("new"), "manager contents").unwrap();
            }
            write_journal(
                &base,
                &TransactionJournal {
                    id: "conflict".into(),
                    phase: "applying".into(),
                    entries: vec![JournalEntry {
                        dst: dst.clone(),
                        backup: old.clone(),
                        had_existing: true,
                        installed_new: true,
                        installed_digest: Some(crate::settings::content_sha256("manager contents")),
                    }],
                    scratch_dirs: vec![scratch],
                },
            );
            assert!(
                recover_interrupted_transaction(&base)
                    .unwrap_err()
                    .contains("changed during the transaction")
            );
            assert_eq!(fs::read_to_string(&dst).unwrap(), "user changed it");
            assert_eq!(fs::read_to_string(&old).unwrap(), "prior contents");
            assert!(has_transaction_journal(&base));
            fs::remove_dir_all(base).unwrap();
        }
    }

    #[test]
    fn absent_settings_guard_rejects_newly_created_file() {
        let (base, config, _) = journal_case("settings-created");
        let stage = staging(&base).unwrap();
        let settings = config.join("neon.toml");
        fs::write(&settings, "user contents").unwrap();
        fs::write(stage.join("neon.toml"), "new install").unwrap();
        assert!(apply_staged_config_with_guard(&stage, &base, &config, Some("")).is_err());
        assert_eq!(fs::read_to_string(&settings).unwrap(), "user contents");
        assert!(!has_transaction_journal(&base));
        fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn recovery_rejects_duplicate_destinations_without_deleting() {
        let (base, config, dst) = journal_case("journal-duplicate");
        fs::write(&dst, "keep").unwrap();
        let scratch = [config.join(".neon-swap-7-0"), config.join(".neon-swap-7-1")];
        for dir in &scratch {
            fs::create_dir_all(dir).unwrap();
        }
        fs::write(scratch[1].join("old"), "old").unwrap();
        write_journal(
            &base,
            &TransactionJournal {
                id: "7".into(),
                phase: "applying".into(),
                entries: vec![
                    JournalEntry {
                        dst: dst.clone(),
                        backup: scratch[0].join("old"),
                        had_existing: false,
                        installed_new: true,
                        installed_digest: None,
                    },
                    JournalEntry {
                        dst: dst.clone(),
                        backup: scratch[1].join("old"),
                        had_existing: true,
                        installed_new: true,
                        installed_digest: None,
                    },
                ],
                scratch_dirs: scratch.to_vec(),
            },
        );
        let result = recover_interrupted_transaction(&base);
        let kept = fs::read_to_string(&dst).unwrap();
        let journal_kept = base.join(JOURNAL_FILE).is_file();
        let _ = fs::remove_dir_all(&base);
        assert!(result.is_err());
        assert_eq!(kept, "keep");
        assert!(journal_kept);
    }

    #[test]
    fn recovery_keeps_journal_when_backup_is_missing() {
        let (base, config, dst) = journal_case("journal-missing-backup");
        fs::write(&dst, "half-applied").unwrap();
        let scratch = config.join(".neon-swap-8-0");
        fs::create_dir_all(&scratch).unwrap();
        write_journal(
            &base,
            &TransactionJournal {
                id: "8".into(),
                phase: "applying".into(),
                entries: vec![JournalEntry {
                    dst: dst.clone(),
                    backup: scratch.join("old"),
                    had_existing: true,
                    installed_new: true,
                    installed_digest: None,
                }],
                scratch_dirs: vec![scratch],
            },
        );
        let result = recover_interrupted_transaction(&base);
        let kept = fs::read_to_string(&dst).unwrap();
        let journal_kept = base.join(JOURNAL_FILE).is_file();
        let _ = fs::remove_dir_all(&base);
        assert!(result.is_err());
        assert_eq!(kept, "half-applied");
        assert!(journal_kept);
    }

    #[test]
    fn recovery_restores_backup_created_after_plan() {
        let (base, config, dst) = journal_case("journal-late-backup");
        fs::write(&dst, "new").unwrap();
        let scratch = config.join(".neon-swap-9-0");
        fs::create_dir_all(&scratch).unwrap();
        fs::write(scratch.join("old"), "user-created").unwrap();
        write_journal(
            &base,
            &TransactionJournal {
                id: "9".into(),
                phase: "applying".into(),
                entries: vec![JournalEntry {
                    dst: dst.clone(),
                    backup: scratch.join("old"),
                    had_existing: false,
                    installed_new: true,
                    installed_digest: None,
                }],
                scratch_dirs: vec![scratch],
            },
        );
        let result = recover_interrupted_transaction(&base);
        let restored = fs::read_to_string(&dst).unwrap();
        let _ = fs::remove_dir_all(&base);
        assert!(result.unwrap());
        assert_eq!(restored, "user-created");
    }

    #[test]
    fn committed_recovery_keeps_backup_when_destination_is_missing() {
        let (base, config, dst) = journal_case("journal-committed-missing");
        let scratch = config.join(".neon-swap-10-0");
        fs::create_dir_all(&scratch).unwrap();
        fs::write(scratch.join("old"), "only-copy").unwrap();
        write_journal(
            &base,
            &TransactionJournal {
                id: "10".into(),
                phase: "committed".into(),
                entries: vec![JournalEntry {
                    dst,
                    backup: scratch.join("old"),
                    had_existing: true,
                    installed_new: true,
                    installed_digest: None,
                }],
                scratch_dirs: vec![scratch.clone()],
            },
        );
        let result = recover_interrupted_transaction(&base);
        let backup_kept = scratch.join("old").is_file();
        let journal_kept = base.join(JOURNAL_FILE).is_file();
        let _ = fs::remove_dir_all(&base);
        assert!(result.is_err());
        assert!(backup_kept);
        assert!(journal_kept);
    }

    #[test]
    fn receipt_rejects_noncanonical_duplicate_and_linked_paths() {
        let base =
            std::env::temp_dir().join(format!("neon-receipt-hostile-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let cfg = base.join("config");
        fs::create_dir_all(&cfg).unwrap();
        for body in [
            r#"{"schema_version":1,"config_files":["scripts/modernz.lua","scripts/./modernz.lua"],"runtime_files":[]}"#,
            r#"{"schema_version":1,"config_files":["scripts\\modernz.lua"],"runtime_files":[]}"#,
            r#"{"schema_version":1,"config_files":["scripts/modernz.lua "],"runtime_files":[]}"#,
            r#"{"schema_version":1,"config_files":["scripts/Modernz.lua","scripts/modernz.lua"],"runtime_files":[]}"#,
        ] {
            fs::write(ownership_path(&cfg), body).unwrap();
            assert!(load_ownership(&cfg).is_err(), "{body}");
        }
        fs::write(ownership_path(&cfg), vec![b' '; 1_048_577]).unwrap();
        assert!(load_ownership(&cfg).is_err());
        let _ = fs::remove_dir_all(&base);
    }

    #[cfg(unix)]
    #[test]
    fn receipt_rejects_broken_symlink_instead_of_falling_back() {
        let base = std::env::temp_dir().join(format!("neon-receipt-link-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let cfg = base.join("config");
        fs::create_dir_all(&cfg).unwrap();
        std::os::unix::fs::symlink(base.join("missing.json"), ownership_path(&cfg)).unwrap();
        let result = load_ownership(&cfg);
        let _ = fs::remove_dir_all(&base);
        assert!(result.is_err());
    }

    #[test]
    fn orphan_cleanup_preserves_user_prefixed_directories() {
        let base = std::env::temp_dir().join(format!("neon-orphan-user-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let cfg = base.join("config");
        for dir in [
            base.join(".neon-stage-important"),
            base.join(".neon-stage-123456789-4242"),
            cfg.join(".neon-swap-keep"),
            cfg.join("scripts/.neon-swap-123-456-0"),
            base.join("snapshots/snap-backup"),
            base.join("snapshots/snap-123-456"),
        ] {
            fs::create_dir_all(dir).unwrap();
        }
        fs::create_dir_all(base.join(".neon-stage-123-456")).unwrap();
        fs::write(base.join(".neon-stage-123-456/personal.txt"), "keep").unwrap();
        cleanup_removable_swaps(&base, &cfg).unwrap();
        assert!(base.join(".neon-stage-123-456/personal.txt").is_file());
        assert!(base.join(".neon-stage-important").is_dir());
        assert!(!base.join(".neon-stage-123456789-4242").exists());
        assert!(cfg.join(".neon-swap-keep").is_dir());
        assert!(!cfg.join("scripts/.neon-swap-123-456-0").exists());
        assert!(base.join("snapshots/snap-backup").is_dir());
        assert!(!base.join("snapshots/snap-123-456").exists());
        let _ = fs::remove_dir_all(&base);
    }

    #[cfg(unix)]
    #[test]
    fn snapshot_refuses_redirected_snapshots_directory() {
        let base = std::env::temp_dir().join(format!("neon-snapshot-link-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let cfg = base.join("config");
        let external = base.join("external");
        fs::create_dir_all(&cfg).unwrap();
        fs::create_dir_all(external.join("snap-123-456")).unwrap();
        fs::write(cfg.join("mpv.conf"), "old").unwrap();
        std::os::unix::fs::symlink(&external, base.join("snapshots")).unwrap();
        let result = create_snapshot(&base, &cfg);
        let external_kept = external.join("snap-123-456").is_dir();
        let cleanup = cleanup_removable_swaps(&base, &cfg);
        let external_kept_after = external.join("snap-123-456").is_dir();
        let _ = fs::remove_dir_all(&base);
        assert!(result.is_err());
        assert!(external_kept);
        assert!(cleanup.is_err());
        assert!(external_kept_after);
    }

    #[test]
    fn snapshot_refuses_directory_in_place_of_receipt_file() {
        let base =
            std::env::temp_dir().join(format!("neon-snapshot-dir-file-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let cfg = base.join("config");
        fs::create_dir_all(cfg.join("scripts/modernz.lua")).unwrap();
        fs::write(
            ownership_path(&cfg),
            r#"{"schema_version":1,"config_files":["scripts/modernz.lua"],"runtime_files":[]}"#,
        )
        .unwrap();
        let result = create_snapshot(&base, &cfg);
        let _ = fs::remove_dir_all(&base);
        assert!(result.is_err());
    }

    #[test]
    fn x02_guard_aborts_stale_swap_on_concurrent_save_and_retry_succeeds() {
        let base = std::env::temp_dir().join(format!("neon-x02-café-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let cfg = base.join("portable_config");
        let stage = base.join("staging");
        fs::create_dir_all(&cfg).unwrap();
        fs::create_dir_all(&stage).unwrap();

        let original =
            "\u{feff}schema_version = 2\r\n# user comment\r\n[subtitles]\r\nfont_size = 40\r\n";
        let newer =
            "\u{feff}schema_version = 2\r\n# notepad save\r\n[subtitles]\r\nfont_size = 48\r\n";
        let stale_update =
            "\u{feff}schema_version = 2\r\n# stale\r\n[subtitles]\r\nfont_size = 44\r\n";

        let toml_path = cfg.join("neon.toml");
        let mpv_conf = cfg.join("mpv.conf");
        fs::write(&toml_path, original).unwrap();
        fs::write(&mpv_conf, "old-mpv-conf").unwrap();
        fs::write(stage.join("neon.toml"), stale_update).unwrap();
        fs::write(stage.join("mpv.conf"), "stale-mpv-conf").unwrap();

        let expected = crate::settings::content_sha256(original);
        let editor_tmp = cfg.join("neon.toml.editor-tmp");
        fs::write(&editor_tmp, newer).unwrap();
        fs::rename(&editor_tmp, &toml_path).unwrap();

        let plan = [
            (Some(stage.join("mpv.conf")), mpv_conf.clone()),
            (Some(stage.join("neon.toml")), toml_path.clone()),
        ];
        assert!(swap_with_journal(&base, &cfg, &plan, Some((&toml_path, &expected))).is_err());
        assert_eq!(fs::read_to_string(&toml_path).unwrap(), newer);
        assert_eq!(fs::read_to_string(&mpv_conf).unwrap(), "old-mpv-conf");
        assert!(!base.join(JOURNAL_FILE).exists());

        let fresh_expected = crate::settings::content_sha256(newer);
        fs::write(stage.join("mpv.conf"), "fresh-mpv-conf").unwrap();
        fs::write(stage.join("neon.toml"), newer).unwrap();
        swap_with_journal(&base, &cfg, &plan, Some((&toml_path, &fresh_expected))).unwrap();
        assert_eq!(fs::read_to_string(&toml_path).unwrap(), newer);
        assert_eq!(fs::read_to_string(&mpv_conf).unwrap(), "fresh-mpv-conf");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn read_only_binding_revision_distinguishes_absent_empty_and_edited_overrides() {
        let base = std::env::temp_dir().join(format!("neon-bindings-guard-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let binding = base.join("user-input.conf");
        let target = base.join("input.conf");
        let stage = base.join("stage-input");
        fs::write(&target, b"old generated input").unwrap();
        fs::write(&stage, b"new generated input").unwrap();
        let plan = [(Some(stage), target.clone())];
        let empty = crate::settings::content_sha256("");
        fs::write(&binding, b"").unwrap();
        assert!(swap_with_journal_guarded(&base, &base, &plan, None, Some("")).is_err());
        assert_eq!(fs::read(&target).unwrap(), b"old generated input");
        fs::write(&binding, b"F8 show-text changed").unwrap();
        assert!(swap_with_journal_guarded(&base, &base, &plan, None, Some(&empty)).is_err());
        assert_eq!(fs::read(&target).unwrap(), b"old generated input");
        assert_eq!(fs::read(&binding).unwrap(), b"F8 show-text changed");
        assert!(!base.join(JOURNAL_FILE).exists());
        let expected = crate::settings::content_sha256("F8 show-text changed");
        swap_with_journal_guarded(&base, &base, &plan, None, Some(&expected)).unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"new generated input");
        assert_eq!(fs::read(&binding).unwrap(), b"F8 show-text changed");
        fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn x02_guard_aborts_when_neon_toml_deleted_before_swap() {
        let base = std::env::temp_dir().join(format!("neon-x02-del-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let cfg = base.join("portable_config");
        let stage = base.join("staging");
        fs::create_dir_all(&cfg).unwrap();
        fs::create_dir_all(&stage).unwrap();
        let toml_path = cfg.join("neon.toml");
        let mpv_conf = cfg.join("mpv.conf");
        fs::write(&mpv_conf, "old").unwrap();
        fs::write(stage.join("mpv.conf"), "new").unwrap();
        fs::write(stage.join("neon.toml"), "schema_version = 2\n").unwrap();
        let plan = [
            (Some(stage.join("mpv.conf")), mpv_conf.clone()),
            (Some(stage.join("neon.toml")), toml_path.clone()),
        ];
        assert!(
            swap_with_journal(&base, &cfg, &plan, Some((&toml_path, &"0".repeat(64)))).is_err()
        );
        assert_eq!(fs::read_to_string(&mpv_conf).unwrap(), "old");
        assert!(!toml_path.exists());
        let _ = fs::remove_dir_all(&base);
    }

    #[cfg(windows)]
    #[test]
    fn u14_locked_dll_aborts_swap_without_mixed_generation_and_retry_succeeds() {
        use std::os::windows::fs::OpenOptionsExt;

        let base = std::env::temp_dir().join(format!("neon-u14-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let cfg = base.join("portable_config");
        let scripts = cfg.join("scripts");
        let stage = base.join("staging");
        fs::create_dir_all(&scripts).unwrap();
        fs::create_dir_all(stage.join("scripts")).unwrap();
        let dll = scripts.join("neon.dll");
        let toml = cfg.join("neon.toml");
        fs::write(&dll, "genA-dll").unwrap();
        fs::write(&toml, "genA-toml").unwrap();
        fs::write(
            ownership_path(&cfg),
            r#"{"schema_version":1,"config_files":["scripts/neon.dll"],"runtime_files":[]}"#,
        )
        .unwrap();
        fs::write(stage.join("scripts/neon.dll"), "genB-dll").unwrap();
        fs::write(stage.join("neon.toml"), "genB-toml").unwrap();

        let lock = fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(&dll)
            .unwrap();
        let err = apply_staged_config(&stage, &base, &cfg).unwrap_err();
        assert!(err.contains("Close mpv"), "{err}");
        assert_eq!(fs::read_to_string(&dll).unwrap(), "genA-dll");
        assert_eq!(fs::read_to_string(&toml).unwrap(), "genA-toml");
        drop(lock);

        apply_staged_config(&stage, &base, &cfg).unwrap();
        assert_eq!(fs::read_to_string(&dll).unwrap(), "genB-dll");
        assert_eq!(fs::read_to_string(&toml).unwrap(), "genB-toml");
        let _ = fs::remove_dir_all(&base);
    }
}
