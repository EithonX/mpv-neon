use std::collections::{BTreeMap, HashSet};
use std::fs::File;
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use neon_core::config::{HardwareTier, UpdateChannel};
use neon_core::manifest::{Manifest, ManifestAsset};
use sha2::{Digest, Sha256};

use crate::platform::InstallPaths;
use crate::ui;

pub const EMBEDDED_MANIFEST: &str = include_str!("../../../manifest.json");
pub const DEFAULT_MAX_EXTRACT_BYTES: u64 = 512 * 1024 * 1024;
const MAX_ARCHIVE_ENTRIES: usize = 16_384;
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
    if normalized.len() > 4096
        || normalized.chars().any(char::is_control)
        || normalized.starts_with('/')
        || normalized.contains(':')
    {
        return Err(format!("Unsafe absolute path in archive: {raw}"));
    }
    let path = Path::new(&normalized);
    let mut clean = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::Normal(part) => {
                if !part.to_str().is_some_and(crate::atomic::portable_component) {
                    return Err(format!("Unsafe portable archive entry: {raw}"));
                }
                clean.push(part);
            }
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
    path.to_string_lossy()
        .replace('\\', "/")
        .to_ascii_lowercase()
}

#[derive(Default)]
struct ArchiveEntryTracker {
    files: HashSet<String>,
    dirs: HashSet<String>,
    spellings: BTreeMap<String, String>,
}

impl ArchiveEntryTracker {
    fn record(&mut self, path: &Path, is_dir: bool) -> bool {
        let mut prefix = PathBuf::new();
        let count = path.components().count();
        for (index, component) in path.components().enumerate() {
            prefix.push(component.as_os_str());
            let key = archive_entry_key(&prefix);
            let spelling = prefix.to_string_lossy().replace('\\', "/");
            if self
                .spellings
                .get(&key)
                .is_some_and(|previous| previous != &spelling)
            {
                return true;
            }
            self.spellings.insert(key.clone(), spelling);
            if index + 1 < count || is_dir {
                if self.files.contains(&key) {
                    return true;
                }
                self.dirs.insert(key);
            } else if self.dirs.contains(&key) || !self.files.insert(key) {
                return true;
            }
        }
        false
    }
}

pub fn extract_zip_safe(
    archive_path: &Path,
    dest_dir: &Path,
    max_bytes: u64,
) -> Result<u64, String> {
    let file = File::open(archive_path).map_err(|e| format!("open zip: {e}"))?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| format!("read zip: {e}"))?;
    if archive.len() > MAX_ARCHIVE_ENTRIES {
        return Err("Zip archive exceeds entry limit".into());
    }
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
        if entry.enclosed_name().is_none() {
            return Err(format!("Unsafe zip path rejected: {entry_name}"));
        }
        let enclosed = validate_relative_path(&entry_name)?;
        if entry.is_symlink() {
            return Err(format!("Symlink rejected in zip: {entry_name}"));
        }
        if tracker.record(&enclosed, entry.is_dir()) {
            return Err(format!("Duplicate zip entry rejected: {entry_name}"));
        }
        let out_path = dest_dir.join(enclosed);
        if entry.is_dir() {
            crate::atomic::validate_destination_ancestors(dest_dir, &out_path.join("entry"))?;
        } else {
            crate::atomic::validate_destination_ancestors(dest_dir, &out_path)?;
        }
        if entry.is_dir() {
            std::fs::create_dir_all(&out_path).map_err(|e| format!("mkdir: {e}"))?;
            continue;
        }
        if let Some(parent) = out_path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("mkdir: {e}"))?;
        }
        let mut out = File::create_new(&out_path)
            .map_err(|e| format!("create archive file without replacement: {e}"))?;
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
    if archive.len() > MAX_ARCHIVE_ENTRIES {
        return Err("Zip archive exceeds entry limit".into());
    }
    if archive.has_duplicate_names() {
        return Err(format!("Duplicate zip entry rejected: {member_path}"));
    }
    let wanted = archive_entry_key(&validate_relative_path(member_path)?);
    let mut matches = 0;
    for i in 0..archive.len() {
        let entry = archive.by_index(i).map_err(|e| format!("read zip: {e}"))?;
        if let Some(path) = entry.enclosed_name()
            && archive_entry_key(&path) == wanted
        {
            matches += 1;
        }
    }
    if matches > 1 {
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
    let mut out = File::create_new(dest_file)
        .map_err(|e| format!("create archive member without replacement: {e}"))?;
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
            if tracker.record(&rel, entry.is_directory()) {
                return Err(sevenz_rust2::Error::Other(std::borrow::Cow::Owned(
                    format!("Duplicate 7z entry rejected: {}", entry.name()),
                )));
            }
            let out_path = dest_dir.join(rel);
            let check = if entry.is_directory() {
                out_path.join("entry")
            } else {
                out_path.clone()
            };
            crate::atomic::validate_destination_ancestors(dest_dir, &check)
                .map_err(|e| sevenz_rust2::Error::Other(std::borrow::Cow::Owned(e)))?;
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
            let mut out = File::create_new(&out_path)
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
            .https_only(true)
            .max_redirects(0)
            .redirect_auth_headers(ureq::config::RedirectAuthHeaders::Never)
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
        let filled = (pct * 15) / 100;
        let bar = format!(
            "{}{}{}",
            ui::glyph("━", "=").repeat(filled),
            ui::glyph("│", "|"),
            ui::glyph("─", "-").repeat(15 - filled)
        );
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

const MAX_DOWNLOAD_REDIRECTS: usize = 5;

fn validated_download_uri(raw: &str) -> Result<ureq::http::Uri, String> {
    let uri = raw
        .parse::<ureq::http::Uri>()
        .map_err(|_| "Invalid provisioning URL".to_owned())?;
    let allowed = [
        "api.github.com",
        "github.com",
        "raw.githubusercontent.com",
        "gist.githubusercontent.com",
        "release-assets.githubusercontent.com",
        "objects.githubusercontent.com",
        "github-releases.githubusercontent.com",
    ];
    if uri.scheme_str() != Some("https")
        || !uri
            .host()
            .is_some_and(|host| allowed.iter().any(|h| host.eq_ignore_ascii_case(h)))
        || uri
            .authority()
            .is_none_or(|authority| authority.as_str().contains('@'))
        || uri.port_u16().is_some_and(|port| port != 443)
    {
        return Err("Provisioning requires an approved GitHub HTTPS origin".into());
    }
    Ok(uri)
}

fn download_redirect(uri: &ureq::http::Uri, location: &str) -> Result<ureq::http::Uri, String> {
    if location.starts_with('/') && !location.starts_with("//") {
        return validated_download_uri(&format!(
            "https://{}{}",
            uri.authority().ok_or("Missing provisioning origin")?,
            location
        ));
    }
    validated_download_uri(location)
}

fn github_api_origin(uri: &ureq::http::Uri) -> bool {
    uri.host()
        .is_some_and(|host| host.eq_ignore_ascii_case("api.github.com"))
}

fn download_error(uri: &ureq::http::Uri, error: &ureq::Error) -> String {
    let host = uri.host().unwrap_or("GitHub");
    match error {
        ureq::Error::StatusCode(code) if github_api_origin(uri) && matches!(code, 403 | 429) => {
            format!(
                "HTTPS request to {host} failed ({code}); GitHub API rate limit may be exceeded; set GITHUB_TOKEN or retry later"
            )
        }
        ureq::Error::StatusCode(code) => format!("HTTPS request to {host} failed ({code})"),
        ureq::Error::Timeout(_) => format!("HTTPS request to {host} timed out"),
        ureq::Error::HostNotFound => format!("Could not resolve {host}"),
        _ => format!("HTTPS request to {host} failed"),
    }
}

fn follow_download_redirects<T>(
    original: ureq::http::Uri,
    mut request: impl FnMut(&ureq::http::Uri, bool) -> Result<(u16, Option<String>, T), String>,
) -> Result<T, String> {
    let mut uri = original;
    let mut allow_auth = github_api_origin(&uri);
    for redirects in 0..=MAX_DOWNLOAD_REDIRECTS {
        let (status, location, response) = request(&uri, allow_auth)?;
        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            if redirects == MAX_DOWNLOAD_REDIRECTS {
                return Err("Provisioning exceeded redirect limit".into());
            }
            uri = download_redirect(
                &uri,
                location.as_deref().ok_or("Missing redirect destination")?,
            )?;
            allow_auth &= github_api_origin(&uri);
        } else if (200..300).contains(&status) {
            return Ok(response);
        } else {
            return Err(format!("Unexpected provisioning response ({status})"));
        }
    }
    Err("Provisioning exceeded redirect limit".into())
}

