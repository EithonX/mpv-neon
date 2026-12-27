use std::collections::BTreeSet;
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use neon_core::config::TargetOs;
use neon_core::workload::{SampleDepth, WorkloadMode};
use sha2::{Digest, Sha256};

use crate::atomic;
use crate::hardware::HardwareProfile;
use crate::platform::InstallPaths;

const MAGIC: &[u8; 8] = b"NEONSC01";
const LIMIT: usize = 16 * 1024 * 1024;
const MAX_FILES: usize = 256;
const MAX_RUNTIME: u64 = 256 * 1024 * 1024;
pub(crate) const CACHE_PATH: &str = "cache/neon-calibration-shaders-v1.bin";

pub(crate) struct CalibrationCache {
    path: PathBuf,
    root: PathBuf,
    key: [u8; 32],
}

fn known_device(hardware: &HardwareProfile) -> Option<(&str, &str)> {
    let gpu = hardware.gpu_name.trim();
    let driver = hardware.gpu_driver.as_deref()?.trim();
    (hardware.display_gpu_known
        && hardware.gpus.len() == 1
        && [gpu, driver]
            .iter()
            .all(|value| !value.is_empty() && !value.to_ascii_lowercase().starts_with("unknown")))
    .then_some((gpu, driver))
}

fn key_for(parts: &[&[u8]]) -> [u8; 32] {
    let mut hash = Sha256::new();
    hash.update(MAGIC);
    for part in parts {
        hash.update((part.len() as u64).to_le_bytes());
        hash.update(part);
    }
    hash.finalize().into()
}

fn bounded_digest(path: &Path, deadline: Instant) -> Option<[u8; 32]> {
    let mut file = atomic::open_regular_read(path).ok()?;
    if file.metadata().ok()?.len() > MAX_RUNTIME {
        return None;
    }
    let mut hash = Sha256::new();
    let mut bytes = 0u64;
    let mut buffer = vec![0u8; 65536].into_boxed_slice();
    loop {
        if Instant::now() >= deadline {
            return None;
        }
        let read = file.read(&mut buffer).ok()?;
        if read == 0 {
            return Some(hash.finalize().into());
        }
        bytes += read as u64;
        if bytes > MAX_RUNTIME {
            return None;
        }
        hash.update(&buffer[..read]);
    }
}

