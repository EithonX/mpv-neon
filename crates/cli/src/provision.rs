use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use neon_core::config::{HardwareTier, UpdateChannel};
use neon_core::manifest::{Manifest, ManifestAsset};
use sha2::{Digest, Sha256};

use crate::hardware::HardwareProfile;
use crate::platform::InstallPaths;

pub const EMBEDDED_MANIFEST: &str = include_str!("../../../manifest.json");
pub const DEFAULT_MAX_EXTRACT_BYTES: u64 = 512 * 1024 * 1024;
const NEON_RELEASES_BASE: &str = "https://github.com/EithonX/neon/releases";

pub fn resolve_tool(root_dir: &Path, name: &str) -> PathBuf {
    let bin_name = if cfg!(target_os = "windows") && !name.ends_with(".exe") {
        format!("{name}.exe")
    } else {
        name.to_string()
    };
    let local = root_dir.join(&bin_name);
    if local.is_file() {
        return local;
    }
    PathBuf::from(bin_name)
}

pub fn verify_sha256(bytes: &[u8], expected_hex: &str) -> Result<(), String> {
    if expected_hex.trim().is_empty() {
        return Ok(());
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

pub fn extract_zip_safe(
    archive_path: &Path,
    dest_dir: &Path,
    max_bytes: u64,
) -> Result<u64, String> {
    let file = File::open(archive_path).map_err(|e| format!("open zip: {e}"))?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| format!("read zip: {e}"))?;
    std::fs::create_dir_all(dest_dir).map_err(|e| format!("mkdir dest: {e}"))?;

    let mut total_written: u64 = 0;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|e| format!("zip entry: {e}"))?;
        let entry_name = entry
            .name()
            .map(|n| n.into_owned())
            .unwrap_or_else(|_| "<invalid utf-8>".to_string());
        let Some(enclosed) = entry.enclosed_name() else {
            return Err(format!("Unsafe zip path rejected: {entry_name}"));
        };
        if entry.is_symlink() {
            return Err(format!("Symlink rejected in zip: {entry_name}"));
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

pub fn extract_7z_safe(
    archive_path: &Path,
    dest_dir: &Path,
    max_bytes: u64,
) -> Result<u64, String> {
    std::fs::create_dir_all(dest_dir).map_err(|e| format!("mkdir dest: {e}"))?;
    let mut total_written: u64 = 0;

    sevenz_rust2::decompress_file_with_extract_fn(archive_path, dest_dir, |entry, reader, _| {
        let rel = validate_relative_path(entry.name())
            .map_err(|e| sevenz_rust2::Error::Other(std::borrow::Cow::Owned(e)))?;
        // Reject Windows reparse points/symlinks in 7z metadata.
        if (entry.windows_attributes & 0x0400) != 0 {
            return Err(sevenz_rust2::Error::Other(std::borrow::Cow::Owned(
                format!("Symlink/reparse point rejected in 7z: {}", entry.name()),
            )));
        }
        let out_path = dest_dir.join(rel);
        if entry.is_directory() {
            std::fs::create_dir_all(&out_path)
                .map_err(|e| sevenz_rust2::Error::Other(std::borrow::Cow::Owned(e.to_string())))?;
            return Ok(true);
        }
        if let Some(parent) = out_path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| sevenz_rust2::Error::Other(std::borrow::Cow::Owned(e.to_string())))?;
        }
        let mut out = File::create(&out_path)
            .map_err(|e| sevenz_rust2::Error::Other(std::borrow::Cow::Owned(e.to_string())))?;
        total_written = copy_with_limit(reader, &mut out, total_written, max_bytes)
            .map_err(|e| sevenz_rust2::Error::Other(std::borrow::Cow::Owned(e)))?;
        Ok(true)
    })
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

pub fn download_bytes(url: &str) -> Result<Vec<u8>, String> {
    let agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(120)))
        .build()
        .new_agent();
    let mut resp = agent
        .get(url)
        .header("User-Agent", "neon-cli/0.1")
        .call()
        .map_err(|e| format!("HTTP GET {url} failed: {e}"))?;
    let mut buf = Vec::new();
    resp.body_mut()
        .as_reader()
        .read_to_end(&mut buf)
        .map_err(|e| format!("Read body {url} failed: {e}"))?;
    Ok(buf)
}