fn download_response(
    original: ureq::http::Uri,
) -> Result<ureq::http::Response<ureq::Body>, String> {
    let token = std::env::var("GITHUB_TOKEN").ok();
    let started = Instant::now();
    let global_limit = http_agent().config().timeouts().global;
    follow_download_redirects(original, |uri, allow_auth| {
        let mut request = http_agent()
            .get(uri.clone())
            .header("User-Agent", "neon-cli/0.1");
        if allow_auth
            && let Some(token) = token
                .as_deref()
                .map(str::trim)
                .filter(|token| !token.is_empty())
        {
            request = request.header("Authorization", &format!("Bearer {token}"));
        }
        if let Some(limit) = global_limit {
            let remaining = limit
                .checked_sub(started.elapsed())
                .filter(|time| !time.is_zero())
                .ok_or("Provisioning request timed out")?;
            request = request.config().timeout_global(Some(remaining)).build();
        }
        let response = request
            .call()
            .map_err(|error| download_error(uri, &error))?;
        let status = response.status().as_u16();
        let location = response
            .headers()
            .get("location")
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        Ok((status, location, response))
    })
}

pub fn download_bytes_labeled(
    url: &str,
    phase: Option<&str>,
    label: Option<&str>,
) -> Result<Vec<u8>, String> {
    let original = validated_download_uri(url)?;
    let host = original.host().unwrap_or("GitHub").to_owned();
    let mut resp = download_response(original).inspect_err(|_| ui::clear_live())?;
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
        let n = reader.read(&mut chunk).map_err(|_| {
            ui::clear_live();
            format!("Reading provisioning response from {host} failed")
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
            "Download from {host} was truncated ({} of {} bytes)",
            buf.len(),
            total.unwrap_or_default()
        ));
    }
    Ok(buf)
}

pub fn download_bytes(url: &str) -> Result<Vec<u8>, String> {
    download_bytes_labeled(url, None, None)
}

#[derive(Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Versions {
    files: BTreeMap<String, (String, String)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    release_tag: Option<String>,
    #[serde(skip)]
    force: bool,
}