impl CalibrationCache {
    pub(crate) fn for_run(
        paths: &InstallPaths,
        hardware: &HardwareProfile,
        mode: WorkloadMode,
        depth: SampleDepth,
        fingerprint: &str,
        deadline: Instant,
    ) -> Option<Self> {
        // The Windows package uses the D3D11 runtime. Do not assume that a
        // dynamically linked system mpv on other operating systems is equivalent.
        if TargetOs::current() != TargetOs::Windows || !mode.uses_expensive_shaders() {
            return None;
        }
        let (gpu, driver) = known_device(hardware)?;
        let path = paths.config_dir.join(CACHE_PATH);
        atomic::validate_destination_ancestors(&paths.root_dir, &path).ok()?;
        let key_deadline = deadline.min(Instant::now() + Duration::from_secs(3));
        let mpv_digest = bounded_digest(&paths.mpv_bin, key_deadline)?;
        // Key adjacent runtime DLLs too. Unknown, nonregular, excessive or
        // slow-to-read runtime files disable persistence instead of guessing.
        let mut libraries = Vec::new();
        for (index, entry) in fs::read_dir(&paths.root_dir).ok()?.enumerate() {
            if index >= 512 || Instant::now() >= key_deadline {
                return None;
            }
            let entry = entry.ok()?;
            if entry
                .path()
                .extension()
                .and_then(|s| s.to_str())
                .is_some_and(|s| s.eq_ignore_ascii_case("dll"))
            {
                if libraries.len() >= 32 {
                    return None;
                }
                let name = entry.file_name().into_string().ok()?;
                libraries.push((name, bounded_digest(&entry.path(), key_deadline)?));
            }
        }
        libraries.sort_by(|a, b| a.0.cmp(&b.0));
        let mut library_bytes = Vec::new();
        for (name, digest) in libraries {
            library_bytes.extend_from_slice(&(name.len() as u64).to_le_bytes());
            library_bytes.extend_from_slice(name.as_bytes());
            library_bytes.extend_from_slice(&digest);
        }
        let remaining = key_deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return None;
        }
        let mut cmd = Command::new(&paths.mpv_bin);
        cmd.args(["--no-config", "--version"]);
        let output = crate::proc::run_output_timeout_limited(&mut cmd, remaining, 8192).ok()?;
        if !output.status.success() {
            return None;
        }
        let version = String::from_utf8(output.stdout).ok()?;
        if !version.contains("mpv") || !version.to_ascii_lowercase().contains("libplacebo") {
            return None;
        }
        let workload = format!("{mode:?}/{depth:?}");
        let key = key_for(&[
            b"d3d11",
            std::env::consts::ARCH.as_bytes(),
            gpu.as_bytes(),
            driver.as_bytes(),
            &mpv_digest,
            &library_bytes,
            version.as_bytes(),
            fingerprint.as_bytes(),
            workload.as_bytes(),
        ]);
        Some(Self {
            path,
            root: paths.root_dir.clone(),
            key,
        })
    }

    pub(crate) fn still_matches(
        &self,
        paths: &InstallPaths,
        hardware: &HardwareProfile,
        mode: WorkloadMode,
        depth: SampleDepth,
        fingerprint: &str,
        deadline: Instant,
    ) -> bool {
        Self::for_run(paths, hardware, mode, depth, fingerprint, deadline)
            .is_some_and(|fresh| self.key == fresh.key)
    }

    pub(crate) fn restore(&self, destination: &Path) -> io::Result<bool> {
        atomic::validate_destination_ancestors(&self.root, &self.path).map_err(io::Error::other)?;
        let file = match atomic::open_regular_read(&self.path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
            result => result?,
        };
        let mut bytes = Vec::new();
        file.take((LIMIT + 1) as u64).read_to_end(&mut bytes)?;
        let Some(entries) = decode(&bytes, &self.key) else {
            return Ok(false);
        };
        let mut created = Vec::new();
        for (name, data) in entries {
            let path = destination.join(name);
            let result = (|| {
                let mut f = fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&path)?;
                created.push(path);
                f.write_all(data)
            })();
            if let Err(error) = result {
                for created_path in created {
                    let _ = fs::remove_file(created_path);
                }
                return Err(error);
            }
        }
        Ok(true)
    }

    pub(crate) fn save(&self, source: &Path) -> Result<bool, String> {
        atomic::validate_destination_ancestors(&self.root, &self.path)?;
        // Never replace an unrelated file occupying our reserved cache path.
        if let Some(meta) = atomic::regular_file_metadata(&self.path).map_err(|e| e.to_string())? {
            if meta.len() > LIMIT as u64 {
                return Err("existing calibration cache exceeds its bound".into());
            }
            let mut file = atomic::open_regular_read(&self.path).map_err(|e| e.to_string())?;
            let mut magic = [0u8; 8];
            file.read_exact(&mut magic).map_err(|e| e.to_string())?;
            if &magic != MAGIC {
                return Err("unrecognized file at calibration cache path".into());
            }
        }
        let Some(bytes) = encode(source, &self.key).map_err(|e| e.to_string())? else {
            return Ok(false);
        };
        atomic::write_atomic_in(&self.root, &self.path, &bytes)?;
        Ok(true)
    }
}