/// Deduplicates downloads by URL so multi-file font zips are fetched once.
pub fn provision_manifest_assets(
    manifest: &Manifest,
    tier: HardwareTier,
    staging_config_dir: &Path,
) -> Result<usize, String> {
    let assets: Vec<&ManifestAsset> = manifest.assets_for_tier(tier);
    let mut by_url: BTreeMap<&str, Vec<&ManifestAsset>> = BTreeMap::new();
    for asset in &assets {
        by_url.entry(asset.url.as_str()).or_default().push(*asset);
    }

    let groups: Vec<(&str, Vec<&ManifestAsset>)> = by_url.into_iter().collect();
    let results: Vec<Result<(), String>> = std::thread::scope(|s| {
        let handles: Vec<_> = groups
            .into_iter()
            .map(|(url, group)| {
                s.spawn(move || {
                    let bytes = download_bytes(url)?;
                    if let Some(expected) = group
                        .iter()
                        .map(|a| a.sha256.trim())
                        .find(|h| !h.is_empty())
                    {
                        verify_sha256(&bytes, expected)?;
                    }
                    for asset in group {
                        let dest = staging_config_dir.join(&asset.dest);
                        if let Some(member) = &asset.archive_member {
                            extract_zip_member_safe(
                                &bytes,
                                member,
                                &dest,
                                DEFAULT_MAX_EXTRACT_BYTES,
                            )?;
                        } else if asset.url.ends_with(".7z") {
                            let tmp = staging_config_dir.join(format!("{}.7z", asset.id));
                            std::fs::write(&tmp, &bytes)
                                .map_err(|e| format!("write {}: {e}", tmp.display()))?;
                            extract_7z_safe(&tmp, &dest, DEFAULT_MAX_EXTRACT_BYTES)?;
                            let _ = std::fs::remove_file(&tmp);
                        } else if asset.url.ends_with(".zip") {
                            let tmp = staging_config_dir.join(format!("{}.zip", asset.id));
                            std::fs::write(&tmp, &bytes)
                                .map_err(|e| format!("write {}: {e}", tmp.display()))?;
                            extract_zip_safe(&tmp, &dest, DEFAULT_MAX_EXTRACT_BYTES)?;
                            let _ = std::fs::remove_file(&tmp);
                        } else {
                            if let Some(parent) = dest.parent() {
                                std::fs::create_dir_all(parent)
                                    .map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
                            }
                            std::fs::write(&dest, &bytes)
                                .map_err(|e| format!("write {}: {e}", dest.display()))?;
                        }
                    }
                    Ok(())
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|h| {
                h.join()
                    .unwrap_or_else(|_| Err("worker panicked".to_string()))
            })
            .collect()
    });

    for r in results {
        r?;
    }
    Ok(assets.len())
}

pub fn provision_runtime_binaries(
    manifest: &Manifest,
    hw: &HardwareProfile,
    paths: &InstallPaths,
    force_update: bool,
) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        provision_windows_binaries(manifest, hw, paths, force_update)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (manifest, hw, paths, force_update);
        check_unix_system_binaries();
        Ok(())
    }
}

#[cfg(not(target_os = "windows"))]
fn check_unix_system_binaries() {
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
        println!("mpv was not found on PATH. Install it with:\n  {hint}");
    }
}

#[cfg(target_os = "windows")]
fn provision_windows_binaries(
    manifest: &Manifest,
    hw: &HardwareProfile,
    paths: &InstallPaths,
    force_update: bool,
) -> Result<(), String> {
    let Some(bins) = &manifest.upstream_binaries else {
        return Ok(());
    };
    std::fs::create_dir_all(&paths.root_dir)
        .map_err(|e| format!("create {}: {e}", paths.root_dir.display()))?;

    if force_update || !paths.mpv_bin.is_file() {
        let pattern = if hw.avx2 {
            &bins.mpv_windows.v3_pattern
        } else {
            &bins.mpv_windows.baseline_pattern
        };
        let url = resolve_github_7z_asset(
            &bins.mpv_windows.primary_repo,
            &bins.mpv_windows.fallback_repo,
            pattern,
            !hw.avx2,
        );
        match url {
            Some(url) => {
                println!("Downloading mpv ({pattern})...");
                let bytes = download_bytes(&url)?;
                let tmp = paths.root_dir.join("mpv-download.7z");
                std::fs::write(&tmp, &bytes).map_err(|e| format!("write mpv 7z: {e}"))?;
                extract_7z_safe(&tmp, &paths.root_dir, DEFAULT_MAX_EXTRACT_BYTES)?;
                let _ = std::fs::remove_file(&tmp);
            }
            None if !paths.mpv_bin.is_file() => {
                return Err(
                    "Could not locate upstream mpv Windows build (GitHub API error or rate limit)"
                        .to_string(),
                );
            }
            None => {}
        }
    }

    let ffmpeg_dest = paths.root_dir.join("ffmpeg.exe");
    if force_update || !ffmpeg_dest.is_file() {
        let pattern = if hw.avx2 {
            &bins.ffmpeg_windows.v3_pattern
        } else {
            &bins.ffmpeg_windows.baseline_pattern
        };
        if let Some(url) = resolve_github_7z_asset(
            &bins.ffmpeg_windows.primary_repo,
            &bins.ffmpeg_windows.fallback_repo,
            pattern,
            !hw.avx2,
        ) {
            println!("Downloading ffmpeg ({pattern})...");
            let bytes = download_bytes(&url)?;
            let tmp = paths.root_dir.join("ffmpeg-download.7z");
            let stage = paths.root_dir.join("ffmpeg-stage");
            let _ = std::fs::remove_dir_all(&stage);
            std::fs::write(&tmp, &bytes).map_err(|e| format!("write ffmpeg 7z: {e}"))?;
            extract_7z_safe(&tmp, &stage, DEFAULT_MAX_EXTRACT_BYTES)?;
            if let Some(found) = find_file_recursive(&stage, "ffmpeg.exe") {
                std::fs::copy(found, &ffmpeg_dest)
                    .map_err(|e| format!("install ffmpeg.exe: {e}"))?;
            }
            let _ = std::fs::remove_file(&tmp);
            let _ = std::fs::remove_dir_all(&stage);
        }
    }

    let ytdlp_dest = paths.root_dir.join("yt-dlp.exe");
    if force_update || !ytdlp_dest.is_file() {
        println!("Downloading yt-dlp.exe...");
        let bytes = download_bytes(&bins.ytdlp_windows_url)?;
        std::fs::write(&ytdlp_dest, &bytes).map_err(|e| format!("write yt-dlp.exe: {e}"))?;
    }

    let deno_dest = paths.root_dir.join("deno.exe");
    if force_update || !deno_dest.is_file() {
        println!("Downloading deno.exe...");
        let ver_bytes = download_bytes(&bins.deno_latest_url)?;
        let ver = String::from_utf8_lossy(&ver_bytes).trim().to_string();
        if !ver.is_empty() {
            let zip_url = bins.deno_zip_template.replace("{version}", &ver);
            let zip_bytes = download_bytes(&zip_url)?;
            extract_zip_member_safe(
                &zip_bytes,
                "deno.exe",
                &deno_dest,
                DEFAULT_MAX_EXTRACT_BYTES,
            )?;
        }
    }

    Ok(())
}

