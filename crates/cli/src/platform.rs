use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct InstallPaths {
    pub root_dir: PathBuf,
    pub config_dir: PathBuf,
    pub mpv_bin: PathBuf,
    pub plugin_filename: &'static str,
    pub resolve_error: Option<String>,
}

pub fn absolute_env_path(value: Option<std::ffi::OsString>) -> Option<PathBuf> {
    value
        .map(PathBuf::from)
        .filter(|path| !path.as_os_str().is_empty() && path.is_absolute())
}

pub fn env_absolute_path(key: &str) -> Option<PathBuf> {
    absolute_env_path(std::env::var_os(key))
}

impl InstallPaths {
    pub fn resolve(explicit_dir: Option<&Path>) -> Self {
        let (root_dir, resolve_error) = match explicit_dir {
            Some(dir) if dir.is_absolute() => (dir.to_path_buf(), None),
            Some(dir) => match std::env::current_dir() {
                Ok(cwd) => (cwd.join(dir), None),
                Err(e) => (
                    dir.to_path_buf(),
                    Some(format!(
                        "Cannot resolve relative install directory {}: {e}; pass an absolute --dir",
                        dir.display()
                    )),
                ),
            },
            None => match running_install_root() {
                Ok(Some(root)) => (root, None),
                Err(error) => (PathBuf::new(), Some(error)),
                Ok(None) => match default_install_root() {
                    Some(root) => (root, None),
                    None => (
                        PathBuf::new(),
                        Some("Cannot determine the install directory from the environment; pass --dir".to_string()),
                    ),
                },
            },
        };

        #[cfg(target_os = "windows")]
        let (config_dir, mpv_bin, plugin_filename) = (
            root_dir.join("portable_config"),
            root_dir.join("mpv.exe"),
            "neon.dll",
        );

        #[cfg(target_os = "macos")]
        let (config_dir, mpv_bin, plugin_filename) =
            (root_dir.clone(), PathBuf::from("mpv"), "libneon.dylib");

        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        let (config_dir, mpv_bin, plugin_filename) =
            (root_dir.clone(), PathBuf::from("mpv"), "libneon.so");

        Self {
            root_dir,
            config_dir,
            mpv_bin,
            plugin_filename,
            resolve_error,
        }
    }

    pub fn plugin_dest(&self) -> PathBuf {
        self.config_dir.join("scripts").join(self.plugin_filename)
    }

    pub fn neon_toml_path(&self) -> PathBuf {
        self.config_dir.join("neon.toml")
    }

    pub fn validate_target_dir(&self) -> Result<(), String> {
        if let Some(error) = &self.resolve_error {
            return Err(error.clone());
        }
        validate_install_root(&self.root_dir)
    }
}

fn canonicalize_or_normalize(path: &Path) -> PathBuf {
    if let Ok(canon) = path.canonicalize() {
        return canon;
    }
    let mut cur = path.to_path_buf();
    let mut tail = Vec::new();
    while !cur.exists() {
        let Some(name) = cur.file_name().map(std::ffi::OsStr::to_os_string) else {
            break;
        };
        tail.push(name);
        if !cur.pop() {
            break;
        }
    }
    let mut base = cur.canonicalize().unwrap_or(cur);
    for seg in tail.into_iter().rev() {
        base.push(seg);
    }
    base
}

fn same_path(a: &Path, b: &Path) -> bool {
    let ca = canonicalize_or_normalize(a);
    let cb = canonicalize_or_normalize(b);
    #[cfg(target_os = "windows")]
    {
        ca.to_string_lossy()
            .eq_ignore_ascii_case(&cb.to_string_lossy())
    }
    #[cfg(not(target_os = "windows"))]
    {
        ca == cb
    }
}

fn path_starts_with(path: &Path, prefix: &Path) -> bool {
    #[cfg(target_os = "windows")]
    {
        let path = path.to_string_lossy().to_ascii_lowercase();
        let prefix = prefix
            .to_string_lossy()
            .trim_end_matches(['\\', '/'])
            .to_ascii_lowercase();
        path == prefix
            || path
                .strip_prefix(&prefix)
                .is_some_and(|rest| rest.starts_with(['\\', '/']))
    }
    #[cfg(not(target_os = "windows"))]
    {
        path.starts_with(prefix)
    }
}

#[cfg(any(target_os = "windows", test))]
fn windows_protected_path(raw: &str) -> bool {
    let normalized = raw.replace('/', "\\");
    let trimmed = normalized.strip_prefix(r"\\?\").unwrap_or(&normalized);
    let parts: Vec<&str> = trimmed
        .split('\\')
        .filter(|part| !part.is_empty())
        .collect();
    if parts.len() < 2 || !parts[0].ends_with(':') {
        return false;
    }
    let second = parts[1].to_ascii_lowercase();
    if matches!(
        second.as_str(),
        "windows"
            | "program files"
            | "program files (x86)"
            | "programdata"
            | "$recycle.bin"
            | "system volume information"
            | "recovery"
    ) {
        return true;
    }
    second == "users" && parts.len() <= 3
}

fn invalid_path_text(path: &Path) -> bool {
    path.to_str().is_none_or(|text| {
        text.chars()
            .any(|ch| ch.is_control() || matches!(ch, '\u{2028}' | '\u{2029}'))
    })
}

pub fn validate_install_root(root: &Path) -> Result<(), String> {
    if root.as_os_str().is_empty() {
        return Err("Refusing empty install directory".into());
    }
    let norm = canonicalize_or_normalize(root);
    if invalid_path_text(root) || invalid_path_text(&norm) {
        return Err("Install directory must be valid Unicode without control characters or line separators.".into());
    }
    if norm.parent().is_none() {
        return Err(format!(
            "Refusing filesystem root as install directory: {}",
            norm.display()
        ));
    }
    #[cfg(target_os = "windows")]
    if windows_protected_path(&norm.to_string_lossy()) {
        return Err(format!(
            "Refusing protected directory as install root: {}",
            norm.display()
        ));
    }
    let mut exact: Vec<PathBuf> = Vec::new();
    for env_key in [
        "HOME",
        "USERPROFILE",
        "XDG_CONFIG_HOME",
        "LOCALAPPDATA",
        "APPDATA",
    ] {
        if let Some(val) = env_absolute_path(env_key) {
            exact.push(val);
        }
    }
    let mut prefixes: Vec<PathBuf> = Vec::new();
    #[cfg(unix)]
    {
        for sys in [
            "/usr",
            "/var",
            "/opt",
            "/root",
            "/tmp",
            "/Library",
            "/Applications",
            "/Users",
            "/home",
        ] {
            exact.push(PathBuf::from(sys));
        }
        for sys in [
            "/etc", "/bin", "/sbin", "/lib", "/lib64", "/System", "/proc", "/sys", "/dev",
        ] {
            prefixes.push(PathBuf::from(sys));
        }
    }
    #[cfg(target_os = "windows")]
    {
        for env_key in [
            "SystemRoot",
            "WINDIR",
            "ProgramFiles",
            "ProgramFiles(x86)",
            "ProgramData",
        ] {
            if let Some(val) = env_absolute_path(env_key) {
                prefixes.push(val);
            }
        }
    }
    for bad in exact {
        if same_path(&norm, &bad) {
            return Err(format!(
                "Refusing protected directory as install root: {}",
                norm.display()
            ));
        }
    }
    for bad in prefixes {
        let bad = canonicalize_or_normalize(&bad);
        if path_starts_with(&norm, &bad) {
            return Err(format!(
                "Refusing protected directory as install root: {}",
                norm.display()
            ));
        }
    }
    Ok(())
}

#[cfg(any(target_os = "windows", test))]
fn windows_default_root(
    local_app_data: Option<PathBuf>,
    user_profile: Option<PathBuf>,
) -> Option<PathBuf> {
    if let Some(local) = local_app_data {
        return Some(local.join("Neon"));
    }
    user_profile.map(|home| home.join("AppData").join("Local").join("Neon"))
}

#[cfg(any(not(target_os = "windows"), test))]
fn unix_default_root(xdg_config: Option<PathBuf>, home: Option<PathBuf>) -> Option<PathBuf> {
    if let Some(xdg) = xdg_config {
        return Some(xdg.join("mpv"));
    }
    home.map(|home| home.join(".config").join("mpv"))
}

fn running_install_root() -> Result<Option<PathBuf>, String> {
    let Ok(exe) = std::env::current_exe() else {
        return Ok(None);
    };
    if !exe
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.eq_ignore_ascii_case(crate::atomic::manager_filename()))
    {
        return Ok(None);
    }
    if let Some(root) = crate::atomic::running_path_manager_root(&exe)? {
        return Ok(Some(root));
    }
    let Some(root) = exe.parent() else {
        return Ok(None);
    };
    let paths = InstallPaths::resolve(Some(root));
    if crate::atomic::has_install_marker(root, &paths.config_dir)
        || crate::atomic::has_transaction_journal(root)
    {
        return Ok(Some(root.to_path_buf()));
    }
    Ok(None)
}