pub fn digest(path: &Path) -> Result<String, String> {
    let mut file = crate::atomic::open_regular_read(path)
        .map_err(|e| format!("open {}: {e}", path.display()))?;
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

fn installation_identity(
    build_tag: &str,
    bundle_digest: Option<&str>,
    bundle_tag: Option<&str>,
) -> Result<(String, Option<String>), String> {
    match (bundle_digest, bundle_tag) {
        (None, None) => Ok((build_tag.to_owned(), None)),
        (Some(digest), Some(tag))
            if digest.len() == 64
                && digest.bytes().all(|c| c.is_ascii_hexdigit())
                && valid_release_tag(tag)
                && valid_release_tag(build_tag)
                && tag == build_tag =>
        {
            Ok((digest.to_ascii_lowercase(), Some(tag.to_owned())))
        }
        _ => Err("Installer bundle identity does not match this manager build. Download a verified Neon release again.".into()),
    }
}

impl Versions {
    pub fn read_receipt(paths: &InstallPaths) -> Result<Option<Self>, String> {
        let path = paths.config_dir.join("installed-versions.json");
        crate::atomic::validate_destination_ancestors(&paths.root_dir, &path)?;
        Self::read_receipt_at(&path)
    }

    pub(crate) fn read_receipt_at(path: &Path) -> Result<Option<Self>, String> {
        let file = match crate::atomic::open_regular_read(path) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(format!("open installed versions: {e}")),
        };
        let mut bytes = Vec::new();
        file.take(1_048_577)
            .read_to_end(&mut bytes)
            .map_err(|e| format!("read installed versions: {e}"))?;
        if bytes.len() > 1_048_576 {
            return Err("Installed versions receipt exceeds the size limit".into());
        }
        let state: Self = serde_json::from_slice(&bytes)
            .map_err(|e| format!("Invalid installed versions receipt: {e}"))?;
        let mut keys = HashSet::new();
        if state.files.len() > 4096
            || state.files.iter().any(|(key, (source, hash))| {
                !crate::atomic::is_safe_relative_path(key)
                    || !keys.insert(key.to_ascii_lowercase())
                    || source.is_empty()
                    || source.len() > 4096
                    || source.chars().any(char::is_control)
                    || hash.len() != 64
                    || !hash.bytes().all(|b| b.is_ascii_hexdigit())
                    || !(key == "neon"
                        || ["mpv.exe", "ffmpeg.exe", "yt-dlp.exe", "deno.exe"]
                            .contains(&key.as_str())
                        || ["scripts/", "fonts/", "shaders/"]
                            .iter()
                            .any(|prefix| key.starts_with(prefix)))
            })
        {
            return Err("Invalid path, source or digest in installed versions receipt".into());
        }
        Ok(Some(state))
    }

    pub fn load(paths: &InstallPaths, force: bool) -> Result<Self, String> {
        let mut state = match Self::read_receipt(paths).map_err(|error| {
            format!("Cannot read installed versions receipt: {error}. Run neon doctor; restore the receipt before changing the installation.")
        })? {
            Some(state) => state,
            None if crate::atomic::has_install_marker(&paths.root_dir, &paths.config_dir) => {
                return Err("Installed versions receipt is missing. Run neon doctor before changing the installation.".into());
            }
            None => Self::default(),
        };
        state.force = force;
        Ok(state)
    }

    pub fn require_release_checksum(&self, tag: &str, checksum: &str) -> Result<(), String> {
        if self.release_tag() != Some(tag) {
            return Ok(());
        }
        let recorded = self.source("neon")
            .filter(|hash| hash.len() == 64 && hash.bytes().all(|byte| byte.is_ascii_hexdigit()))
            .ok_or("Installed release checksum is missing or invalid. Run neon doctor before replacing this release.")?;
        if !recorded.eq_ignore_ascii_case(checksum) {
            return Err(format!(
                "Published checksum for {tag} differs from the installed release receipt. Refusing replacement of the same release; verify the release with its maintainer."
            ));
        }
        Ok(())
    }

    fn validate_install_identity(&self, identity: &(String, Option<String>)) -> Result<(), String> {
        match &identity.1 {
            Some(tag) => self.require_release_checksum(tag, &identity.0),
            None if self.release_tag().is_some() =>
                Err("Refusing to overwrite an existing release receipt with an unverified installer. Run neon update or neon repair.".into()),
            None => Ok(()),
        }
    }

    pub fn install_identity(&self) -> Result<(String, Option<String>), String> {
        let receipt_value = |name| match std::env::var(name) {
            Ok(value) => Ok(Some(value)),
            Err(std::env::VarError::NotPresent) => Ok(None),
            Err(std::env::VarError::NotUnicode(_)) => {
                Err("Installer bundle identity contains invalid text.".to_owned())
            }
        };
        let digest = receipt_value("NEON_BUNDLE_SHA256")?;
        let tag = receipt_value("NEON_BUNDLE_TAG")?;
        let identity = installation_identity(crate::BUILD_TAG, digest.as_deref(), tag.as_deref())?;
        self.validate_install_identity(&identity)?;
        Ok(identity)
    }

    pub fn record_install(
        &mut self,
        exe: &Path,
        identity: (String, Option<String>),
    ) -> Result<(), String> {
        self.validate_install_identity(&identity)?;
        let (source, release_tag) = identity;
        self.record("neon", source, exe)?;
        self.release_tag = release_tag;
        Ok(())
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

    pub(crate) fn recorded_digest(&self, key: &str) -> Option<&str> {
        self.files.get(key).map(|(_, digest)| digest.as_str())
    }

    pub(crate) fn verify_snapshot(&self, snapshot: &Path, plugin: &str) -> Result<(), String> {
        // Legacy snapshots may have no release records. Their inventory is
        // still verified independently, but recorded digests must never lie.
        if self.files.is_empty() {
            return Ok(());
        }
        let Some(source) = self.source("neon") else {
            return Err("Snapshot release receipt lacks the manager record".into());
        };
        for key in [
            format!("scripts/{plugin}"),
            "scripts/neon_ui/main.lua".into(),
            "scripts/neon_ui/pages.lua".into(),
            "scripts/neon_ui/renderer.lua".into(),
            "scripts/neon_ui/widgets.lua".into(),
            "scripts/neon_ui/neon_i18n.lua".into(),
        ] {
            if self.source(&key) != Some(source) {
                return Err(format!(
                    "Snapshot release receipt lacks a matching {key} record"
                ));
            }
        }
        let mut damaged = Vec::new();
        for (key, (_, expected)) in &self.files {
            let path = if key == "neon" {
                snapshot.join("manager")
            } else if ["mpv.exe", "ffmpeg.exe", "yt-dlp.exe", "deno.exe"].contains(&key.as_str()) {
                snapshot.join("runtime").join(key)
            } else {
                snapshot.join(key)
            };
            if crate::atomic::validate_destination_ancestors(snapshot, &path).is_err()
                || !digest(&path).is_ok_and(|actual| actual.eq_ignore_ascii_case(expected))
            {
                damaged.push(key.as_str());
            }
        }
        if damaged.is_empty() {
            Ok(())
        } else {
            Err(format!(
                "Snapshot components do not match their release receipt: {}",
                damaged.join(", ")
            ))
        }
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
        let mut files = Vec::new();
        crate::atomic::collect_relative_files(stage, Path::new("scripts/neon_ui"), &mut files)?;
        for key in files {
            self.record(&key, source.clone(), &stage.join(&key))?;
        }
        let adapter = "scripts/thumbfast.lua";
        if stage.join(adapter).is_file() {
            self.record(adapter, source.clone(), &stage.join(adapter))?;
        }
        let key = format!("scripts/{plugin}");
        self.record(&key, source, &stage.join(&key))
    }

    pub fn missing_coverage(
        &self,
        paths: &InstallPaths,
        manifest: &Manifest,
        tier: HardwareTier,
    ) -> Vec<String> {
        let mut required = std::collections::BTreeSet::from([
            "neon".to_string(),
            format!("scripts/{}", paths.plugin_filename),
        ]);
        for name in [
            "main.lua",
            "pages.lua",
            "renderer.lua",
            "widgets.lua",
            "neon_i18n.lua",
        ] {
            required.insert(format!("scripts/neon_ui/{name}"));
        }
        if manifest
            .assets
            .iter()
            .any(|a| a.dest == "scripts/.thumbfast-upstream.inc")
        {
            required.insert("scripts/thumbfast.lua".into());
        }
        for asset in manifest.assets_for_tier(tier) {
            required.insert(asset.dest.clone());
        }
        match crate::atomic::load_ownership(&paths.config_dir) {
            Ok(Some(receipt)) => {
                required.extend(receipt.config_files.into_iter().filter(|rel| {
                    ["scripts/", "fonts/", "shaders/"]
                        .iter()
                        .any(|prefix| rel.starts_with(prefix))
                }));
                required.extend(receipt.runtime_files);
            }
            _ => {
                required.insert("ownership receipt".into());
            }
        }
        if cfg!(windows) {
            for name in ["mpv.exe", "ffmpeg.exe", "yt-dlp.exe", "deno.exe"] {
                required.insert(name.into());
            }
        }
        required
            .into_iter()
            .filter(|key| !self.files.contains_key(key))
            .collect()
    }

    pub fn pinned_mismatches(&self, manifest: &Manifest, tier: HardwareTier) -> Vec<String> {
        manifest
            .assets_for_tier(tier)
            .into_iter()
            .filter_map(|asset| {
                let (_, hash) = self.files.get(&asset.dest)?;
                (asset.archive_member.is_none() && !hash.eq_ignore_ascii_case(&asset.sha256))
                    .then(|| asset.dest.clone())
            })
            .collect()
    }

    pub fn intact(&self, paths: &InstallPaths, manifest: &Manifest, tier: HardwareTier) -> bool {
        self.missing_coverage(paths, manifest, tier).is_empty()
            && self.pinned_mismatches(manifest, tier).is_empty()
            && self.mismatched(paths).is_empty()
    }

    pub fn mismatched(&self, paths: &InstallPaths) -> Vec<String> {
        let mut damaged = Vec::new();
        for (key, (source, _)) in &self.files {
            if !crate::atomic::is_safe_relative_path(key) {
                damaged.push(key.clone());
                continue;
            }
            let file = if key == "neon" {
                let root_manager = paths.root_dir.join(crate::atomic::manager_filename());
                let path_manager = crate::atomic::managed_path_manager(&paths.root_dir);
                if let Some(manager) = &path_manager
                    && !self.current(key, source, manager)
                {
                    damaged.push("neon (PATH copy)".into());
                }
                if !root_manager.exists()
                    && !root_manager.is_symlink()
                    && let Some(manager) = path_manager
                    && self.current(key, source, &manager)
                {
                    continue;
                }
                root_manager
            } else if cfg!(windows)
                && ["mpv.exe", "ffmpeg.exe", "yt-dlp.exe", "deno.exe"].contains(&key.as_str())
            {
                paths.root_dir.join(key)
            } else {
                paths.config_dir.join(key)
            };
            if crate::atomic::validate_destination_ancestors(&paths.root_dir, &file).is_err()
                || !self.current(key, source, &file)
            {
                damaged.push(key.clone());
            }
        }
        damaged.sort();
        damaged
    }

    fn current_asset(&self, asset: &ManifestAsset, source: &str, file: &Path) -> bool {
        self.current(&asset.dest, source, file)
            && (asset.archive_member.is_some()
                || self
                    .files
                    .get(&asset.dest)
                    .is_some_and(|(_, hash)| hash.eq_ignore_ascii_case(&asset.sha256)))
    }

    pub fn record_offline_asset(
        &mut self,
        asset: &ManifestAsset,
        file: &Path,
    ) -> Result<(), String> {
        let source = if asset.archive_member.is_some() {
            "offline-member".to_string()
        } else {
            let hash = digest(file)?;
            if !hash.eq_ignore_ascii_case(&asset.sha256) {
                return Err(format!("Offline asset changed: {}", asset.dest));
            }
            format!("{}:{:?}", asset.sha256, asset.archive_member)
        };
        self.record(&asset.dest, source, file)
    }

    #[cfg(windows)]
    pub fn record_offline_runtime(&mut self, paths: &InstallPaths) -> Result<(), String> {
        for name in ["mpv.exe", "ffmpeg.exe", "yt-dlp.exe", "deno.exe"] {
            let file = paths.root_dir.join(name);
            if file.is_file() {
                self.record(name, "offline-local".into(), &file)?;
            }
        }
        Ok(())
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
    let assets = manifest.assets_for_tier(tier);
    for asset in &assets {
        let supported = crate::atomic::is_safe_relative_path(&asset.dest)
            && ["scripts/", "fonts/", "shaders/"]
                .iter()
                .any(|prefix| asset.dest.starts_with(prefix))
            && asset.url.starts_with("https://")
            && asset.sha256.len() == 64
            && asset.sha256.bytes().all(|b| b.is_ascii_hexdigit());
        if !supported {
            return Err(format!("Invalid required manifest asset {}", asset.id));
        }
    }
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
            let reused = crate::atomic::validate_destination_ancestors(&paths.root_dir, &installed)
                .is_ok()
                && versions.current_asset(asset, &source, &installed)
                && crate::atomic::copy_file_synced(&installed, &dest).is_ok()
                && versions.current_asset(asset, &source, &dest);
            if reused {
                ui::status_live("Assets", &format!("verified {}...", asset.dest));
            } else {
                if dest.exists() {
                    std::fs::remove_file(&dest)
                        .map_err(|e| format!("remove invalid staged asset: {e}"))?;
                }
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
    let mpv_ok = neon_core::child_env::command("mpv")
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
            ) && (name != "yt-dlp.exe"
                || versions
                    .files
                    .get(name)
                    .is_some_and(|(_, hash)| hash.eq_ignore_ascii_case(&pin.sha256)))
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

pub(crate) fn compare_release_tags(installed: &str, available: &str) -> Option<std::cmp::Ordering> {
    fn key(tag: &str) -> Option<(u64, u64, u64, u64)> {
        if !valid_release_tag(tag) {
            return None;
        }
        let (a, b, c, beta, _) = release_version_key(tag);
        Some((a, b, c, if valid_beta(tag) { beta } else { u64::MAX }))
    }
    Some(key(installed)?.cmp(&key(available)?))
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseRef {
    pub tag: String,
    base_url: String,
    archive_name: String,
    pub expected_hash: String,
}

#[cfg(test)]
pub(crate) fn release_fixture(tag: &str, checksum: &str) -> ReleaseRef {
    let (target, ext) = current_release_target();
    ReleaseRef {
        tag: tag.into(),
        base_url: "https://example.invalid/never-download".into(),
        archive_name: format!("neon-{target}.{ext}"),
        expected_hash: checksum.into(),
    }
}

pub fn resolve_release(channel: UpdateChannel) -> Result<ReleaseRef, String> {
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
    resolve_release_tag(&tag)
}

/// Resolve only the named release, never the channel's current release.
pub fn resolve_release_tag(tag: &str) -> Result<ReleaseRef, String> {
    if !valid_release_tag(tag) {
        return Err("Invalid installed release tag".into());
    }
    let (target, ext) = current_release_target();
    let archive_name = format!("neon-{target}.{ext}");
    let base_url = format!("{NEON_RELEASES_BASE}/download/{tag}");
    ui::status_live("Release", "checking checksums...");
    let sums_bytes = download_bytes(&format!("{base_url}/SHA256SUMS.txt"))?;
    let sums_text = String::from_utf8_lossy(&sums_bytes);
    let expected_hash = parse_sha256sums(&sums_text, &archive_name)
        .ok_or_else(|| format!("SHA-256 entry for {archive_name} missing in SHA256SUMS.txt"))?;
    Ok(ReleaseRef {
        tag: tag.to_owned(),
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
    versions.require_release_checksum(&release.tag, &release.expected_hash)?;
    let started = Instant::now();
    let archive_name = &release.archive_name;
    let base_url = &release.base_url;
    let expected_hash = &release.expected_hash;
    let ext = if cfg!(windows) { "zip" } else { "tar.gz" };

    let cache = root.join(".neon-release");
    let mut downloaded_count = 0usize;
    let archive_bytes = if !versions.force
        && crate::atomic::regular_file_metadata(&cache)
            .is_ok_and(|meta| meta.is_some_and(|m| m.len() <= DEFAULT_MAX_EXTRACT_BYTES))
        && digest(&cache).is_ok_and(|h| &h == expected_hash)
    {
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
    if downloaded_count != 0 {
        crate::atomic::validate_destination_ancestors(root, &cache)?;
        crate::atomic::write_atomic(&cache, &archive_bytes)?;
    }
    let _ = std::fs::remove_file(&archive_path);
    ui::clear_live();
    Ok(ProvisionSummary {
        count: 1,
        downloaded_count,
        total_bytes,
        elapsed_secs: started.elapsed().as_secs_f64(),
    })
}

fn tar_field(raw: &[u8]) -> io::Result<&str> {
    let end = raw.iter().position(|&byte| byte == 0).unwrap_or(raw.len());
    std::str::from_utf8(&raw[..end]).map_err(|_| io::Error::from(io::ErrorKind::InvalidData))
}

fn tar_header_checksum(header: &[u8; 512]) -> u64 {
    header
        .iter()
        .enumerate()
        .map(|(index, &byte)| {
            u64::from(if (148..156).contains(&index) {
                b' '
            } else {
                byte
            })
        })
        .sum()
}

fn unpack_tar(bytes: &[u8], dest: &Path) -> io::Result<()> {
    let invalid = || io::Error::from(io::ErrorKind::InvalidData);
    let mut input = flate2::read::MultiGzDecoder::new(bytes).take(DEFAULT_MAX_EXTRACT_BYTES + 1);
    let mut header = [0; 512];
    let mut pax_path: Option<String> = None;
    let mut tracker = ArchiveEntryTracker::default();
    for _ in 0..1024 {
        input.read_exact(&mut header)?;
        if header == [0; 512] {
            if pax_path.is_some() {
                return Err(invalid());
            }
            input.read_exact(&mut header)?;
            if header != [0; 512] {
                return Err(invalid());
            }
            loop {
                let count = input.read(&mut header)?;
                if input.limit() == 0 || header[..count].iter().any(|&byte| byte != 0) {
                    return Err(invalid());
                }
                if count == 0 {
                    return Ok(());
                }
            }
        }
        let checksum =
            u64::from_str_radix(tar_field(&header[148..156])?.trim(), 8).map_err(|_| invalid())?;
        if checksum != tar_header_checksum(&header) {
            return Err(invalid());
        }
        let size =
            u64::from_str_radix(tar_field(&header[124..136])?.trim(), 8).map_err(|_| invalid())?;
        let kind = header[156];
        if matches!(kind, b'x' | b'g') {
            if size > 64 * 1024 || pax_path.is_some() {
                return Err(invalid());
            }
            let pax_len = usize::try_from(size).map_err(|_| invalid())?;
            let mut pax = vec![0u8; pax_len];
            input.read_exact(&mut pax)?;
            let pad = usize::try_from((512 - size % 512) % 512).map_err(|_| invalid())?;
            input.read_exact(&mut header[..pad])?;
            let path = parse_pax_path(&pax)?;
            if kind == b'g' && path.is_some() {
                return Err(invalid());
            }
            pax_path = path;
            continue;
        }
        let name = tar_field(&header[..100])?;
        let prefix = tar_field(&header[345..500])?;
        let full_name = pax_path.take().unwrap_or_else(|| {
            if prefix.is_empty() {
                name.to_owned()
            } else {
                format!("{prefix}/{name}")
            }
        });
        if kind == b'5' && size == 0 && matches!(full_name.as_str(), "." | "./") {
            continue;
        }
        let path = validate_relative_path(&full_name).map_err(|_| invalid())?;
        if kind == b'5' && size == 0 {
            if tracker.record(&path, true) {
                return Err(invalid());
            }
            continue;
        }
        if !matches!(kind, b'0' | 0) || tracker.record(&path, false) {
            return Err(invalid());
        }
        let out = dest.join(path);
        crate::atomic::validate_destination_ancestors(dest, &out).map_err(|_| invalid())?;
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

fn parse_pax_path(payload: &[u8]) -> io::Result<Option<String>> {
    let invalid = || io::Error::from(io::ErrorKind::InvalidData);
    let mut rest = std::str::from_utf8(payload).map_err(|_| invalid())?;
    let mut path = None;
    while !rest.is_empty() {
        let space = rest.find(' ').ok_or_else(invalid)?;
        let len: usize = rest[..space].parse().map_err(|_| invalid())?;
        if len <= space + 1 || len > rest.len() || !rest.is_char_boundary(len) {
            return Err(invalid());
        }
        let record = rest[space + 1..len]
            .strip_suffix('\n')
            .ok_or_else(invalid)?;
        let (key, value) = record.split_once('=').ok_or_else(invalid)?;
        match key {
            "path" => path = Some(value.to_owned()),
            "mtime" | "atime" | "ctime" | "uid" | "gid" | "uname" | "gname" => (),
            _ => return Err(invalid()),
        }
        rest = &rest[len..];
    }
    Ok(path)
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
    #[test]
    fn corrupt_install_receipt_is_never_an_empty_install_even_with_force() {
        let base = std::env::temp_dir().join(format!("neon-versions-load-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let paths = InstallPaths::resolve(Some(&base));
        std::fs::create_dir_all(&paths.config_dir).unwrap();
        assert!(
            Versions::load(&paths, false)
                .unwrap()
                .source("neon")
                .is_none()
        );
        let receipt = paths.config_dir.join("installed-versions.json");
        std::fs::write(&receipt, "{corrupt").unwrap();
        for force in [false, true] {
            let err = Versions::load(&paths, force)
                .err()
                .expect("corrupt receipt accepted");
            assert!(
                err.contains("Cannot read installed versions receipt"),
                "{err}"
            );
            assert_eq!(std::fs::read_to_string(&receipt).unwrap(), "{corrupt");
        }
        std::fs::remove_file(&receipt).unwrap();
        std::fs::write(crate::atomic::ownership_path(&paths.config_dir), "{}").unwrap();
        assert!(
            Versions::load(&paths, false)
                .err()
                .expect("missing managed receipt accepted")
                .contains("receipt is missing")
        );
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn portable_archive_rejects_ascii_case_collisions_and_preexisting_files() {
        use std::io::Write;
        let base = std::env::temp_dir().join(format!("neon-archive-case-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let archive = base.join("case.zip");
        let mut zip = zip::ZipWriter::new(File::create(&archive).unwrap());
        for (name, data) in [("neon", b"first"), ("NEON", b"other")] {
            zip.start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(data).unwrap();
        }
        zip.finish().unwrap();
        let extracted = base.join("out");
        assert!(
            extract_zip_safe(&archive, &extracted, 1024)
                .unwrap_err()
                .contains("Duplicate zip entry")
        );
        assert_eq!(std::fs::read(extracted.join("neon")).unwrap(), b"first");
        std::fs::remove_dir_all(&extracted).unwrap();
        std::fs::create_dir(&extracted).unwrap();
        std::fs::write(extracted.join("neon"), "user file").unwrap();
        assert!(extract_zip_safe(&archive, &extracted, 1024).is_err());
        assert_eq!(
            std::fs::read_to_string(extracted.join("neon")).unwrap(),
            "user file"
        );
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn same_release_checksum_is_immutable_even_with_force_or_reinstall() {
        let tag = "v0.1.0-beta.10";
        let hash = "a".repeat(64);
        let other = "b".repeat(64);
        let mut versions = Versions {
            release_tag: Some(tag.into()),
            force: true,
            files: BTreeMap::from([("neon".into(), (hash.clone(), "c".repeat(64)))]),
        };
        assert!(
            versions
                .require_release_checksum(tag, &hash.to_ascii_uppercase())
                .is_ok()
        );
        assert!(
            versions
                .require_release_checksum("v0.1.0-beta.11", &other)
                .is_ok()
        );
        assert!(
            versions
                .require_release_checksum(tag, &other)
                .unwrap_err()
                .contains("differs")
        );
        assert!(
            versions
                .validate_install_identity(&(hash.clone(), Some(tag.into())))
                .is_ok()
        );
        assert!(
            versions
                .validate_install_identity(&(other.clone(), Some(tag.into())))
                .is_err()
        );
        assert!(
            versions
                .validate_install_identity(&(tag.into(), None))
                .is_err()
        );
        let root = crate::atomic::staging(&std::env::temp_dir()).unwrap();
        let cache = root.join(".neon-release");
        std::fs::write(&cache, b"prior cached archive").unwrap();
        let dest = root.join("release");
        let error = fetch_and_stage_neon_release(
            &release_fixture(tag, &other),
            &dest,
            &root,
            &mut versions,
        )
        .unwrap_err();
        assert!(error.contains("differs"), "{error}");
        assert!(!dest.exists());
        assert_eq!(std::fs::read(&cache).unwrap(), b"prior cached archive");
        assert_eq!(versions.source("neon"), Some(hash.as_str()));
        versions.files.remove("neon");
        assert!(
            versions
                .require_release_checksum(tag, &hash)
                .unwrap_err()
                .contains("missing or invalid")
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn identical_same_tag_release_can_still_be_staged_from_verified_cache() {
        let root = crate::atomic::staging(&std::env::temp_dir()).unwrap();
        let cache = root.join(".neon-release");
        let binary = crate::tests::native_plugin_bytes();
        let bin = if cfg!(windows) { "neon.exe" } else { "neon" };
        if cfg!(windows) {
            let mut archive = zip::ZipWriter::new(File::create(&cache).unwrap());
            archive
                .start_file(bin, zip::write::SimpleFileOptions::default())
                .unwrap();
            archive.write_all(&binary).unwrap();
            archive.finish().unwrap();
        } else {
            use flate2::{Compression, write::GzEncoder};
            let mut header = [0u8; 512];
            header[..bin.len()].copy_from_slice(bin.as_bytes());
            header[124..136].copy_from_slice(format!("{:011o}\0", binary.len()).as_bytes());
            header[156] = b'0';
            let checksum = format!("{:06o}\0 ", tar_header_checksum(&header));
            header[148..156].copy_from_slice(checksum.as_bytes());
            let mut archive = GzEncoder::new(File::create(&cache).unwrap(), Compression::fast());
            archive.write_all(&header).unwrap();
            archive.write_all(&binary).unwrap();
            archive
                .write_all(&vec![0u8; (512 - binary.len() % 512) % 512 + 1024])
                .unwrap();
            archive.finish().unwrap();
        }
        let hash = digest(&cache).unwrap();
        let tag = "v0.1.0-beta.10";
        let mut versions = Versions {
            release_tag: Some(tag.into()),
            files: BTreeMap::from([("neon".into(), (hash.clone(), "c".repeat(64)))]),
            ..Default::default()
        };
        let dest = root.join("bundle");
        let summary =
            fetch_and_stage_neon_release(&release_fixture(tag, &hash), &dest, &root, &mut versions)
                .unwrap();
        assert_eq!(summary.downloaded_count, 0);
        assert_eq!(std::fs::read(dest.join(bin)).unwrap(), binary);
        assert_eq!(versions.source("neon"), Some(hash.as_str()));
        assert_eq!(versions.release_tag(), Some(tag));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn installer_identity_cannot_claim_another_tag_or_a_development_build() {
        let tag = "v0.1.0-beta.99";
        let digest = "A".repeat(64);
        assert_eq!(
            installation_identity(tag, Some(&digest), Some(tag)).unwrap(),
            (digest.to_lowercase(), Some(tag.to_owned()))
        );
        assert_eq!(
            installation_identity("0.1.0-dev", None, None).unwrap(),
            ("0.1.0-dev".into(), None)
        );
        assert_eq!(
            installation_identity(tag, None, None).unwrap(),
            (tag.into(), None)
        );
        assert!(installation_identity(tag, Some(&digest), Some("v0.1.0-beta.98")).is_err());
        assert!(installation_identity("0.1.0-dev", Some(&digest), Some(tag)).is_err());
        assert!(installation_identity(tag, Some(&digest), None).is_err());
        assert!(installation_identity(tag, None, Some(tag)).is_err());
        assert!(installation_identity(tag, Some("invalid"), Some(tag)).is_err());
    }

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
    fn provisioning_redirects_are_bounded_and_auth_never_crosses_origin() {
        assert!(http_agent().config().https_only());
        assert_eq!(http_agent().config().max_redirects(), 0);
        for url in [
            "http://api.github.com/repos/x",
            "https://evil.example/a?secret=canary",
            "https://api.github.com@evil.example/a",
            "https://api.github.com:8443/repos/x",
            "https://secret:canary@api.github.com/repos/x",
        ] {
            let error = validated_download_uri(url).unwrap_err();
            assert!(!error.contains("canary"), "{error}");
        }
        let start = validated_download_uri("https://api.github.com/repos/x?secret=canary").unwrap();
        let error = download_error(&start, &ureq::Error::BadUri("canary".into()));
        assert!(!error.contains("canary"), "{error}");
        let mut redirects = [
            (
                "api.github.com",
                true,
                Some("https://release-assets.githubusercontent.com/a?secret=canary"),
            ),
            (
                "release-assets.githubusercontent.com",
                false,
                Some("https://api.github.com/repos/x"),
            ),
            ("api.github.com", false, None),
        ]
        .into_iter();
        assert_eq!(
            follow_download_redirects(start.clone(), |uri, auth| {
                let (host, expected_auth, next) = redirects.next().unwrap();
                assert_eq!(uri.host(), Some(host));
                assert_eq!(auth, expected_auth);
                Ok((
                    if next.is_some() { 302 } else { 200 },
                    next.map(str::to_owned),
                    "ok",
                ))
            })
            .unwrap(),
            "ok"
        );
        for destination in [
            "http://github.com/a",
            "https://evil.example/a",
            "//evil.example/a",
        ] {
            let mut calls = 0;
            assert!(
                follow_download_redirects(start.clone(), |_, _| {
                    calls += 1;
                    Ok((302, Some(destination.into()), ()))
                })
                .is_err()
            );
            assert_eq!(calls, 1);
        }
        let mut calls = 0;
        assert!(
            follow_download_redirects(start, |_, _| {
                calls += 1;
                Ok((302, Some("/repos/x".into()), ()))
            })
            .is_err()
        );
        assert_eq!(calls, MAX_DOWNLOAD_REDIRECTS + 1);
    }

    #[test]
    fn zip_entry_limit_rejects_zero_length_members_before_creating_files() {
        let root = crate::atomic::staging(&std::env::temp_dir()).unwrap();
        let zip_path = root.join("many.zip");
        let mut archive = zip::ZipWriter::new(File::create(&zip_path).unwrap());
        for index in 0..=MAX_ARCHIVE_ENTRIES {
            archive
                .start_file(format!("entry-{index}"), SimpleFileOptions::default())
                .unwrap();
        }
        archive.finish().unwrap();
        let dest = root.join("out");
        assert!(
            extract_zip_safe(&zip_path, &dest, 1024)
                .unwrap_err()
                .contains("entry limit")
        );
        assert!(!dest.exists());
        let member = dest.join("single");
        assert!(
            extract_zip_member_safe(&std::fs::read(&zip_path).unwrap(), "entry-0", &member, 1024)
                .unwrap_err()
                .contains("entry limit")
        );
        assert!(!dest.exists());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn pax_last_path_wins_without_stripping_embedded_newline() {
        fn record(value: &str) -> String {
            let base = format!(" path={value}\n");
            let mut length = base.len() + 1;
            loop {
                let next = base.len() + length.to_string().len();
                if next == length {
                    return format!("{length}{base}");
                }
                length = next;
            }
        }
        let payload = format!("{}{}", record("old"), record("new\n"));
        assert_eq!(
            parse_pax_path(payload.as_bytes()).unwrap().as_deref(),
            Some("new\n")
        );
        assert!(validate_relative_path("new\n").is_err());
        let bad = format!("{payload}1 x");
        assert!(parse_pax_path(bad.as_bytes()).is_err());
        assert!(parse_pax_path(b"10 size=1\n").is_err());
    }

    #[test]
    fn tar_checksum_and_complete_gzip_are_required() {
        use flate2::{Compression, write::GzEncoder};
        let mut archive = [0u8; 2048];
        archive[..7].copy_from_slice(b"fixture");
        archive[124..135].copy_from_slice(b"00000000001");
        archive[156] = b'0';
        let header: &[u8; 512] = archive[..512].try_into().unwrap();
        let checksum = format!("{:06o}\0 ", tar_header_checksum(header));
        archive[148..156].copy_from_slice(checksum.as_bytes());
        archive[512] = b'x';
        let encode = |raw: &[u8]| {
            let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
            encoder.write_all(raw).unwrap();
            encoder.finish().unwrap()
        };
        let root = crate::atomic::staging(&std::env::temp_dir()).unwrap();
        let mut bad = archive;
        bad[0] ^= 1;
        assert!(unpack_tar(&encode(&bad), &root).is_err());
        assert!(!root.join("fixture").exists());
        assert!(unpack_tar(&encode(&archive), &root).is_ok());
        assert_eq!(std::fs::read(root.join("fixture")).unwrap(), b"x");
        std::fs::remove_file(root.join("fixture")).unwrap();
        let mut truncated = encode(&archive);
        truncated.truncate(truncated.len() - 8);
        assert!(unpack_tar(&truncated, &root).is_err());
        std::fs::remove_dir_all(root).unwrap();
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
            let mut archive = [0; 2048];
            archive[..name.len()].copy_from_slice(name.as_bytes());
            archive[124..135].copy_from_slice(b"00000000001");
            archive[156] = kind;
            let header: &[u8; 512] = archive[..512].try_into().unwrap();
            let checksum = format!("{:06o}\0 ", tar_header_checksum(header));
            archive[148..156].copy_from_slice(checksum.as_bytes());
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
    fn asset_cache_cannot_override_manifest_hash() {
        let dir = crate::atomic::staging(&std::env::temp_dir()).unwrap();
        let path = dir.join("asset");
        std::fs::write(&path, b"unexpected").unwrap();
        let sha = hex::encode(Sha256::digest(b"pinned"));
        let manifest = Manifest::from_json_str(&format!(r#"{{"schema_version":1,"assets":[{{"id":"shader","kind":"shader","repo":"a/b","version":"v1","url":"https://example.com/a.glsl","dest":"shaders/a.glsl","tiers":["lite"],"sha256":"{sha}"}}]}}"#)).unwrap();
        let asset = &manifest.assets[0];
        let source = format!("{sha}:None");
        let mut state = Versions::default();
        state.record(&asset.dest, source.clone(), &path).unwrap();
        assert!(state.current(&asset.dest, &source, &path));
        assert!(!state.current_asset(asset, &source, &path));
        assert_eq!(
            state.pinned_mismatches(&manifest, HardwareTier::Lite),
            vec![asset.dest.clone()]
        );
        std::fs::write(&path, b"pinned").unwrap();
        state.record(&asset.dest, source.clone(), &path).unwrap();
        assert!(state.current_asset(asset, &source, &path));
        assert!(
            state
                .pinned_mismatches(&manifest, HardwareTier::Lite)
                .is_empty()
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn portable_archive_names_reject_devices_streams_and_trailing_aliases() {
        for path in [
            "scripts/CON.txt",
            "fonts/NUL",
            "COM1.dll",
            "aux.log",
            "fonts/COM¹.txt",
            "fonts/asset.ttf:alternate",
            "scripts/script.lua.",
            "shaders/foo ",
            "scripts/LPT9",
        ] {
            assert!(validate_relative_path(path).is_err(), "{path}");
        }
        assert!(validate_relative_path("./scripts/neon_ui/main.lua").is_ok());
        assert!(validate_relative_path("fonts/Console.ttf").is_ok());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn digest_and_receipt_reject_links_and_pipes_without_waiting() {
        use std::os::unix::{ffi::OsStrExt, fs::symlink};
        let dir = crate::atomic::staging(&std::env::temp_dir()).unwrap();
        let paths = InstallPaths::resolve(Some(&dir));
        let real = dir.join("real");
        std::fs::write(&real, r#"{"files":{}}"#).unwrap();
        let receipt = paths.config_dir.join("installed-versions.json");
        symlink(&real, &receipt).unwrap();
        assert!(digest(&receipt).is_err());
        assert!(Versions::read_receipt(&paths).is_err());
        std::fs::remove_file(&receipt).unwrap();
        let name = std::ffi::CString::new(receipt.as_os_str().as_bytes()).unwrap();
        // SAFETY: name is a valid NUL-terminated path in our temporary directory.
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        assert!(digest(&receipt).is_err());
        assert!(Versions::read_receipt(&paths).is_err());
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
        assert!(!tracker.record(Path::new("dir"), true));
        assert!(!tracker.record(Path::new("dir"), true));
        assert!(tracker.record(Path::new("dir"), false));
        assert!(!tracker.record(Path::new("file"), false));
        assert!(tracker.record(Path::new("file"), false));
        assert!(tracker.record(Path::new("file"), true));
        assert!(!tracker.record(Path::new("Folder/first"), false));
        assert!(tracker.record(Path::new("folder/other"), false));
        assert!(tracker.record(Path::new("file/child"), false));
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
        assert!(parse_pax_path(b"1 x").is_err());
        assert!(parse_pax_path("8 path=é\n".as_bytes()).is_err());
        assert!(parse_pax_path("9 path=é".as_bytes()).is_err());
        let body = "path=dir/a\n";
        let payload = format!("{} {body}", body.len() + 3);
        assert_eq!(
            parse_pax_path(payload.as_bytes()).unwrap().as_deref(),
            Some("dir/a")
        );
    }

    #[test]
    fn unknown_required_manifest_destination_fails_before_download() {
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
        let result =
            provision_manifest_assets(&manifest, HardwareTier::High, &stage, &paths, &mut versions);
        assert!(result.err().unwrap().contains("future_lut"));
        assert!(!stage.join("shaders/a.glsl").is_file());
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
