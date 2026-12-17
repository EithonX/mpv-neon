use std::path::{Path, PathBuf};
#[cfg(target_os = "windows")]
use std::process::Command;

#[derive(Debug, Clone)]
pub struct InstallPaths {
    pub root_dir: PathBuf,
    pub config_dir: PathBuf,
    pub mpv_bin: PathBuf,
    pub plugin_filename: &'static str,
}

impl InstallPaths {
    pub fn resolve(explicit_dir: Option<&Path>) -> Self {
        let root_dir = explicit_dir
            .map(Path::to_path_buf)
            .unwrap_or_else(default_install_root);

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
        }
    }

    pub fn plugin_dest(&self) -> PathBuf {
        self.config_dir.join("scripts").join(self.plugin_filename)
    }

    pub fn neon_toml_path(&self) -> PathBuf {
        self.config_dir.join("neon.toml")
    }

    pub fn validate_target_dir(&self) -> Result<(), String> {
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

pub fn validate_install_root(root: &Path) -> Result<(), String> {
    if root.as_os_str().is_empty() {
        return Err("Refusing empty install directory".into());
    }
    let norm = canonicalize_or_normalize(root);
    if norm.parent().is_none() {
        return Err(format!(
            "Refusing filesystem root as install directory: {}",
            norm.display()
        ));
    }
    let mut protected: Vec<PathBuf> = Vec::new();
    for env_key in [
        "HOME",
        "USERPROFILE",
        "XDG_CONFIG_HOME",
        "LOCALAPPDATA",
        "APPDATA",
    ] {
        if let Some(val) = std::env::var_os(env_key)
            && !val.is_empty()
        {
            protected.push(PathBuf::from(val));
        }
    }
    #[cfg(unix)]
    {
        for sys in [
            "/etc",
            "/usr",
            "/bin",
            "/sbin",
            "/lib",
            "/lib64",
            "/var",
            "/opt",
            "/root",
            "/tmp",
            "/System",
            "/Library",
            "/Applications",
            "/Users",
            "/home",
        ] {
            protected.push(PathBuf::from(sys));
        }
    }
    #[cfg(target_os = "windows")]
    {
        for sys in [
            r"C:\Windows",
            r"C:\Program Files",
            r"C:\Program Files (x86)",
            r"C:\Users",
        ] {
            protected.push(PathBuf::from(sys));
        }
    }
    for bad in protected {
        if same_path(&norm, &bad) {
            return Err(format!(
                "Refusing protected directory as install root: {}",
                norm.display()
            ));
        }
    }
    Ok(())
}

fn default_install_root() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            return PathBuf::from(local).join("Neon");
        }
        PathBuf::from("C:\\Neon")
    }
    #[cfg(not(target_os = "windows"))]
    {
        if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME") {
            return PathBuf::from(xdg).join("mpv");
        }
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        home.join(".config").join("mpv")
    }
}

#[cfg(target_os = "windows")]
const WINDOWS_MEDIA_EXTS: &str =
    ".mkv .mp4 .webm .avi .mov .m4v .ts .m2ts .flv .wmv .mp3 .flac .opus .m4a .wav";

#[cfg(target_os = "windows")]
fn reg_add(key: &str, value_args: &[&str]) -> Result<(), String> {
    let out = Command::new("reg.exe")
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
fn reg_delete_quiet(args: &[&str]) {
    let _ = Command::new("reg.exe").args(["delete"]).args(args).output();
}

#[cfg(target_os = "windows")]
fn windows_shortcut_path() -> Option<PathBuf> {
    std::env::var_os("APPDATA").map(|appdata| {
        PathBuf::from(appdata)
            .join("Microsoft")
            .join("Windows")
            .join("Start Menu")
            .join("Programs")
            .join("Neon.lnk")
    })
}

#[cfg(target_os = "windows")]
fn create_windows_shortcut(mpv_path: &str, root_path: &str) -> Result<(), String> {
    let Some(lnk) = windows_shortcut_path() else {
        return Ok(());
    };
    if let Some(parent) = lnk.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let ps = concat!(
        "$s=(New-Object -ComObject WScript.Shell).CreateShortcut($env:NEON_LNK);",
        "$s.TargetPath=$env:NEON_TARGET;",
        "$s.Arguments='--player-operation-mode=pseudo-gui --idle=yes --force-window=yes';",
        "$s.WorkingDirectory=$env:NEON_WORKDIR;",
        "$s.IconLocation=\"$env:NEON_TARGET,0\";",
        "$s.Description='Neon Media Player';",
        "$s.Save()"
    );
    let out = Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-WindowStyle",
            "Hidden",
            "-Command",
            ps,
        ])
        .env("NEON_LNK", &lnk)
        .env("NEON_TARGET", mpv_path)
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

