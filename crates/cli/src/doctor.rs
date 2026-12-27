use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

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
    pub fn share(&self) -> serde_json::Value {
        let checks: Vec<_> = self
            .checks
            .iter()
            .map(|check| {
                let component = match check.component.as_str() {
                    "install-dir"
                    | "plugin"
                    | "manifest"
                    | "ui"
                    | "neon.toml"
                    | "shaders"
                    | "fonts"
                    | "scripts"
                    | "user.conf"
                    | "mpv.conf"
                    | "input.conf"
                    | "mpv-syntax"
                    | "mpv"
                    | "ffmpeg"
                    | "yt-dlp"
                    | "deno"
                    | "neon"
                    | "path"
                    | "battery-calibration"
                    | "calibration"
                    | "neon-path"
                    | "integrity"
                    | "runtime selection"
                    | "transaction"
                    | "generated configuration" => check.component.as_str(),
                    _ => "other",
                };
                serde_json::json!({"component":component,"status":check.status})
            })
            .collect();
        serde_json::json!({"schema":1,"version":crate::BUILD_TAG,"target":crate::provision::current_release_target().0,"avx2":self.hardware.avx2,"ram_gib":self.hardware.ram_mib.map(|m|m.div_ceil(1024)),"checks":checks})
    }

    pub fn has_failures(&self) -> bool {
        self.checks.iter().any(|c| c.status == CheckStatus::Fail)
    }

    pub fn format_table(&self) -> String {
        let mut out = String::new();
        out.push_str(&format!(
            "Hardware: {} ({}, avx2={}) | RAM: {} | GPU: {}\n\n",
            self.hardware.os,
            self.hardware.arch,
            self.hardware.avx2,
            ram_label(self.hardware.ram_mib),
            clean_text(&self.hardware.gpu_name)
        ));
        out.push_str(&format!(
            "{:<18} {:<6} {}\n",
            "COMPONENT", "STATUS", "DETAIL"
        ));
        for c in &self.checks {
            out.push_str(&format!(
                "{:<18} {:<6} {}\n",
                clean_text(&c.component),
                c.status.as_str(),
                clean_text(&c.detail)
            ));
        }
        out
    }

    pub fn format_markdown(&self) -> String {
        let mut out = String::new();
        out.push_str("### Neon Doctor Report\n\n");
        out.push_str(&format!(
            "- OS/Arch: `{} / {}` (AVX2: `{}`)\n- RAM: `{}`\n- GPU: `{}`\n\n",
            escape_markdown_code(&self.hardware.os),
            escape_markdown_code(&self.hardware.arch),
            self.hardware.avx2,
            ram_label(self.hardware.ram_mib),
            escape_markdown_code(&self.hardware.gpu_name)
        ));
        out.push_str("| Component | Status | Detail |\n| :--- | :--- | :--- |\n");
        for c in &self.checks {
            out.push_str(&format!(
                "| {} | {} | {} |\n",
                escape_markdown_cell(&c.component),
                c.status.as_str(),
                escape_markdown_cell(&c.detail)
            ));
        }
        out
    }
}

fn ram_label(ram_mib: Option<u64>) -> String {
    match ram_mib {
        Some(ram) => format!("{ram} MiB"),
        None => "unknown".to_string(),
    }
}

fn clean_text(raw: &str) -> String {
    raw.chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect()
}

fn escape_markdown_cell(raw: &str) -> String {
    clean_text(raw)
        .replace('\\', "\\\\")
        .replace('|', "\\|")
        .replace('`', "\\`")
        .replace(['\n', '\r'], " ")
}

