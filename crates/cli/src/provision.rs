use std::fs::File;
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use neon_core::config::HardwareTier;
use neon_core::manifest::{Manifest, ManifestAsset};
use sha2::{Digest, Sha256};

pub const EMBEDDED_MANIFEST: &str = include_str!("../../../manifest.json");
pub const DEFAULT_MAX_EXTRACT_BYTES: u64 = 512 * 1024 * 1024;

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
        let Some(enclosed) = entry.enclosed_name() else {
            return Err(format!("Unsafe zip path rejected: {}", entry.name()));
        };
        if entry.is_symlink() {
            return Err(format!("Symlink rejected in zip: {}", entry.name()));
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
        // Reject Unix symlink mode bits (0120000) in 7z metadata.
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
        .timeout_global(Some(Duration::from_secs(60)))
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

pub fn provision_manifest_assets(
    manifest: &Manifest,
    tier: HardwareTier,
    staging_config_dir: &Path,
) -> Result<usize, String> {
    let assets: Vec<&ManifestAsset> = manifest.assets_for_tier(tier);
    let results: Vec<Result<(), String>> = std::thread::scope(|s| {
        let handles: Vec<_> = assets
            .iter()
            .map(|asset| {
                s.spawn(move || {
                    let bytes = download_bytes(&asset.url)?;
                    verify_sha256(&bytes, &asset.sha256)?;
                    let dest = staging_config_dir.join(&asset.dest);
                    if let Some(member) = &asset.archive_member {
                        extract_zip_member_safe(&bytes, member, &dest, DEFAULT_MAX_EXTRACT_BYTES)?;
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

#[cfg(test)]
mod tests {
    use super::*;
    use zip::write::SimpleFileOptions;

    #[test]
    fn rejects_path_traversal_and_enforces_byte_limit_in_zip() {
        let base = std::env::temp_dir().join(format!("neon-zip-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();

        // 1. Zip with ../ traversal entry must be rejected.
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

        // 2. Zip exceeding byte limit must be rejected.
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

        // 3. Relative path validator blocks traversal and absolute paths.
        assert!(validate_relative_path("../foo").is_err());
        assert!(validate_relative_path("/etc/passwd").is_err());
        assert!(validate_relative_path("shaders/ArtCNN_C4F16.glsl").is_ok());

        let _ = std::fs::remove_dir_all(&base);
    }
}
