mod atomic;
mod calibrate;
mod doctor;
mod hardware;
mod platform;
mod provision;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Parser, Subcommand, ValueEnum};
use neon_core::config::{InputPreset, NeonConfig, TargetOs, TierSetting, UpdateChannel, compiler};
use neon_core::manifest::Manifest;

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
    /// Install Neon config, shaders, scripts, and fonts.
    Install {
        #[arg(long, value_enum)]
        tier: Option<CliTier>,
        #[arg(long, value_enum)]
        preset: Option<CliPreset>,
        #[arg(long)]
        offline: bool,
    },
    /// Atomically update Neon assets and recompile configs.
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
            offline,
        } => cmd_install(&paths, tier, preset, offline),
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

fn cmd_install(
    paths: &InstallPaths,
    tier: Option<CliTier>,
    preset: Option<CliPreset>,
    offline: bool,
) -> Result<(), String> {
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

    if !offline {
        let manifest = Manifest::from_json_str(EMBEDDED_MANIFEST).map_err(|e| e.to_string())?;
        let count =
            provision::provision_manifest_assets(&manifest, cfg.effective_tier(), &staging)?;
        println!(
            "Provisioned {count} upstream assets for tier '{}'.",
            cfg.effective_tier().as_str()
        );
    }

    compile_into_dir(&cfg, &staging)?;
    if paths.config_dir.join("mpv.conf").exists() {
        let _ = atomic::create_snapshot(&paths.root_dir, &paths.config_dir)?;
    }
    atomic::apply_staged_config(&staging, &paths.config_dir)?;
    let _ = std::fs::remove_dir_all(&staging);

    println!("Neon installed to {}", paths.config_dir.display());
    Ok(())
}

fn cmd_update(
    paths: &InstallPaths,
    channel: Option<CliChannel>,
    offline: bool,
) -> Result<(), String> {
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
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(&staging).map_err(|e| format!("create staging: {e}"))?;

    if !offline {
        let manifest = Manifest::from_json_str(EMBEDDED_MANIFEST).map_err(|e| e.to_string())?;
        let count =
            provision::provision_manifest_assets(&manifest, cfg.effective_tier(), &staging)?;
        println!(
            "Updated {count} managed assets ({:?} channel).",
            cfg.updates.channel
        );
    }

    compile_into_dir(&cfg, &staging)?;
    atomic::apply_staged_config(&staging, &paths.config_dir)?;
    let bin_name = if cfg!(target_os = "windows") {
        "neon.exe"
    } else {
        "neon"
    };
    let staged_bin = staging.join(bin_name);
    if staged_bin.is_file() {
        if let Ok(cur_exe) = std::env::current_exe() {
            atomic::replace_self_binary(&staged_bin, &cur_exe)?;
        }
    }
    let _ = std::fs::remove_dir_all(&staging);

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
