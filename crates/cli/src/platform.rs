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

pub fn register_file_associations(paths: &InstallPaths) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        let exe = paths.mpv_bin.canonicalize().map_err(|e| e.to_string())?;
        let raw = exe.to_string_lossy();
        let path = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
        write_windows_shims(&paths.root_dir)?;
        let command = format!(r#""{path}" -- "%1""#);
        let status = Command::new("reg.exe")
            .args([
                "add",
                r"HKCU\Software\Classes\Applications\neon-mpv.exe\shell\open\command",
                "/ve",
                "/d",
                &command,
                "/f",
            ])
            .status()
            .map_err(|e| format!("Register Open with: {e}"))?;
        if !status.success() {
            return Err("Could not register Neon for Open with".into());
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
        let key = r"HKCU\Software\Classes\Applications\neon-mpv.exe";
        let _ = Command::new("reg.exe").args(["delete", key, "/f"]).status();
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
