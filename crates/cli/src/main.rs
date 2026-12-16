mod atomic;
mod calibrate;
mod doctor;
mod hardware;
mod platform;
mod provision;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Parser, Subcommand, ValueEnum};
use neon_core::config::{
    HardwareTier, InputPreset, NeonConfig, TargetOs, TierSetting, UpdateChannel, compiler,
};
use neon_core::manifest::{AssetKind, Manifest};

use crate::hardware::HardwareProfile;
use crate::platform::InstallPaths;
use crate::provision::EMBEDDED_MANIFEST;

#[derive(Parser)]
#[command(name = "neon", version, about = "Neon mpv distribution manager")]
struct Cli {
    /// Override installation root directory.
    #[arg(long, global = true)]
    dir: Option<PathBuf>,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Clone, Copy, ValueEnum)]
enum CliChannel {
    Stable,
    Beta,
}

#[derive(Clone, Copy, ValueEnum)]
enum CliPreset {
    Default,
    Potplayer,
}

#[derive(Clone, Copy, ValueEnum)]
enum CliTier {
    Auto,
    Lite,
    Balanced,
    High,
}

#[derive(Subcommand)]
enum Commands {
    /// Install Neon config, plugin, UI, shaders, scripts, fonts, and Windows runtime binaries.
    Install {
        #[arg(long, value_enum)]
        tier: Option<CliTier>,
        #[arg(long, value_enum)]
        preset: Option<CliPreset>,
        /// Directory containing extracted release bundle (plugin + ui/neon_ui).
        #[arg(long)]
        bundle_dir: Option<PathBuf>,
        #[arg(long)]
        offline: bool,
        /// Skip downloading Windows runtime binaries (mpv, ffmpeg, yt-dlp, deno).
        #[arg(long)]
        skip_binaries: bool,
        /// Skip running automatic hardware calibration after install.
        #[arg(long)]
        skip_calibrate: bool,
    },
    /// Atomically update Neon binary, plugin, UI, assets, and recompile configs.
    Update {
        #[arg(long, value_enum)]
        channel: Option<CliChannel>,
        #[arg(long)]
        offline: bool,
    },
    /// Roll back to a previous snapshot.
    Rollback {
        /// Optional snapshot directory name.
        snapshot: Option<String>,
    },
    /// Benchmark GPU shader tiers and update calibrated_tier in neon.toml.
    Calibrate,
    /// Compile neon.toml into mpv.conf, input.conf, and script-opts/*.conf.
    Apply,
    /// Switch input preset (default or potplayer) and re-apply.
    Preset {
        #[arg(value_enum)]
        name: CliPreset,
    },
    /// Run system, mpv, plugin, shader, and font diagnostics.
    Doctor {
        #[arg(long)]
        markdown: bool,
        #[arg(long)]
        json: bool,
    },
    /// Register Windows file associations and helper shims.
    Register,
    /// Remove Neon-managed files while keeping user overrides optional.
    Uninstall {
        #[arg(long)]
        purge_user: bool,
    },
}