#[cfg(target_os = "windows")]
fn resolve_github_7z_asset(
    primary_repo: &str,
    fallback_repo: &str,
    prefix: &str,
    exclude_v3: bool,
) -> Option<String> {
    for repo in [primary_repo, fallback_repo] {
        let api_url = format!("https://api.github.com/repos/{repo}/releases/latest");
        let Ok(bytes) = download_bytes(&api_url) else {
            continue;
        };
        let Ok(json) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
            continue;
        };
        let Some(assets) = json.get("assets").and_then(|v| v.as_array()) else {
            continue;
        };
        for asset in assets {
            let name = asset.get("name").and_then(|v| v.as_str()).unwrap_or("");
            if name.starts_with(prefix)
                && name.ends_with(".7z")
                && !name.contains("-dev-")
                && (!exclude_v3 || !name.contains("-v3-"))
            {
                if let Some(url) = asset.get("browser_download_url").and_then(|v| v.as_str()) {
                    return Some(url.to_string());
                }
            }
        }
    }
    None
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
        if p.is_dir() {
            if let Some(found) = find_file_recursive(&p, filename) {
                return Some(found);
            }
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

/// Downloads, SHA-256 verifies, and extracts the latest Neon release bundle into `dest_dir`.
pub fn fetch_and_stage_neon_release(channel: UpdateChannel, dest_dir: &Path) -> Result<(), String> {
    let (target, ext) = current_release_target();
    let archive_name = format!("neon-{target}.{ext}");
    let base_url = match channel {
        UpdateChannel::Stable => format!("{NEON_RELEASES_BASE}/latest/download"),
        UpdateChannel::Beta => format!("{NEON_RELEASES_BASE}/download/beta"),
    };

    let sums_bytes = download_bytes(&format!("{base_url}/SHA256SUMS.txt"))?;
    let sums_text = String::from_utf8_lossy(&sums_bytes);
    let expected_hash = parse_sha256sums(&sums_text, &archive_name)
        .ok_or_else(|| format!("SHA-256 entry for {archive_name} missing in SHA256SUMS.txt"))?;

    let archive_bytes = download_bytes(&format!("{base_url}/{archive_name}"))?;
    verify_sha256(&archive_bytes, &expected_hash)?;

    std::fs::create_dir_all(dest_dir).map_err(|e| format!("mkdir {}: {e}", dest_dir.display()))?;
    let archive_path = dest_dir.join(&archive_name);
    std::fs::write(&archive_path, &archive_bytes)
        .map_err(|e| format!("write {}: {e}", archive_path.display()))?;

    if ext == "zip" {
        extract_zip_safe(&archive_path, dest_dir, DEFAULT_MAX_EXTRACT_BYTES)?;
    } else {
        let status = Command::new("tar")
            .args(["-xzf"])
            .arg(&archive_path)
            .arg("-C")
            .arg(dest_dir)
            .status()
            .map_err(|e| format!("extract tar.gz: {e}"))?;
        if !status.success() {
            return Err(format!("tar failed extracting {archive_name}"));
        }
    }
    let _ = std::fs::remove_file(&archive_path);
    Ok(())
}

pub fn parse_sha256sums(contents: &str, filename: &str) -> Option<String> {
    for line in contents.lines() {
        let mut parts = line.split_whitespace();
        let hash = parts.next()?;
        let name = parts.next()?.trim_start_matches('*');
        if name == filename && hash.len() == 64 {
            return Some(hash.to_string());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use zip::write::SimpleFileOptions;

    #[test]
    fn rejects_path_traversal_and_enforces_byte_limit_in_zip() {
        let base = std::env::temp_dir().join(format!("neon-zip-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();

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
}
