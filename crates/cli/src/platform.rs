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
pub(crate) fn system_command(program: &str) -> Result<std::process::Command, String> {
    use std::os::windows::ffi::OsStringExt;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetSystemDirectoryW(buffer: *mut u16, size: u32) -> u32;
    }
    let mut buffer = vec![0u16; 32768];
    // SAFETY: buffer is writable for the supplied number of UTF-16 units.
    let length = unsafe { GetSystemDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) } as usize;
    if length == 0 || length >= buffer.len() {
        return Err("Cannot locate Windows system directory".into());
    }
    let path = PathBuf::from(std::ffi::OsString::from_wide(&buffer[..length])).join(program);
    if crate::atomic::regular_file_metadata(&path)
        .map_err(|e| e.to_string())?
        .is_none()
    {
        return Err(format!(
            "Windows system executable unavailable: {}",
            path.display()
        ));
    }
    Ok(neon_core::child_env::command(path))
}

#[cfg(target_os = "windows")]
fn reg_add(key: &str, value_args: &[&str]) -> Result<(), String> {
    let out = system_command("reg.exe")?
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

#[cfg(any(target_os = "windows", test))]
fn windows_application_values(icon: &str, command: &str) -> Vec<(String, String, String)> {
    let app = r"Software\Classes\Applications\neon.exe";
    let mut values = vec![
        (
            r"Software\Classes\Neon.Media\Application".into(),
            "ApplicationIcon".into(),
            icon.into(),
        ),
        (
            r"Software\Neon\Capabilities".into(),
            "ApplicationIcon".into(),
            icon.into(),
        ),
        (format!(r"{app}\DefaultIcon"), String::new(), icon.into()),
        (
            format!(r"{app}\shell\open\command"),
            String::new(),
            command.into(),
        ),
        (app.into(), "FriendlyAppName".into(), "Neon".into()),
    ];
    values.extend(
        MEDIA_EXTS
            .split_whitespace()
            .map(|ext| (format!(r"{app}\SupportedTypes"), ext.into(), String::new())),
    );
    values
}

#[cfg(target_os = "windows")]
fn register_windows_application_values(
    prefix: &str,
    icon: &str,
    command: &str,
) -> Result<(), String> {
    let mut failures = Vec::new();
    for (key, name, value) in windows_application_values(icon, command) {
        let key = if prefix.is_empty() {
            format!(r"HKCU\{key}")
        } else {
            format!(r"HKCU\{prefix}\{key}")
        };
        let mut args = if name.is_empty() {
            vec!["/ve"]
        } else {
            vec!["/v", name.as_str()]
        };
        args.extend(["/t", "REG_SZ"]);
        if !value.is_empty() {
            args.extend(["/d", value.as_str()]);
        }
        record_registration(&mut failures, reg_add(&key, &args));
    }
    registration_result(&failures)
}

#[cfg(target_os = "windows")]
fn notify_association_change() {
    #[link(name = "shell32")]
    unsafe extern "system" {
        fn SHChangeNotify(
            event: i32,
            flags: u32,
            first: *const std::ffi::c_void,
            second: *const std::ffi::c_void,
        );
    }
    // SAFETY: SHCNE_ASSOCCHANGED with SHCNF_IDLIST requires null item pointers.
    unsafe { SHChangeNotify(0x0800_0000, 0, std::ptr::null(), std::ptr::null()) }
}

#[cfg(any(target_os = "windows", test))]
fn windows_default_apps_uri() -> &'static str {
    // RegisteredApplications value "Neon" consists entirely of URI-unreserved characters.
    "ms-settings:defaultapps?registeredAppUser=Neon"
}

#[cfg(target_os = "windows")]
pub fn open_default_apps() -> Result<&'static str, String> {
    #[link(name = "shell32")]
    unsafe extern "system" {
        fn ShellExecuteW(
            window: *mut std::ffi::c_void,
            operation: *const u16,
            file: *const u16,
            parameters: *const u16,
            directory: *const u16,
            show: i32,
        ) -> isize;
    }
    let operation: Vec<u16> = "open".encode_utf16().chain([0]).collect();
    let uri: Vec<u16> = windows_default_apps_uri()
        .encode_utf16()
        .chain([0])
        .collect();
    // SAFETY: operation and URI are null-terminated UTF-16; the remaining
    // pointers are optional and null. ShellExecute delegates to Windows UI.
    let result = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            operation.as_ptr(),
            uri.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            1,
        )
    };
    if result <= 32 {
        return Err("Neon is registered, but Windows Settings did not open. Open Settings > Apps > Default apps and select Neon.".into());
    }
    Ok(
        "Choose Neon as the default for the video types you want in Windows Settings. On older Windows versions, select Neon manually. Your current defaults were not changed.",
    )
}

#[cfg(not(target_os = "windows"))]
pub fn open_default_apps() -> Result<&'static str, String> {
    #[cfg(target_os = "macos")]
    {
        Ok(
            "In Finder, select a video, choose Get Info > Open with > Neon, then Change All for that file type. Your current defaults were not changed.",
        )
    }
    #[cfg(not(target_os = "macos"))]
    {
        Ok(
            "Choose Neon in your desktop's default-app settings or the file manager's Open With menu for each video type. Your current defaults were not changed.",
        )
    }
}