fn main() -> ExitCode {
    platform::cleanup_stale_old_binary();
    let cli = Cli::parse();
    let paths = InstallPaths::resolve(cli.dir.as_deref());

    let res = match cli.command {
        Commands::Install {
            tier,
            preset,
            bundle_dir,
            offline,
            skip_binaries,
            skip_calibrate,
        } => cmd_install(
            &paths,
            tier,
            preset,
            bundle_dir.as_deref(),
            offline,
            skip_binaries,
            skip_calibrate,
        ),
        Commands::Update { channel, offline } => cmd_update(&paths, channel, offline),
        Commands::Rollback { snapshot } => cmd_rollback(&paths, snapshot.as_deref()),
        Commands::Calibrate => cmd_calibrate(&paths),
        Commands::Apply => cmd_apply(&paths),
        Commands::Preset { name } => cmd_preset(&paths, name),
        Commands::Doctor { markdown, json } => return cmd_doctor(&paths, markdown, json),
        Commands::Register => platform::register_file_associations(&paths),
        Commands::Uninstall { purge_user } => cmd_uninstall(&paths, purge_user),
    };

    match res {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn load_or_create_config(paths: &InstallPaths) -> Result<NeonConfig, String> {
    let toml_path = paths.neon_toml_path();
    if toml_path.is_file() {
        let raw = std::fs::read_to_string(&toml_path)
            .map_err(|e| format!("read {}: {e}", toml_path.display()))?;
        NeonConfig::from_toml_str(&raw).map_err(|e| e.to_string())
    } else {
        let hw = HardwareProfile::detect();
        let mut cfg = NeonConfig::default();
        cfg.hardware.calibrated_tier = hw.heuristic_tier();
        save_config(paths, &cfg)?;
        Ok(cfg)
    }
}

fn save_config(paths: &InstallPaths, cfg: &NeonConfig) -> Result<(), String> {
    std::fs::create_dir_all(&paths.config_dir)
        .map_err(|e| format!("create {}: {e}", paths.config_dir.display()))?;
    let serialized = cfg.to_toml_string().map_err(|e| e.to_string())?;
    let toml_path = paths.neon_toml_path();
    std::fs::write(&toml_path, serialized)
        .map_err(|e| format!("write {}: {e}", toml_path.display()))
}

fn compile_into_dir(cfg: &NeonConfig, config_dir: &Path) -> Result<(), String> {
    let user_input_path = config_dir.join("user-input.conf");
    let user_input = std::fs::read_to_string(&user_input_path).ok();
    let compiled = compiler::compile_all(cfg, TargetOs::current(), user_input.as_deref());

    std::fs::create_dir_all(config_dir.join("script-opts"))
        .map_err(|e| format!("create script-opts: {e}"))?;
    std::fs::write(config_dir.join("mpv.conf"), compiled.mpv_conf)
        .map_err(|e| format!("write mpv.conf: {e}"))?;
    std::fs::write(config_dir.join("input.conf"), compiled.input_conf)
        .map_err(|e| format!("write input.conf: {e}"))?;

    for (name, body) in compiled.script_opts {
        std::fs::write(config_dir.join("script-opts").join(name), body)
            .map_err(|e| format!("write script-opts: {e}"))?;
    }
    Ok(())
}

fn stage_bundled_plugin_and_ui(
    paths: &InstallPaths,
    bundle_dir: Option<&Path>,
    staging: &Path,
) -> Result<(), String> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(dir) = bundle_dir {
        candidates.push(dir.to_path_buf());
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            candidates.push(parent.to_path_buf());
        }
    }
    candidates.push(paths.root_dir.clone());

    let scripts_dir = staging.join("scripts");
    std::fs::create_dir_all(&scripts_dir).map_err(|e| format!("create scripts dir: {e}"))?;

    for base in &candidates {
        let plugin_src = base.join(paths.plugin_filename);
        if plugin_src.is_file() {
            std::fs::copy(&plugin_src, scripts_dir.join(paths.plugin_filename))
                .map_err(|e| format!("copy plugin {}: {e}", plugin_src.display()))?;
            break;
        }
    }

    for base in &candidates {
        let ui_src = base.join("ui").join("neon_ui");
        let alt_ui_src = base.join("neon_ui");
        let chosen = if ui_src.is_dir() {
            Some(ui_src)
        } else if alt_ui_src.is_dir() {
            Some(alt_ui_src)
        } else {
            None
        };
        if let Some(src) = chosen {
            copy_dir_all(&src, &scripts_dir.join("neon_ui"))?;
            break;
        }
    }
    Ok(())
}

fn copy_dir_all(src: &Path, dst: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dst).map_err(|e| format!("mkdir {}: {e}", dst.display()))?;
    for entry in std::fs::read_dir(src)
        .map_err(|e| format!("readdir {}: {e}", src.display()))?
        .flatten()
    {
        let ty = entry
            .file_type()
            .map_err(|e| format!("stat {}: {e}", entry.path().display()))?;
        let target = dst.join(entry.file_name());
        if ty.is_dir() {
            copy_dir_all(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), &target)
                .map_err(|e| format!("copy {}: {e}", entry.path().display()))?;
        }
    }
    Ok(())
}