pub(crate) fn owned_size(paths: &InstallPaths) -> Result<u64, String> {
    let path = paths.config_dir.join(CACHE_PATH);
    atomic::validate_destination_ancestors(&paths.root_dir, &path)?;
    let file = match atomic::open_regular_read(&path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(0),
        result => result.map_err(|error| error.to_string())?,
    };
    let mut bytes = Vec::new();
    file.take((LIMIT + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|error| error.to_string())?;
    let key: &[u8; 32] = bytes
        .get(8..40)
        .and_then(|bytes| bytes.try_into().ok())
        .ok_or("Unrecognized calibration shader cache")?;
    decode(&bytes, key).ok_or("Unrecognized or damaged calibration shader cache")?;
    Ok(bytes.len() as u64)
}

fn valid_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 128
        && bytes[0].is_ascii_alphanumeric()
        && !name.ends_with('.')
        && bytes
            .iter()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-'))
        && !matches!(
            name.split('.')
                .next()
                .unwrap_or_default()
                .to_ascii_uppercase()
                .as_str(),
            "CON"
                | "PRN"
                | "AUX"
                | "NUL"
                | "COM1"
                | "COM2"
                | "COM3"
                | "COM4"
                | "COM5"
                | "COM6"
                | "COM7"
                | "COM8"
                | "COM9"
                | "LPT1"
                | "LPT2"
                | "LPT3"
                | "LPT4"
                | "LPT5"
                | "LPT6"
                | "LPT7"
                | "LPT8"
                | "LPT9"
        )
}

fn encode(source: &Path, key: &[u8; 32]) -> io::Result<Option<Vec<u8>>> {
    let mut entries = Vec::new();
    let mut names = BTreeSet::new();
    // magic, key, count and checksum
    let mut size = MAGIC.len() + key.len() + 2 + 32;
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        if entries.len() >= MAX_FILES {
            return Ok(None);
        }
        let Some(name) = entry.file_name().into_string().ok() else {
            return Ok(None);
        };
        if !valid_name(&name) || !names.insert(name.to_ascii_lowercase()) {
            return Ok(None);
        }
        let file = atomic::open_regular_read(&entry.path())?;
        let remaining = LIMIT.saturating_sub(size + 2 + name.len() + 4);
        let mut data = Vec::new();
        file.take((remaining + 1) as u64).read_to_end(&mut data)?;
        if data.is_empty() || data.len() > remaining {
            return Ok(None);
        }
        size += 2 + name.len() + 4 + data.len();
        entries.push((name, data));
    }
    if entries.is_empty() {
        return Ok(None);
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    let mut bytes = Vec::with_capacity(size);
    bytes.extend_from_slice(MAGIC);
    bytes.extend_from_slice(key);
    bytes.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    for (name, data) in entries {
        bytes.extend_from_slice(&(name.len() as u16).to_le_bytes());
        bytes.extend_from_slice(name.as_bytes());
        bytes.extend_from_slice(&(data.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&data);
    }
    let checksum = Sha256::digest(&bytes);
    bytes.extend_from_slice(&checksum);
    Ok(Some(bytes))
}

fn take<'a>(input: &mut &'a [u8], len: usize) -> Option<&'a [u8]> {
    let (value, rest) = input.split_at_checked(len)?;
    *input = rest;
    Some(value)
}