pub fn register_file_associations(paths: &InstallPaths) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        let exe = paths.mpv_bin.canonicalize().map_err(|e| e.to_string())?;
        let raw = exe.to_string_lossy();
        let path = raw.strip_prefix(r"\\?\").unwrap_or(&raw).to_string();
        let root_str = strip_unc_prefix(&paths.root_dir);
        let neon_exe = strip_unc_prefix(&paths.root_dir.join("neon.exe"));
        write_windows_shims(&paths.root_dir)?;

        let command = format!(r#""{path}" --player-operation-mode=pseudo-gui -- "%1""#);
        let icon = format!("{path},0");
        let prog_id = r"HKCU\Software\Classes\Neon.Media";
        let app_key = r"HKCU\Software\Classes\Neon.Media\Application";
        let icon_key = r"HKCU\Software\Classes\Neon.Media\DefaultIcon";
        let cmd_key = r"HKCU\Software\Classes\Neon.Media\shell\open\command";
        reg_add(prog_id, &["/ve", "/d", "Neon Media File"])?;
        reg_add(
            app_key,
            &["/v", "ApplicationName", "/t", "REG_SZ", "/d", "Neon"],
        )?;
        reg_add(icon_key, &["/ve", "/d", &icon])?;
        reg_add(cmd_key, &["/ve", "/d", &command])?;

        let cap_key = r"HKCU\Software\Neon\Capabilities";
        let cap_assoc_key = r"HKCU\Software\Neon\Capabilities\FileAssociations";
        reg_add(
            cap_key,
            &["/v", "ApplicationName", "/t", "REG_SZ", "/d", "Neon"],
        )?;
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
        )?;
        for ext in WINDOWS_MEDIA_EXTS.split_whitespace() {
            let key = format!(r"HKCU\Software\Classes\{ext}\OpenWithProgids");
            reg_add(&key, &["/v", "Neon.Media", "/t", "REG_NONE"])?;
            reg_add(
                cap_assoc_key,
                &["/v", ext, "/t", "REG_SZ", "/d", "Neon.Media"],
            )?;
        }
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
        )?;
        reg_add(
            r"HKCU\Software\Microsoft\Windows\CurrentVersion\App Paths\neon.exe",
            &["/ve", "/d", &neon_exe],
        )?;

        let uninstall_key = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\Neon";
        let uninstall_cmd = format!(r#""{neon_exe}" --dir "{root_str}" uninstall"#);
        reg_add(
            uninstall_key,
            &["/v", "DisplayName", "/t", "REG_SZ", "/d", "Neon"],
        )?;
        reg_add(
            uninstall_key,
            &[
                "/v",
                "DisplayVersion",
                "/t",
                "REG_SZ",
                "/d",
                env!("CARGO_PKG_VERSION"),
            ],
        )?;
        reg_add(
            uninstall_key,
            &["/v", "Publisher", "/t", "REG_SZ", "/d", "Neon"],
        )?;
        reg_add(
            uninstall_key,
            &["/v", "InstallLocation", "/t", "REG_SZ", "/d", &root_str],
        )?;
        reg_add(
            uninstall_key,
            &["/v", "DisplayIcon", "/t", "REG_SZ", "/d", &icon],
        )?;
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
        )?;
        reg_add(
            uninstall_key,
            &["/v", "NoModify", "/t", "REG_DWORD", "/d", "1"],
        )?;
        reg_add(
            uninstall_key,
            &["/v", "NoRepair", "/t", "REG_DWORD", "/d", "1"],
        )?;

        create_windows_shortcut(&path, &root_str)?;
        Ok(())
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let desktop_path = linux_desktop_path();
        if let Some(parent) = desktop_path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let body = format_linux_desktop_entry(paths);
        std::fs::write(&desktop_path, body).map_err(|e| e.to_string())?;
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        let app_dir = macos_app_bundle_path();
        let contents = app_dir.join("Contents");
        let macos_dir = contents.join("MacOS");
        std::fs::create_dir_all(&macos_dir).map_err(|e| e.to_string())?;
        let version = env!("CARGO_PKG_VERSION");
        let plist = format!(
            concat!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n",
                "<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" ",
                "\"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n",
                "<plist version=\"1.0\">\n",
                "<dict>\n",
                "  <key>CFBundleName</key><string>Neon</string>\n",
                "  <key>CFBundleIdentifier</key><string>io.github.eithonx.neon</string>\n",
                "  <key>CFBundleExecutable</key><string>Neon</string>\n",
                "  <key>CFBundleVersion</key><string>{version}</string>\n",
                "  <key>CFBundlePackageType</key><string>APPL</string>\n",
                "</dict>\n",
                "</plist>\n"
            ),
            version = version
        );
        std::fs::write(contents.join("Info.plist"), plist).map_err(|e| e.to_string())?;
        let launcher = macos_dir.join("Neon");
        let config_arg = if same_path(&paths.config_dir, &default_install_root()) {
            String::new()
        } else {
            let escaped = paths.config_dir.to_string_lossy().replace('\'', "'\\''");
            format!(" '--config-dir={escaped}'")
        };
        let script = format!(
            concat!(
                "#!/bin/sh\n",
                "MPV_BIN=\"$(command -v mpv 2>/dev/null || true)\"\n",
                "if [ -z \"$MPV_BIN\" ] && [ -x /opt/homebrew/bin/mpv ]; then MPV_BIN=/opt/homebrew/bin/mpv; fi\n",
                "if [ -z \"$MPV_BIN\" ] && [ -x /usr/local/bin/mpv ]; then MPV_BIN=/usr/local/bin/mpv; fi\n",
                "if [ -z \"$MPV_BIN\" ]; then echo 'mpv not found' >&2; exit 1; fi\n",
                "exec \"$MPV_BIN\" --player-operation-mode=pseudo-gui --idle=yes --force-window=yes{config_arg} \"$@\"\n"
            ),
            config_arg = config_arg
        );
        std::fs::write(&launcher, script).map_err(|e| e.to_string())?;
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&launcher, std::fs::Permissions::from_mode(0o755))
            .map_err(|e| e.to_string())?;
        Ok(())
    }
}