fn cmd_install(
    paths: &InstallPaths,
    tier: Option<CliTier>,
    preset: Option<CliPreset>,
    bundle_dir: Option<&Path>,
    offline: bool,
    skip_binaries: bool,
    skip_calibrate: bool,
) -> Result<(), String> {
    let hw = HardwareProfile::detect();
    let mut cfg = load_or_create_config(paths)?;
    if let Some(t) = tier {
        cfg.hardware.tier = match t {
            CliTier::Auto => TierSetting::Auto,
            CliTier::Lite => TierSetting::Lite,
            CliTier::Balanced => TierSetting::Balanced,
            CliTier::High => TierSetting::High,
        };
    }
    if let Some(p) = preset {
        cfg.input.preset = match p {
            CliPreset::Default => InputPreset::Default,
            CliPreset::Potplayer => InputPreset::Potplayer,
        };
    }
    save_config(paths, &cfg)?;

    let staging = paths.root_dir.join("staging");
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(&staging).map_err(|e| format!("create staging: {e}"))?;

    stage_bundled_plugin_and_ui(paths, bundle_dir, &staging)?;

    if !offline {
        let manifest = Manifest::from_json_str(EMBEDDED_MANIFEST).map_err(|e| e.to_string())?;
        if !skip_binaries {
            provision::provision_runtime_binaries(&manifest, &hw, paths, false)?;
        }
        let provision_tier = if cfg.hardware.tier == TierSetting::Auto && !skip_calibrate {
            HardwareTier::High
        } else {
            cfg.effective_tier()
        };
        let count = provision::provision_manifest_assets(&manifest, provision_tier, &staging)?;
        println!(
            "Provisioned {count} upstream assets for tier '{}'.",
            provision_tier.as_str()
        );
    }

    compile_into_dir(&cfg, &staging)?;
    if paths.config_dir.join("mpv.conf").exists() {
        let _ = atomic::create_snapshot(&paths.root_dir, &paths.config_dir)?;
    }
    atomic::apply_staged_config(&staging, &paths.config_dir)?;
    let _ = std::fs::remove_dir_all(&staging);

    if !offline && !skip_calibrate {
        if let Err(e) = cmd_calibrate(paths) {
            eprintln!("warn: calibration skipped ({e})");
        }
    }

    #[cfg(target_os = "windows")]
    if !offline {
        if let Err(e) = platform::register_file_associations(paths) {
            eprintln!("warn: file association registration skipped ({e})");
        }
    }

    println!("Neon installed to {}", paths.config_dir.display());
    Ok(())
}

fn cmd_update(
    paths: &InstallPaths,
    channel: Option<CliChannel>,
    offline: bool,
) -> Result<(), String> {
    let hw = HardwareProfile::detect();
    let mut cfg = load_or_create_config(paths)?;
    if let Some(ch) = channel {
        cfg.updates.channel = match ch {
            CliChannel::Stable => UpdateChannel::Stable,
            CliChannel::Beta => UpdateChannel::Beta,
        };
        save_config(paths, &cfg)?;
    }

    let snap = atomic::create_snapshot(&paths.root_dir, &paths.config_dir)?;
    println!("Snapshot saved: {}", snap.display());

    let staging = paths.root_dir.join("staging");
    let release_stage = paths.root_dir.join("release-staging");
    let _ = std::fs::remove_dir_all(&staging);
    let _ = std::fs::remove_dir_all(&release_stage);
    std::fs::create_dir_all(&staging).map_err(|e| format!("create staging: {e}"))?;

    let bin_name = if cfg!(target_os = "windows") {
        "neon.exe"
    } else {
        "neon"
    };

    if !offline {
        println!(
            "Checking Neon {:?} release from GitHub...",
            cfg.updates.channel
        );
        provision::fetch_and_stage_neon_release(cfg.updates.channel, &release_stage)?;
        stage_bundled_plugin_and_ui(paths, Some(&release_stage), &staging)?;

        let manifest_str = std::fs::read_to_string(release_stage.join("manifest.json"))
            .unwrap_or_else(|_| EMBEDDED_MANIFEST.to_string());
        if release_stage.join("manifest.json").is_file() {
            let _ = std::fs::copy(
                release_stage.join("manifest.json"),
                paths.root_dir.join("manifest.json"),
            );
        }
        let manifest = Manifest::from_json_str(&manifest_str).map_err(|e| e.to_string())?;
        provision::provision_runtime_binaries(&manifest, &hw, paths, true)?;
        let count =
            provision::provision_manifest_assets(&manifest, cfg.effective_tier(), &staging)?;
        println!(
            "Updated {count} managed assets ({:?} channel).",
            cfg.updates.channel
        );
    }

    compile_into_dir(&cfg, &staging)?;
    atomic::apply_staged_config(&staging, &paths.config_dir)?;

    let staged_bin = release_stage.join(bin_name);
    if staged_bin.is_file() {
        if let Ok(cur_exe) = std::env::current_exe() {
            atomic::replace_self_binary(&staged_bin, &cur_exe)?;
        }
    }
    let _ = std::fs::remove_dir_all(&staging);
    let _ = std::fs::remove_dir_all(&release_stage);

    println!("Neon update complete.");
    Ok(())
}