fn default_install_root() -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        windows_default_root(
            env_absolute_path("LOCALAPPDATA"),
            env_absolute_path("USERPROFILE"),
        )
    }
    #[cfg(not(target_os = "windows"))]
    {
        unix_default_root(
            env_absolute_path("XDG_CONFIG_HOME"),
            env_absolute_path("HOME"),
        )
    }
}

fn is_default_root(root: &Path) -> bool {
    default_install_root().is_some_and(|default| same_path(root, &default))
}

#[cfg(any(target_os = "windows", target_os = "macos", test))]
const MEDIA_EXTS: &str =
    ".mkv .mp4 .webm .avi .mov .m4v .ts .m2ts .flv .wmv .mp3 .flac .opus .m4a .wav";

#[cfg(target_os = "windows")]
fn reg_add(key: &str, value_args: &[&str]) -> Result<(), String> {
    let out = neon_core::child_env::command("reg.exe")
        .args(["add", key])
        .args(value_args)
        .arg("/f")
        .output()
        .map_err(|e| format!("Register Open with ({key}): {e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(if stderr.is_empty() {
            format!("reg.exe failed for {key}")
        } else {
            format!("reg.exe failed for {key}: {stderr}")
        });
    }
    Ok(())
}

#[cfg(target_os = "windows")]
fn reg_delete(args: &[&str]) -> Result<(), String> {
    let out = neon_core::child_env::command("reg.exe")
        .args(["delete"])
        .args(args)
        .output()
        .map_err(|e| format!("Unregister ({}): {e}", args.join(" ")))?;
    if out.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&out.stderr);
    if stderr.to_ascii_lowercase().contains("unable to find") {
        return Ok(());
    }
    Err(format!(
        "reg.exe delete {} failed: {}",
        args.join(" "),
        stderr.trim()
    ))
}

#[cfg(target_os = "windows")]
fn windows_shortcut_target() -> Result<Option<String>, String> {
    let Some(lnk) = windows_shortcut_path() else {
        return Ok(None);
    };
    if !lnk.is_file() {
        return Ok(None);
    }
    let ps = "$s=(New-Object -ComObject WScript.Shell).CreateShortcut($env:NEON_LNK);[Console]::Out.Write($s.TargetPath)";
    let out = neon_core::child_env::command("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-WindowStyle",
            "Hidden",
            "-Command",
            ps,
        ])
        .env("NEON_LNK", &lnk)
        .output()
        .map_err(|e| format!("Read Start Menu shortcut: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "Read Start Menu shortcut failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(Some(
        String::from_utf8_lossy(&out.stdout).trim().to_string(),
    ))
}

#[cfg(target_os = "windows")]
fn windows_shortcut_path() -> Option<PathBuf> {
    env_absolute_path("APPDATA").map(|appdata| {
        appdata
            .join("Microsoft")
            .join("Windows")
            .join("Start Menu")
            .join("Programs")
            .join("Neon.lnk")
    })
}

#[cfg(target_os = "windows")]
fn create_windows_shortcut(mpv_path: &str, root_path: &str, manager: &str) -> Result<(), String> {
    let Some(lnk) = windows_shortcut_path() else {
        return Err("APPDATA is not set or not absolute; Start Menu shortcut not created".into());
    };
    if let Some(parent) = lnk.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
    }
    let ps = concat!(
        "$s=(New-Object -ComObject WScript.Shell).CreateShortcut($env:NEON_LNK);",
        "$s.TargetPath=$env:NEON_TARGET;",
        "$s.Arguments='--dir '+[char]34+$env:NEON_WORKDIR+[char]34+' open';",
        "$s.WindowStyle=7;",
        "$s.WorkingDirectory=$env:NEON_WORKDIR;",
        "$s.IconLocation=\"$env:NEON_ICON,0\";",
        "$s.Description='Neon Media Player';",
        "$s.Save()"
    );
    let out = neon_core::child_env::command("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-WindowStyle",
            "Hidden",
            "-Command",
            ps,
        ])
        .env("NEON_LNK", &lnk)
        .env("NEON_TARGET", manager)
        .env("NEON_ICON", mpv_path)
        .env("NEON_WORKDIR", root_path)
        .output()
        .map_err(|e| format!("Create Start Menu shortcut: {e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(if stderr.is_empty() {
            "Failed to create Start Menu shortcut".into()
        } else {
            format!("Failed to create Start Menu shortcut: {stderr}")
        });
    }
    Ok(())
}

