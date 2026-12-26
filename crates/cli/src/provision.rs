use std::collections::{BTreeMap, HashSet};
use std::fs::File;
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
#[cfg(not(windows))]
use std::process::Command;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use neon_core::config::{HardwareTier, UpdateChannel};
use neon_core::manifest::{Manifest, ManifestAsset};
use sha2::{Digest, Sha256};

use crate::platform::InstallPaths;
use crate::ui;

pub const EMBEDDED_MANIFEST: &str = include_str!("../../../manifest.json");
pub const DEFAULT_MAX_EXTRACT_BYTES: u64 = 512 * 1024 * 1024;
const NEON_RELEASES_BASE: &str = "https://github.com/EithonX/mpv-neon/releases";
const NEON_RELEASES_API: &str =
    "https://api.github.com/repos/EithonX/mpv-neon/releases?per_page=100";

fn tool_bin_name(name: &str, windows: bool) -> String {
    let has_exe = name
        .get(name.len().saturating_sub(4)..)
        .is_some_and(|suffix| suffix.eq_ignore_ascii_case(".exe"));
    if windows && !has_exe {
        format!("{name}.exe")
    } else {
        name.to_string()
    }
}

pub fn resolve_tool(root_dir: &Path, name: &str) -> PathBuf {
    let bin_name = tool_bin_name(name, cfg!(target_os = "windows"));
    let local = root_dir.join(&bin_name);
    if local.is_file() {
        return local;
    }
    PathBuf::from(bin_name)
}

pub fn verify_sha256(bytes: &[u8], expected_hex: &str) -> Result<(), String> {
    if expected_hex.trim().len() != 64
        || !expected_hex.trim().bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Err("Missing or malformed SHA-256".into());
    }
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let actual = hex::encode(hasher.finalize());
    if !actual.eq_ignore_ascii_case(expected_hex.trim()) {
        return Err(format!(
            "SHA-256 mismatch: expected {}, got {}",
            expected_hex.trim(),
            actual
        ));
    }
    Ok(())
}

pub fn validate_relative_path(raw: &str) -> Result<PathBuf, String> {
    let normalized = raw.replace('\\', "/");
    if normalized.starts_with('/') || normalized.contains(':') {
        return Err(format!("Unsafe absolute path in archive: {raw}"));
    }
    let path = Path::new(&normalized);
    let mut clean = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::Normal(part) => clean.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(format!("Path traversal blocked in archive: {raw}"));
            }
        }
    }
    if clean.as_os_str().is_empty() {
        return Err(format!("Empty archive entry path: {raw}"));
    }
    Ok(clean)
}

fn archive_entry_key(path: &Path) -> String {
    let key = path.to_string_lossy().replace('\\', "/");
    #[cfg(target_os = "windows")]
    {
        key.to_ascii_lowercase()
    }
    #[cfg(not(target_os = "windows"))]
    {
        key
    }
}

#[derive(Default)]
struct ArchiveEntryTracker {
    files: HashSet<String>,
    dirs: HashSet<String>,
}

impl ArchiveEntryTracker {
    fn record(&mut self, key: String, is_dir: bool) -> bool {
        if is_dir {
            if self.files.contains(&key) {
                return true;
            }
            self.dirs.insert(key);
            false
        } else if self.dirs.contains(&key) || self.files.contains(&key) {
            true
        } else {
            self.files.insert(key);
            false
        }
    }
}

pub fn extract_zip_safe(
    archive_path: &Path,
    dest_dir: &Path,
    max_bytes: u64,
) -> Result<u64, String> {
    let file = File::open(archive_path).map_err(|e| format!("open zip: {e}"))?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| format!("read zip: {e}"))?;
    if archive.has_duplicate_names() {
        return Err("Duplicate zip entry rejected".into());
    }
    std::fs::create_dir_all(dest_dir).map_err(|e| format!("mkdir dest: {e}"))?;

    let mut total_written: u64 = 0;
    let mut tracker = ArchiveEntryTracker::default();
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|e| format!("zip entry: {e}"))?;
        let entry_name = entry.name().map_or_else(
            |_| "<invalid utf-8>".to_string(),
            std::borrow::Cow::into_owned,
        );
        let Some(enclosed) = entry.enclosed_name() else {
            return Err(format!("Unsafe zip path rejected: {entry_name}"));
        };
        if entry.is_symlink() {
            return Err(format!("Symlink rejected in zip: {entry_name}"));
        }
        if tracker.record(archive_entry_key(&enclosed), entry.is_dir()) {
            return Err(format!("Duplicate zip entry rejected: {entry_name}"));
        }
        let out_path = dest_dir.join(enclosed);
        if entry.is_dir() {
            std::fs::create_dir_all(&out_path).map_err(|e| format!("mkdir: {e}"))?;
            continue;
        }
        if let Some(parent) = out_path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("mkdir: {e}"))?;
        }
        let mut out = File::create(&out_path).map_err(|e| format!("create file: {e}"))?;
        total_written = copy_with_limit(&mut entry, &mut out, total_written, max_bytes)?;
    }
    Ok(total_written)
}

pub fn extract_zip_member_safe(
    archive_bytes: &[u8],
    member_path: &str,
    dest_file: &Path,
    max_bytes: u64,
) -> Result<u64, String> {
    let cursor = io::Cursor::new(archive_bytes);
    let mut archive = zip::ZipArchive::new(cursor).map_err(|e| format!("read zip: {e}"))?;
    if archive.has_duplicate_names() {
        return Err(format!("Duplicate zip entry rejected: {member_path}"));
    }
    let mut entry = archive
        .by_name(member_path)
        .map_err(|e| format!("zip member '{member_path}' missing: {e}"))?;
    if entry.enclosed_name().is_none() || entry.is_symlink() {
        return Err(format!("Unsafe zip member rejected: {member_path}"));
    }
    if let Some(parent) = dest_file.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("mkdir: {e}"))?;
    }
    let mut out = File::create(dest_file).map_err(|e| format!("create file: {e}"))?;
    copy_with_limit(&mut entry, &mut out, 0, max_bytes)
}