#[cfg(all(target_os = "windows", test))]
fn reg_delete(args: &[&str]) -> Result<(), String> {
    let out = system_command("reg.exe")?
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
fn windows_shortcut_matches(paths: &InstallPaths, lnk: &Path) -> Result<Option<bool>, String> {
    validate_host_ancestors(lnk)?;
    if crate::atomic::regular_file_metadata(lnk)
        .map_err(|e| e.to_string())?
        .is_none()
    {
        return Ok(None);
    }
    let ps = concat!(
        "$ErrorActionPreference='Stop';",
        "[Console]::OutputEncoding=[System.Text.UTF8Encoding]::new($false);",
        "$s=(New-Object -ComObject WScript.Shell).CreateShortcut($env:NEON_LNK);",
        "[Console]::Out.Write((@{target=$s.TargetPath;arguments=$s.Arguments;workdir=$s.WorkingDirectory;",
        "description=$s.Description}|ConvertTo-Json -Compress))"
    );
    let out = system_command("WindowsPowerShell/v1.0/powershell.exe")?
        .args(["-NoProfile", "-NonInteractive", "-Command", ps])
        .env("NEON_LNK", lnk)
        .output()
        .map_err(|e| format!("Read Start Menu shortcut: {e}"))?;
    if !out.status.success() {
        return Err("Could not inspect existing Start Menu shortcut; kept unchanged.".into());
    }
    let value: serde_json::Value = serde_json::from_slice(&out.stdout)
        .map_err(|e| format!("Read Start Menu shortcut: {e}"))?;
    let args = format!("--dir \"{}\" open", strip_unc_prefix(&paths.root_dir));
    Ok(Some(
        value["target"].as_str().is_some_and(|target| {
            normalize_win_path(Path::new(target))
                == normalize_win_path(&paths.root_dir.join("neon.exe"))
        }) && value["workdir"].as_str().is_some_and(|dir| {
            normalize_win_path(Path::new(dir)) == normalize_win_path(&paths.root_dir)
        }) && value["arguments"]
            .as_str()
            .is_some_and(|actual| actual.eq_ignore_ascii_case(&args))
            && value["description"].as_str() == Some("Neon Media Player"),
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
fn create_windows_shortcut(
    paths: &InstallPaths,
    mpv_path: &str,
    root_path: &str,
    manager: &str,
) -> Result<(), String> {
    let Some(lnk) = windows_shortcut_path() else {
        return Err("APPDATA is not set or not absolute; Start Menu shortcut not created".into());
    };
    if windows_shortcut_matches(paths, &lnk)? == Some(false) {
        return Err("Unverified Start Menu shortcut left unchanged.".into());
    }
    validate_host_ancestors(&lnk)?;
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
    let out = system_command("WindowsPowerShell/v1.0/powershell.exe")?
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
    if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc}")
    } else {
        raw.strip_prefix(r"\\?\").unwrap_or(&raw).to_string()
    }
}

#[cfg(any(target_os = "macos", test))]
fn format_macos_plist(version: &str) -> String {
    format_macos_plist_for(version, true)
}

#[cfg(any(target_os = "macos", test))]
fn format_macos_plist_for(version: &str, icon: bool) -> String {
    let icon_key = if icon {
        "  <key>CFBundleIconFile</key><string>Neon.icns</string>\n"
    } else {
        ""
    };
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
            "{icon_key}",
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
        extensions = extensions,
        icon_key = icon_key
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

#[cfg(any(target_os = "windows", test))]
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

fn registration_manager_ready(paths: &InstallPaths) -> Result<(), String> {
    let manager = paths.root_dir.join(crate::atomic::manager_filename());
    crate::atomic::validate_destination_ancestors(&paths.root_dir, &manager)?;
    match crate::atomic::regular_file_metadata(&manager).map_err(|e| e.to_string())? {
        Some(meta) if meta.len() > 0 => return Ok(()),
        Some(_) => {
            return Err("Installed manager is empty; run neon repair before registering.".into());
        }
        None => {}
    }
    #[cfg(unix)]
    if crate::atomic::path_manager_status(&paths.root_dir, true)
        .is_some_and(|status| status.owned && status.present)
    {
        return Ok(());
    }
    Err(format!(
        "Installed manager missing at {}; run neon repair before registering.",
        manager.display()
    ))
}

pub fn register_file_associations(paths: &InstallPaths) -> Result<(), String> {
    registration_manager_ready(paths)?;
    #[cfg(target_os = "windows")]
    {
        if !crate::atomic::regular_file_metadata(&paths.mpv_bin)
            .map_err(|e| e.to_string())?
            .is_some_and(|meta| meta.len() > 0)
        {
            return Err(
                "Installed mpv binary is missing or empty; run neon repair before registering."
                    .into(),
            );
        }
        let exe = paths.mpv_bin.canonicalize().map_err(|e| {
            format!(
                "mpv binary not found at {}; nothing registered: {e}",
                paths.mpv_bin.display()
            )
        })?;
        windows_registry_owned(paths)?;
        let shortcut = windows_shortcut_path()
            .ok_or("APPDATA is not set or not absolute; registration not changed")?;
        if windows_shortcut_matches(paths, &shortcut)? == Some(false) {
            return Err("Unverified Start Menu shortcut left unchanged.".into());
        }
        validate_windows_shims(&paths.root_dir)?;
        let mut failures: Vec<String> = Vec::new();
        let path = strip_unc_prefix(&exe);
        let root_str = strip_unc_prefix(&paths.root_dir);
        let neon_exe = strip_unc_prefix(&paths.root_dir.join("neon.exe"));
        write_windows_shims(&paths.root_dir)?;
        let uninstall_key = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\Neon";
        reg_add(
            uninstall_key,
            &["/v", "InstallLocation", "/t", "REG_SZ", "/d", &root_str],
        )?;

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
        record_registration(
            &mut failures,
            register_windows_application_values("", &icon, &command),
        );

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
            create_windows_shortcut(paths, &path, &root_str, &neon_exe),
        );
        if failures.is_empty()
            && !matches!(
                windows_registry_operation(paths, "", "verify"),
                Ok(RegistryState::Owned)
            )
        {
            failures.push("Registration read-back incomplete; run neon register to retry.".into());
        }
        notify_association_change();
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
        register_linux_desktop(paths, &desktop_path)
    }
    #[cfg(target_os = "macos")]
    {
        let Some(app_dir) = macos_app_bundle_path() else {
            return Err("HOME is not set or not absolute; app bundle not created".into());
        };
        register_macos_bundle(paths, &app_dir)?;
        let mut failures = Vec::new();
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
        let mut removed = false;
        match windows_registry_operation(paths, "", "owner") {
            Ok(RegistryState::Owned) => match windows_registry_operation(paths, "", "remove") {
                Ok(RegistryState::Removed) => removed = true,
                Ok(RegistryState::RemovedWithForeign) => {
                    removed = true;
                    crate::ui::phase_warn("Desktop", "unverified registry values were kept");
                }
                _ => crate::ui::phase_warn(
                    "Desktop",
                    "Windows registry cleanup incomplete; unverified data kept",
                ),
            },
            Ok(RegistryState::Absent) => {}
            _ => crate::ui::phase_warn("Desktop", "unverified Windows registration was kept"),
        }
        if let Some(lnk) = windows_shortcut_path() {
            match windows_shortcut_matches(paths, &lnk) {
                Ok(Some(true)) => match std::fs::remove_file(&lnk) {
                    Ok(()) => removed = true,
                    Err(error) => {
                        crate::ui::phase_warn("Desktop", &format!("shortcut kept: {error}"))
                    }
                },
                Ok(None) => {}
                _ => crate::ui::phase_warn("Desktop", "unverified Start Menu shortcut was kept"),
            }
        }
        if removed {
            notify_association_change();
        }
        Ok(removed)
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let Some(desktop_path) = linux_desktop_path() else {
            return Err(
                "XDG_DATA_HOME and HOME are not set or not absolute; desktop entry not removed"
                    .into(),
            );
        };
        unregister_linux_desktop(paths, &desktop_path)
    }
    #[cfg(target_os = "macos")]
    {
        let Some(app) = macos_app_bundle_path() else {
            return Err("HOME is not set or not absolute; app bundle not removed".into());
        };
        unregister_macos_bundle(paths, &app)
    }
}

fn validate_host_ancestors(path: &Path) -> Result<(), String> {
    if !path.is_absolute()
        || path.components().any(|part| {
            matches!(
                part,
                std::path::Component::ParentDir | std::path::Component::CurDir
            )
        })
    {
        return Err(format!(
            "Invalid desktop integration path: {}",
            path.display()
        ));
    }
    for ancestor in path.ancestors().skip(1) {
        match std::fs::symlink_metadata(ancestor) {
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
                        "Refusing redirected desktop integration directory: {}",
                        ancestor.display()
                    ));
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(format!("Inspect {}: {error}", ancestor.display())),
        }
    }
    Ok(())
}

fn host_file(path: &Path) -> Result<Option<String>, String> {
    validate_host_ancestors(path)?;
    match crate::atomic::read_regular_text(path, 128 * 1024) {
        Ok(body) => Ok(Some(body)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("Read {}: {error}", path.display())),
    }
}

fn create_host_file(path: &Path, body: &str) -> Result<(), String> {
    use std::io::Write;
    validate_host_ancestors(path)?;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|error| format!("Create {}: {error}", path.display()))?;
    file.write_all(body.as_bytes())
        .and_then(|()| file.sync_all())
        .map_err(|error| format!("Write {}: {error}", path.display()))
}

#[cfg(unix)]
fn refresh_host_file(path: &Path, previous: &str, body: &str) -> Result<(), String> {
    if host_file(path)?.as_deref() != Some(previous) {
        return Err(format!("Desktop integration changed: {}", path.display()));
    }
    if previous != body {
        crate::atomic::write_atomic(path, body.as_bytes())?;
    }
    Ok(())
}

#[cfg(all(unix, not(target_os = "macos")))]
fn desktop_entry_belongs(content: &str, paths: &InstallPaths) -> bool {
    let legacy_manager = env_absolute_path("HOME")
        .map_or_else(|| PathBuf::from("neon"), |h| h.join(".local/bin/neon"));
    format_linux_desktop_entry_for(paths, &paths.root_dir.join("neon"))
        .is_ok_and(|expected| content == expected)
        || format_linux_desktop_entry_for(paths, &legacy_manager)
            .is_ok_and(|expected| content == expected)
}

