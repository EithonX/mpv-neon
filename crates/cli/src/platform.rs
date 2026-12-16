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
    let mut cmd = Command::new("reg.exe");
    cmd.args(["add", key]).args(value_args).arg("/f");
    let status = cmd
        .status()
        .map_err(|e| format!("Register Open with ({key}): {e}"))?;
    if !status.success() {
        return Err(format!("reg.exe failed for {key}"));
    }
    Ok(())
}

pub fn register_file_associations(paths: &InstallPaths) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        let exe = paths.mpv_bin.canonicalize().map_err(|e| e.to_string())?;
        let raw = exe.to_string_lossy();
        let path = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
        write_windows_shims(&paths.root_dir)?;
        let command = format!(r#""{path}" -- "%1""#);
        let icon = format!("{path},0");
        let prog_id = r"HKCU\Software\Classes\Neon.Media";
        let app_key = r"HKCU\Software\Classes\Neon.Media\Application";
        let icon_key = r"HKCU\Software\Classes\Neon.Media\DefaultIcon";
        let cmd_key = r"HKCU\Software\Classes\Neon.Media\shell\open\command";
        let app_args = ["/v", "ApplicationName", "/t", "REG_SZ", "/d", "Neon"];
        reg_add(prog_id, &["/ve", "/d", "Neon Media File"])?;
        reg_add(app_key, &app_args)?;
        reg_add(icon_key, &["/ve", "/d", &icon])?;
        reg_add(cmd_key, &["/ve", "/d", &command])?;
        for ext in WINDOWS_MEDIA_EXTS.split_whitespace() {
            let key = format!(r"HKCU\Software\Classes\{ext}\OpenWithProgids");
            reg_add(&key, &["/v", "Neon.Media", "/t", "REG_NONE"])?;
        }
        Ok(())
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = paths;
        println!(
            "File association registration is handled by your desktop environment on this OS."
        );
        Ok(())
    }
}

pub fn unregister_file_associations(paths: &InstallPaths) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        for key in [
            r"HKCU\Software\Classes\Neon.Media",
            r"HKCU\Software\Classes\Applications\neon-mpv.exe",
        ] {
            let _ = Command::new("reg.exe").args(["delete", key, "/f"]).status();
        }
        for ext in WINDOWS_MEDIA_EXTS.split_whitespace() {
            let key = format!(r"HKCU\Software\Classes\{ext}\OpenWithProgids");
            let _ = Command::new("reg.exe")
                .args(["delete", &key, "/v", "Neon.Media", "/f"])
                .status();
        }
        for file in ["neon-update.bat", "neon-uninstall.bat"] {
            let _ = std::fs::remove_file(paths.root_dir.join(file));
        }
        Ok(())
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = paths;
        Ok(())
    }
}

#[cfg(target_os = "windows")]
fn write_windows_shims(root_dir: &Path) -> Result<(), String> {
    let update_bat = "@echo off\r\n\"%~dp0neon.exe\" --dir \"%~dp0.\" update\r\npause\r\n";
    let uninstall_bat = "@echo off\r\n\"%~dp0neon.exe\" --dir \"%~dp0.\" uninstall\r\npause\r\n";
    std::fs::write(root_dir.join("neon-update.bat"), update_bat)
        .map_err(|e| format!("Failed to write update shim: {e}"))?;
    std::fs::write(root_dir.join("neon-uninstall.bat"), uninstall_bat)
        .map_err(|e| format!("Failed to write uninstall shim: {e}"))?;
    Ok(())
}