pub fn unregister_file_associations(paths: &InstallPaths) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        if let Some(lnk) = windows_shortcut_path() {
            let _ = std::fs::remove_file(lnk);
        }
        for key in [
            r"HKCU\Software\Neon",
            r"HKCU\Software\Microsoft\Windows\CurrentVersion\App Paths\neon.exe",
            r"HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\Neon",
            r"HKCU\Software\Classes\Neon.Media",
            r"HKCU\Software\Classes\Applications\neon-mpv.exe",
        ] {
            reg_delete_quiet(&[key, "/f"]);
        }
        reg_delete_quiet(&[r"HKCU\Software\RegisteredApplications", "/v", "Neon", "/f"]);
        for ext in WINDOWS_MEDIA_EXTS.split_whitespace() {
            let key = format!(r"HKCU\Software\Classes\{ext}\OpenWithProgids");
            reg_delete_quiet(&[&key, "/v", "Neon.Media", "/f"]);
        }
        let _ = paths;
        Ok(())
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = paths;
        let _ = std::fs::remove_file(linux_desktop_path());
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        let _ = paths;
        let app = macos_app_bundle_path();
        if app.exists() {
            let _ = std::fs::remove_dir_all(app);
        }
        Ok(())
    }
}

pub fn remove_from_user_path(root_dir: &Path) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        let root_str = strip_unc_prefix(root_dir);
        let ps = concat!(
            "$norm=[System.IO.Path]::GetFullPath($env:NEON_ROOT).TrimEnd('\\');",
            "$userPath=[Environment]::GetEnvironmentVariable('Path','User');",
            "if([string]::IsNullOrWhiteSpace($userPath)){exit 0}",
            "$entries=@($userPath -split ';' | Where-Object { -not [string]::IsNullOrWhiteSpace($_) });",
            "$kept=@($entries | Where-Object { $_.Trim().TrimEnd('\\') -ine $norm });",
            "if($kept.Count -ne $entries.Count){",
            "  [Environment]::SetEnvironmentVariable('Path',($kept -join ';'),'User');",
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
        let out = Command::new("powershell.exe")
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
        Ok(())
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = root_dir;
        Ok(())
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
fn linux_desktop_path() -> PathBuf {
    let data = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            std::env::var_os("HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("."))
                .join(".local")
                .join("share")
        });
    data.join("applications").join("neon.desktop")
}