#[cfg(all(unix, not(target_os = "macos")))]
fn register_linux_desktop(paths: &InstallPaths, desktop: &Path) -> Result<(), String> {
    let body = format_linux_desktop_entry(paths)?;
    match host_file(desktop)? {
        Some(previous) => {
            if !desktop_entry_belongs(&previous, paths) {
                return Err(format!(
                    "Unverified desktop entry left unchanged: {}",
                    desktop.display()
                ));
            }
            refresh_host_file(desktop, &previous, &body)
        }
        None => {
            let parent = desktop
                .parent()
                .ok_or("Missing desktop integration directory")?;
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("Create {}: {e}", parent.display()))?;
            create_host_file(desktop, &body)
        }
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
fn unregister_linux_desktop(paths: &InstallPaths, desktop: &Path) -> Result<bool, String> {
    let body = match host_file(desktop) {
        Ok(Some(body)) if desktop_entry_belongs(&body, paths) => body,
        Ok(None) => return Ok(false),
        _ => {
            crate::ui::phase_warn("Desktop", "unverified desktop entry was kept");
            return Ok(false);
        }
    };
    if !matches!(host_file(desktop), Ok(Some(ref current)) if *current == body) {
        crate::ui::phase_warn("Desktop", "desktop entry changed; kept unchanged");
        return Ok(false);
    }
    std::fs::remove_file(desktop).map_err(|e| format!("Remove {}: {e}", desktop.display()))?;
    Ok(true)
}

#[cfg(any(target_os = "macos", test))]
fn macos_launcher_belongs(content: &str, paths: &InstallPaths) -> bool {
    let manager = paths
        .root_dir
        .join("neon")
        .to_string_lossy()
        .replace('\'', "'\\''");
    content == format_macos_launcher_for(paths, &format!("'{manager}'"))
        || content == format_macos_launcher_for(paths, "\"$HOME/.local/bin/neon\"")
}

#[cfg(all(unix, any(target_os = "macos", test)))]
fn bundle_directory(path: &Path, expected: &[&str]) -> Result<bool, String> {
    validate_host_ancestors(path)?;
    match std::fs::symlink_metadata(path) {
        Ok(meta) if !meta.is_symlink() && meta.is_dir() => {}
        Ok(_) => {
            return Err(format!(
                "Unverified app bundle directory: {}",
                path.display()
            ));
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(format!("Inspect {}: {error}", path.display())),
    }
    let mut seen = 0;
    for entry in std::fs::read_dir(path).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        if !expected.iter().any(|name| entry.file_name() == *name) {
            return Err(format!(
                "Unverified app bundle content: {}",
                entry.path().display()
            ));
        }
        seen += 1;
    }
    if seen != expected.len() {
        return Err(format!(
            "Incomplete app bundle left unchanged: {}",
            path.display()
        ));
    }
    Ok(true)
}

#[cfg(all(unix, any(target_os = "macos", test)))]
const MACOS_ICON: &[u8] = include_bytes!("../assets/mpv-icon.icns");

#[cfg(all(unix, any(target_os = "macos", test)))]
fn macos_icon_is_owned(path: &Path) -> bool {
    use std::io::Read;
    if validate_host_ancestors(path).is_err() {
        return false;
    }
    let Ok(file) = crate::atomic::open_regular_read(path) else {
        return false;
    };
    if !file
        .metadata()
        .is_ok_and(|meta| meta.len() == MACOS_ICON.len() as u64)
    {
        return false;
    }
    let mut bytes = Vec::new();
    file.take(MACOS_ICON.len() as u64 + 1)
        .read_to_end(&mut bytes)
        .is_ok()
        && bytes == MACOS_ICON
}

#[cfg(all(unix, any(target_os = "macos", test)))]
fn macos_bundle_content(
    paths: &InstallPaths,
    app: &Path,
) -> Result<Option<(String, String, bool)>, String> {
    if !bundle_directory(app, &["Contents"])? {
        return Ok(None);
    }
    let contents = app.join("Contents");
    let macos = contents.join("MacOS");
    let resources = contents.join("Resources");
    let has_icon = match std::fs::symlink_metadata(&resources) {
        Ok(_) => {
            bundle_directory(&contents, &["Info.plist", "MacOS", "Resources"])?;
            bundle_directory(&resources, &["Neon.icns"])?;
            if !macos_icon_is_owned(&resources.join("Neon.icns")) {
                return Err("Unverified app bundle icon left unchanged".into());
            }
            true
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            bundle_directory(&contents, &["Info.plist", "MacOS"])?;
            false
        }
        Err(error) => return Err(error.to_string()),
    };
    bundle_directory(&macos, &["Neon"])?;
    let plist = host_file(&contents.join("Info.plist"))?.ok_or("Missing app bundle metadata")?;
    let launcher = host_file(&macos.join("Neon"))?.ok_or("Missing app bundle launcher")?;
    let version = plist.lines().find_map(|line| {
        line.strip_prefix("  <key>CFBundleVersion</key><string>")?
            .strip_suffix("</string>")
    });
    if !version.is_some_and(|v| {
        !v.is_empty()
            && v.len() <= 64
            && v.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b".-+".contains(&b))
            && (plist == format_macos_plist_for(v, false) || plist == format_macos_plist(v))
    }) || !macos_launcher_belongs(&launcher, paths)
    {
        return Err(format!(
            "Unverified app bundle left unchanged: {}",
            app.display()
        ));
    }
    Ok(Some((plist, launcher, has_icon)))
}

#[cfg(all(unix, any(target_os = "macos", test)))]
fn create_macos_icon(resources: &Path) -> Result<(), String> {
    use std::io::Write;
    validate_host_ancestors(resources)?;
    std::fs::create_dir(resources).map_err(|e| e.to_string())?;
    let icon = resources.join("Neon.icns");
    let result = (|| {
        validate_host_ancestors(&icon)?;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&icon)
            .map_err(|e| e.to_string())?;
        file.write_all(MACOS_ICON)
            .and_then(|()| file.sync_all())
            .map_err(|e| e.to_string())
    })();
    // If writing failed, only remove a known empty directory; never clear foreign data.
    if result.is_err() {
        let _ = std::fs::remove_dir(resources);
    }
    result
}

#[cfg(all(unix, any(target_os = "macos", test)))]
fn register_macos_bundle(paths: &InstallPaths, app: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    let contents = app.join("Contents");
    let macos = contents.join("MacOS");
    let plist = contents.join("Info.plist");
    let launcher = macos.join("Neon");
    let resources = contents.join("Resources");
    let desired_plist = format_macos_plist(env!("CARGO_PKG_VERSION"));
    let desired_launcher = format_macos_launcher(paths);
    match macos_bundle_content(paths, app)? {
        Some((old_plist, old_launcher, has_icon)) => {
            if !has_icon {
                create_macos_icon(&resources)?;
            }
            refresh_host_file(&plist, &old_plist, &desired_plist)?;
            refresh_host_file(&launcher, &old_launcher, &desired_launcher)?;
        }
        None => {
            let parent = app.parent().ok_or("Missing Applications directory")?;
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("Create {}: {e}", parent.display()))?;
            for directory in [app, contents.as_path(), macos.as_path()] {
                validate_host_ancestors(directory)?;
                std::fs::create_dir(directory)
                    .map_err(|e| format!("Create {}: {e}", directory.display()))?;
            }
            create_host_file(&plist, &desired_plist)?;
            create_host_file(&launcher, &desired_launcher)?;
            create_macos_icon(&resources)?;
        }
    }
    validate_host_ancestors(&launcher)?;
    let mut file = crate::atomic::open_regular_read(&launcher).map_err(|e| e.to_string())?;
    use std::io::Read;
    let mut actual = String::new();
    (&mut file)
        .take(128 * 1024 + 1)
        .read_to_string(&mut actual)
        .map_err(|e| e.to_string())?;
    if actual != desired_launcher {
        return Err("App bundle launcher changed; permissions left unchanged.".into());
    }
    file.set_permissions(std::fs::Permissions::from_mode(0o755))
        .map_err(|e| e.to_string())
}