#[cfg(any(windows, test))]
pub fn extract_7z_safe(
    archive_path: &Path,
    dest_dir: &Path,
    max_bytes: u64,
) -> Result<u64, String> {
    std::fs::create_dir_all(dest_dir).map_err(|e| format!("mkdir dest: {e}"))?;
    let mut total_written: u64 = 0;
    let mut tracker = ArchiveEntryTracker::default();

    let archive =
        File::open(archive_path).map_err(|e| format!("open {}: {e}", archive_path.display()))?;
    let limits = sevenz_rust2::ExtractLimits::new()
        .max_total_size(max_bytes)
        .max_entries(16_384)
        .max_memory_kb(256 * 1024);
    sevenz_rust2::decompress_with_extract_fn_and_limits(
        archive,
        dest_dir,
        limits,
        |entry, reader, _| {
            let rel = validate_relative_path(entry.name())
                .map_err(|e| sevenz_rust2::Error::Other(std::borrow::Cow::Owned(e)))?;
            if (entry.windows_attributes & 0x0400) != 0 {
                return Err(sevenz_rust2::Error::Other(std::borrow::Cow::Owned(
                    format!("Symlink/reparse point rejected in 7z: {}", entry.name()),
                )));
            }
            if tracker.record(archive_entry_key(&rel), entry.is_directory()) {
                return Err(sevenz_rust2::Error::Other(std::borrow::Cow::Owned(
                    format!("Duplicate 7z entry rejected: {}", entry.name()),
                )));
            }
            let out_path = dest_dir.join(rel);
            if entry.is_directory() {
                std::fs::create_dir_all(&out_path).map_err(|e| {
                    sevenz_rust2::Error::Other(std::borrow::Cow::Owned(e.to_string()))
                })?;
                return Ok(true);
            }
            if let Some(parent) = out_path.parent() {
                std::fs::create_dir_all(parent).map_err(|e| {
                    sevenz_rust2::Error::Other(std::borrow::Cow::Owned(e.to_string()))
                })?;
            }
            let mut out = File::create(&out_path)
                .map_err(|e| sevenz_rust2::Error::Other(std::borrow::Cow::Owned(e.to_string())))?;
            total_written = copy_with_limit(reader, &mut out, total_written, max_bytes)
                .map_err(|e| sevenz_rust2::Error::Other(std::borrow::Cow::Owned(e)))?;
            Ok(true)
        },
    )
    .map_err(|e| format!("7z extraction failed: {e}"))?;

    Ok(total_written)
}

fn copy_with_limit<R: Read + ?Sized, W: Write>(
    reader: &mut R,
    writer: &mut W,
    mut total: u64,
    max_bytes: u64,
) -> Result<u64, String> {
    let mut buf = [0u8; 16 * 1024];
    loop {
        let n = reader
            .read(&mut buf)
            .map_err(|e| format!("read error: {e}"))?;
        if n == 0 {
            break;
        }
        total = total.saturating_add(n as u64);
        if total > max_bytes {
            return Err(format!(
                "Archive extraction exceeded safety limit of {max_bytes} bytes"
            ));
        }
        writer
            .write_all(&buf[..n])
            .map_err(|e| format!("write error: {e}"))?;
    }
    Ok(total)
}

fn http_agent() -> &'static ureq::Agent {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    AGENT.get_or_init(|| {
        let background = std::env::var("NEON_BACKGROUND_PROBE").as_deref() == Ok("1");
        ureq::Agent::config_builder()
            .timeout_global(background.then_some(Duration::from_secs(6)))
            .timeout_connect(Some(Duration::from_secs(15)))
            .timeout_recv_response(Some(Duration::from_secs(30)))
            .timeout_recv_body(Some(Duration::from_secs(600)))
            .build()
            .new_agent()
    })
}

#[derive(Debug, Clone, Default)]
pub struct ProvisionSummary {
    pub count: usize,
    pub downloaded_count: usize,
    pub total_bytes: u64,
    pub elapsed_secs: f64,
}

pub fn format_size(bytes: u64) -> String {
    const MIB: f64 = 1024.0 * 1024.0;
    const KIB: f64 = 1024.0;
    if bytes >= 1024 * 1024 {
        format!("{:.1} MiB", bytes as f64 / MIB)
    } else if bytes >= 1024 {
        format!("{:.0} KiB", bytes as f64 / KIB)
    } else {
        format!("{bytes} B")
    }
}

fn render_progress(
    phase: &str,
    label: &str,
    downloaded: u64,
    total: Option<u64>,
    elapsed_secs: f64,
) {
    let rate = if elapsed_secs > 0.05 {
        downloaded as f64 / elapsed_secs
    } else {
        0.0
    };
    let speed = format!("{}/s", format_size(neon_core::nonneg_u64(rate)));
    let detail = if let Some(tot) = total
        && tot > 0
    {
        let pct = usize::try_from(neon_core::nonneg_u64(
            (downloaded.min(tot) as f64 / tot as f64) * 100.0,
        ))
        .unwrap_or(100)
        .min(100);
        let filled = (pct * 16) / 100;
        let bar = format!("{}{}", "█".repeat(filled), "░".repeat(16 - filled));
        format!(
            "{label} [{bar}] {:>3}%  {} / {}  {speed}",
            pct,
            format_size(downloaded),
            format_size(tot)
        )
    } else {
        format!("{label} {}  {speed}", format_size(downloaded))
    };
    ui::status_live(phase, &detail);
}

pub fn download_bytes_labeled(
    url: &str,
    phase: Option<&str>,
    label: Option<&str>,
) -> Result<Vec<u8>, String> {
    let mut req = http_agent().get(url).header("User-Agent", "neon-cli/0.1");
    if url.starts_with("https://api.github.com/")
        && let Ok(token) = std::env::var("GITHUB_TOKEN")
        && !token.trim().is_empty()
    {
        req = req.header("Authorization", &format!("Bearer {}", token.trim()));
    }
    let mut resp = req.call().map_err(|e| {
        ui::clear_live();
        if url.starts_with("https://api.github.com/")
            && (matches!(e, ureq::Error::StatusCode(403 | 429))
                || e.to_string().contains("403")
                || e.to_string().contains("429"))
        {
            format!(
                "HTTP GET {url} failed: {e} (GitHub API rate limit may be exceeded; set GITHUB_TOKEN or retry later)"
            )
        } else {
            format!("HTTP GET {url} failed: {e}")
        }
    })?;
    let total = resp
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<u64>().ok());
    let limit = if url.ends_with("/SHA256SUMS.txt") {
        256 * 1024
    } else if url.starts_with(NEON_RELEASES_API) {
        8 * 1024 * 1024
    } else {
        DEFAULT_MAX_EXTRACT_BYTES
    };
    if total.is_some_and(|len| len > limit) {
        ui::clear_live();
        return Err("Download exceeds size limit".into());
    }

    let mut reader = resp.body_mut().as_reader();
    let mut buf = Vec::with_capacity(total.unwrap_or(0).min(16 * 1024 * 1024) as usize);
    let mut chunk = vec![0u8; 32 * 1024].into_boxed_slice();
    let started = Instant::now();
    let mut last_draw = Instant::now()
        .checked_sub(Duration::from_secs(1))
        .unwrap_or_else(Instant::now);
    loop {
        let n = reader.read(&mut chunk).map_err(|e| {
            ui::clear_live();
            format!("Read body {url} failed: {e}")
        })?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
        if buf.len() as u64 > limit {
            ui::clear_live();
            return Err("Download exceeds size limit".into());
        }
        if let (Some(ph), Some(name)) = (phase, label)
            && ui::is_tty()
            && last_draw.elapsed() >= Duration::from_millis(125)
        {
            render_progress(
                ph,
                name,
                buf.len() as u64,
                total,
                started.elapsed().as_secs_f64(),
            );
            last_draw = Instant::now();
        }
    }
    if phase.is_some() && label.is_some() {
        ui::clear_live();
    }
    if total.is_some_and(|len| len != buf.len() as u64) {
        return Err(format!(
            "Download from {url} was truncated ({} of {} bytes)",
            buf.len(),
            total.unwrap_or_default()
        ));
    }
    Ok(buf)
}