#[cfg(target_os = "windows")]
pub(crate) fn strip_unc_prefix(path: &Path) -> String {
    let resolved = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let raw = resolved.to_string_lossy();
    raw.strip_prefix(r"\\?\").unwrap_or(&raw).to_string()
}

#[cfg(any(target_os = "macos", test))]
fn format_macos_plist(version: &str) -> String {
    let mut extensions = String::new();
    for ext in MEDIA_EXTS.split_whitespace() {
        extensions.push_str(&format!(
            "        <string>{}</string>\n",
            ext.trim_start_matches('.')
        ));
    }
    format!(
        concat!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n",
            "<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" ",
            "\"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n",
            "<plist version=\"1.0\">\n",
            "<dict>\n",
            "  <key>CFBundleName</key><string>Neon</string>\n",
            "  <key>CFBundleDisplayName</key><string>Neon</string>\n",
            "  <key>CFBundleIdentifier</key><string>io.github.eithonx.neon</string>\n",
            "  <key>CFBundleExecutable</key><string>Neon</string>\n",
            "  <key>CFBundleVersion</key><string>{version}</string>\n",
            "  <key>CFBundleShortVersionString</key><string>{version}</string>\n",
            "  <key>CFBundlePackageType</key><string>APPL</string>\n",
            "  <key>CFBundleDocumentTypes</key>\n",
            "  <array>\n",
            "    <dict>\n",
            "      <key>CFBundleTypeName</key><string>Neon Media File</string>\n",
            "      <key>CFBundleTypeRole</key><string>Viewer</string>\n",
            "      <key>LSHandlerRank</key><string>Alternate</string>\n",
            "      <key>CFBundleTypeExtensions</key>\n",
            "      <array>\n",
            "{extensions}",
            "      </array>\n",
            "      <key>LSItemContentTypes</key>\n",
            "      <array>\n",
            "        <string>public.movie</string>\n",
            "        <string>public.audio</string>\n",
            "        <string>public.audiovisual-content</string>\n",
            "      </array>\n",
            "    </dict>\n",
            "  </array>\n",
            "</dict>\n",
            "</plist>\n"
        ),
        version = version,
        extensions = extensions
    )
}

#[cfg(any(target_os = "macos", test))]
fn format_macos_launcher(paths: &InstallPaths) -> String {
    let installed = paths.root_dir.join("neon");
    if !installed.is_file() {
        return format_macos_launcher_for(paths, "\"$HOME/.local/bin/neon\"");
    }
    let manager = installed.to_string_lossy().replace('\'', "'\\''");
    format_macos_launcher_for(paths, &format!("'{manager}'"))
}

#[cfg(any(target_os = "macos", test))]
fn format_macos_launcher_for(paths: &InstallPaths, manager: &str) -> String {
    let root = paths.root_dir.to_string_lossy().replace('\'', "'\\''");
    format!(
        concat!(
            "#!/bin/sh\n",
            "export PATH=\"$HOME/.local/bin:/opt/homebrew/bin:/usr/local/bin:$PATH\"\n",
            "count=$#\n",
            "while [ \"$count\" -gt 0 ]; do\n",
            "  arg=$1\n",
            "  shift\n",
            "  count=$((count - 1))\n",
            "  case \"$arg\" in\n",
            "    -psn_*) ;;\n",
            "    *) set -- \"$@\" \"$arg\" ;;\n",
            "  esac\n",
            "done\n",
            "exec {manager} --dir '{root}' open -- \"$@\"\n"
        ),
        root = root,
        manager = manager
    )
}

#[cfg(any(target_os = "windows", target_os = "macos", test))]
fn record_registration(failures: &mut Vec<String>, result: Result<(), String>) {
    if let Err(error) = result {
        failures.push(error);
    }
}

#[cfg(any(target_os = "windows", target_os = "macos", test))]
fn registration_result(failures: &[String]) -> Result<(), String> {
    if failures.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "registration incomplete ({} step(s) failed): {}",
            failures.len(),
            failures.join("; ")
        ))
    }
}