fn cmd_rollback(paths: &InstallPaths, snapshot: Option<&str>) -> Result<(), String> {
    let restored = atomic::rollback(&paths.root_dir, &paths.config_dir, snapshot)?;
    println!("Rolled back to snapshot: {}", restored.display());
    Ok(())
}

fn cmd_calibrate(paths: &InstallPaths) -> Result<(), String> {
    let hw = HardwareProfile::detect();
    let result = calibrate::run_calibration(paths, &hw);
    let mut cfg = load_or_create_config(paths)?;
    let prev_tier = cfg.hardware.calibrated_tier;
    cfg.hardware.calibrated_tier = result.chosen_tier;
    save_config(paths, &cfg)?;
    compile_into_dir(&cfg, &paths.config_dir)?;

    if result.used_live_benchmark {
        for (tier, ms) in &result.measurements {
            println!("  {:<10} {:.2} ms/frame", tier.as_str(), ms);
        }
        println!(
            "Calibrated tier: {} (live benchmark)",
            result.chosen_tier.as_str()
        );
    } else {
        println!(
            "Calibrated tier: {} (hardware heuristic fallback for {})",
            result.chosen_tier.as_str(),
            hw.gpu_name
        );
    }

    if result.chosen_tier != prev_tier {
        if let Ok(manifest) = Manifest::from_json_str(EMBEDDED_MANIFEST) {
            let missing: Vec<&str> = manifest
                .assets_for_tier(result.chosen_tier)
                .into_iter()
                .filter(|a| a.kind == AssetKind::Shader)
                .filter(|a| !paths.config_dir.join(&a.dest).is_file())
                .map(|a| a.dest.as_str())
                .collect();
            if !missing.is_empty() {
                println!(
                    "Note: tier '{}' requires shaders not yet downloaded ({}). Run `neon update` or `neon install` to fetch them.",
                    result.chosen_tier.as_str(),
                    missing.join(", ")
                );
            }
        }
    }
    Ok(())
}

fn cmd_apply(paths: &InstallPaths) -> Result<(), String> {
    let cfg = load_or_create_config(paths)?;
    compile_into_dir(&cfg, &paths.config_dir)?;
    println!("Applied neon.toml to {}", paths.config_dir.display());
    Ok(())
}

fn cmd_preset(paths: &InstallPaths, name: CliPreset) -> Result<(), String> {
    let mut cfg = load_or_create_config(paths)?;
    cfg.input.preset = match name {
        CliPreset::Default => InputPreset::Default,
        CliPreset::Potplayer => InputPreset::Potplayer,
    };
    save_config(paths, &cfg)?;
    compile_into_dir(&cfg, &paths.config_dir)?;
    println!(
        "Switched input preset to {:?} and applied.",
        cfg.input.preset
    );
    Ok(())
}

fn cmd_doctor(paths: &InstallPaths, markdown: bool, json: bool) -> ExitCode {
    let report = doctor::run_doctor(paths);
    if json {
        if let Ok(s) = serde_json::to_string_pretty(&report) {
            println!("{s}");
        }
    } else if markdown {
        println!("{}", report.format_markdown());
    } else {
        print!("{}", report.format_table());
    }
    if report.has_failures() {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

fn cmd_uninstall(paths: &InstallPaths, purge_user: bool) -> Result<(), String> {
    platform::unregister_file_associations(paths)?;
    for rel in [
        "mpv.conf",
        "input.conf",
        "script-opts",
        "scripts",
        "shaders",
        "fonts",
    ] {
        let p = paths.config_dir.join(rel);
        if p.is_dir() {
            let _ = std::fs::remove_dir_all(&p);
        } else if p.is_file() {
            let _ = std::fs::remove_file(&p);
        }
    }
    if purge_user {
        for rel in [
            "neon.toml",
            "user.conf",
            "user-input.conf",
            "neon-state.json",
        ] {
            let p = paths.config_dir.join(rel);
            if p.is_file() {
                let _ = std::fs::remove_file(&p);
            }
        }
    }
    println!("Neon uninstalled from {}", paths.config_dir.display());
    Ok(())
}