pub fn download_bytes(url: &str) -> Result<Vec<u8>, String> {
    download_bytes_labeled(url, None, None)
}

#[derive(Default, serde::Serialize, serde::Deserialize)]
pub struct Versions {
    files: BTreeMap<String, (String, String)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    release_tag: Option<String>,
    #[serde(skip)]
    force: bool,
}

pub fn digest(path: &Path) -> Result<String, String> {
    let mut file = File::open(path).map_err(|e| format!("open {}: {e}", path.display()))?;
    let mut hash = Sha256::new();
    let mut buf = vec![0; 65536].into_boxed_slice();
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|e| format!("read {}: {e}", path.display()))?;
        if n == 0 {
            return Ok(hex::encode(hash.finalize()));
        }
        hash.update(&buf[..n]);
    }
}

impl Versions {
    pub fn load(paths: &InstallPaths, force: bool) -> Self {
        let mut state: Self = std::fs::read(paths.config_dir.join("installed-versions.json"))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        state.force = force;
        state
    }

    pub fn record_install(&mut self) -> Result<(), String> {
        let exe = std::env::current_exe().map_err(|e| format!("locate current executable: {e}"))?;
        let source = std::env::var("NEON_BUNDLE_SHA256")
            .ok()
            .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
            .map_or_else(
                || env!("CARGO_PKG_VERSION").into(),
                |s| s.to_ascii_lowercase(),
            );
        self.release_tag = (source.len() == 64)
            .then(|| {
                std::env::var("NEON_BUNDLE_TAG")
                    .ok()
                    .filter(|tag| valid_release_tag(tag))
            })
            .flatten();
        self.record("neon", source, &exe)
    }

    pub fn save(&self, stage: &Path) -> Result<(), String> {
        let json = serde_json::to_vec_pretty(self)
            .map_err(|e| format!("serialize installed versions: {e}"))?;
        std::fs::write(stage.join("installed-versions.json"), json).map_err(|e| {
            format!(
                "write {}: {e}",
                stage.join("installed-versions.json").display()
            )
        })
    }

    pub fn source(&self, key: &str) -> Option<&str> {
        self.files.get(key).map(|(source, _)| source.as_str())
    }

    pub fn release_tag(&self) -> Option<&str> {
        self.release_tag
            .as_deref()
            .filter(|tag| valid_release_tag(tag))
    }

    pub fn record_bundle(&mut self, stage: &Path, plugin: &str) -> Result<(), String> {
        let source = self
            .source("neon")
            .ok_or("Missing release receipt")?
            .to_owned();
        let folder = stage.join("scripts/neon_ui");
        for item in std::fs::read_dir(folder).map_err(|e| e.to_string())? {
            let path = item.map_err(|e| e.to_string())?.path();
            if path.is_file() {
                let name = path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .ok_or("Invalid UI filename")?;
                self.record(&format!("scripts/neon_ui/{name}"), source.clone(), &path)?;
            }
        }
        let adapter = "scripts/thumbfast.lua";
        if stage.join(adapter).is_file() {
            self.record(adapter, source.clone(), &stage.join(adapter))?;
        }
        let key = format!("scripts/{plugin}");
        self.record(&key, source, &stage.join(&key))
    }

    pub fn intact(&self, paths: &InstallPaths) -> bool {
        if !self
            .files
            .contains_key(&format!("scripts/{}", paths.plugin_filename))
            || !self.files.contains_key("scripts/neon_ui/main.lua")
        {
            return false;
        }
        self.files.iter().all(|(key, (source, _))| {
            let name = Path::new(key);
            if !name
                .components()
                .all(|c| matches!(c, std::path::Component::Normal(_)))
            {
                return false;
            }
            let file = if key == "neon" {
                let Ok(exe) = std::env::current_exe() else {
                    return false;
                };
                exe
            } else if cfg!(windows) && key.ends_with(".exe") {
                paths.root_dir.join(key)
            } else {
                paths.config_dir.join(key)
            };
            !file.is_symlink() && self.current(key, source, &file)
        })
    }

    pub fn mismatched(&self, paths: &InstallPaths) -> Vec<String> {
        let mut damaged = Vec::new();
        for (key, (source, _)) in &self.files {
            if key == "neon" {
                continue;
            }
            let name = Path::new(key);
            if !name
                .components()
                .all(|c| matches!(c, std::path::Component::Normal(_)))
            {
                damaged.push(key.clone());
                continue;
            }
            let file = if cfg!(windows) && key.ends_with(".exe") {
                paths.root_dir.join(key)
            } else {
                paths.config_dir.join(key)
            };
            if file.is_symlink() || !self.current(key, source, &file) {
                damaged.push(key.clone());
            }
        }
        damaged.sort();
        damaged
    }

    fn current(&self, key: &str, source: &str, file: &Path) -> bool {
        !self.force
            && self.files.get(key).is_some_and(|(id, hash)| {
                id == source && digest(file).is_ok_and(|actual| &actual == hash)
            })
    }

    fn record(&mut self, key: &str, source: String, file: &Path) -> Result<(), String> {
        self.files.insert(key.into(), (source, digest(file)?));
        Ok(())
    }
}