pub fn register_file_associations(paths: &InstallPaths) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        let exe = paths.mpv_bin.canonicalize().map_err(|e| {
            format!(
                "mpv binary not found at {}; nothing registered: {e}",
                paths.mpv_bin.display()
            )
        })?;
        let mut failures: Vec<String> = Vec::new();
        let raw = exe.to_string_lossy();
        let path = raw.strip_prefix(r"\\?\").unwrap_or(&raw).to_string();
        let root_str = strip_unc_prefix(&paths.root_dir);
        let neon_exe = strip_unc_prefix(&paths.root_dir.join("neon.exe"));
        record_registration(&mut failures, write_windows_shims(&paths.root_dir));

        let command = format!(r#""{neon_exe}" --dir "{root_str}" open -- "%1""#);
        let icon = format!("{path},0");
        let prog_id = r"HKCU\Software\Classes\Neon.Media";
        let app_key = r"HKCU\Software\Classes\Neon.Media\Application";
        let icon_key = r"HKCU\Software\Classes\Neon.Media\DefaultIcon";
        let cmd_key = r"HKCU\Software\Classes\Neon.Media\shell\open\command";
        record_registration(
            &mut failures,
            reg_add(prog_id, &["/ve", "/d", "Neon Media File"]),
        );
        record_registration(
            &mut failures,
            reg_add(
                app_key,
                &["/v", "ApplicationName", "/t", "REG_SZ", "/d", "Neon"],
            ),
        );
        record_registration(&mut failures, reg_add(icon_key, &["/ve", "/d", &icon]));
        record_registration(&mut failures, reg_add(cmd_key, &["/ve", "/d", &command]));

        let cap_key = r"HKCU\Software\Neon\Capabilities";
        let cap_assoc_key = r"HKCU\Software\Neon\Capabilities\FileAssociations";
        record_registration(
            &mut failures,
            reg_add(
                cap_key,
                &["/v", "ApplicationName", "/t", "REG_SZ", "/d", "Neon"],
            ),
        );
        record_registration(
            &mut failures,
            reg_add(
                cap_key,
                &[
                    "/v",
                    "ApplicationDescription",
                    "/t",
                    "REG_SZ",
                    "/d",
                    "Neon self-tuning mpv media player",
                ],
            ),
        );
        for ext in MEDIA_EXTS.split_whitespace() {
            let key = format!(r"HKCU\Software\Classes\{ext}\OpenWithProgids");
            record_registration(
                &mut failures,
                reg_add(&key, &["/v", "Neon.Media", "/t", "REG_NONE"]),
            );
            record_registration(
                &mut failures,
                reg_add(
                    cap_assoc_key,
                    &["/v", ext, "/t", "REG_SZ", "/d", "Neon.Media"],
                ),
            );
        }
        record_registration(
            &mut failures,
            reg_add(
                r"HKCU\Software\RegisteredApplications",
                &[
                    "/v",
                    "Neon",
                    "/t",
                    "REG_SZ",
                    "/d",
                    r"Software\Neon\Capabilities",
                ],
            ),
        );
        record_registration(
            &mut failures,
            reg_add(
                r"HKCU\Software\Microsoft\Windows\CurrentVersion\App Paths\neon.exe",
                &["/ve", "/d", &neon_exe],
            ),
        );

        let uninstall_key = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\Neon";
        let uninstall_cmd = format!(r#""{neon_exe}" --dir "{root_str}" uninstall"#);
        record_registration(
            &mut failures,
            reg_add(
                uninstall_key,
                &["/v", "DisplayName", "/t", "REG_SZ", "/d", "Neon"],
            ),
        );
        record_registration(
            &mut failures,
            reg_add(
                uninstall_key,
                &[
                    "/v",
                    "DisplayVersion",
                    "/t",
                    "REG_SZ",
                    "/d",
                    crate::BUILD_TAG,
                ],
            ),
        );
        record_registration(
            &mut failures,
            reg_add(
                uninstall_key,
                &["/v", "Publisher", "/t", "REG_SZ", "/d", "Neon"],
            ),
        );
        record_registration(
            &mut failures,
            reg_add(
                uninstall_key,
                &["/v", "InstallLocation", "/t", "REG_SZ", "/d", &root_str],
            ),
        );
        record_registration(
            &mut failures,
            reg_add(
                uninstall_key,
                &["/v", "DisplayIcon", "/t", "REG_SZ", "/d", &icon],
            ),
        );
        record_registration(
            &mut failures,
            reg_add(
                uninstall_key,
                &[
                    "/v",
                    "UninstallString",
                    "/t",
                    "REG_SZ",
                    "/d",
                    &uninstall_cmd,
                ],
            ),
        );
        record_registration(
            &mut failures,
            reg_add(
                uninstall_key,
                &["/v", "NoModify", "/t", "REG_DWORD", "/d", "1"],
            ),
        );
        record_registration(
            &mut failures,
            reg_add(
                uninstall_key,
                &["/v", "NoRepair", "/t", "REG_DWORD", "/d", "1"],
            ),
        );

        record_registration(
            &mut failures,
            create_windows_shortcut(&path, &root_str, &neon_exe),
        );
        registration_result(&failures)
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let Some(desktop_path) = linux_desktop_path() else {
            return Err(
                "XDG_DATA_HOME and HOME are not set or not absolute; desktop entry not created"
                    .into(),
            );
        };
        let body = format_linux_desktop_entry(paths)?;
        if let Some(parent) = desktop_path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| {
                format!(
                    "desktop entry not created at {}: {e}",
                    desktop_path.display()
                )
            })?;
        }
        crate::atomic::write_atomic(&desktop_path, body.as_bytes()).map_err(|e| {
            format!(
                "desktop entry not created at {}: {e}",
                desktop_path.display()
            )
        })?;
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        let Some(app_dir) = macos_app_bundle_path() else {
            return Err("HOME is not set or not absolute; app bundle not created".into());
        };
        let contents = app_dir.join("Contents");
        let macos_dir = contents.join("MacOS");
        std::fs::create_dir_all(&macos_dir)
            .map_err(|e| format!("app bundle not created at {}: {e}", app_dir.display()))?;
        let mut failures: Vec<String> = Vec::new();
        let plist = format_macos_plist(env!("CARGO_PKG_VERSION"));
        record_registration(
            &mut failures,
            std::fs::write(contents.join("Info.plist"), plist)
                .map_err(|e| format!("Info.plist not written: {e}")),
        );
        let launcher = macos_dir.join("Neon");
        record_registration(
            &mut failures,
            std::fs::write(&launcher, format_macos_launcher(paths))
                .map_err(|e| format!("launcher not written: {e}")),
        );
        use std::os::unix::fs::PermissionsExt;
        record_registration(
            &mut failures,
            std::fs::set_permissions(&launcher, std::fs::Permissions::from_mode(0o755))
                .map_err(|e| format!("launcher not made executable: {e}")),
        );
        let mut lsregister = neon_core::child_env::command(
            "/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister",
        );
        lsregister.arg("-f").arg(&app_dir);
        match crate::proc::run_output_timeout(&mut lsregister, std::time::Duration::from_secs(10)) {
            Ok(out) if out.status.success() => {}
            Ok(out) => failures.push(format!(
                "LaunchServices registration failed for {}: {}",
                app_dir.display(),
                String::from_utf8_lossy(&out.stderr).trim()
            )),
            Err(e) => failures.push(format!(
                "LaunchServices registration failed for {}: {e}",
                app_dir.display()
            )),
        }
        registration_result(&failures)
    }
}

