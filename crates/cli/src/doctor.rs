use std::path::Path;
use std::process::Command;

use neon_core::config::NeonConfig;
use neon_core::manifest::{AssetKind, Manifest};
use serde::Serialize;

use crate::hardware::HardwareProfile;
use crate::platform::InstallPaths;
use crate::provision::{EMBEDDED_MANIFEST, resolve_tool};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum CheckStatus {
    Ok,
    Warn,
    Fail,
}

impl CheckStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "OK",
            Self::Warn => "WARN",
            Self::Fail => "FAIL",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct CheckItem {
    pub component: String,
    pub status: CheckStatus,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct DoctorReport {
    pub hardware: HardwareProfile,
    pub checks: Vec<CheckItem>,
}

impl DoctorReport {
    pub fn has_failures(&self) -> bool {
        self.checks.iter().any(|c| c.status == CheckStatus::Fail)
    }

    pub fn format_table(&self) -> String {
        let mut out = String::new();
        out.push_str(&format!(
            "Hardware: {} ({}, avx2={}) | RAM: {} MiB | GPU: {}\n\n",
            self.hardware.os,
            self.hardware.arch,
            self.hardware.avx2,
            self.hardware.ram_mib,
            self.hardware.gpu_name
        ));
        out.push_str(&format!(
            "{:<18} {:<6} {}\n",
            "COMPONENT", "STATUS", "DETAIL"
        ));
        for c in &self.checks {
            out.push_str(&format!(
                "{:<18} {:<6} {}\n",
                c.component,
                c.status.as_str(),
                c.detail
            ));
        }
        out
    }

    pub fn format_markdown(&self) -> String {
        let mut out = String::new();
        out.push_str("### Neon Doctor Report\n\n");
        out.push_str(&format!(
            "- OS/Arch: `{} / {}` (AVX2: `{}`)\n- RAM: `{} MiB`\n- GPU: `{}`\n\n",
            self.hardware.os,
            self.hardware.arch,
            self.hardware.avx2,
            self.hardware.ram_mib,
            self.hardware.gpu_name
        ));
        out.push_str("| Component | Status | Detail |\n| :--- | :--- | :--- |\n");
        for c in &self.checks {
            out.push_str(&format!(
                "| {} | {} | {} |\n",
                c.component,
                c.status.as_str(),
                c.detail
            ));
        }
        out
    }
}

pub fn run_doctor(paths: &InstallPaths) -> DoctorReport {
    let hardware = HardwareProfile::detect();
    let mut checks = Vec::new();

    checks.push(check_neon_on_path(&paths.root_dir));
    checks.push(check_mpv(&paths.mpv_bin));

    let plugin_path = paths.plugin_dest();
    checks.push(if plugin_path.is_file() {
        CheckItem {
            component: "plugin".to_string(),
            status: CheckStatus::Ok,
            detail: format!("present ({})", plugin_path.display()),
        }
    } else {
        CheckItem {
            component: "plugin".to_string(),
            status: CheckStatus::Fail,
            detail: format!("not found at {}", plugin_path.display()),
        }
    });

    let ui_entry = paths
        .config_dir
        .join("scripts")
        .join("neon_ui")
        .join("main.lua");
    checks.push(if ui_entry.is_file() {
        CheckItem {
            component: "ui".to_string(),
            status: CheckStatus::Ok,
            detail: format!("present ({})", ui_entry.display()),
        }
    } else {
        CheckItem {
            component: "ui".to_string(),
            status: CheckStatus::Fail,
            detail: format!("not found at {}", ui_entry.display()),
        }
    });

    checks.push(check_tool(&paths.root_dir, "ffmpeg", &["-version"]));
    checks.push(check_tool(&paths.root_dir, "yt-dlp", &["--version"]));
    checks.push(check_tool(&paths.root_dir, "deno", &["--version"]));

    let toml_path = paths.neon_toml_path();
    let cfg = match std::fs::read_to_string(&toml_path) {
        Ok(raw) => match NeonConfig::from_toml_str(&raw) {
            Ok(c) => {
                checks.push(CheckItem {
                    component: "neon.toml".to_string(),
                    status: CheckStatus::Ok,
                    detail: format!(
                        "valid (tier={}, preset={:?}, channel={:?})",
                        c.effective_tier().as_str(),
                        c.input.preset,
                        c.updates.channel
                    ),
                });
                Some(c)
            }
            Err(e) => {
                checks.push(CheckItem {
                    component: "neon.toml".to_string(),
                    status: CheckStatus::Fail,
                    detail: format!("parse error: {e}"),
                });
                None
            }
        },
        Err(_) => {
            checks.push(CheckItem {
                component: "neon.toml".to_string(),
                status: CheckStatus::Fail,
                detail: format!("missing at {}", toml_path.display()),
            });
            None
        }
    };

    if let (Some(c), Ok(manifest)) = (&cfg, Manifest::from_json_str(EMBEDDED_MANIFEST)) {
        let req = manifest.assets_for_tier(c.effective_tier());
        let missing_shaders: Vec<&str> = req
            .iter()
            .filter(|a| a.kind == AssetKind::Shader)
            .filter(|a| !paths.config_dir.join(&a.dest).is_file())
            .map(|a| a.dest.as_str())
            .collect();
        checks.push(if missing_shaders.is_empty() {
            CheckItem {
                component: "shaders".to_string(),
                status: CheckStatus::Ok,
                detail: format!(
                    "all shaders present for tier '{}'",
                    c.effective_tier().as_str()
                ),
            }
        } else {
            CheckItem {
                component: "shaders".to_string(),
                status: CheckStatus::Fail,
                detail: format!("missing: {}", missing_shaders.join(", ")),
            }
        });

        let missing_fonts: Vec<&str> = req
            .iter()
            .filter(|a| a.kind == AssetKind::Font)
            .filter(|a| !paths.config_dir.join(&a.dest).is_file())
            .map(|a| a.dest.as_str())
            .collect();
        checks.push(if missing_fonts.is_empty() {
            CheckItem {
                component: "fonts".to_string(),
                status: CheckStatus::Ok,
                detail: "all bundled fonts present".to_string(),
            }
        } else {
            CheckItem {
                component: "fonts".to_string(),
                status: CheckStatus::Fail,
                detail: format!("missing: {}", missing_fonts.join(", ")),
            }
        });
    }

    let user_conf = paths.config_dir.join("user.conf");
    checks.push(CheckItem {
        component: "user.conf".to_string(),
        status: CheckStatus::Ok,
        detail: if user_conf.is_file() {
            "present (custom overrides active)".to_string()
        } else {
            "not created (using Neon defaults)".to_string()
        },
    });

    if paths.config_dir.join("mpv.conf").is_file() {
        checks.push(check_mpv_config_syntax(&paths.mpv_bin, &paths.config_dir));
    }

    DoctorReport { hardware, checks }
}

fn check_mpv(mpv_bin: &Path) -> CheckItem {
    match Command::new(mpv_bin).arg("--version").output() {
        Ok(out) if out.status.success() => {
            let first = String::from_utf8_lossy(&out.stdout)
                .lines()
                .next()
                .unwrap_or("mpv")
                .trim()
                .to_string();
            let (status, detail) = if version_at_least_042(&first) {
                (CheckStatus::Ok, first)
            } else {
                (CheckStatus::Warn, format!("{first} (recommended >= 0.42)"))
            };
            CheckItem {
                component: "mpv".to_string(),
                status,
                detail,
            }
        }
        _ => CheckItem {
            component: "mpv".to_string(),
            status: CheckStatus::Fail,
            detail: format!("not executable ({})", mpv_bin.display()),
        },
    }
}

fn version_at_least_042(line: &str) -> bool {
    let token = line
        .split_whitespace()
        .nth(1)
        .unwrap_or("")
        .trim_start_matches('v');
    let clean = token.split('-').next().unwrap_or(token);
    let mut parts = clean.split('.');
    if let (Some(maj), Some(min)) = (
        parts.next().and_then(|s| s.parse::<u32>().ok()),
        parts.next().and_then(|s| s.parse::<u32>().ok()),
    ) {
        return maj >= 1 || min >= 42;
    }
    token.contains("git")
}

fn check_neon_on_path(root_dir: &Path) -> CheckItem {
    let bin_name = if cfg!(windows) { "neon.exe" } else { "neon" };
    let found = std::env::var_os("PATH")
        .is_some_and(|raw| std::env::split_paths(&raw).any(|dir| dir.join(bin_name).is_file()));
    if found {
        CheckItem {
            component: "path".to_string(),
            status: CheckStatus::Ok,
            detail: format!("{bin_name} is reachable on PATH"),
        }
    } else {
        let hint = if cfg!(windows) {
            root_dir.display().to_string()
        } else {
            "~/.local/bin".to_string()
        };
        CheckItem {
            component: "path".to_string(),
            status: CheckStatus::Warn,
            detail: format!("{bin_name} not found on PATH (add {hint})"),
        }
    }
}

fn check_tool(root_dir: &Path, name: &str, args: &[&str]) -> CheckItem {
    let bin = resolve_tool(root_dir, name);
    match Command::new(&bin).args(args).output() {
        Ok(out) if out.status.success() => {
            let first = String::from_utf8_lossy(&out.stdout)
                .lines()
                .next()
                .unwrap_or("installed")
                .trim()
                .to_string();
            CheckItem {
                component: name.to_string(),
                status: CheckStatus::Ok,
                detail: first,
            }
        }
        _ => CheckItem {
            component: name.to_string(),
            status: CheckStatus::Warn,
            detail: "not found in install dir or PATH (optional)".to_string(),
        },
    }
}

fn check_mpv_config_syntax(mpv_bin: &Path, config_dir: &Path) -> CheckItem {
    let out = Command::new(mpv_bin)
        .args([
            &format!("--config-dir={}", config_dir.display()),
            "--load-scripts=no",
            "--frames=0",
            "--vo=null",
            "--ao=null",
            "--idle=no",
        ])
        .output();
    match out {
        Ok(res) if res.status.success() => CheckItem {
            component: "mpv-syntax".to_string(),
            status: CheckStatus::Ok,
            detail: "config accepted by mpv".to_string(),
        },
        Ok(res) => CheckItem {
            component: "mpv-syntax".to_string(),
            status: CheckStatus::Fail,
            detail: format!(
                "mpv exited {}: {}",
                res.status.code().unwrap_or(-1),
                String::from_utf8_lossy(&res.stderr)
                    .lines()
                    .next()
                    .unwrap_or("check options")
            ),
        },
        Err(e) => CheckItem {
            component: "mpv-syntax".to_string(),
            status: CheckStatus::Warn,
            detail: format!("skipped ({e})"),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_mpv_versions_with_suffixes_and_major_bumps() {
        assert!(version_at_least_042("mpv v0.42.0-dirty Copyright"));
        assert!(version_at_least_042("mpv 1.0.0 Copyright"));
        assert!(version_at_least_042("mpv git-2026-01-01 Copyright"));
        assert!(!version_at_least_042("mpv 0.40.0 Copyright"));
    }

    #[test]
    fn doctor_fails_on_broken_install_missing_core_files() {
        let dir = std::env::temp_dir().join(format!("neon-doctor-broken-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let paths = InstallPaths::resolve(Some(&dir));
        let report = run_doctor(&paths);
        assert!(report.has_failures());
        for comp in ["plugin", "ui", "neon.toml"] {
            let item = report
                .checks
                .iter()
                .find(|c| c.component == comp)
                .expect("component present");
            assert_eq!(item.status, CheckStatus::Fail, "expected {comp} to FAIL");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