pub fn provision_manifest_assets(
    manifest: &Manifest,
    tier: HardwareTier,
    stage: &Path,
    paths: &InstallPaths,
    versions: &mut Versions,
) -> Result<ProvisionSummary, String> {
    let started = Instant::now();
    ui::status_live("Assets", "checking manifest...");
    let assets: Vec<&ManifestAsset> = manifest
        .assets_for_tier(tier)
        .into_iter()
        .filter(|asset| {
            let supported = validate_relative_path(&asset.dest).is_ok_and(|rel| {
                ["scripts", "fonts", "shaders"]
                    .iter()
                    .any(|root| rel.starts_with(root))
                    && rel.components().count() >= 2
            }) && asset.url.starts_with("https://")
                && asset.sha256.len() == 64
                && asset.sha256.bytes().all(|b| b.is_ascii_hexdigit());
            if !supported {
                ui::phase_warn(
                    "Assets",
                    &format!("skipping unsupported manifest asset {}", asset.id),
                );
            }
            supported
        })
        .collect();
    let mut downloaded_count = 0usize;
    let mut total_bytes = 0u64;
    let mut groups: BTreeMap<&str, Vec<&ManifestAsset>> = BTreeMap::new();
    for asset in &assets {
        groups.entry(&asset.url).or_default().push(asset);
    }
    for (url, group) in groups {
        let mut payload = None;
        for asset in group {
            let rel = validate_relative_path(&asset.dest)?;
            let dest = stage.join(&rel);
            let installed = paths.config_dir.join(&rel);
            let source = format!("{}:{:?}", asset.sha256, asset.archive_member);
            std::fs::create_dir_all(dest.parent().unwrap())
                .map_err(|e| format!("mkdir for {}: {e}", dest.display()))?;
            if versions.current(&asset.dest, &source, &installed) {
                ui::status_live("Assets", &format!("verifying {}...", asset.dest));
                std::fs::copy(&installed, &dest)
                    .map_err(|e| format!("copy {}: {e}", installed.display()))?;
            } else {
                if payload.is_none() {
                    let url_name = url.rsplit('/').next().unwrap_or(&asset.id);
                    let data = download_bytes_labeled(url, Some("Assets"), Some(url_name))?;
                    total_bytes = total_bytes.saturating_add(data.len() as u64);
                    payload = Some(data);
                }
                downloaded_count += 1;
                let bytes = payload.as_ref().unwrap();
                verify_sha256(bytes, &asset.sha256)?;
                if let Some(member) = &asset.archive_member {
                    extract_zip_member_safe(bytes, member, &dest, DEFAULT_MAX_EXTRACT_BYTES)?;
                } else {
                    std::fs::write(&dest, bytes)
                        .map_err(|e| format!("write {}: {e}", dest.display()))?;
                }
            }
            versions.record(&asset.dest, source, &dest)?;
        }
    }
    ui::clear_live();
    versions
        .files
        .retain(|key, _| !key.contains('/') || assets.iter().any(|asset| &asset.dest == key));
    Ok(ProvisionSummary {
        count: assets.len(),
        downloaded_count,
        total_bytes,
        elapsed_secs: started.elapsed().as_secs_f64(),
    })
}

pub fn provision_runtime_binaries(
    manifest: &Manifest,
    avx2: bool,
    paths: &InstallPaths,
    stage: &Path,
    versions: &mut Versions,
) -> Result<ProvisionSummary, String> {
    #[cfg(windows)]
    {
        provision_windows_binaries(manifest, avx2, paths, stage, versions)
    }
    #[cfg(not(windows))]
    {
        let _ = (manifest, avx2, paths, stage, versions);
        Ok(check_unix_system_binaries())
    }
}

#[cfg(not(target_os = "windows"))]
fn check_unix_system_binaries() -> ProvisionSummary {
    let mpv_ok = Command::new("mpv")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success());
    if !mpv_ok {
        let hint = if cfg!(target_os = "macos") {
            "brew install mpv ffmpeg yt-dlp deno"
        } else if Path::new("/usr/bin/pacman").is_file() {
            "sudo pacman -S mpv ffmpeg yt-dlp deno"
        } else if Path::new("/usr/bin/dnf").is_file() {
            "sudo dnf install mpv ffmpeg yt-dlp"
        } else {
            "sudo apt-get install mpv ffmpeg yt-dlp"
        };
        ui::phase_warn("Runtime", &format!("mpv not on PATH; run: {hint}"));
        return ProvisionSummary::default();
    }
    ProvisionSummary {
        count: 1,
        downloaded_count: 0,
        total_bytes: 0,
        elapsed_secs: 0.0,
    }
}

#[cfg(target_os = "windows")]
fn provision_windows_binaries(
    manifest: &Manifest,
    avx2: bool,
    paths: &InstallPaths,
    stage: &Path,
    versions: &mut Versions,
) -> Result<ProvisionSummary, String> {
    let started = Instant::now();
    let bins = manifest
        .upstream_binaries
        .as_ref()
        .ok_or("Missing runtime sources")?;
    let runtime = stage.join("runtime");
    std::fs::create_dir(&runtime).map_err(|e| format!("mkdir {}: {e}", runtime.display()))?;
    let names = ["mpv.exe", "ffmpeg.exe", "yt-dlp.exe", "deno.exe"];
    let mut downloaded_count = 0usize;
    let mut total_bytes = 0u64;
    for name in names {
        let pins = bins.windows_pins(name, avx2);
        if pins.is_empty() {
            return Err(format!(
                "manifest.json does not pin {name}; refusing to download an unpinned runtime"
            ));
        }
        if pins.iter().any(|pin| {
            versions.current(
                name,
                &format!("{}#{}", pin.url, pin.sha256),
                &paths.root_dir.join(name),
            )
        }) {
            ui::status_live("Runtime", &format!("{name} (up to date)"));
            continue;
        }
        let mut fetched: Option<(Vec<u8>, String)> = None;
        let mut failures = Vec::new();
        for pin in &pins {
            match download_bytes_labeled(&pin.url, Some("Runtime"), Some(name))
                .and_then(|bytes| verify_sha256(&bytes, &pin.sha256).map(|()| bytes))
            {
                Ok(bytes) => {
                    fetched = Some((bytes, format!("{}#{}", pin.url, pin.sha256)));
                    break;
                }
                Err(e) => failures.push(format!("{} {}: {e}", name, pin.version)),
            }
        }
        let (bytes, source) = fetched.ok_or_else(|| failures.join("; "))?;
        downloaded_count += 1;
        total_bytes = total_bytes.saturating_add(bytes.len() as u64);
        let dest = runtime.join(name);
        match name {
            "yt-dlp.exe" => std::fs::write(&dest, bytes)
                .map_err(|e| format!("write {}: {e}", dest.display()))?,
            "deno.exe" => {
                ui::status_live("Runtime", &format!("extracting {name}..."));
                extract_zip_member_safe(&bytes, name, &dest, DEFAULT_MAX_EXTRACT_BYTES)?;
            }
            _ => {
                ui::status_live("Runtime", &format!("extracting {name}..."));
                let tmp = stage.join(format!("{name}.7z"));
                let dir = stage.join(format!("{name}.unpacked"));
                std::fs::write(&tmp, bytes).map_err(|e| format!("write {}: {e}", tmp.display()))?;
                extract_7z_safe(&tmp, &dir, DEFAULT_MAX_EXTRACT_BYTES)?;
                let src =
                    find_file_recursive(&dir, name).ok_or_else(|| format!("Missing {name}"))?;
                std::fs::rename(&src, &dest)
                    .map_err(|e| format!("rename {}: {e}", src.display()))?;
                std::fs::remove_dir_all(&dir)
                    .map_err(|e| format!("remove {}: {e}", dir.display()))?;
                std::fs::remove_file(&tmp).map_err(|e| format!("remove {}: {e}", tmp.display()))?;
            }
        }
        versions.record(name, source, &dest)?;
    }
    ui::clear_live();
    Ok(ProvisionSummary {
        count: names.len(),
        downloaded_count,
        total_bytes,
        elapsed_secs: started.elapsed().as_secs_f64(),
    })
}