pub fn unregister_file_associations(paths: &InstallPaths) -> Result<bool, String> {
    #[cfg(target_os = "windows")]
    {
        if let Some(loc) = registered_install_location()
            && normalize_win_path(&loc) != normalize_win_path(&paths.root_dir)
        {
            return Ok(false);
        }
        if let Some(target) = windows_shortcut_target()?
            && [paths.mpv_bin.clone(), paths.root_dir.join("neon.exe")]
                .iter()
                .any(|exe| normalize_win_path(Path::new(&target)) == normalize_win_path(exe))
            && let Some(lnk) = windows_shortcut_path()
        {
            std::fs::remove_file(&lnk).map_err(|e| format!("remove {}: {e}", lnk.display()))?;
        }
        for key in [
            r"HKCU\Software\Neon",
            r"HKCU\Software\Microsoft\Windows\CurrentVersion\App Paths\neon.exe",
            r"HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\Neon",
            r"HKCU\Software\Classes\Neon.Media",
            r"HKCU\Software\Classes\Applications\neon-mpv.exe",
        ] {
            reg_delete(&[key, "/f"])?;
        }
        reg_delete(&[r"HKCU\Software\RegisteredApplications", "/v", "Neon", "/f"])?;
        for ext in MEDIA_EXTS.split_whitespace() {
            let key = format!(r"HKCU\Software\Classes\{ext}\OpenWithProgids");
            reg_delete(&[&key, "/v", "Neon.Media", "/f"])?;
        }
        Ok(true)
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let Some(desktop_path) = linux_desktop_path() else {
            return Err(
                "XDG_DATA_HOME and HOME are not set or not absolute; desktop entry not removed"
                    .into(),
            );
        };
        let content = match std::fs::read_to_string(&desktop_path) {
            Ok(content) => content,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(format!("read {}: {e}", desktop_path.display())),
        };
        if desktop_entry_belongs(&content, paths) {
            std::fs::remove_file(&desktop_path)
                .map_err(|e| format!("remove {}: {e}", desktop_path.display()))?;
            return Ok(true);
        }
        Ok(false)
    }
    #[cfg(target_os = "macos")]
    {
        let Some(app) = macos_app_bundle_path() else {
            return Err("HOME is not set or not absolute; app bundle not removed".into());
        };
        let launcher = app.join("Contents").join("MacOS").join("Neon");
        let content = match std::fs::read_to_string(&launcher) {
            Ok(content) => content,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(format!("read {}: {e}", launcher.display())),
        };
        if macos_launcher_belongs(&content, paths) {
            std::fs::remove_dir_all(&app).map_err(|e| format!("remove {}: {e}", app.display()))?;
            return Ok(true);
        }
        Ok(false)
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
fn desktop_entry_belongs(content: &str, paths: &InstallPaths) -> bool {
    let legacy_manager = env_absolute_path("HOME")
        .map_or_else(|| PathBuf::from("neon"), |h| h.join(".local/bin/neon"));
    if format_linux_desktop_entry_for(paths, &paths.root_dir.join("neon"))
        .is_ok_and(|expected| content == expected)
        || format_linux_desktop_entry_for(paths, &legacy_manager)
            .is_ok_and(|expected| content == expected)
    {
        return true;
    }
    let Some(config) = paths.config_dir.to_str() else {
        return false;
    };
    let Ok(old_flag) = escape_desktop_exec_arg(&format!("--config-dir={config}")) else {
        return false;
    };
    if content.lines().any(|line|line==format!("Exec=mpv --player-operation-mode=pseudo-gui --idle=yes --force-window=yes {old_flag} -- %U")) && content.lines().any(|line|line=="Name=Neon"){return true}
    is_default_root(&paths.config_dir)
        && content.contains("Name=Neon")
        && content.contains("--player-operation-mode=pseudo-gui")
        && !content.contains("--config-dir=")
}

#[cfg(any(target_os = "macos", test))]
fn macos_launcher_belongs(content: &str, paths: &InstallPaths) -> bool {
    let manager = paths
        .root_dir
        .join("neon")
        .to_string_lossy()
        .replace('\'', "'\\''");
    if content == format_macos_launcher_for(paths, &format!("'{manager}'"))
        || content == format_macos_launcher_for(paths, "\"$HOME/.local/bin/neon\"")
    {
        return true;
    }
    if !content.contains("--player-operation-mode=pseudo-gui") {
        return false;
    }
    if is_default_root(&paths.config_dir) {
        !content.contains("--config-dir=")
    } else {
        let escaped = paths.config_dir.to_string_lossy().replace('\'', "'\\''");
        content.contains(&format!("--config-dir={escaped}"))
    }
}

pub fn remove_from_user_path(
    root_dir: &Path,
    remove_local_bin_entry: bool,
) -> Result<bool, String> {
    #[cfg(target_os = "windows")]
    {
        let _ = remove_local_bin_entry;
        let root_str = strip_unc_prefix(root_dir);
        let ps = concat!(
            "$ErrorActionPreference='Stop';",
            "$norm=[System.IO.Path]::GetFullPath($env:NEON_ROOT).TrimEnd('\\');",
            "$userPath=[Environment]::GetEnvironmentVariable('Path','User');",
            "if([string]::IsNullOrWhiteSpace($userPath)){exit 0}",
            "$entries=@($userPath -split ';' | Where-Object { -not [string]::IsNullOrWhiteSpace($_) });",
            "$kept=@($entries | Where-Object { $e=[Environment]::ExpandEnvironmentVariables($_.Trim().Trim('\"')); $e=$e.Replace('/','\\'); try { $e=[System.IO.Path]::GetFullPath($e).TrimEnd('\\') } catch { $e=$e.TrimEnd('\\') }; $e -ine $norm });",
            "if($kept.Count -ne $entries.Count){",
            "  [Environment]::SetEnvironmentVariable('Path',($kept -join ';'),'User');",
            "  [Console]::Out.Write('changed');",
            "  try {",
            "    if(-not ('Neon.NeonEnvBroadcast' -as [type])){",
            r#"      $sig='[DllImport("user32.dll",SetLastError=true,CharSet=CharSet.Auto)] public static extern IntPtr SendMessageTimeout(IntPtr hWnd,uint Msg,UIntPtr wParam,string lParam,uint fuFlags,uint uTimeout,out UIntPtr lpdwResult);';"#,
            "      $null=Add-Type -MemberDefinition $sig -Name 'NeonEnvBroadcast' -Namespace 'Neon' -PassThru;",
            "    }",
            "    $res=[UIntPtr]::Zero;",
            "    $null=[Neon.NeonEnvBroadcast]::SendMessageTimeout([IntPtr]0xffff,0x001A,[UIntPtr]::Zero,'Environment',0x0002,1000,[ref]$res);",
            "  } catch {}",
            "}"
        );
        let out = neon_core::child_env::command("powershell.exe")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-WindowStyle",
                "Hidden",
                "-Command",
                ps,
            ])
            .env("NEON_ROOT", &root_str)
            .output()
            .map_err(|e| format!("Remove from User PATH: {e}"))?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
            return Err(if stderr.is_empty() {
                "Failed to update User PATH".into()
            } else {
                format!("Failed to update User PATH: {stderr}")
            });
        }
        Ok(String::from_utf8_lossy(&out.stdout).contains("changed"))
    }
    #[cfg(not(target_os = "windows"))]
    {
        let edits = profile_removal_plan(root_dir, remove_local_bin_entry)?;
        for edit in &edits {
            apply_profile_edit(edit)?;
        }
        Ok(!edits.is_empty())
    }
}

pub fn preflight_path_removal(root: &Path, remove_local_bin_entry: bool) -> Result<(), String> {
    #[cfg(windows)]
    let _ = (root, remove_local_bin_entry);
    #[cfg(not(windows))]
    profile_removal_plan(root, remove_local_bin_entry)?;
    Ok(())
}

#[cfg(not(windows))]
struct ProfileEdit {
    target: PathBuf,
    before: Vec<u8>,
    after: Vec<u8>,
}