fn escape_markdown_code(raw: &str) -> String {
    clean_text(raw).replace('`', "'")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FileState {
    Present,
    Empty,
    Missing,
}

fn file_state(path: &Path) -> FileState {
    match std::fs::metadata(path) {
        Ok(meta) if meta.is_file() && meta.len() > 0 => FileState::Present,
        Ok(meta) if meta.is_file() => FileState::Empty,
        _ => FileState::Missing,
    }
}

fn file_check(component: &str, path: &Path) -> CheckItem {
    match file_state(path) {
        FileState::Present => CheckItem {
            component: component.to_string(),
            status: CheckStatus::Ok,
            detail: format!("present ({})", path.display()),
        },
        FileState::Empty => CheckItem {
            component: component.to_string(),
            status: CheckStatus::Fail,
            detail: format!("empty file at {}", path.display()),
        },
        FileState::Missing => CheckItem {
            component: component.to_string(),
            status: CheckStatus::Fail,
            detail: format!("not found at {}", path.display()),
        },
    }
}

fn manifest_check(raw: &str) -> (Option<Manifest>, CheckItem) {
    match Manifest::from_json_str(raw) {
        Ok(manifest) => {
            let detail = format!("{} assets", manifest.assets.len());
            (
                Some(manifest),
                CheckItem {
                    component: "manifest".to_string(),
                    status: CheckStatus::Ok,
                    detail,
                },
            )
        }
        Err(e) => (
            None,
            CheckItem {
                component: "manifest".to_string(),
                status: CheckStatus::Fail,
                detail: format!("parse error: {e}"),
            },
        ),
    }
}

pub fn run_doctor(paths: &InstallPaths) -> DoctorReport {
    let hardware = HardwareProfile::detect();
    let mut checks = Vec::new();

    if let Err(error) = paths.validate_target_dir() {
        checks.push(CheckItem {
            component: "install-dir".to_string(),
            status: CheckStatus::Fail,
            detail: error,
        });
        return DoctorReport { hardware, checks };
    }
    if crate::atomic::has_transaction_journal(&paths.root_dir) {
        checks.push(CheckItem {
            component: "transaction".into(),
            status: CheckStatus::Fail,
            detail: "An interrupted or invalid transaction exists. Close playback and run neon update to recover; if recovery cannot proceed, neon recover journal can archive the invalid record without removing backups.".into(),
        });
    }
    if let Err(error) = crate::atomic::require_install_ownership(&paths.config_dir) {
        checks.push(CheckItem {
            component: "integrity".into(),
            status: CheckStatus::Fail,
            detail: error,
        });
    }
    checks.push(check_neon_on_path(&paths.root_dir));
    checks.push(check_mpv(&paths.mpv_bin));

    for (component, name, loader) in [
        (
            "calibration",
            "neon-calibration.json",
            neon_core::workload::Workload::load
                as fn(&Path) -> Option<neon_core::workload::Workload>,
        ),
        (
            "battery-calibration",
            "neon-battery.json",
            neon_core::workload::Workload::load_battery,
        ),
    ] {
        let record = paths.config_dir.join(name);
        if !record.exists() {
            continue;
        }
        let mut supplemental = Vec::new();
        let (status, detail) = if let Some(w) = loader(&paths.config_dir) {
            if !w.matches_device(
                Some(hardware.gpu_name.as_str()),
                hardware.gpu_driver.as_deref(),
            ) {
                (
                    CheckStatus::Warn,
                    "Calibration is stale for the current GPU or driver. Run neon calibrate."
                        .into(),
                )
            } else {
                supplemental.extend(w.additional.iter().map(|record| CheckItem {
                    component: component.into(),
                    status: CheckStatus::Ok,
                    detail: record.summary(),
                }));
                let mut detail = format!("{} · {}", w.summary(), w.api);
                if let Some(command) = w.chroma_followup() {
                    detail.push_str(&format!(" · lighter 720p: {command}"));
                }
                if let Some(issue) = w.matrix_issue {
                    detail.push_str(&format!(" · {issue}"));
                    (CheckStatus::Warn, detail)
                } else {
                    (CheckStatus::Ok, detail)
                }
            }
        } else if crate::settings::read(&record).is_ok_and(|text| {
            serde_json::from_str::<neon_core::config::HardwareTier>(&text).is_ok()
        }) {
            (
                CheckStatus::Ok,
                "Estimated tier. Run neon calibrate for measured limits.".into(),
            )
        } else {
            (
                CheckStatus::Warn,
                "Calibration no longer matches. Run neon calibrate.".into(),
            )
        };
        checks.push(CheckItem {
            component: component.into(),
            status,
            detail,
        });
        checks.extend(supplemental);
    }
    let plugin = paths.plugin_dest();
    checks.push(match file_state(&plugin) {
        FileState::Present if crate::native_binary_ok(&plugin) => CheckItem {
            component: "plugin".to_string(),
            status: CheckStatus::Ok,
            detail: format!("present ({})", plugin.display()),
        },
        FileState::Present => CheckItem {
            component: "plugin".to_string(),
            status: CheckStatus::Fail,
            detail: format!(
                "present but not a native binary for this platform ({})",
                plugin.display()
            ),
        },
        _ => file_check("plugin", &plugin),
    });
    let ui_dir = paths.config_dir.join("scripts").join("neon_ui");
    let missing_ui: Vec<&str> = [
        "main.lua",
        "pages.lua",
        "renderer.lua",
        "widgets.lua",
        "neon_i18n.lua",
    ]
    .into_iter()
    .filter(|name| file_state(&ui_dir.join(name)) != FileState::Present)
    .collect();
    checks.push(if missing_ui.is_empty() {
        CheckItem {
            component: "ui".to_string(),
            status: CheckStatus::Ok,
            detail: format!("present ({})", ui_dir.display()),
        }
    } else {
        CheckItem {
            component: "ui".to_string(),
            status: CheckStatus::Fail,
            detail: format!("missing or empty: {}", missing_ui.join(", ")),
        }
    });
    checks.push(file_check(
        "input.conf",
        &paths.config_dir.join("input.conf"),
    ));

    for (file, overrides) in [("mpv.conf", "user.conf"), ("input.conf", "user-input.conf")] {
        if crate::launch::drifted(&paths.config_dir.join(file)) {
            checks.push(CheckItem {
                component: file.to_owned(),
                status: CheckStatus::Warn,
                detail: format!("Edited or older output. Next rebuild saves a copy. Put permanent changes in {overrides}."),
            });
        }
    }
    for name in crate::launch::REQUIRED_SCRIPT_OPTS {
        let file = format!("script-opts/{name}");
        if crate::launch::drifted(&paths.config_dir.join(&file)) {
            checks.push(CheckItem {
                component: file,
                status: CheckStatus::Warn,
                detail: "Edited or older generated options. Next rebuild saves a copy.".into(),
            });
        }
    }
    checks.push(check_tool(&paths.root_dir, "ffmpeg", &["-version"]));
    checks.push(check_tool(&paths.root_dir, "yt-dlp", &["--version"]));
    checks.push(check_tool(&paths.root_dir, "deno", &["--version"]));

    let toml_path = paths.neon_toml_path();
    let cfg = match crate::settings::read(&toml_path) {
        Ok(raw) if raw.trim().is_empty() => {
            checks.push(CheckItem {
                component: "neon.toml".to_string(),
                status: CheckStatus::Fail,
                detail: format!("empty file at {}", toml_path.display()),
            });
            None
        }
        Ok(raw) => match NeonConfig::from_install(&raw, &paths.config_dir) {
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
        Err(e) => {
            checks.push(CheckItem {
                component: "neon.toml".to_string(),
                status: CheckStatus::Fail,
                detail: e,
            });
            None
        }
    };

    if let Some(cfg) = &cfg
        && !crate::launch::generated_matches(paths, cfg).unwrap_or(false)
    {
        checks.push(CheckItem {
            component: "generated configuration".into(),
            status: CheckStatus::Warn,
            detail: "Generated player/input/script options differ from current settings. Run neon apply after backing up any direct edits.".into(),
        });
    }
    let (manifest, manifest_check) = manifest_check(EMBEDDED_MANIFEST);
    checks.push(manifest_check);
    if let Some(manifest) = &manifest {
        let tier = cfg.as_ref().map_or(
            neon_core::config::HardwareTier::Lite,
            neon_core::config::NeonConfig::effective_tier,
        );
        let req = manifest.assets_for_tier(tier);
        let missing_shaders: Vec<String> = req
            .iter()
            .filter(|a| a.kind == AssetKind::Shader)
            .filter_map(|a| match file_state(&paths.config_dir.join(&a.dest)) {
                FileState::Present => None,
                FileState::Empty => Some(format!("{} (empty)", a.dest)),
                FileState::Missing => Some(a.dest.clone()),
            })
            .collect();
        if cfg.is_some() {
            checks.push(if missing_shaders.is_empty() {
                CheckItem {
                    component: "shaders".to_string(),
                    status: CheckStatus::Ok,
                    detail: format!("all shaders present for tier '{}'", tier.as_str()),
                }
            } else {
                CheckItem {
                    component: "shaders".to_string(),
                    status: CheckStatus::Fail,
                    detail: format!("missing: {}", missing_shaders.join(", ")),
                }
            });
        }

        let missing_fonts: Vec<String> = req
            .iter()
            .filter(|a| a.kind == AssetKind::Font)
            .filter_map(|a| match file_state(&paths.config_dir.join(&a.dest)) {
                FileState::Present => None,
                FileState::Empty => Some(format!("{} (empty)", a.dest)),
                FileState::Missing => Some(a.dest.clone()),
            })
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

    if let Some(manifest) = &manifest {
        let tier = cfg.as_ref().map_or(
            neon_core::config::HardwareTier::Lite,
            neon_core::config::NeonConfig::effective_tier,
        );
        let missing_scripts: Vec<String> = manifest
            .assets_for_tier(tier)
            .iter()
            .filter(|a| a.kind == AssetKind::Script)
            .filter_map(|a| match file_state(&paths.config_dir.join(&a.dest)) {
                FileState::Present => None,
                FileState::Empty => Some(format!("{} (empty)", a.dest)),
                FileState::Missing => Some(a.dest.clone()),
            })
            .collect();
        checks.push(if missing_scripts.is_empty() {
            CheckItem {
                component: "scripts".to_string(),
                status: CheckStatus::Ok,
                detail: "all bundled scripts present".to_string(),
            }
        } else {
            CheckItem {
                component: "scripts".to_string(),
                status: CheckStatus::Fail,
                detail: format!("missing: {}", missing_scripts.join(", ")),
            }
        });
    }

    if let Some(manifest) = &manifest {
        let tier = cfg.as_ref().map_or(
            neon_core::config::HardwareTier::Lite,
            neon_core::config::NeonConfig::effective_tier,
        );
        checks.push(integrity_check(paths, manifest, tier));
        if let Ok(Some(versions)) = crate::provision::Versions::read_receipt(paths) {
            if let Some(check) = manager_release_warning(crate::BUILD_TAG, versions.release_tag()) {
                checks.push(check);
            }
            checks.extend(
                crate::provision::runtime_alternates(&versions, paths, manifest, hardware.avx2)
                    .into_iter()
                    .map(|alternate| CheckItem {
                        component: "runtime selection".into(),
                        status: CheckStatus::Warn,
                        detail: format!(
                            "{} Run neon update to retry preferred runtime.",
                            alternate.detail()
                        ),
                    }),
            );
        }
    }

    let user_conf = paths.config_dir.join("user.conf");
    checks.push(if user_conf.exists() && !user_conf.is_file() {
        CheckItem {
            component: "user.conf".to_string(),
            status: CheckStatus::Fail,
            detail: format!("exists but is not a file at {}", user_conf.display()),
        }
    } else {
        CheckItem {
            component: "user.conf".to_string(),
            status: CheckStatus::Ok,
            detail: if user_conf.is_file() {
                "present (custom overrides active)".to_string()
            } else {
                "not created (using Neon defaults)".to_string()
            },
        }
    });

    let mpv_conf = paths.config_dir.join("mpv.conf");
    match file_state(&mpv_conf) {
        FileState::Present => {
            checks.push(check_mpv_config_syntax(&paths.mpv_bin, &paths.config_dir));
        }
        FileState::Empty => checks.push(CheckItem {
            component: "mpv.conf".to_string(),
            status: CheckStatus::Fail,
            detail: format!("empty file at {}", mpv_conf.display()),
        }),
        FileState::Missing => checks.push(CheckItem {
            component: "mpv.conf".to_string(),
            status: CheckStatus::Fail,
            detail: format!("missing at {}", mpv_conf.display()),
        }),
    }

    DoctorReport { hardware, checks }
}

fn manager_release_warning(running: &str, installed: Option<&str>) -> Option<CheckItem> {
    let installed = installed?;
    (running.starts_with('v') && running != installed).then(|| CheckItem {
        component: "manager-release".into(),
        status: CheckStatus::Warn,
        detail: format!(
            "Running manager {running} differs from installation receipt {installed}. Use the manager from the target installation; run neon repair if it is damaged."
        ),
    })
}

fn integrity_check(
    paths: &InstallPaths,
    manifest: &Manifest,
    tier: neon_core::config::HardwareTier,
) -> CheckItem {
    let item = |status, detail| CheckItem {
        component: "integrity".into(),
        status,
        detail,
    };
    let versions = match crate::provision::Versions::read_receipt(paths) {
        Ok(Some(versions)) => versions,
        Ok(None) => {
            return item(
                CheckStatus::Fail,
                "No installed versions receipt; run neon update to verify managed files".into(),
            );
        }
        Err(e) => {
            return item(
                CheckStatus::Fail,
                format!("{e}; run neon update --force to repair"),
            );
        }
    };
    let mut damaged = versions.mismatched(paths);
    damaged.extend(versions.pinned_mismatches(manifest, tier));
    damaged.sort();
    damaged.dedup();
    if !damaged.is_empty() {
        return item(
            CheckStatus::Fail,
            format!(
                "damaged or modified managed files: {} (run neon update --force to repair)",
                damaged.join(", ")
            ),
        );
    }
    let missing = versions.missing_coverage(paths, manifest, tier);
    if !missing.is_empty()
        && crate::provision::pending_generated_adapter_receipts(paths, manifest, tier, &versions)
    {
        return item(
            CheckStatus::Warn,
            "Generated script bytes verified; receipt completion pending. Open Neon once or run neon repair.".into(),
        );
    }
    if !missing.is_empty() {
        return item(
            CheckStatus::Fail,
            format!(
                "missing integrity records: {} (run neon update to verify)",
                missing.join(", ")
            ),
        );
    }
    item(
        CheckStatus::Ok,
        "recorded managed files match SHA-256".into(),
    )
}

fn check_mpv(mpv_bin: &Path) -> CheckItem {
    use crate::provision::MpvVersionStatus;
    match crate::provision::inspect_mpv(mpv_bin) {
        Ok((version, verdict)) => {
            let (status, detail) = match verdict {
                MpvVersionStatus::Supported => (CheckStatus::Ok, version),
                MpvVersionStatus::TooOld => (
                    CheckStatus::Fail,
                    format!("{version} (mpv >= 0.42 required)"),
                ),
                MpvVersionStatus::Unverified => (
                    CheckStatus::Fail,
                    format!("{version} (cannot verify mpv >= 0.42)"),
                ),
            };
            CheckItem {
                component: "mpv".to_string(),
                status,
                detail,
            }
        }
        Err(error) => CheckItem {
            component: "mpv".to_string(),
            status: CheckStatus::Fail,
            detail: error,
        },
    }
}

#[derive(Debug, PartialEq, Eq)]
enum PathVerdict {
    ThisInstall(PathBuf),
    Shadowed(PathBuf),
    Missing,
}

fn same_file(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(ca), Ok(cb)) => {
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
        _ => a == b,
    }
}

fn classify_path_neon(found: Option<PathBuf>, expected: &[PathBuf]) -> PathVerdict {
    match found {
        None => PathVerdict::Missing,
        Some(found) if expected.iter().any(|want| same_file(&found, want)) => {
            PathVerdict::ThisInstall(found)
        }
        Some(found) => PathVerdict::Shadowed(found),
    }
}

fn expected_neon_paths(root_dir: &Path) -> Vec<PathBuf> {
    let bin_name = if cfg!(windows) { "neon.exe" } else { "neon" };
    #[cfg(target_os = "windows")]
    {
        vec![root_dir.join(bin_name)]
    }
    #[cfg(not(target_os = "windows"))]
    {
        let mut expected = vec![root_dir.join(bin_name)];
        if let Some(status) = crate::atomic::path_manager_status(root_dir, true)
            && status.owned
            && status.present
        {
            expected.push(status.manager);
        }
        expected
    }
}

fn check_neon_on_path(root_dir: &Path) -> CheckItem {
    let bin_name = if cfg!(windows) { "neon.exe" } else { "neon" };
    let found = std::env::var_os("PATH").and_then(|raw| {
        std::env::split_paths(&raw)
            .filter(|dir| dir.is_absolute())
            .map(|dir| dir.join(bin_name))
            .find(|candidate| {
                #[cfg(unix)]
                {
                    crate::executable_file(candidate)
                }
                #[cfg(windows)]
                {
                    candidate.is_file()
                }
            })
    });
    let expected = expected_neon_paths(root_dir);
    match classify_path_neon(found, &expected) {
        PathVerdict::ThisInstall(found) => CheckItem {
            component: "path".to_string(),
            status: CheckStatus::Ok,
            detail: format!("PATH resolves to {}", found.display()),
        },
        PathVerdict::Shadowed(found) => CheckItem {
            component: "path".to_string(),
            status: CheckStatus::Warn,
            detail: format!(
                "PATH resolves to {}, not this install ({})",
                found.display(),
                expected[0].display()
            ),
        },
        PathVerdict::Missing => {
            let hint = if cfg!(windows) {
                root_dir.display().to_string()
            } else if crate::platform::is_registered_install(root_dir) {
                "~/.local/bin".to_string()
            } else {
                root_dir.display().to_string()
            };
            CheckItem {
                component: "path".to_string(),
                status: CheckStatus::Warn,
                detail: format!("{bin_name} not found on PATH (add {hint})"),
            }
        }
    }
}

fn check_tool(root_dir: &Path, name: &str, args: &[&str]) -> CheckItem {
    let bin = resolve_tool(root_dir, name);
    let mut cmd = Command::new(&bin);
    cmd.args(args);
    match crate::proc::run_output_timeout(&mut cmd, Duration::from_secs(10)) {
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
        Err(e) if e.kind() == std::io::ErrorKind::TimedOut => CheckItem {
            component: name.to_string(),
            status: CheckStatus::Warn,
            detail: "timed out after 10s".to_string(),
        },
        _ => CheckItem {
            component: name.to_string(),
            status: CheckStatus::Warn,
            detail: "not found in install dir or PATH (optional)".to_string(),
        },
    }
}

fn check_mpv_config_syntax(mpv_bin: &Path, config_dir: &Path) -> CheckItem {
    let mut cmd = Command::new(mpv_bin);
    cmd.args([
        format!("--config-dir={}", config_dir.display()),
        "--load-scripts=no".to_string(),
        "--frames=0".to_string(),
        "--vo=null".to_string(),
        "--ao=null".to_string(),
        "--idle=no".to_string(),
    ]);
    match crate::proc::run_output_timeout(&mut cmd, Duration::from_secs(15)) {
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
        Err(e) if e.kind() == std::io::ErrorKind::TimedOut => CheckItem {
            component: "mpv-syntax".to_string(),
            status: CheckStatus::Warn,
            detail: "timed out after 15s".to_string(),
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
        use crate::provision::{MpvVersionStatus, mpv_version_status};
        assert_eq!(
            mpv_version_status("mpv v0.42.0-dirty Copyright"),
            MpvVersionStatus::Supported
        );
        assert_eq!(
            mpv_version_status("mpv 1.0.0 Copyright"),
            MpvVersionStatus::Supported
        );
        assert_eq!(
            mpv_version_status("mpv git-2026-01-01 Copyright"),
            MpvVersionStatus::Unverified
        );
        assert_eq!(
            mpv_version_status("mpv 0.40.0 Copyright"),
            MpvVersionStatus::TooOld
        );
        assert_eq!(
            mpv_version_status("mpv 0.41.9 Copyright"),
            MpvVersionStatus::TooOld
        );
        assert_eq!(
            mpv_version_status("not-mpv 0.42.0"),
            MpvVersionStatus::Unverified
        );
        assert_eq!(
            mpv_version_status("mpv 0.42.bad"),
            MpvVersionStatus::Unverified
        );
    }

    #[test]
    fn markdown_escaping_and_path_identity_are_honest() {
        assert_eq!(escape_markdown_cell("a|b`c\nd\\e"), "a\\|b\\`c d\\\\e");
        assert_eq!(escape_markdown_code("GPU `x`\n"), "GPU 'x' ");
        let dir = std::env::temp_dir().join(format!("neon-doctor-path-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("this")).unwrap();
        std::fs::create_dir_all(dir.join("other")).unwrap();
        std::fs::write(dir.join("this/neon"), "x").unwrap();
        std::fs::write(dir.join("other/neon"), "x").unwrap();
        let expected = vec![dir.join("this/neon")];
        assert!(matches!(
            classify_path_neon(Some(dir.join("this/neon")), &expected),
            PathVerdict::ThisInstall(_)
        ));
        assert!(matches!(
            classify_path_neon(Some(dir.join("other/neon")), &expected),
            PathVerdict::Shadowed(_)
        ));
        assert_eq!(classify_path_neon(None, &expected), PathVerdict::Missing);
        let (manifest, check) = manifest_check("{broken");
        assert!(manifest.is_none());
        assert_eq!(check.status, CheckStatus::Fail);
        assert!(check.detail.contains("parse error"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn doctor_fails_on_broken_install_missing_core_files() {
        let dir = std::env::temp_dir().join(format!("neon-doctor-broken-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let paths = InstallPaths::resolve(Some(&dir));
        let report = run_doctor(&paths);
        assert!(report.has_failures());
        for comp in ["plugin", "ui", "neon.toml", "mpv.conf"] {
            let item = report
                .checks
                .iter()
                .find(|c| c.component == comp)
                .expect("component present");
            assert_eq!(item.status, CheckStatus::Fail, "expected {comp} to FAIL");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn x60_share_report_strips_canaries_and_keeps_allowlist_only() {
        let report = DoctorReport {
            hardware: HardwareProfile {
                os: "windows".into(),
                arch: "x86_64".into(),
                avx2: true,
                ram_mib: Some(7886),
                gpu_name: "CANARY_GPU_DEVICE_ID".into(),
                gpus: vec!["CANARY_GPU_DEVICE_ID".into()],
                gpu_vram_mib: None,
                display_gpu_known: true,
                gpu_driver: Some("CANARY_DRIVER".into()),
            },
            checks: vec![
                CheckItem {
                    component: "neon.toml".into(),
                    status: CheckStatus::Fail,
                    detail: "https://private.invalid/file?token=CANARY_SECRET".into(),
                },
                CheckItem {
                    component: "C:\\Users\\CANARY_PATH\\movie.mkv".into(),
                    status: CheckStatus::Warn,
                    detail: "CANARY_QUERY".into(),
                },
            ],
        };
        let encoded = report.share().to_string();
        for canary in [
            "CANARY_GPU_DEVICE_ID",
            "CANARY_DRIVER",
            "CANARY_SECRET",
            "CANARY_PATH",
            "CANARY_QUERY",
            "private.invalid",
            "movie.mkv",
        ] {
            assert!(!encoded.contains(canary), "{canary} leaked in {encoded}");
        }
        let parsed = report.share();
        assert_eq!(parsed["checks"][0]["component"], "neon.toml");
        assert_eq!(parsed["checks"][1]["component"], "other");
        assert_eq!(parsed["ram_gib"], 8);
    }

    #[test]
    fn doctor_fails_on_partial_ui_and_missing_scripts() {
        let dir = std::env::temp_dir().join(format!("neon-doctor-partial-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let paths = InstallPaths::resolve(Some(&dir));
        std::fs::create_dir_all(paths.config_dir.join("scripts/neon_ui")).unwrap();
        std::fs::write(paths.config_dir.join("scripts/neon_ui/main.lua"), "-- ui").unwrap();
        std::fs::write(
            paths.neon_toml_path(),
            NeonConfig::default().to_toml_string().unwrap(),
        )
        .unwrap();
        std::fs::create_dir_all(paths.config_dir.join("user.conf")).unwrap();
        let report = run_doctor(&paths);
        for comp in ["ui", "scripts", "input.conf", "user.conf"] {
            let item = report
                .checks
                .iter()
                .find(|c| c.component == comp)
                .expect("component present");
            assert_eq!(item.status, CheckStatus::Fail, "expected {comp} to FAIL");
        }
        let mut sensitive = report.clone();
        sensitive.hardware.gpu_name = "PRIVATE_HOST".into();
        sensitive.checks.push(CheckItem {
            component: "/Users/PRIVATE_HOST".into(),
            status: CheckStatus::Warn,
            detail: "https://server/?sig=PRIVATE_TOKEN".into(),
        });
        let packet = sensitive.share();
        assert_eq!(packet["schema"], 1);
        assert!(!packet.to_string().contains("PRIVATE"));
        assert!(
            packet["checks"]
                .as_array()
                .unwrap()
                .iter()
                .all(|row| row.get("detail").is_none())
        );
        let json = serde_json::to_string(&report).unwrap();
        assert!(serde_json::from_str::<serde_json::Value>(&json).is_ok());
        assert!(!report.format_markdown().contains('\u{1b}'));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn doctor_fails_on_zero_byte_assets() {
        let dir = std::env::temp_dir().join(format!("neon-doctor-zero-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let paths = InstallPaths::resolve(Some(&dir));
        std::fs::create_dir_all(paths.config_dir.join("scripts/neon_ui")).unwrap();
        std::fs::create_dir_all(paths.config_dir.join("shaders")).unwrap();
        std::fs::create_dir_all(paths.config_dir.join("fonts")).unwrap();
        std::fs::write(paths.plugin_dest(), "").unwrap();
        std::fs::write(paths.config_dir.join("scripts/neon_ui/main.lua"), "").unwrap();
        std::fs::write(paths.config_dir.join("mpv.conf"), "").unwrap();
        std::fs::write(
            paths.neon_toml_path(),
            NeonConfig::default().to_toml_string().unwrap(),
        )
        .unwrap();
        let report = run_doctor(&paths);
        for comp in ["plugin", "ui", "mpv.conf", "shaders", "fonts"] {
            let item = report
                .checks
                .iter()
                .find(|c| c.component == comp)
                .expect("component present");
            assert_eq!(item.status, CheckStatus::Fail, "expected {comp} to FAIL");
        }
        let manifest = report
            .checks
            .iter()
            .find(|c| c.component == "manifest")
            .expect("manifest present");
        assert_eq!(manifest.status, CheckStatus::Ok);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn release_identity_warning_distinguishes_running_manager_and_local_receipt() {
        let installed = Some("v0.1.0-beta.10");
        assert!(manager_release_warning("0.1.0-dev", installed).is_none());
        assert!(manager_release_warning("v0.1.0-beta.10", installed).is_none());
        assert!(manager_release_warning("v0.1.0-beta.11", None).is_none());
        let warning = manager_release_warning("v0.1.0-beta.11", installed).unwrap();
        assert_eq!(warning.status, CheckStatus::Warn);
        assert!(warning.detail.contains("v0.1.0-beta.11"));
        assert!(warning.detail.contains("v0.1.0-beta.10"));
    }

    #[test]
    fn j14_integrity_check_reports_exact_damaged_owned_file_without_deleting() {
        let dir = std::env::temp_dir().join(format!("neon-doctor-j14-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let paths = InstallPaths::resolve(Some(&dir));
        std::fs::create_dir_all(paths.config_dir.join("shaders")).unwrap();
        let shader = paths.config_dir.join("shaders/CfL.glsl");
        std::fs::write(&shader, "original").unwrap();
        let user_conf = paths.config_dir.join("user.conf");
        std::fs::write(&user_conf, "volume=75\n").unwrap();
        let shader_hash = crate::settings::content_sha256("original");
        let manager = paths.root_dir.join(crate::atomic::manager_filename());
        std::fs::write(&manager, b"manager").unwrap();
        let meta = serde_json::json!({
            "files": {
                "neon": ["rel", crate::provision::digest(&manager).unwrap()],
                "shaders/CfL.glsl": ["rel", shader_hash],
            }
        });
        std::fs::write(
            paths.config_dir.join("installed-versions.json"),
            meta.to_string(),
        )
        .unwrap();
        let manifest = Manifest::from_json_str(EMBEDDED_MANIFEST).unwrap();
        let tier = neon_core::config::HardwareTier::Lite;
        let incomplete = integrity_check(&paths, &manifest, tier);
        assert_eq!(incomplete.status, CheckStatus::Fail);
        assert!(incomplete.detail.contains("missing integrity records"));

        std::fs::write(&shader, "corrupted").unwrap();
        let fail = integrity_check(&paths, &manifest, tier);
        assert_eq!(fail.status, CheckStatus::Fail);
        assert!(fail.detail.contains("shaders/CfL.glsl"));
        assert_eq!(std::fs::read_to_string(&user_conf).unwrap(), "volume=75\n");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