#[cfg(all(unix, any(target_os = "macos", test)))]
fn unregister_macos_bundle(paths: &InstallPaths, app: &Path) -> Result<bool, String> {
    let (plist, launcher, has_icon) = match macos_bundle_content(paths, app) {
        Ok(Some(content)) => content,
        Ok(None) => return Ok(false),
        Err(_) => {
            crate::ui::phase_warn("Desktop", "unverified app bundle was kept");
            return Ok(false);
        }
    };
    let contents = app.join("Contents");
    let macos = contents.join("MacOS");
    let mut removed = false;
    if has_icon {
        let resources = contents.join("Resources");
        let icon = resources.join("Neon.icns");
        if !macos_icon_is_owned(&icon) || std::fs::remove_file(&icon).is_err() {
            crate::ui::phase_warn("Desktop", "Unverified app bundle icon kept");
            return Ok(false);
        }
        removed = true;
        if std::fs::remove_dir(&resources).is_err() {
            crate::ui::phase_warn("Desktop", "App bundle directory kept; cleanup incomplete");
            return Ok(removed);
        }
    }
    for (path, expected) in [
        (contents.join("Info.plist"), plist),
        (macos.join("Neon"), launcher),
    ] {
        if !matches!(host_file(&path), Ok(Some(ref actual)) if *actual == expected) {
            crate::ui::phase_warn("Desktop", "app bundle changed; unverified content kept");
            return Ok(removed);
        }
        if let Err(error) = std::fs::remove_file(&path) {
            crate::ui::phase_warn(
                "Desktop",
                &format!("app bundle cleanup incomplete: {error}"),
            );
            return Ok(removed);
        }
        removed = true;
    }
    for directory in [macos.as_path(), contents.as_path(), app] {
        if validate_host_ancestors(directory).is_err() || std::fs::remove_dir(directory).is_err() {
            crate::ui::phase_warn("Desktop", "app bundle directory kept; cleanup incomplete");
            break;
        }
    }
    Ok(removed)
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
        let out = system_command("WindowsPowerShell/v1.0/powershell.exe")?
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
const WINDOWS_SHIMS: &[(&str, &str)] = &[
    (
        "neon-update.bat",
        "@echo off\r\n\"%~dp0neon.exe\" --dir \"%~dp0.\" update\r\npause\r\n",
    ),
    (
        "neon-uninstall.bat",
        "@echo off\r\ncd /d \"%TEMP%\"\r\n(\"%~dp0neon.exe\" --dir \"%~dp0.\" uninstall & exit /b)\r\n",
    ),
];

#[cfg(target_os = "windows")]
fn validate_windows_shims(root: &Path) -> Result<(), String> {
    for (name, expected) in WINDOWS_SHIMS {
        let path = root.join(name);
        if host_file(&path)?.is_some_and(|actual| actual != *expected) {
            return Err(format!(
                "Unverified launcher shim left unchanged: {}",
                path.display()
            ));
        }
    }
    Ok(())
}

#[cfg(target_os = "windows")]
fn write_windows_shims(root: &Path) -> Result<(), String> {
    validate_windows_shims(root)?;
    for (name, body) in WINDOWS_SHIMS {
        let path = root.join(name);
        match host_file(&path)? {
            Some(previous) if previous == *body => {}
            Some(_) => return Err(format!("Launcher shim changed: {}", path.display())),
            None => create_host_file(&path, body)?,
        }
    }
    Ok(())
}

#[cfg(target_os = "windows")]
fn normalize_win_path(p: &Path) -> String {
    strip_unc_prefix(p)
        .trim_end_matches(['\\', '/'])
        .to_ascii_lowercase()
}

#[cfg(target_os = "windows")]
#[derive(Debug, PartialEq, Eq)]
enum RegistryState {
    Absent,
    Unverified,
    Owned,
    Removed,
    RemovedWithForeign,
}

#[cfg(target_os = "windows")]
fn windows_registry_owned(paths: &InstallPaths) -> Result<bool, String> {
    Ok(windows_registry_operation(paths, "", "register")? == RegistryState::Owned)
}

#[cfg(target_os = "windows")]
const WINDOWS_REGISTRY_SCRIPT: &str = r#"
$ErrorActionPreference='Stop'
function EnsureMarkerProbe {
    if ('NeonRegistryMarker' -as [type]) { return }
    Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
using Microsoft.Win32.SafeHandles;

public static class NeonRegistryMarker {
    [DllImport("advapi32.dll", CharSet=CharSet.Unicode, ExactSpelling=true)]
    private static extern int RegQueryValueExW(
        SafeRegistryHandle key, string name, IntPtr reserved,
        out uint type, [Out] byte[] data, ref uint size);

    public static bool IsEmpty(uint type, uint size, byte[] data) {
        return (type == 0 && size == 0)
            || ((type == 0 || type == 1) && size == 2 && data != null
                && data.Length == 2 && data[0] == 0 && data[1] == 0);
    }

    public static string Check(SafeRegistryHandle key, string name) {
        uint type, size = 0;
        int status = RegQueryValueExW(key, name, IntPtr.Zero, out type, null, ref size);
        if (status != 0) return "win32=" + status;
        if (IsEmpty(type, size, null)) return null;
        if ((type == 0 || type == 1) && size == 2) {
            byte[] data = new byte[2];
            uint actualType, actualSize = 2;
            status = RegQueryValueExW(key, name, IntPtr.Zero, out actualType, data, ref actualSize);
            if (status != 0) return "win32=" + status;
            if (actualType != type || actualSize != size)
                return "changed type=" + actualType + " bytes=" + actualSize;
            if (IsEmpty(actualType, actualSize, data)) return null;
        }
        return "type=" + type + " bytes=" + size;
    }
}
'@
}
if ($env:NEON_REG_MODE -eq 'marker-test') {
    EnsureMarkerProbe
    $empty=[byte[]]@(0,0)
    $nonempty=[byte[]]@(0,1)
    if (![NeonRegistryMarker]::IsEmpty(0,0,$null) -or
        ![NeonRegistryMarker]::IsEmpty(0,2,$empty) -or
        ![NeonRegistryMarker]::IsEmpty(1,2,$empty) -or
        [NeonRegistryMarker]::IsEmpty(3,0,$null) -or
        [NeonRegistryMarker]::IsEmpty(1,0,$null) -or
        [NeonRegistryMarker]::IsEmpty(0,2,$nonempty) -or
        [NeonRegistryMarker]::IsEmpty(1,2,$nonempty) -or
        [NeonRegistryMarker]::IsEmpty(0,4,[byte[]]@(0,0,0,0))) {
        throw 'Registry marker classification failed'
    }
    [Console]::Out.Write('marker-ok')
    return
}
$root=[Microsoft.Win32.Registry]::CurrentUser
$remove=$env:NEON_REG_MODE -eq 'remove'
if ($env:NEON_REG_PREFIX) {
    $root=$root.OpenSubKey($env:NEON_REG_PREFIX,$remove)
    if ($null -eq $root) { throw 'Registry fixture unavailable' }
}
$found=$false
$owned=$false
$foreign=$false
$conflict=$false
$missing=$false
$markerIssue=$null
$verified=@()
$dedicated=@()
$manager=$env:NEON_REG_EXE
$install=$env:NEON_REG_ROOT
$icon=$env:NEON_REG_ICON
$open='"'+$manager+'" --dir "'+$install+'" open -- "%1"'
$uninstall='"'+$manager+'" --dir "'+$install+'" uninstall'
function Matches($key,$name,$expected) {
    if ($key.GetValueNames() -notcontains $name) { return $false }
    if ($expected -is [array]) {
        foreach ($candidate in $expected) { if (Matches $key $name $candidate) { return $true } }
        return $false
    }
    if ($null -eq $expected) {
        EnsureMarkerProbe
        $issue=[NeonRegistryMarker]::Check($key.Handle,$name)
        if ($null -ne $issue) {
            $script:markerIssue=$issue
            return $false
        }
        return $true
    }
    $kind=$key.GetValueKind($name).ToString()
    $actual=$key.GetValue($name,$null,[Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
    if ($expected -is [int]) { return ($kind -eq 'DWord' -and $actual -eq $expected) }
    if ($name -eq 'DisplayVersion') {
        return ($kind -eq 'String' -and $actual -match '^v?[0-9]+\.[0-9]+\.[0-9]+(?:[-+][0-9A-Za-z.+-]+)?$')
    }
    return ($kind -eq 'String' -and [string]::Equals([string]$actual,[string]$expected,[StringComparison]::OrdinalIgnoreCase))
}
function Inspect($path,$values,$children,$shared=$false) {
    $key=$root.OpenSubKey($path,$false)
    if ($null -eq $key) {
        if ($values.Count -gt 0) { $script:missing=$true }
        return
    }
    try {
        $names=$key.GetValueNames()
        if (!$shared) {
            $script:dedicated+=@($path)
            foreach ($name in $names) {
                if (!$values.ContainsKey($name)) { $script:foreign=$true }
            }
            foreach ($name in $key.GetSubKeyNames()) {
                if ($children -notcontains $name) { $script:foreign=$true }
            }
        }
        foreach ($name in $values.Keys) {
            if ($names -notcontains $name) { $script:missing=$true; continue }
            $script:found=$true
            if (!(Matches $key $name $values[$name])) {
                $script:conflict=$true
                continue
            }
            $owner=$path -eq 'Software\Microsoft\Windows\CurrentVersion\Uninstall\Neon' -and $name -eq 'InstallLocation'
            if ($owner) { $script:owned=$true }
            $script:verified+=@(@{path=$path;name=$name;expected=$values[$name];owner=$owner})
        }
    } finally { $key.Dispose() }
}
Inspect 'Software\Microsoft\Windows\CurrentVersion\Uninstall\Neon' @{
    InstallLocation=$install;DisplayName='Neon';DisplayVersion='version';Publisher='Neon';
    DisplayIcon=$icon;UninstallString=$uninstall;NoModify=1;NoRepair=1
} @()
Inspect 'Software\Microsoft\Windows\CurrentVersion\App Paths\neon.exe' @{''=$manager} @()
Inspect 'Software\Classes\Neon.Media' @{''='Neon Media File'} @('Application','DefaultIcon','shell')
Inspect 'Software\Classes\Neon.Media\Application' @{ApplicationName='Neon';ApplicationIcon=$icon} @()
Inspect 'Software\Classes\Neon.Media\DefaultIcon' @{''=$icon} @()
Inspect 'Software\Classes\Neon.Media\shell' @{} @('open')
Inspect 'Software\Classes\Neon.Media\shell\open' @{} @('command')
Inspect 'Software\Classes\Neon.Media\shell\open\command' @{''=$open} @()
Inspect 'Software\Neon' @{} @('Capabilities')
Inspect 'Software\Neon\Capabilities' @{ApplicationName='Neon';ApplicationDescription='Neon self-tuning mpv media player';ApplicationIcon=$icon} @('FileAssociations')
$app='Software\Classes\Applications\neon.exe'
$legacyOpen=@(('"'+$manager+'" "%1"'),('"'+$manager+'" %1'))
if ($manager -notmatch '\s') { $legacyOpen+=@(($manager+' "%1"'),($manager+' %1')) }
$legacyIcon=$manager+',0'
$appName=@('Neon','neon.exe','')
$appOpen=@($open)+$legacyOpen
$appIcon=@($icon,$legacyIcon)
if ($env:NEON_REG_MODE -eq 'verify') { $appName='Neon'; $appOpen=$open; $appIcon=$icon }
$ownApp=$true
$appKey=$root.OpenSubKey($app,$false)
if ($null -ne $appKey) {
    try {
        $emptyApp=$appKey.ValueCount -eq 0 -and $appKey.SubKeyCount -eq 0
        $boundApp=$false
        $hasCommand=$false
        $candidate=$root.OpenSubKey(($app+'\shell\open\command'),$false)
        if ($null -ne $candidate) {
            try {
                $hasCommand=$candidate.GetValueNames() -contains ''
                if ($hasCommand) { $boundApp=Matches $candidate '' (@($open)+$legacyOpen) }
            } finally { $candidate.Dispose() }
        }
        if (!$hasCommand) {
            $candidate=$root.OpenSubKey(($app+'\DefaultIcon'),$false)
            if ($null -ne $candidate) {
                try { $boundApp=Matches $candidate '' (@($icon,$legacyIcon)) }
                finally { $candidate.Dispose() }
            }
        }
        $ownApp=$emptyApp -or $boundApp
    } finally { $appKey.Dispose() }
}
if ($ownApp) {
    Inspect $app @{FriendlyAppName=$appName} @('DefaultIcon','shell','SupportedTypes')
    Inspect ($app+'\DefaultIcon') @{''=$appIcon} @()
    Inspect ($app+'\shell') @{} @('open')
    Inspect ($app+'\shell\open') @{} @('command')
    Inspect ($app+'\shell\open\command') @{''=$appOpen} @()
} else {
    $foreign=$true
    $conflict=$true
    $found=$true
}

$extensions=@{}
$supported=@{}
foreach ($ext in $env:NEON_REG_EXTENSIONS.Split(' ')) {
    $extensions[$ext]='Neon.Media'
    $supported[$ext]=''
    Inspect ('Software\Classes\'+$ext+'\OpenWithProgids') @{'Neon.Media'=$null} @() $true
}
Inspect 'Software\Neon\Capabilities\FileAssociations' $extensions @()
if ($ownApp) { Inspect ($app+'\SupportedTypes') $supported @() }
Inspect 'Software\RegisteredApplications' @{Neon='Software\Neon\Capabilities'} @() $true
if (!$owned) {
    if ($found -or $foreign) {
        if ($env:NEON_REG_MODE -eq 'owner') { [Console]::Out.Write('unverified'); return }
        throw 'Neon registration has no verified installation location'
    }
    [Console]::Out.Write('absent')
    return
}
if (!$remove) {
    if ($env:NEON_REG_MODE -eq 'verify' -and ($missing -or $conflict)) {
        throw 'Neon registration incomplete'
    }
    if ($env:NEON_REG_MODE -eq 'register' -and $conflict) {
        if ($markerIssue) {
            [Console]::Out.Write('marker-conflict '+$markerIssue)
            return
        }
        throw 'Existing Neon registration has modified values'
    }
    [Console]::Out.Write('owned')
    return
}
$ownerRecord=$verified | Where-Object { $_.owner }
$ownerKey=$root.OpenSubKey($ownerRecord.path,$false)
if ($null -eq $ownerKey) { throw 'Installation location changed' }
try {
    if (!(Matches $ownerKey $ownerRecord.name $ownerRecord.expected)) { throw 'Installation location changed' }
} finally { $ownerKey.Dispose() }
foreach ($entry in ($verified | Sort-Object { [int]$_.owner })) {
    $key=$root.OpenSubKey($entry.path,$true)
    if ($null -eq $key) { $foreign=$true; continue }
    try {
        if (Matches $key $entry.name $entry.expected) { $key.DeleteValue($entry.name,$false) }
        else { $foreign=$true }
    } finally { $key.Dispose() }
}
foreach ($path in ($dedicated | Sort-Object { $_.Length } -Descending)) {
    $key=$root.OpenSubKey($path,$false)
    if ($null -eq $key) { continue }
    try { $empty=$key.ValueCount -eq 0 -and $key.SubKeyCount -eq 0 }
    finally { $key.Dispose() }
    if ($empty) { $root.DeleteSubKey($path,$false) }
}
if ($foreign -or $conflict) { [Console]::Out.Write('removed-kept') }
else { [Console]::Out.Write('removed') }
"#;

#[cfg(target_os = "windows")]
fn windows_registry_operation(
    paths: &InstallPaths,
    prefix: &str,
    mode: &str,
) -> Result<RegistryState, String> {
    let out = system_command("WindowsPowerShell/v1.0/powershell.exe")?
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            WINDOWS_REGISTRY_SCRIPT,
        ])
        .env("NEON_REG_PREFIX", prefix)
        .env("NEON_REG_MODE", mode)
        .env(
            "NEON_REG_EXE",
            strip_unc_prefix(&paths.root_dir.join("neon.exe")),
        )
        .env("NEON_REG_ROOT", strip_unc_prefix(&paths.root_dir))
        .env(
            "NEON_REG_ICON",
            format!("{},0", strip_unc_prefix(&paths.mpv_bin)),
        )
        .env("NEON_REG_EXTENSIONS", MEDIA_EXTS)
        .output()
        .map_err(|e| format!("Inspect Windows registration: {e}"))?;
    if !out.status.success() {
        return Err("Existing Windows registration could not be verified for this installation; kept unchanged.".into());
    }
    let result = String::from_utf8_lossy(&out.stdout);
    if let Some(detail) = result.trim().strip_prefix("marker-conflict ")
        && detail.len() <= 80
        && detail
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b" =-".contains(&b))
    {
        return Err(format!(
            "Open With registration has unverified marker data ({detail}); kept unchanged."
        ));
    }
    match result.trim() {
        "owned" => Ok(RegistryState::Owned),
        "absent" => Ok(RegistryState::Absent),
        "unverified" => Ok(RegistryState::Unverified),
        "removed" => Ok(RegistryState::Removed),
        "removed-kept" => Ok(RegistryState::RemovedWithForeign),
        _ => Err("Could not verify Windows registration; kept unchanged.".into()),
    }
}

pub fn is_registered_install(root_dir: &Path) -> bool {
    #[cfg(target_os = "windows")]
    {
        if is_default_root(root_dir) {
            return true;
        }
        let paths = InstallPaths::resolve(Some(root_dir));
        windows_registry_operation(&paths, "", "owner")
            .is_ok_and(|state| state == RegistryState::Owned)
            || windows_shortcut_path().is_some_and(|lnk| {
                windows_shortcut_matches(&paths, &lnk).is_ok_and(|found| found == Some(true))
            })
    }
    #[cfg(not(target_os = "windows"))]
    {
        if is_default_root(root_dir)
            || crate::atomic::path_manager_status(root_dir, false)
                .is_some_and(|status| status.owned && status.marker.is_file())
        {
            return true;
        }
        let paths = InstallPaths::resolve(Some(root_dir));
        #[cfg(target_os = "macos")]
        return macos_app_bundle_path()
            .is_some_and(|app| matches!(macos_bundle_content(&paths, &app), Ok(Some(_))));
        #[cfg(not(target_os = "macos"))]
        linux_desktop_path()
            .and_then(|desktop| host_file(&desktop).ok().flatten())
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

    struct HostFixture(PathBuf);

    impl HostFixture {
        fn new() -> Self {
            use std::sync::atomic::{AtomicU64, Ordering};
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let base = std::env::temp_dir().canonicalize().unwrap().join(format!(
                "neon-host-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir(&base).unwrap();
            Self(base)
        }
    }

    impl Drop for HostFixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    #[test]
    fn desktop_registration_never_adopts_foreign_or_redirected_files() {
        use std::os::unix::fs::symlink;
        let fixture = HostFixture::new();
        let paths = InstallPaths::resolve(Some(&fixture.0.join("install")));
        let desktop = fixture.0.join("applications/neon.desktop");
        std::fs::create_dir_all(desktop.parent().unwrap()).unwrap();
        let foreign = format!(
            "{}Actions=UserAction;\n",
            format_linux_desktop_entry(&paths).unwrap()
        );
        std::fs::write(&desktop, &foreign).unwrap();
        assert!(register_linux_desktop(&paths, &desktop).is_err());
        assert!(!unregister_linux_desktop(&paths, &desktop).unwrap());
        assert_eq!(std::fs::read_to_string(&desktop).unwrap(), foreign);
        std::fs::remove_file(&desktop).unwrap();
        let sentinel = fixture.0.join("sentinel");
        std::fs::write(&sentinel, "keep").unwrap();
        symlink(&sentinel, &desktop).unwrap();
        assert!(register_linux_desktop(&paths, &desktop).is_err());
        assert!(!unregister_linux_desktop(&paths, &desktop).unwrap());
        assert_eq!(std::fs::read_to_string(&sentinel).unwrap(), "keep");
        assert!(desktop.is_symlink());
        std::fs::remove_file(&desktop).unwrap();
        register_linux_desktop(&paths, &desktop).unwrap();
        std::fs::create_dir_all(&paths.root_dir).unwrap();
        std::fs::write(paths.root_dir.join("neon"), "fixture").unwrap();
        register_linux_desktop(&paths, &desktop).unwrap();
        assert_eq!(
            std::fs::read_to_string(&desktop).unwrap(),
            format_linux_desktop_entry(&paths).unwrap()
        );
        assert!(unregister_linux_desktop(&paths, &desktop).unwrap());
        assert!(!desktop.exists());
        let redirected = fixture.0.join("redirected");
        symlink(desktop.parent().unwrap(), &redirected).unwrap();
        assert!(register_linux_desktop(&paths, &redirected.join("neon.desktop")).is_err());
        assert!(!desktop.exists());
    }

    #[cfg(unix)]
    #[test]
    fn macos_bundle_registration_and_removal_preserve_foreign_content() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let fixture = HostFixture::new();
        let paths = InstallPaths::resolve(Some(&fixture.0.join("install")));
        let app = fixture.0.join("Applications/Neon.app");
        register_macos_bundle(&paths, &app).unwrap();
        let plist = app.join("Contents/Info.plist");
        let launcher = app.join("Contents/MacOS/Neon");
        let old_launcher = std::fs::read_to_string(&launcher).unwrap();
        let icon = app.join("Contents/Resources/Neon.icns");
        assert!(macos_icon_is_owned(&icon));
        std::fs::remove_file(&icon).unwrap();
        std::fs::remove_dir(icon.parent().unwrap()).unwrap();
        std::fs::write(&plist, format_macos_plist_for("0.0.1", false)).unwrap();
        register_macos_bundle(&paths, &app).unwrap();
        assert!(macos_icon_is_owned(&icon), "legacy bundle migrated");
        std::fs::write(&icon, "foreign icon").unwrap();
        assert!(register_macos_bundle(&paths, &app).is_err());
        assert!(!unregister_macos_bundle(&paths, &app).unwrap());
        assert_eq!(std::fs::read_to_string(&icon).unwrap(), "foreign icon");
        std::fs::write(&icon, MACOS_ICON).unwrap();
        std::fs::write(&plist, format_macos_plist("0.0.1")).unwrap();
        let foreign = app.join("Contents/foreign.txt");
        std::fs::write(&foreign, "keep").unwrap();
        assert!(register_macos_bundle(&paths, &app).is_err());
        assert!(!unregister_macos_bundle(&paths, &app).unwrap());
        assert_eq!(std::fs::read_to_string(&foreign).unwrap(), "keep");
        assert_eq!(std::fs::read_to_string(&launcher).unwrap(), old_launcher);
        std::fs::remove_file(&foreign).unwrap();
        let sentinel = fixture.0.join("sentinel");
        std::fs::write(&sentinel, "keep").unwrap();
        std::fs::remove_file(&launcher).unwrap();
        symlink(&sentinel, &launcher).unwrap();
        assert!(register_macos_bundle(&paths, &app).is_err());
        assert!(!unregister_macos_bundle(&paths, &app).unwrap());
        assert_eq!(std::fs::read_to_string(&sentinel).unwrap(), "keep");
        assert!(launcher.is_symlink());
        std::fs::remove_file(&launcher).unwrap();
        std::fs::write(&launcher, &old_launcher).unwrap();
        std::fs::create_dir_all(&paths.root_dir).unwrap();
        std::fs::write(paths.root_dir.join("neon"), "fixture").unwrap();
        register_macos_bundle(&paths, &app).unwrap();
        assert_eq!(
            std::fs::read_to_string(&plist).unwrap(),
            format_macos_plist(env!("CARGO_PKG_VERSION"))
        );
        assert_eq!(
            std::fs::read_to_string(&launcher).unwrap(),
            format_macos_launcher(&paths)
        );
        assert_ne!(
            std::fs::metadata(&launcher).unwrap().permissions().mode() & 0o111,
            0
        );
        assert!(unregister_macos_bundle(&paths, &app).unwrap());
        assert!(!app.exists());
        let redirected = fixture.0.join("redirected");
        symlink(app.parent().unwrap(), &redirected).unwrap();
        assert!(register_macos_bundle(&paths, &redirected.join("Neon.app")).is_err());
        assert!(!app.exists());
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn registry_marker_representation_is_exact() {
        let out = system_command("WindowsPowerShell/v1.0/powershell.exe")
            .unwrap()
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                WINDOWS_REGISTRY_SCRIPT,
            ])
            .env("NEON_REG_MODE", "marker-test")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "marker-ok");
    }

    #[test]
    fn windows_application_icons_and_default_uri_match_registered_application() {
        let icon = r"C:\Example Neon\mpv.exe,0";
        let command = r#""C:\Example Neon\neon.exe" --dir "C:\Example Neon" open -- "%1""#;
        let values = windows_application_values(icon, command);
        assert!(values.iter().any(|(key, name, value)| key
            == r"Software\Classes\Applications\neon.exe\DefaultIcon"
            && name.is_empty()
            && value == icon));
        assert!(
            values
                .iter()
                .any(|(key, name, value)| key == r"Software\Neon\Capabilities"
                    && name == "ApplicationIcon"
                    && value == icon)
        );
        assert!(values.iter().any(|(key, name, value)| key
            == r"Software\Classes\Applications\neon.exe\shell\open\command"
            && name.is_empty()
            && value == command));
        assert_eq!(
            values
                .iter()
                .filter(|(key, _, _)| key.ends_with("SupportedTypes"))
                .count(),
            MEDIA_EXTS.split_whitespace().count()
        );
        assert!(values.iter().all(|(key, _, _)| !key.contains("UserChoice")));
        assert_eq!(
            windows_default_apps_uri(),
            "ms-settings:defaultapps?registeredAppUser=Neon"
        );
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_application_registration_migrates_own_legacy_entry_and_preserves_other_defaults() {
        let fixture = HostFixture::new();
        let prefix = format!(
            r"Software\NeonAppRegistrationTest-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let root = format!(r"HKCU\{prefix}");
        reg_add(&root, &[]).unwrap();
        struct RegistryCleanup(String);
        impl Drop for RegistryCleanup {
            fn drop(&mut self) {
                let _ = reg_delete(&[&self.0, "/f"]);
            }
        }
        let _cleanup = RegistryCleanup(root.clone());
        let paths = InstallPaths::resolve(Some(&fixture.0.join("install")));
        let install = strip_unc_prefix(&paths.root_dir);
        let manager = strip_unc_prefix(&paths.root_dir.join("neon.exe"));
        let icon = format!("{},0", strip_unc_prefix(&paths.mpv_bin));
        let open = format!(r#""{manager}" --dir "{install}" open -- "%1""#);
        let legacy = format!(r#""{manager}" "%1""#);
        let uninstall = format!(r"{root}\Software\Microsoft\Windows\CurrentVersion\Uninstall\Neon");
        reg_add(
            &uninstall,
            &["/v", "InstallLocation", "/t", "REG_SZ", "/d", &install],
        )
        .unwrap();
        let application = format!(r"{root}\Software\Classes\Applications\neon.exe");
        let command = format!(r"{application}\shell\open\command");
        reg_add(&command, &["/ve", "/d", r#""C:\Other\neon.exe" "%1""#]).unwrap();
        assert!(windows_registry_operation(&paths, &prefix, "register").is_err());
        reg_add(&command, &["/ve", "/d", &legacy]).unwrap();
        reg_add(
            &application,
            &["/v", "FriendlyAppName", "/t", "REG_SZ", "/d", "neon.exe"],
        )
        .unwrap();
        assert_eq!(
            windows_registry_operation(&paths, &prefix, "register").unwrap(),
            RegistryState::Owned
        );
        let other = format!(r"{root}\Software\Classes\Applications\mpv.exe");
        reg_add(
            &other,
            &["/v", "FriendlyAppName", "/t", "REG_SZ", "/d", "Other mpv"],
        )
        .unwrap();
        let defaults = format!(
            r"{root}\Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts\.mkv\UserChoice"
        );
        reg_add(
            &defaults,
            &[
                "/v",
                "ProgId",
                "/t",
                "REG_SZ",
                "/d",
                r"Applications\mpv.exe",
            ],
        )
        .unwrap();
        let query = |key: &str, args: &[&str]| {
            system_command("reg.exe")
                .unwrap()
                .args(["query", key])
                .args(args)
                .output()
                .unwrap()
        };
        let before_default = query(&defaults, &["/v", "ProgId"]);
        let before_other = query(&other, &["/v", "FriendlyAppName"]);
        register_windows_application_values(&prefix, &icon, &open).unwrap();
        let progid = format!(r"{root}\Software\Classes\Neon.Media");
        let capabilities = format!(r"{root}\Software\Neon\Capabilities");
        let uninstall_command = format!(r#""{manager}" --dir "{install}" uninstall"#);
        for (key, name, value) in [
            (uninstall.clone(), "DisplayName", "Neon"),
            (uninstall.clone(), "DisplayVersion", "0.1.0-dev"),
            (uninstall.clone(), "Publisher", "Neon"),
            (uninstall.clone(), "DisplayIcon", icon.as_str()),
            (
                uninstall.clone(),
                "UninstallString",
                uninstall_command.as_str(),
            ),
            (
                format!(r"{root}\Software\Microsoft\Windows\CurrentVersion\App Paths\neon.exe"),
                "",
                manager.as_str(),
            ),
            (progid.clone(), "", "Neon Media File"),
            (format!(r"{progid}\Application"), "ApplicationName", "Neon"),
            (format!(r"{progid}\DefaultIcon"), "", icon.as_str()),
            (format!(r"{progid}\shell\open\command"), "", open.as_str()),
            (capabilities.clone(), "ApplicationName", "Neon"),
            (
                capabilities.clone(),
                "ApplicationDescription",
                "Neon self-tuning mpv media player",
            ),
            (
                format!(r"{root}\Software\RegisteredApplications"),
                "Neon",
                r"Software\Neon\Capabilities",
            ),
        ] {
            let mut args = if name.is_empty() {
                vec!["/ve"]
            } else {
                vec!["/v", name]
            };
            args.extend(["/t", "REG_SZ", "/d", value]);
            reg_add(&key, &args).unwrap();
        }
        for key in ["NoModify", "NoRepair"] {
            reg_add(&uninstall, &["/v", key, "/t", "REG_DWORD", "/d", "1"]).unwrap();
        }
        for ext in MEDIA_EXTS.split_whitespace() {
            reg_add(
                &format!(r"{root}\Software\Classes\{ext}\OpenWithProgids"),
                &["/v", "Neon.Media", "/t", "REG_NONE"],
            )
            .unwrap();
            reg_add(
                &format!(r"{capabilities}\FileAssociations"),
                &["/v", ext, "/t", "REG_SZ", "/d", "Neon.Media"],
            )
            .unwrap();
        }
        assert_eq!(
            windows_registry_operation(&paths, &prefix, "verify").unwrap(),
            RegistryState::Owned
        );
        reg_delete(&[&format!(r"{application}\DefaultIcon"), "/ve", "/f"]).unwrap();
        assert!(windows_registry_operation(&paths, &prefix, "verify").is_err());
        register_windows_application_values(&prefix, &icon, &open).unwrap();
        assert_eq!(
            windows_registry_operation(&paths, &prefix, "verify").unwrap(),
            RegistryState::Owned
        );
        let actual = query(&format!(r"{application}\DefaultIcon"), &["/ve"]);
        assert!(actual.status.success());
        assert!(String::from_utf8_lossy(&actual.stdout).contains(&icon));
        let actual_cmd = query(&command, &["/ve"]);
        assert!(actual_cmd.status.success());
        assert!(String::from_utf8_lossy(&actual_cmd.stdout).contains(&open));
        assert_eq!(
            windows_registry_operation(&paths, &prefix, "remove").unwrap(),
            RegistryState::Removed
        );
        assert!(!query(&application, &[]).status.success());
        assert_eq!(
            query(&defaults, &["/v", "ProgId"]).stdout,
            before_default.stdout
        );
        assert_eq!(
            query(&other, &["/v", "FriendlyAppName"]).stdout,
            before_other.stdout
        );
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn registry_ownership_requires_positive_location_and_no_foreign_values() {
        let prefix = format!(
            r"Software\NeonRegistrationTest-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let fixture = format!(r"HKCU\{prefix}");
        reg_add(&fixture, &[]).unwrap();
        struct Cleanup(String);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = reg_delete(&[&self.0, "/f"]);
            }
        }
        let _cleanup = Cleanup(fixture.clone());
        let paths = InstallPaths::resolve(Some(
            &std::env::temp_dir().join("neon-registry-owner-fixture"),
        ));
        assert_eq!(
            windows_registry_operation(&paths, &prefix, "register").unwrap(),
            RegistryState::Absent
        );
        let shared = format!(r"{fixture}\Software\RegisteredApplications");
        reg_add(
            &shared,
            &[
                "/v",
                "Neon",
                "/t",
                "REG_SZ",
                "/d",
                r"Software\Neon\Capabilities",
            ],
        )
        .unwrap();
        assert!(windows_registry_operation(&paths, &prefix, "register").is_err());
        let uninstall =
            format!(r"{fixture}\Software\Microsoft\Windows\CurrentVersion\Uninstall\Neon");
        reg_add(
            &uninstall,
            &[
                "/v",
                "InstallLocation",
                "/t",
                "REG_SZ",
                "/d",
                &strip_unc_prefix(&paths.root_dir),
            ],
        )
        .unwrap();
        assert_eq!(
            windows_registry_operation(&paths, &prefix, "register").unwrap(),
            RegistryState::Owned
        );
        let open_with = format!(r"{fixture}\Software\Classes\.mkv\OpenWithProgids");
        reg_add(&open_with, &["/v", "Neon.Media", "/t", "REG_NONE"]).unwrap();
        assert_eq!(
            windows_registry_operation(&paths, &prefix, "register").unwrap(),
            RegistryState::Owned
        );
        let write_marker = |ext: &str, fixture_type: &str| {
            const SET_FIXTURE: &str = r#"
$ErrorActionPreference='Stop'
$key=[Microsoft.Win32.Registry]::CurrentUser.CreateSubKey($env:NEON_TEST_KEY)
try {
    $name='Neon.Media'
    switch ($env:NEON_TEST_MARKER) {
        'none-empty' { $key.SetValue($name,[byte[]]@(),[Microsoft.Win32.RegistryValueKind]::None) }
        'string-empty' { $key.SetValue($name,'',[Microsoft.Win32.RegistryValueKind]::String) }
        'binary-empty' { $key.SetValue($name,[byte[]]@(),[Microsoft.Win32.RegistryValueKind]::Binary) }
        'none-data' { $key.SetValue($name,[byte[]]@(1,2),[Microsoft.Win32.RegistryValueKind]::None) }
        default { throw 'Unknown fixture' }
    }
} finally { $key.Dispose() }
"#;
            let out = system_command("WindowsPowerShell/v1.0/powershell.exe")
                .unwrap()
                .args(["-NoProfile", "-NonInteractive", "-Command", SET_FIXTURE])
                .env(
                    "NEON_TEST_KEY",
                    format!(r"{prefix}\Software\Classes\{ext}\OpenWithProgids"),
                )
                .env("NEON_TEST_MARKER", fixture_type)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
        };
        write_marker(".mp4", "none-empty");
        write_marker(".mov", "string-empty");
        assert_eq!(
            windows_registry_operation(&paths, &prefix, "register").unwrap(),
            RegistryState::Owned
        );
        reg_add(&uninstall, &["/v", "Foreign", "/t", "REG_SZ", "/d", "keep"]).unwrap();
        assert_eq!(
            windows_registry_operation(&paths, &prefix, "register").unwrap(),
            RegistryState::Owned
        );
        write_marker(".webm", "binary-empty");
        let error = windows_registry_operation(&paths, &prefix, "register").unwrap_err();
        assert!(error.contains("type=3 bytes=0"), "{error}");
        write_marker(".webm", "none-data");
        let error = windows_registry_operation(&paths, &prefix, "register").unwrap_err();
        assert!(error.contains("type=0 bytes=2"), "{error}");
        let foreign_marker = format!(r"{fixture}\Software\Classes\.webm\OpenWithProgids");
        let read_marker = |key: &str| {
            system_command("reg.exe")
                .unwrap()
                .args(["query", key, "/v", "Neon.Media"])
                .output()
                .unwrap()
        };
        let original_marker = read_marker(&foreign_marker);
        assert!(original_marker.status.success());
        assert_eq!(
            windows_registry_operation(&paths, &prefix, "remove").unwrap(),
            RegistryState::RemovedWithForeign
        );
        assert!(windows_registry_operation(&paths, &prefix, "register").is_err());
        let kept_marker = read_marker(&foreign_marker);
        assert!(kept_marker.status.success());
        assert_eq!(kept_marker.stdout, original_marker.stdout);
        for ext in [".mkv", ".mp4", ".mov"] {
            let key = format!(r"{fixture}\Software\Classes\{ext}\OpenWithProgids");
            assert!(
                !read_marker(&key).status.success(),
                "Owned empty marker was not removed: {ext}"
            );
        }
        let query = system_command("reg.exe")
            .unwrap()
            .args(["query", &uninstall, "/v", "Foreign"])
            .output()
            .unwrap();
        assert!(query.status.success());
        let missing = system_command("reg.exe")
            .unwrap()
            .args(["query", &uninstall, "/v", "InstallLocation"])
            .output()
            .unwrap();
        assert!(!missing.status.success());
        reg_delete(&[&uninstall, "/v", "Foreign", "/f"]).unwrap();
        reg_add(
            &uninstall,
            &[
                "/v",
                "InstallLocation",
                "/t",
                "REG_SZ",
                "/d",
                r"C:\other\Neon",
            ],
        )
        .unwrap();
        assert!(windows_registry_operation(&paths, &prefix, "register").is_err());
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
        assert!(!macos_launcher_belongs(&own, &paths));
        assert!(macos_launcher_belongs(
            &format_macos_launcher(&paths),
            &paths
        ));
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
