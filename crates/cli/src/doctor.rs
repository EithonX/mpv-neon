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

    // 1. mpv binary and version
    checks.push(check_mpv(&paths.mpv_bin));

    // 2. Native plugin presence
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
            status: CheckStatus::Warn,
            detail: format!("not found at {}", plugin_path.display()),
        }
    });

    // 3. External tools (portable root_dir first, then PATH)
    checks.push(check_tool(&paths.root_dir, "ffmpeg", &["-version"]));
    checks.push(check_tool(&paths.root_dir, "yt-dlp", &["--version"]));
    checks.push(check_tool(&paths.root_dir, "deno", &["--version"]));

    // 4. neon.toml
    let toml_path = paths.neon_toml_path();
    let cfg = match std::fs::read_to_string(&toml_path) {
        Ok(raw) => match NeonConfig::from_toml_str(&raw) {
            Ok(c) => {
                checks.push(CheckItem {
                    component: "neon.toml".to_string(),
                    status: CheckStatus::Ok,
                    detail: format!(
                        "valid (tier={}, preset={:?})",
                        c.effective_tier().as_str(),
                        c.input.preset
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
                status: CheckStatus::Warn,
                detail: format!("missing at {}", toml_path.display()),
            });
            None
        }
    };

    // 5. Shaders and fonts for active tier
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
                status: CheckStatus::Warn,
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
                status: CheckStatus::Warn,
                detail: format!("missing: {}", missing_fonts.join(", ")),
            }
        });
    }

    // 6. user.conf status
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

    // 7. Quick mpv syntax validation (loads mpv.conf without executing scripts)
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
            let status = if version_at_least_042(&first) {
                CheckStatus::Ok
            } else {
                CheckStatus::Warn
            };
            CheckItem {
                component: "mpv".to_string(),
                status,
                detail: first,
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
    if token.starts_with("0.") {
        let parts: Vec<&str> = token.split('.').collect();
        if let Some(minor) = parts.get(1).and_then(|s| s.parse::<u32>().ok()) {
            return minor >= 42;
        }
    }
    token.contains("git")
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
            status: CheckStatus::Warn,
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