#[cfg(target_os = "macos")]
fn macos_app_bundle_path() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
        .join("Applications")
        .join("Neon.app")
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
    let out = Command::new("reg.exe")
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
        if target == normalize_win_path(&default_install_root()) {
            return true;
        }
        registered_install_location().is_some_and(|loc| normalize_win_path(&loc) == target)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let default_root = default_install_root();
        root_dir == default_root
            || matches!(
                (root_dir.canonicalize(), default_root.canonicalize()),
                (Ok(a), Ok(b)) if a == b
            )
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
fn escape_desktop_exec_arg(arg: &str) -> String {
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
    out
}

#[cfg(all(unix, not(target_os = "macos")))]
fn format_linux_desktop_entry(paths: &InstallPaths) -> String {
    let config_flag = if same_path(&paths.config_dir, &default_install_root()) {
        String::new()
    } else {
        let arg = format!("--config-dir={}", paths.config_dir.display());
        format!(" {}", escape_desktop_exec_arg(&arg))
    };
    format!(
        concat!(
            "[Desktop Entry]\n",
            "Name=Neon\n",
            "GenericName=Media Player\n",
            "Comment=Self-tuning mpv media player\n",
            "Exec=mpv --player-operation-mode=pseudo-gui --idle=yes --force-window=yes{config_flag} %U\n",
            "Icon=mpv\n",
            "Terminal=false\n",
            "Type=Application\n",
            "Categories=AudioVideo;Video;Player;\n",
            "MimeType=video/x-matroska;video/mp4;video/webm;video/x-msvideo;video/quicktime;audio/mpeg;audio/flac;audio/ogg;audio/wav;\n"
        ),
        config_flag = config_flag
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_protected_install_roots() {
        assert!(validate_install_root(Path::new("")).is_err());
        #[cfg(unix)]
        {
            assert!(validate_install_root(Path::new("/")).is_err());
            assert!(validate_install_root(Path::new("/etc")).is_err());
            assert!(validate_install_root(Path::new("/tmp")).is_err());
            if let Some(home) = std::env::var_os("HOME") {
                assert!(validate_install_root(Path::new(&home)).is_err());
            }
        }
        let ok_dir = std::env::temp_dir().join("neon-safe-install-dir");
        assert!(validate_install_root(&ok_dir).is_ok());
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    #[test]
    fn linux_desktop_entry_honors_custom_dir() {
        let custom = std::env::temp_dir().join("neon custom%dir");
        let paths = InstallPaths::resolve(Some(&custom));
        let entry = format_linux_desktop_entry(&paths);
        assert!(entry.contains("--config-dir="));
        assert!(entry.contains("neon custom%%dir"));

        let default_paths = InstallPaths::resolve(None);
        let default_entry = format_linux_desktop_entry(&default_paths);
        assert!(!default_entry.contains("--config-dir="));
    }
}