fn decode<'a>(bytes: &'a [u8], key: &[u8; 32]) -> Option<Vec<(&'a str, &'a [u8])>> {
    if bytes.len() > LIMIT || bytes.len() < 74 {
        return None;
    }
    let (mut input, checksum) = bytes.split_at(bytes.len() - 32);
    if Sha256::digest(input).as_slice() != checksum
        || take(&mut input, 8)? != MAGIC
        || take(&mut input, 32)? != key
    {
        return None;
    }
    let count = u16::from_le_bytes(take(&mut input, 2)?.try_into().ok()?) as usize;
    if count == 0 || count > MAX_FILES {
        return None;
    }
    let mut names = BTreeSet::new();
    let mut entries = Vec::with_capacity(count);
    for _ in 0..count {
        let length = u16::from_le_bytes(take(&mut input, 2)?.try_into().ok()?) as usize;
        let name = std::str::from_utf8(take(&mut input, length)?).ok()?;
        if !valid_name(name) || !names.insert(name.to_ascii_lowercase()) {
            return None;
        }
        let length = u32::from_le_bytes(take(&mut input, 4)?.try_into().ok()?) as usize;
        if length == 0 {
            return None;
        }
        entries.push((name, take(&mut input, length)?));
    }
    input.is_empty().then_some(entries)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn key_changes_with_shader_runtime_or_device_and_uses_unambiguous_parts() {
        assert_ne!(key_for(&[b"a", b"bc"]), key_for(&[b"ab", b"c"]));
        let original = key_for(&[b"d3d11", b"driver", b"mpv build", b"shader hash"]);
        for changed in [
            key_for(&[b"vulkan", b"driver", b"mpv build", b"shader hash"]),
            key_for(&[b"d3d11", b"other driver", b"mpv build", b"shader hash"]),
            key_for(&[b"d3d11", b"driver", b"other build", b"shader hash"]),
            key_for(&[b"d3d11", b"driver", b"mpv build", b"other hash"]),
        ] {
            assert_ne!(original, changed);
        }
    }
    #[test]
    fn bounded_archive_round_trip_rejects_wrong_keys_traversal_corruption_and_oversize() {
        let dir = std::env::temp_dir().join(format!("neon-cache-roundtrip-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let src = dir.join("source");
        let dest = dir.join("destination");
        fs::create_dir_all(&src).unwrap();
        fs::create_dir(&dest).unwrap();
        fs::write(src.join("cache-01.bin"), [0, 1, 255]).unwrap();
        let key = key_for(&[b"fixture"]);
        let cache = CalibrationCache {
            root: dir.clone(),
            path: dir.join(CACHE_PATH),
            key,
        };
        assert!(cache.save(&src).unwrap());
        assert!(cache.restore(&dest).unwrap());
        assert_eq!(fs::read(dest.join("cache-01.bin")).unwrap(), [0, 1, 255]);
        let bytes = fs::read(&cache.path).unwrap();
        assert!(decode(&bytes, &key_for(&[b"other"])).is_none());
        let mut corrupt = bytes;
        corrupt[50] ^= 1;
        assert!(decode(&corrupt, &key).is_none());
        let mut crafted = Vec::from(MAGIC.as_slice());
        crafted.extend_from_slice(&key);
        crafted.extend_from_slice(&1u16.to_le_bytes());
        crafted.extend_from_slice(&9u16.to_le_bytes());
        crafted.extend_from_slice(b"../escape");
        crafted.extend_from_slice(&1u32.to_le_bytes());
        crafted.push(1);
        let digest = Sha256::digest(&crafted);
        crafted.extend_from_slice(&digest);
        assert!(decode(&crafted, &key).is_none());

        for bad in [
            "../escape",
            "x/y",
            "x\\y",
            "CON.txt",
            "some:stream",
            "x.",
            "..",
            "",
        ] {
            assert!(!valid_name(bad), "{bad}");
        }
        fs::File::create(src.join("large.bin"))
            .unwrap()
            .set_len(LIMIT as u64)
            .unwrap();
        assert!(encode(&src, &key).unwrap().is_none());
        fs::remove_dir_all(dir).unwrap();
    }
    #[cfg(unix)]
    #[test]
    fn archive_and_generated_file_links_are_not_followed() {
        let dir = std::env::temp_dir().join(format!("neon-cache-links-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("source")).unwrap();
        fs::create_dir_all(dir.join("cache")).unwrap();
        fs::write(dir.join("secret.bin"), b"untouched").unwrap();
        std::os::unix::fs::symlink(dir.join("secret.bin"), dir.join("source/link.bin")).unwrap();
        assert!(encode(&dir.join("source"), &key_for(&[b"key"])).is_err());
        let cache = CalibrationCache {
            root: dir.clone(),
            path: dir.join(CACHE_PATH),
            key: key_for(&[b"key"]),
        };
        std::os::unix::fs::symlink(dir.join("secret.bin"), &cache.path).unwrap();
        assert!(cache.save(&dir.join("source")).is_err());
        assert_eq!(fs::read(dir.join("secret.bin")).unwrap(), b"untouched");
        fs::remove_dir_all(dir).unwrap();
    }
}