#[cfg(not(windows))]
fn read_profile(path: &Path) -> Result<Vec<u8>, String> {
    use std::io::Read;
    const MAX: u64 = 16 * 1024 * 1024;
    let file = crate::atomic::open_regular_read(path)
        .map_err(|e| format!("Read shell profile {}: {e}", path.display()))?;
    let mut bytes = Vec::new();
    file.take(MAX + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > MAX {
        return Err(format!(
            "Shell profile {} exceeds the review limit.",
            path.display()
        ));
    }
    Ok(bytes)
}

#[cfg(not(windows))]
fn profile_removal_plan(
    root: &Path,
    remove_local_bin_entry: bool,
) -> Result<Vec<ProfileEdit>, String> {
    let home = env_absolute_path("HOME")
        .ok_or("HOME is not set or not absolute; PATH entries not removed")?;
    let local_bin = home.join(".local/bin");
    let only_neon = match std::fs::read_dir(&local_bin) {
        Ok(entries) => entries.into_iter().all(|entry| {
            entry.is_ok_and(|entry| {
                entry.file_name() == "neon"
                    || entry.file_name() == crate::atomic::PATH_MANAGER_MARKER
                    || entry.file_name() == crate::atomic::PATH_MANAGER_LOCK
            })
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => true,
        Err(_) => false,
    };
    let remove_local_bin_entry = remove_local_bin_entry && only_neon;
    let mut edits = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for path in profile_paths(&home) {
        if let Some(edit) = profile_edit(&path, root, remove_local_bin_entry)?
            && seen.insert(edit.target.clone())
        {
            edits.push(edit);
        }
    }
    Ok(edits)
}

#[cfg(not(windows))]
fn ensure_profile_writable(path: &Path) -> Result<(), String> {
    if crate::atomic::regular_file_metadata(path)
        .map_err(|e| e.to_string())?
        .is_none_or(|meta| meta.permissions().readonly())
    {
        return Err(format!(
            "Shell profile {} is read-only or unavailable; PATH entries not removed.",
            path.display()
        ));
    }
    Ok(())
}

#[cfg(not(windows))]
fn profile_edit(
    path: &Path,
    root: &Path,
    remove_local_bin_entry: bool,
) -> Result<Option<ProfileEdit>, String> {
    let target = match path.canonicalize() {
        Ok(target) => target,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("Read shell profile {}: {e}", path.display())),
    };
    let before = read_profile(&target)?;
    let after = strip_path_bytes(&before, root, remove_local_bin_entry);
    if before == after {
        return Ok(None);
    }
    ensure_profile_writable(&target)?;
    Ok(Some(ProfileEdit {
        target,
        before,
        after,
    }))
}

#[cfg(not(windows))]
fn apply_profile_edit(edit: &ProfileEdit) -> Result<(), String> {
    ensure_profile_writable(&edit.target)?;
    if read_profile(&edit.target)? != edit.before {
        return Err(format!(
            "Shell profile changed during PATH cleanup: {}",
            edit.target.display()
        ));
    }
    crate::atomic::write_atomic(&edit.target, &edit.after)
}

#[cfg(not(target_os = "windows"))]
fn profile_paths(home: &Path) -> Vec<PathBuf> {
    let config = env_absolute_path("XDG_CONFIG_HOME").unwrap_or_else(|| home.join(".config"));
    vec![
        home.join(".profile"),
        home.join(".bashrc"),
        home.join(".bash_profile"),
        home.join(".zshrc"),
        config.join("fish").join("config.fish"),
    ]
}

#[cfg(not(windows))]
fn strip_path_bytes(content: &[u8], root_dir: &Path, remove_local_bin_line: bool) -> Vec<u8> {
    let root = root_dir.to_string_lossy();
    let root = root.trim_end_matches('/');
    let root_lines = [
        format!(r#"export PATH="{root}:$PATH""#),
        format!(r#"export PATH="$PATH:{root}""#),
        format!("export PATH='{root}:$PATH'"),
        format!("export PATH='$PATH:{root}'"),
        format!(r#"PATH="{root}:$PATH""#),
        format!(r#"PATH="$PATH:{root}""#),
        format!(r#"fish_add_path "{root}""#),
        format!("fish_add_path '{root}'"),
        format!("fish_add_path {root}"),
    ];
    let mut out = Vec::with_capacity(content.len());
    for line in content.split_inclusive(|&byte| byte == b'\n') {
        if let Ok(text) = std::str::from_utf8(line) {
            let trimmed = text.trim();
            let installer_line = trimmed == r#"export PATH="$HOME/.local/bin:$PATH""#
                || trimmed == r#"fish_add_path "$HOME/.local/bin""#;
            let root_line =
                !root.is_empty() && root_lines.iter().any(|candidate| candidate == trimmed);
            if (installer_line && remove_local_bin_line) || root_line {
                continue;
            }
        }
        out.extend_from_slice(line);
    }
    out
}

#[cfg(all(test, not(windows)))]
fn strip_path_lines(content: &str, root_dir: &Path, remove_local_bin_line: bool) -> String {
    String::from_utf8(strip_path_bytes(
        content.as_bytes(),
        root_dir,
        remove_local_bin_line,
    ))
    .unwrap()
}

#[cfg(any(all(unix, not(target_os = "macos")), test))]
fn linux_desktop_path_from(xdg_data: Option<PathBuf>, home: Option<PathBuf>) -> Option<PathBuf> {
    let data = match xdg_data {
        Some(data) => data,
        None => home?.join(".local").join("share"),
    };
    Some(data.join("applications").join("neon.desktop"))
}

#[cfg(all(unix, not(target_os = "macos")))]
fn linux_desktop_path() -> Option<PathBuf> {
    linux_desktop_path_from(
        env_absolute_path("XDG_DATA_HOME"),
        env_absolute_path("HOME"),
    )
}

#[cfg(any(target_os = "macos", test))]
fn macos_app_bundle_from(home: &Path) -> PathBuf {
    home.join("Applications").join("Neon.app")
}

#[cfg(target_os = "macos")]
fn macos_app_bundle_path() -> Option<PathBuf> {
    env_absolute_path("HOME").map(|home| macos_app_bundle_from(&home))
}

#[cfg(target_os = "windows")]
fn write_windows_shims(root_dir: &Path) -> Result<(), String> {
    let update_bat = "@echo off\r\n\"%~dp0neon.exe\" --dir \"%~dp0.\" update\r\npause\r\n";
    let uninstall_bat = "@echo off\r\ncd /d \"%TEMP%\"\r\n(\"%~dp0neon.exe\" --dir \"%~dp0.\" uninstall & exit /b)\r\n";
    std::fs::write(root_dir.join("neon-update.bat"), update_bat)
        .map_err(|e| format!("Failed to write update shim: {e}"))?;
    std::fs::write(root_dir.join("neon-uninstall.bat"), uninstall_bat)
        .map_err(|e| format!("Failed to write uninstall shim: {e}"))?;
    Ok(())
}

#[cfg(target_os = "windows")]
fn normalize_win_path(p: &Path) -> String {
    strip_unc_prefix(p)
        .trim_end_matches(['\\', '/'])
        .to_ascii_lowercase()
}

#[cfg(target_os = "windows")]
fn registered_install_location() -> Option<PathBuf> {
    let out = neon_core::child_env::command("reg.exe")
        .args([
            "query",
            r"HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\Neon",
            "/v",
            "InstallLocation",
        ])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    for line in text.lines() {
        if let Some((_, rest)) = line.split_once("REG_SZ") {
            let val = rest.trim();
            if !val.is_empty() {
                return Some(PathBuf::from(val));
            }
        }
    }
    None
}

pub fn is_registered_install(root_dir: &Path) -> bool {
    #[cfg(target_os = "windows")]
    {
        let target = normalize_win_path(root_dir);
        if is_default_root(root_dir) {
            return true;
        }
        registered_install_location().is_some_and(|loc| normalize_win_path(&loc) == target)
    }
    #[cfg(not(target_os = "windows"))]
    {
        if is_default_root(root_dir) {
            return true;
        }
        let paths = InstallPaths::resolve(Some(root_dir));
        #[cfg(target_os = "macos")]
        return macos_app_bundle_path()
            .map(|app| app.join("Contents").join("MacOS").join("Neon"))
            .and_then(|launcher| std::fs::read_to_string(launcher).ok())
            .is_some_and(|content| macos_launcher_belongs(&content, &paths));
        #[cfg(not(target_os = "macos"))]
        linux_desktop_path()
            .and_then(|desktop| std::fs::read_to_string(desktop).ok())
            .is_some_and(|content| desktop_entry_belongs(&content, &paths))
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
fn escape_desktop_exec_arg(arg: &str) -> Result<String, String> {
    if arg
        .chars()
        .any(|ch| ch.is_control() || matches!(ch, '\u{2028}' | '\u{2029}'))
    {
        return Err(
            "Desktop entry argument contains a control character or line separator.".into(),
        );
    }
    let mut out = String::with_capacity(arg.len() + 2);
    out.push('"');
    for ch in arg.chars() {
        match ch {
            '"' | '`' | '$' | '\\' => {
                out.push('\\');
                out.push(ch);
            }
            '%' => out.push_str("%%"),
            _ => out.push(ch),
        }
    }
    out.push('"');
    Ok(out)
}

#[cfg(all(unix, not(target_os = "macos")))]
fn format_linux_desktop_entry(paths: &InstallPaths) -> Result<String, String> {
    // Legacy installs may only have the PATH copy until their first update.
    let installed = paths.root_dir.join("neon");
    let manager = if installed.is_file() {
        installed
    } else {
        env_absolute_path("HOME")
            .map_or_else(|| PathBuf::from("neon"), |h| h.join(".local/bin/neon"))
    };
    format_linux_desktop_entry_for(paths, &manager)
}

#[cfg(all(unix, not(target_os = "macos")))]
fn format_linux_desktop_entry_for(paths: &InstallPaths, manager: &Path) -> Result<String, String> {
    let command = format!(
        "{} --dir {} open -- %U",
        escape_desktop_exec_arg(
            manager
                .to_str()
                .ok_or("Desktop manager path is not valid Unicode")?
        )?,
        escape_desktop_exec_arg(
            paths
                .root_dir
                .to_str()
                .ok_or("Desktop install path is not valid Unicode")?
        )?
    );
    Ok(format!(
        concat!(
            "[Desktop Entry]\n",
            "Name=Neon\n",
            "GenericName=Media Player\n",
            "Comment=Self-tuning mpv media player\n",
            "Exec={command}\n",
            "Icon=mpv\n",
            "Terminal=false\n",
            "Type=Application\n",
            "Categories=AudioVideo;Video;Player;\n",
            "MimeType=video/x-matroska;video/mp4;video/webm;video/x-msvideo;video/quicktime;video/x-m4v;video/mp2t;video/x-flv;video/x-ms-wmv;audio/mpeg;audio/flac;audio/opus;audio/ogg;audio/mp4;audio/wav;audio/x-wav;\n"
        ),
        command = command
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_install_root_control_characters_before_registration() {
        for ch in ['\n', '\r', '\0', '\u{2028}'] {
            let name = format!("neon-test{ch}Exec=unexpected");
            let path = std::env::temp_dir().join(name);
            assert!(validate_install_root(&path).is_err());
            #[cfg(all(unix, not(target_os = "macos")))]
            {
                let paths = InstallPaths::resolve(Some(&path));
                assert!(format_linux_desktop_entry(&paths).is_err());
                assert!(format_linux_desktop_entry_for(&paths, Path::new("neon")).is_err());
                let ordinary = InstallPaths::resolve(Some(&std::env::temp_dir().join("neon-test")));
                assert!(format_linux_desktop_entry_for(&ordinary, &path).is_err());
            }
        }
    }

    #[test]
    fn refuses_protected_install_roots() {
        assert!(validate_install_root(Path::new("")).is_err());
        #[cfg(unix)]
        {
            assert!(validate_install_root(Path::new("/")).is_err());
            assert!(validate_install_root(Path::new("/etc")).is_err());
            assert!(validate_install_root(Path::new("/etc/neon")).is_err());
            assert!(validate_install_root(Path::new("/System/Library/Neon")).is_err());
            assert!(validate_install_root(Path::new("/proc/neon")).is_err());
            assert!(validate_install_root(Path::new("/tmp")).is_err());
            assert!(validate_install_root(Path::new("/opt/neon")).is_ok());
            assert!(validate_install_root(Path::new("/usr/local/neon")).is_ok());
            if let Some(home) = env_absolute_path("HOME") {
                assert!(validate_install_root(&home).is_err());
            }
        }
        let ok_dir = std::env::temp_dir().join("neon-safe-install-dir");
        assert!(validate_install_root(&ok_dir).is_ok());
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    #[test]
    fn unregister_only_removes_own_desktop_entry() {
        let custom = std::env::temp_dir().join("neon-own-a");
        let other = std::env::temp_dir().join("neon-own-b");
        let paths = InstallPaths::resolve(Some(&custom));
        let other_paths = InstallPaths::resolve(Some(&other));
        assert!(desktop_entry_belongs(
            &format_linux_desktop_entry(&paths).unwrap(),
            &paths
        ));
        assert!(!desktop_entry_belongs(
            &format_linux_desktop_entry(&other_paths).unwrap(),
            &paths
        ));
        assert!(!desktop_entry_belongs(
            "[Desktop Entry]\nName=Other\n",
            &paths
        ));
    }

    #[cfg(not(windows))]
    #[test]
    fn path_cleanup_keeps_non_utf8_profile_bytes() {
        let content = b"# retained \xff\nexport PATH=\"$HOME/.local/bin:$PATH\"\n# final \xfe";
        assert_eq!(
            strip_path_bytes(content, Path::new("/opt/neon"), true),
            b"# retained \xff\n# final \xfe"
        );
    }

    #[cfg(not(target_os = "windows"))]
    #[test]
    fn strip_path_lines_removes_installer_and_root_entries() {
        let content = "export PATH=\"$HOME/.local/bin:$PATH\"\nexport PATH=\"/opt/neon:$PATH\"\nexport EDITOR=vim\n";
        let stripped = strip_path_lines(content, Path::new("/opt/neon"), true);
        assert_eq!(stripped, "export EDITOR=vim\n");
        let kept = strip_path_lines(content, Path::new("/opt/neon"), false);
        assert!(kept.contains(".local/bin"));
        assert!(!kept.contains("/opt/neon"));
        let fish = "fish_add_path \"$HOME/.local/bin\"\nset -gx EDITOR vim\n";
        assert_eq!(
            strip_path_lines(fish, Path::new("/opt/neon"), true),
            "set -gx EDITOR vim\n"
        );
        let combined = "export PATH=\"/opt/neon:$HOME/bin:$PATH\"\n# PATH notes for /opt/neon\n";
        assert_eq!(
            strip_path_lines(combined, Path::new("/opt/neon"), true),
            combined
        );
        let spaced =
            "export PATH=\"/opt/my neon:$PATH\"\n# PATH mentions /opt/my neon\nexport EDITOR=vim\n";
        let stripped = strip_path_lines(spaced, Path::new("/opt/my neon"), false);
        assert!(!stripped.contains("export PATH"));
        assert!(stripped.contains("# PATH mentions"));
        assert!(stripped.contains("EDITOR"));
    }

    #[cfg(unix)]
    #[test]
    fn profile_write_preserves_symlink_and_refuses_readonly() {
        let base = std::env::temp_dir().join(format!("neon-profile-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("dotfiles")).unwrap();
        let target = base.join("dotfiles/bashrc");
        std::fs::write(&target, "export PATH=\"/opt/neon:$PATH\"\nnew\n").unwrap();
        let link = base.join(".bashrc");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let edit = profile_edit(&link, Path::new("/opt/neon"), false)
            .unwrap()
            .unwrap();
        apply_profile_edit(&edit).unwrap();
        assert!(link.is_symlink());
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "new\n");
        let paths = profile_paths(&base);
        assert!(paths.contains(&base.join(".bash_profile")));
        assert!(paths.iter().any(|path| path.ends_with("fish/config.fish")));
        use std::os::unix::fs::PermissionsExt;
        std::fs::write(&target, "export PATH=\"/opt/neon:$PATH\"\nnew\n").unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o444)).unwrap();
        let result = profile_edit(&link, Path::new("/opt/neon"), false);
        let kept = std::fs::read_to_string(&target).unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o644)).unwrap();
        let _ = std::fs::remove_dir_all(&base);
        assert!(result.is_err());
        assert_eq!(kept, "export PATH=\"/opt/neon:$PATH\"\nnew\n");
    }

    #[test]
    fn relative_install_dir_is_absolutized() {
        let paths = InstallPaths::resolve(Some(Path::new("relative neon dir")));
        assert!(paths.root_dir.is_absolute(), "{}", paths.root_dir.display());
        assert!(paths.root_dir.ends_with("relative neon dir"));
    }

    #[test]
    fn macos_launcher_ownership_matches_config_dir() {
        let custom = std::env::temp_dir().join("neon-mac-a");
        let paths = InstallPaths::resolve(Some(&custom));
        let own = format!(
            "exec mpv --player-operation-mode=pseudo-gui '--config-dir={}'",
            paths.config_dir.display()
        );
        assert!(macos_launcher_belongs(&own, &paths));
        assert!(!macos_launcher_belongs(
            "exec mpv --player-operation-mode=pseudo-gui '--config-dir=/elsewhere'",
            &paths
        ));
        let plist = format_macos_plist("0.1.0");
        assert!(plist.contains("CFBundleDocumentTypes"));
        assert!(plist.contains("LSHandlerRank"));
        for ext in MEDIA_EXTS.split_whitespace() {
            assert!(
                plist.contains(&format!("<string>{}</string>", ext.trim_start_matches('.'))),
                "plist missing {ext}"
            );
        }
        let launcher = format_macos_launcher(&paths);
        assert!(launcher.contains("-psn_*"));
        assert!(launcher.contains("-- \"$@\""));
        assert!(macos_launcher_belongs(&launcher, &paths));
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    #[test]
    fn linux_desktop_entry_honors_custom_dir() {
        let custom = std::env::temp_dir().join("neon custom%dir");
        let paths = InstallPaths::resolve(Some(&custom));
        let entry = format_linux_desktop_entry(&paths).unwrap();
        assert!(entry.contains("--dir") && entry.contains("open -- %U"));
        assert!(entry.contains("neon custom%%dir"));

        let default_paths = InstallPaths::resolve(None);
        let default_entry = format_linux_desktop_entry(&default_paths).unwrap();
        assert!(!default_entry.contains("--config-dir="));
        for mime in [
            "video/x-matroska",
            "video/mp4",
            "video/webm",
            "video/x-msvideo",
            "video/quicktime",
            "video/x-m4v",
            "video/mp2t",
            "video/x-flv",
            "video/x-ms-wmv",
            "audio/mpeg",
            "audio/flac",
            "audio/opus",
            "audio/mp4",
            "audio/wav",
        ] {
            assert!(default_entry.contains(mime), "desktop entry missing {mime}");
        }
        assert!(default_entry.contains("-- %U"));
    }

    #[test]
    fn empty_and_relative_env_paths_never_become_cwd_paths() {
        assert_eq!(absolute_env_path(None), None);
        assert_eq!(absolute_env_path(Some("".into())), None);
        assert_eq!(absolute_env_path(Some("relative/home".into())), None);
        let absolute = if cfg!(windows) {
            r"D:\Users\user"
        } else {
            "/home/user"
        };
        assert_eq!(
            absolute_env_path(Some(absolute.into())),
            Some(PathBuf::from(absolute))
        );
        assert_eq!(unix_default_root(None, None), None);
        assert_eq!(
            unix_default_root(None, Some(PathBuf::from("/home/user"))),
            Some(PathBuf::from("/home/user/.config/mpv"))
        );
        assert_eq!(windows_default_root(None, None), None);
        assert_eq!(
            windows_default_root(None, Some(PathBuf::from(r"D:\Users\user"))),
            Some(
                PathBuf::from(r"D:\Users\user")
                    .join("AppData")
                    .join("Local")
                    .join("Neon")
            )
        );
        assert!(windows_protected_path(r"C:\Windows\Neon"));
        assert!(windows_protected_path(r"D:\Windows\System32\Neon"));
        assert!(windows_protected_path(r"E:\Program Files\Neon"));
        assert!(windows_protected_path(r"E:\Program Files (x86)\Neon"));
        assert!(windows_protected_path(r"F:\Users"));
        assert!(windows_protected_path(r"F:\Users\bob"));
        assert!(!windows_protected_path(r"F:\Users\bob\Neon"));
        assert!(!windows_protected_path(r"D:\Neon"));
        assert_eq!(linux_desktop_path_from(None, None), None);
        let mut failures = Vec::new();
        record_registration(&mut failures, Ok(()));
        record_registration(
            &mut failures,
            Err("APPDATA is not set; shortcut not created".to_string()),
        );
        let error = registration_result(&failures).unwrap_err();
        assert!(error.contains("registration incomplete (1 step(s) failed)"));
        assert!(error.contains("APPDATA"));
        assert!(registration_result(&[]).is_ok());
        assert_eq!(
            macos_app_bundle_from(Path::new("home-test")),
            PathBuf::from("home-test/Applications/Neon.app")
        );
    }
}