#[cfg(target_os = "windows")]
fn find_file_recursive(dir: &Path, filename: &str) -> Option<PathBuf> {
    let entries = std::fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_file()
            && p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.eq_ignore_ascii_case(filename))
        {
            return Some(p);
        }
        if p.is_dir()
            && let Some(found) = find_file_recursive(&p, filename)
        {
            return Some(found);
        }
    }
    None
}

pub fn current_release_target() -> (&'static str, &'static str) {
    #[cfg(target_os = "windows")]
    {
        ("x86_64-pc-windows-msvc", "zip")
    }
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        ("aarch64-apple-darwin", "tar.gz")
    }
    #[cfg(all(target_os = "macos", not(target_arch = "aarch64")))]
    {
        ("x86_64-apple-darwin", "tar.gz")
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        ("x86_64-unknown-linux-gnu", "tar.gz")
    }
}

fn valid_beta(tag: &str) -> bool {
    let Some((version, number)) = tag.strip_prefix('v').and_then(|v| v.split_once("-beta.")) else {
        return false;
    };
    let numeric = |v: &str| {
        (1..=9).contains(&v.len())
            && v.bytes().all(|c| c.is_ascii_digit())
            && (v == "0" || !v.starts_with('0'))
    };
    numeric(number)
        && number != "0"
        && version.split('.').count() == 3
        && version.split('.').all(numeric)
}

fn valid_release_tag(tag: &str) -> bool {
    if valid_beta(tag) {
        return true;
    }
    let Some(version) = tag.strip_prefix('v') else {
        return false;
    };
    version.split('.').count() == 3
        && version.split('.').all(|v| {
            (1..=9).contains(&v.len())
                && v.bytes().all(|c| c.is_ascii_digit())
                && (v == "0" || !v.starts_with('0'))
        })
}

fn resolve_latest_stable_tag() -> Result<String, String> {
    let bytes = download_bytes("https://api.github.com/repos/EithonX/mpv-neon/releases/latest")
        .map_err(|err| format!("Stable release lookup failed: {err}. If only betas are published, select beta explicitly."))?;
    let release: serde_json::Value = serde_json::from_slice(&bytes)
        .map_err(|err| format!("Invalid latest release response: {err}"))?;
    release
        .get("tag_name")
        .and_then(|tag| tag.as_str())
        .filter(|tag| {
            valid_release_tag(tag)
                && !valid_beta(tag)
                && release["prerelease"] == false
                && release["draft"] == false
        })
        .map(str::to_owned)
        .ok_or_else(|| {
            "No valid published stable release found. Select beta explicitly if desired.".into()
        })
}

fn release_version_key(tag: &str) -> (u64, u64, u64, u64, String) {
    let core = tag.trim_start_matches('v');
    let (version, prerelease) = match core.split_once('-') {
        Some((version, prerelease)) => (version, prerelease),
        None => (core, ""),
    };
    let mut parts = version
        .split('.')
        .map(|part| part.parse::<u64>().unwrap_or(0));
    let beta = prerelease
        .strip_prefix("beta.")
        .and_then(|num| num.parse::<u64>().ok())
        .unwrap_or(0);
    (
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
        beta,
        tag.to_string(),
    )
}

fn scan_beta_tags(releases_json: &str) -> Result<(Option<String>, usize), String> {
    let list: serde_json::Value = serde_json::from_str(releases_json)
        .map_err(|e| format!("GitHub releases response is not valid JSON: {e}"))?;
    let items = list
        .as_array()
        .ok_or("GitHub releases response is not a release list")?;
    let mut beta: Option<String> = None;
    for rel in items {
        if rel["draft"] != false || rel["prerelease"] != true {
            continue;
        }
        if let Some(tag) = rel["tag_name"].as_str().filter(|t| valid_beta(t))
            && beta
                .as_ref()
                .is_none_or(|current| release_version_key(tag) > release_version_key(current))
        {
            beta = Some(tag.to_owned());
        }
    }
    Ok((beta, items.len()))
}

fn resolve_latest_beta_tag() -> Result<String, String> {
    let mut beta: Option<String> = None;
    for page in 1..=3 {
        let raw = download_bytes(&format!("{NEON_RELEASES_API}&page={page}"))?;
        let (candidate, count) = scan_beta_tags(&String::from_utf8_lossy(&raw))?;
        if let Some(tag) = candidate
            && beta
                .as_ref()
                .is_none_or(|current| release_version_key(&tag) > release_version_key(current))
        {
            beta = Some(tag);
        }
        if count < 100 {
            break;
        }
    }
    beta.ok_or_else(|| "No published beta prerelease found on GitHub".to_owned())
}

pub struct ReleaseRef {
    pub tag: String,
    base_url: String,
    archive_name: String,
    pub expected_hash: String,
}

pub fn resolve_release(channel: UpdateChannel) -> Result<ReleaseRef, String> {
    let (target, ext) = current_release_target();
    let archive_name = format!("neon-{target}.{ext}");
    let tag = match channel {
        UpdateChannel::Stable => {
            ui::status_live("Release", "resolving latest stable...");
            resolve_latest_stable_tag()?
        }
        UpdateChannel::Beta => {
            ui::status_live("Release", "resolving latest beta...");
            resolve_latest_beta_tag()?
        }
    };
    let base_url = format!("{NEON_RELEASES_BASE}/download/{tag}");
    ui::status_live("Release", "checking checksums...");
    let sums_bytes = download_bytes(&format!("{base_url}/SHA256SUMS.txt"))?;
    let sums_text = String::from_utf8_lossy(&sums_bytes);
    let expected_hash = parse_sha256sums(&sums_text, &archive_name)
        .ok_or_else(|| format!("SHA-256 entry for {archive_name} missing in SHA256SUMS.txt"))?;
    Ok(ReleaseRef {
        tag,
        base_url,
        archive_name,
        expected_hash,
    })
}

pub fn fetch_and_stage_neon_release(
    release: &ReleaseRef,
    dest_dir: &Path,
    root: &Path,
    versions: &mut Versions,
) -> Result<ProvisionSummary, String> {
    let started = Instant::now();
    let archive_name = &release.archive_name;
    let base_url = &release.base_url;
    let expected_hash = &release.expected_hash;
    let ext = if cfg!(windows) { "zip" } else { "tar.gz" };

    let cache = root.join(".neon-release");
    let mut downloaded_count = 0usize;
    let archive_bytes = if !versions.force && digest(&cache).is_ok_and(|h| &h == expected_hash) {
        ui::status_live("Release", &format!("using cached {archive_name}..."));
        std::fs::read(&cache).map_err(|e| format!("read {}: {e}", cache.display()))?
    } else {
        let data = download_bytes_labeled(
            &format!("{base_url}/{archive_name}"),
            Some("Release"),
            Some(archive_name),
        )?;
        downloaded_count = 1;
        verify_sha256(&data, expected_hash)?;
        if cache.is_file() {
            std::fs::remove_file(&cache).map_err(|e| format!("remove {}: {e}", cache.display()))?;
        }
        File::create_new(&cache)
            .and_then(|mut f| f.write_all(&data))
            .map_err(|e| format!("write {}: {e}", cache.display()))?;
        data
    };
    let total_bytes = archive_bytes.len() as u64;
    verify_sha256(&archive_bytes, expected_hash)?;

    ui::status_live("Release", &format!("extracting {archive_name}..."));
    std::fs::create_dir_all(dest_dir).map_err(|e| format!("mkdir {}: {e}", dest_dir.display()))?;
    let archive_path = dest_dir.join(archive_name);
    std::fs::write(&archive_path, &archive_bytes)
        .map_err(|e| format!("write {}: {e}", archive_path.display()))?;

    if ext == "zip" {
        extract_zip_safe(&archive_path, dest_dir, DEFAULT_MAX_EXTRACT_BYTES)?;
    } else {
        unpack_tar(&archive_bytes, dest_dir).map_err(|e| format!("Invalid tar.gz: {e}"))?;
    }
    let bin = if cfg!(windows) { "neon.exe" } else { "neon" };
    if !crate::native_binary_ok(&dest_dir.join(bin)) {
        return Err(format!(
            "Release archive contains a {bin} that is not a native binary for this platform; refusing to update"
        ));
    }
    versions.record("neon", expected_hash.clone(), &dest_dir.join(bin))?;
    versions.release_tag = Some(release.tag.clone());
    let _ = std::fs::remove_file(&archive_path);
    ui::clear_live();
    Ok(ProvisionSummary {
        count: 1,
        downloaded_count,
        total_bytes,
        elapsed_secs: started.elapsed().as_secs_f64(),
    })
}

fn unpack_tar(bytes: &[u8], dest: &Path) -> io::Result<()> {
    let invalid = || io::Error::from(io::ErrorKind::InvalidData);
    let mut input = flate2::read::GzDecoder::new(bytes).take(DEFAULT_MAX_EXTRACT_BYTES);
    let mut header = [0; 512];
    let mut pax_path: Option<String> = None;
    for _ in 0..1024 {
        input.read_exact(&mut header)?;
        if header == [0; 512] {
            return Ok(());
        }
        let field = |raw: &[u8]| {
            let end = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
            String::from_utf8(raw[..end].to_vec()).map_err(|_| invalid())
        };
        let size =
            u64::from_str_radix(field(&header[124..136])?.trim(), 8).map_err(|_| invalid())?;
        let name = field(&header[..100])?;
        let prefix = field(&header[345..500])?;
        let full_name = if let Some(p) = pax_path.take() {
            p
        } else if !prefix.is_empty() {
            format!("{prefix}/{name}")
        } else {
            name
        };
        let kind = header[156];
        match kind {
            b'x' | b'g' => {
                if size > 64 * 1024 {
                    return Err(invalid());
                }
                let pax_len = usize::try_from(size).map_err(|_| invalid())?;
                let mut pax = vec![0u8; pax_len];
                input.read_exact(&mut pax)?;
                let pad = usize::try_from((512 - size % 512) % 512).map_err(|_| invalid())?;
                input.read_exact(&mut header[..pad])?;
                if kind == b'x' {
                    pax_path = parse_pax_path(&pax);
                }
                continue;
            }
            b'5' if size == 0 => continue,
            b'0' | 0 => {}
            _ => return Err(invalid()),
        }
        let path = validate_relative_path(&full_name).map_err(|_| invalid())?;
        let out = dest.join(path);
        std::fs::create_dir_all(out.parent().ok_or_else(invalid)?)?;
        let mut file = File::create_new(out)?;
        if io::copy(&mut input.by_ref().take(size), &mut file)? != size {
            return Err(invalid());
        }
        let pad = (512 - size % 512) % 512;
        input.read_exact(&mut header[..pad as usize])?;
    }
    Err(invalid())
}

fn parse_pax_path(payload: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(payload).ok()?;
    let mut rest = text;
    while !rest.is_empty() {
        let space = rest.find(' ')?;
        let len: usize = rest[..space].parse().ok()?;
        if len <= space + 1 || len > rest.len() || !rest.is_char_boundary(len) {
            return None;
        }
        let record = &rest[space + 1..len];
        if !record.ends_with('\n') {
            return None;
        }
        if let Some(val) = record.strip_prefix("path=") {
            return Some(val.trim_end_matches('\n').to_string());
        }
        rest = &rest[len..];
    }
    None
}

pub fn parse_sha256sums(contents: &str, filename: &str) -> Option<String> {
    let mut matches = contents.lines().filter_map(|line| {
        let mut parts = line.split_whitespace();
        let hash = parts.next()?;
        let name = parts.next()?.trim_start_matches('*');
        (name == filename
            && parts.next().is_none()
            && hash.len() == 64
            && hash.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| hash.to_ascii_lowercase())
    });
    let hash = matches.next()?;
    matches.next().is_none().then_some(hash)
}

#[cfg(test)]
mod tests {
    use super::*;
    use zip::write::SimpleFileOptions;

    #[test]
    fn tool_bin_name_appends_exe_once_case_insensitively() {
        assert_eq!(tool_bin_name("mpv", true), "mpv.exe");
        assert_eq!(tool_bin_name("mpv.exe", true), "mpv.exe");
        assert_eq!(tool_bin_name("MPV.EXE", true), "MPV.EXE");
        assert_eq!(tool_bin_name("mpv", false), "mpv");
        assert_eq!(tool_bin_name("x", true), "x.exe");
    }

    #[test]
    fn tar_only_materializes_regular_relative_files() {
        use flate2::{Compression, write::GzEncoder};
        let dir = crate::atomic::staging(&std::env::temp_dir()).unwrap();
        for (name, kind, valid) in [
            ("./ui/neon_ui/main.lua", b'0', true),
            ("../bad", b'0', false),
            ("link", b'2', false),
        ] {
            let mut archive = [0; 1536];
            archive[..name.len()].copy_from_slice(name.as_bytes());
            archive[124..135].copy_from_slice(b"00000000001");
            archive[156] = kind;
            archive[512] = b'x';
            let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
            encoder.write_all(&archive).unwrap();
            assert_eq!(unpack_tar(&encoder.finish().unwrap(), &dir).is_ok(), valid);
        }
        assert_eq!(
            std::fs::read(dir.join("ui/neon_ui/main.lua")).unwrap(),
            b"x"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn current_requires_matching_source_and_installed_bytes() {
        let dir = crate::atomic::staging(&std::env::temp_dir()).unwrap();
        let path = dir.join("asset");
        std::fs::write(&path, "original").unwrap();
        let mut state = Versions::default();
        state.record("asset", "a".into(), &path).unwrap();
        assert!(state.current("asset", "a", &path));
        assert!(!state.current("asset", "b", &path));
        state.force = true;
        assert!(!state.current("asset", "a", &path));
        state.force = false;
        std::fs::write(&path, "changed").unwrap();
        assert!(!state.current("asset", "a", &path));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn rejects_path_traversal_and_enforces_byte_limit_in_zip() {
        let base = std::env::temp_dir().join(format!("neon-zip-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();

        assert!(verify_sha256(b"content", "").is_err());
        assert!(extract_7z_safe(&base.join("missing"), &base.join("out"), 512).is_err());
        let evil_zip = base.join("evil.zip");
        {
            let f = File::create(&evil_zip).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            zw.start_file("../escape.txt", SimpleFileOptions::default())
                .unwrap();
            zw.write_all(b"escaped").unwrap();
            zw.finish().unwrap();
        }
        let err = extract_zip_safe(&evil_zip, &base.join("out1"), 1024).unwrap_err();
        assert!(err.contains("Unsafe zip path"));

        let big_zip = base.join("big.zip");
        {
            let f = File::create(&big_zip).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            zw.start_file("ok.bin", SimpleFileOptions::default())
                .unwrap();
            zw.write_all(&vec![b'A'; 2048]).unwrap();
            zw.finish().unwrap();
        }
        let err2 = extract_zip_safe(&big_zip, &base.join("out2"), 512).unwrap_err();
        assert!(err2.contains("exceeded safety limit"));

        let dup_zip = base.join("dup.zip");
        {
            let f = File::create(&dup_zip).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            zw.start_file("a.txt", SimpleFileOptions::default())
                .unwrap();
            zw.write_all(b"one").unwrap();
            zw.start_file("b.txt", SimpleFileOptions::default())
                .unwrap();
            zw.write_all(b"two").unwrap();
            zw.finish().unwrap();
            let mut bytes = std::fs::read(&dup_zip).unwrap();
            let mut positions = Vec::new();
            for (pos, window) in bytes.windows(5).enumerate() {
                if window == b"b.txt" {
                    positions.push(pos);
                }
            }
            for pos in positions {
                bytes[pos] = b'a';
            }
            std::fs::write(&dup_zip, bytes).unwrap();
        }
        let mut tracker = ArchiveEntryTracker::default();
        assert!(!tracker.record("dir".to_string(), true));
        assert!(!tracker.record("dir".to_string(), true));
        assert!(tracker.record("dir".to_string(), false));
        assert!(!tracker.record("file".to_string(), false));
        assert!(tracker.record("file".to_string(), false));
        assert!(tracker.record("file".to_string(), true));
        let dup_err = extract_zip_safe(&dup_zip, &base.join("out3"), 1024).unwrap_err();
        assert!(dup_err.contains("Duplicate zip entry"), "{dup_err}");
        let dup_bytes = std::fs::read(&dup_zip).unwrap();
        let member_err =
            extract_zip_member_safe(&dup_bytes, "a.txt", &base.join("member.txt"), 1024)
                .unwrap_err();
        assert!(member_err.contains("Duplicate zip entry"), "{member_err}");

        assert!(validate_relative_path("../foo").is_err());
        assert!(validate_relative_path("/etc/passwd").is_err());
        assert!(validate_relative_path("shaders/ArtCNN_C4F16.glsl").is_ok());

        let sums = "03d0b3d31cb82c898a94a46663021a3e8f02c5a21d69c5cfdf0208de4bfd453e  neon-x86_64-pc-windows-msvc.zip\n";
        assert_eq!(
            parse_sha256sums(sums, "neon-x86_64-pc-windows-msvc.zip").as_deref(),
            Some("03d0b3d31cb82c898a94a46663021a3e8f02c5a21d69c5cfdf0208de4bfd453e")
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn parses_pax_paths_and_rejects_malformed_lengths() {
        assert_eq!(parse_pax_path(b"1 x"), None);
        assert_eq!(parse_pax_path("8 path=é\n".as_bytes()), None);
        assert_eq!(parse_pax_path("9 path=é".as_bytes()), None);
        let body = "path=dir/a\n";
        let payload = format!("{} {body}", body.len() + 3);
        assert_eq!(parse_pax_path(payload.as_bytes()).as_deref(), Some("dir/a"));
    }

    #[test]
    fn unknown_manifest_dest_is_skipped_not_fatal() {
        let base = std::env::temp_dir().join(format!("neon-unknown-dest-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let paths = InstallPaths::resolve(Some(&base.join("root")));
        std::fs::create_dir_all(paths.config_dir.join("shaders")).unwrap();
        std::fs::write(paths.config_dir.join("shaders/a.glsl"), "shader").unwrap();
        let stage = base.join("stage");
        std::fs::create_dir_all(&stage).unwrap();
        let sha = "a".repeat(64);
        let manifest = Manifest::from_json_str(&format!(
            r#"{{
                "schema_version": 1,
                "assets": [
                    {{"id": "future_lut", "kind": "shader", "repo": "x/y", "version": "v1",
                      "url": "https://example.com/a.cube", "dest": "luts/a.cube",
                      "tiers": ["high"], "sha256": "{sha}"}},
                    {{"id": "known", "kind": "shader", "repo": "x/y", "version": "v1",
                      "url": "https://example.com/a.glsl", "dest": "shaders/a.glsl",
                      "tiers": ["high"], "sha256": "{sha}"}}
                ]
            }}"#
        ))
        .unwrap();
        let mut versions = Versions::default();
        versions
            .record(
                "shaders/a.glsl",
                format!("{sha}:None"),
                &paths.config_dir.join("shaders/a.glsl"),
            )
            .unwrap();
        let summary =
            provision_manifest_assets(&manifest, HardwareTier::High, &stage, &paths, &mut versions)
                .unwrap();
        assert_eq!(summary.count, 1);
        assert!(stage.join("shaders/a.glsl").is_file());
        assert!(!stage.join("luts").exists());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn selects_latest_non_draft_beta_prerelease_tag() {
        let json = r#"[
            {"tag_name": "v0.1.0-beta.3", "draft": true, "prerelease": true},
            {"tag_name": "v0.1.0", "draft": false, "prerelease": false},
            {"tag_name": "v0.1.0-beta.2", "draft": false, "prerelease": true},
            {"tag_name": "v0.1.0-beta.1", "draft": false, "prerelease": true}
        ]"#;
        assert_eq!(
            scan_beta_tags(json).unwrap().0.as_deref(),
            Some("v0.1.0-beta.2")
        );

        let unsafe_tag = r#"[{"tag_name": "../evil", "draft": false, "prerelease": true}]"#;
        assert_eq!(scan_beta_tags(unsafe_tag).unwrap(), (None, 1));

        let page_one = r#"[{"tag_name": "v0.2.0-rc.1", "draft": false, "prerelease": true}]"#;
        let page_two = r#"[{"tag_name": "v0.1.0-beta.9", "draft": false, "prerelease": true}]"#;
        assert_eq!(scan_beta_tags(page_one).unwrap().0, None);
        assert_eq!(
            scan_beta_tags(page_two).unwrap().0.as_deref(),
            Some("v0.1.0-beta.9")
        );

        for invalid in [
            "v1.2.3-alpha.7",
            "v1.2.3-beta.1-extra",
            "v1.2.3-beta.0",
            "1.2.3-beta.1",
            "v1.2.3-beta.01",
            "v2-beta.3",
            "v1.2.3-beta.x",
        ] {
            assert!(!valid_beta(invalid));
        }
        let hotfix_first = r#"[
            {"tag_name": "v0.1.0-beta.9", "draft": false, "prerelease": true},
            {"tag_name": "v0.2.0-beta.1", "draft": false, "prerelease": true},
            {"tag_name": "v0.2.0-beta.10", "draft": false, "prerelease": true},
            {"tag_name": "v0.2.0-beta.2", "draft": false, "prerelease": true}
        ]"#;
        assert_eq!(
            scan_beta_tags(hotfix_first).unwrap().0.as_deref(),
            Some("v0.2.0-beta.10")
        );
        assert!(scan_beta_tags("{broken").is_err());
        assert!(scan_beta_tags(r#"{"message": "rate limited"}"#).is_err());
        assert_eq!(scan_beta_tags("[]").unwrap(), (None, 0));
    }

    #[test]
    fn sha256sums_rejects_duplicates_and_malformed_entries() {
        let hash = "a".repeat(64);
        let good = format!("{hash}  neon-x.tar.gz\n{}  other.tar.gz\n", "b".repeat(64));
        assert_eq!(parse_sha256sums(&good, "neon-x.tar.gz"), Some(hash.clone()));
        let duplicate = format!("{hash}  neon-x.tar.gz\n{hash}  neon-x.tar.gz\n");
        assert_eq!(parse_sha256sums(&duplicate, "neon-x.tar.gz"), None);
        let malformed = format!("{}  neon-x.tar.gz\n", "z".repeat(64));
        assert_eq!(parse_sha256sums(&malformed, "neon-x.tar.gz"), None);
        let crlf = format!("{} *neon-x.tar.gz\r\n", hash.to_uppercase());
        assert_eq!(parse_sha256sums(&crlf, "neon-x.tar.gz"), Some(hash));
        assert!(verify_sha256(b"x", &"z".repeat(64)).is_err());
    }

    #[test]
    fn mutated_tar_headers_never_escape_dest_or_panic() {
        use flate2::{Compression, write::GzEncoder};
        let parent = crate::atomic::staging(&std::env::temp_dir()).unwrap();
        let dest = parent.join("dest");
        std::fs::create_dir_all(&dest).unwrap();
        let mut state = 0x85eb_ca6b_27d4_eb2fu64;
        let mut next = move || {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (state >> 33) as usize
        };
        for round in 0..192 {
            let mut archive = [0u8; 1536];
            let name = format!("f{round}.txt");
            archive[..name.len()].copy_from_slice(name.as_bytes());
            archive[124..135].copy_from_slice(b"00000000001");
            archive[156] = b'0';
            archive[512] = b'x';
            for _ in 0..1 + next() % 6 {
                let at = next() % 512;
                archive[at] = (next() % 256) as u8;
            }
            let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
            encoder.write_all(&archive).unwrap();
            let _ = unpack_tar(&encoder.finish().unwrap(), &dest);
            for entry in std::fs::read_dir(&parent).unwrap() {
                assert_eq!(entry.unwrap().file_name(), "dest");
            }
        }
        let pax_seed = b"30 path=some/dir/file.txt\n";
        for _ in 0..512 {
            let mut mutated = pax_seed.to_vec();
            for _ in 0..1 + next() % 6 {
                let at = next() % mutated.len();
                mutated[at] = (next() % 256) as u8;
            }
            let _ = parse_pax_path(&mutated);
        }
        std::fs::remove_dir_all(parent).unwrap();
    }
}
