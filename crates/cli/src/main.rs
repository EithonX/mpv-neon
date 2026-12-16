mod atomic;
mod calibrate;
mod doctor;
mod hardware;
mod platform;
mod provision;
mod ui;

use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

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

struct InstallOpts {
    tier: Option<CliTier>,
    preset: Option<CliPreset>,
    channel: Option<CliChannel>,
    bundle_dir: Option<PathBuf>,
    offline: bool,
    skip_binaries: bool,
    skip_calibrate: bool,
    no_header: bool,
}

#[derive(Subcommand)]
enum Commands {
    /// Install Neon config, plugin, UI, shaders, scripts, fonts, and Windows runtime binaries.
    Install {
        #[arg(long, value_enum)]
        tier: Option<CliTier>,
        #[arg(long, value_enum)]
        preset: Option<CliPreset>,
        #[arg(long, value_enum)]
        channel: Option<CliChannel>,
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
        #[arg(long, hide = true)]
        no_header: bool,
    },
    /// Update Neon binary, plugin, UI, assets, and recompile configs.
    Update {
        #[arg(long, value_enum)]
        channel: Option<CliChannel>,
        #[arg(long, conflicts_with = "offline")]
        force: bool,
        #[arg(long)]
        offline: bool,
        #[arg(long, hide = true)]
        no_header: bool,
    },
    /// Launch Neon in GUI mode with optional files or URLs.
    Open { paths: Vec<String> },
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
    /// Register the Windows Open with command and helper shims.
    Register,
    /// Remove Neon-managed files while keeping user overrides optional.
    Uninstall {
        #[arg(long)]
        purge_user: bool,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let explicit_dir = cli.dir.is_some();
    let paths = InstallPaths::resolve(cli.dir.as_deref());

    if let Commands::Doctor { markdown, json } = &cli.command {
        return cmd_doctor(&paths, *markdown, *json);
    }
    if let Commands::Open { paths: media_paths } = &cli.command {
        return match cmd_open(&paths, explicit_dir, media_paths) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::FAILURE
            }
        };
    }
    let _guard = match atomic::lock(&paths.root_dir) {
        Ok(file) => file,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::FAILURE;
        }
    };
    atomic::cleanup_removable_swaps(&paths.root_dir, &paths.config_dir);
    let res = match cli.command {
        Commands::Install {
            tier,
            preset,
            channel,
            bundle_dir,
            offline,
            skip_binaries,
            skip_calibrate,
            no_header,
        } => cmd_install(
            &paths,
            InstallOpts {
                tier,
                preset,
                channel,
                bundle_dir,
                offline,
                skip_binaries,
                skip_calibrate,
                no_header,
            },
        ),
        Commands::Update {
            channel,
            offline,
            force,
            no_header,
        } => cmd_update(&paths, channel, offline, force, no_header),
        Commands::Open { .. } => unreachable!(),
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

fn load_or_default_config(
    paths: &InstallPaths,
    hw: &HardwareProfile,
) -> Result<(NeonConfig, bool), String> {
    let toml_path = paths.neon_toml_path();
    if toml_path.is_file() {
        let raw = std::fs::read_to_string(&toml_path)
            .map_err(|e| format!("read {}: {e}", toml_path.display()))?;
        let cfg = NeonConfig::from_toml_str(&raw).map_err(|e| e.to_string())?;
        Ok((cfg, false))
    } else {
        let mut cfg = NeonConfig::default();
        cfg.hardware.calibrated_tier = hw.heuristic_tier();
        Ok((cfg, true))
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

fn ensure_user_conf(dir: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    match std::fs::File::create_new(dir.join("user.conf")) {
        Ok(_) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(e) => Err(format!("create user.conf: {e}")),
    }
}

fn compile_into_dir(cfg: &NeonConfig, config_dir: &Path) -> Result<(), String> {
    ensure_user_conf(config_dir)?;
    let user_input_path = config_dir.join("user-input.conf");
    let user_input = match std::fs::read_to_string(user_input_path) {
        Ok(text) => Some(text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(format!("read user-input.conf: {e}")),
    };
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
    if let Ok(exe) = std::env::current_exe()
        && let Some(parent) = exe.parent()
    {
        candidates.push(parent.to_path_buf());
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
    if !scripts_dir.join(paths.plugin_filename).is_file()
        || !scripts_dir.join("neon_ui/main.lua").is_file()
    {
        return Err("Provide a complete release with --bundle-dir".into());
    }
    Ok(())
}

fn copy_dir_all(src: &Path, dst: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dst).map_err(|e| format!("mkdir {}: {e}", dst.display()))?;
    for entry in std::fs::read_dir(src).map_err(|e| format!("readdir {}: {e}", src.display()))? {
        let entry = entry.map_err(|e| e.to_string())?;
        let ty = entry
            .file_type()
            .map_err(|e| format!("stat {}: {e}", entry.path().display()))?;
        let target = dst.join(entry.file_name());
        if ty.is_symlink() {
            return Err("UI bundle contains a symbolic link".into());
        }
        if ty.is_dir() {
            copy_dir_all(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), &target)
                .map_err(|e| format!("copy {}: {e}", entry.path().display()))?;
        }
    }
    Ok(())
}

fn cmd_open(
    paths: &InstallPaths,
    explicit_dir: bool,
    media_paths: &[String],
) -> Result<(), String> {
    let mut cmd = Command::new(&paths.mpv_bin);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .args([
            "--player-operation-mode=pseudo-gui",
            "--idle=yes",
            "--force-window=yes",
        ]);
    #[cfg(not(target_os = "windows"))]
    if explicit_dir {
        cmd.arg(format!("--config-dir={}", paths.config_dir.display()));
    }
    #[cfg(target_os = "windows")]
    let _ = explicit_dir;
    if !media_paths.is_empty() {
        cmd.arg("--");
        cmd.args(media_paths);
    }
    cmd.spawn()
        .map_err(|e| format!("Launch mpv ({}): {e}", paths.mpv_bin.display()))?;
    Ok(())
}

fn cmd_install(paths: &InstallPaths, opts: InstallOpts) -> Result<(), String> {
    if !opts.no_header {
        ui::header("Neon");
    }
    let hw = HardwareProfile::detect();
    let (mut cfg, created_new) = load_or_default_config(paths, &hw)?;
    if let Some(t) = opts.tier {
        cfg.hardware.tier = match t {
            CliTier::Auto => TierSetting::Auto,
            CliTier::Lite => TierSetting::Lite,
            CliTier::Balanced => TierSetting::Balanced,
            CliTier::High => TierSetting::High,
        };
    }
    if let Some(p) = opts.preset {
        cfg.input.preset = match p {
            CliPreset::Default => InputPreset::Default,
            CliPreset::Potplayer => InputPreset::Potplayer,
        };
    }
    if let Some(ch) = opts.channel {
        cfg.updates.channel = match ch {
            CliChannel::Stable => UpdateChannel::Stable,
            CliChannel::Beta => UpdateChannel::Beta,
        };
    }
    let staging = atomic::staging(&paths.root_dir)?;
    let _cleanup = Cleanup(staging.clone());
    let mut versions = provision::Versions::load(paths, false);
    if opts.offline && paths.config_dir.join("scripts").exists() {
        return Err("Use update --offline to preserve installed assets".into());
    }

    ui::section("Plugin and UI");
    stage_bundled_plugin_and_ui(paths, opts.bundle_dir.as_deref(), &staging)?;
    ui::ok(&format!("staged {} and neon_ui", paths.plugin_filename));
    if created_new || opts.tier.is_some() || opts.preset.is_some() || opts.channel.is_some() {
        stage_config(&cfg, &staging)?;
    }

    if !opts.offline {
        for dir in ["fonts", "shaders"] {
            std::fs::create_dir_all(staging.join(dir)).map_err(|e| e.to_string())?;
        }
        let manifest = Manifest::from_json_str(EMBEDDED_MANIFEST).map_err(|e| e.to_string())?;
        if !opts.skip_binaries {
            ui::section("Runtime binaries");
            provision::provision_runtime_binaries(
                &manifest,
                hw.avx2,
                paths,
                &staging,
                &mut versions,
            )?;
        }
        let provision_tier = if cfg.hardware.tier == TierSetting::Auto && !opts.skip_calibrate {
            HardwareTier::High
        } else {
            cfg.effective_tier()
        };
        ui::section(&format!("Upstream assets ({})", provision_tier.as_str()));
        let count = provision::provision_manifest_assets(
            &manifest,
            provision_tier,
            &staging,
            paths,
            &mut versions,
        )?;
        versions.record_install()?;
        versions.save(&staging)?;
        ui::ok(&format!("{count} assets ready"));
    }

    ui::section("Configuration");
    compile_stage(&cfg, paths, &staging)?;
    if paths.config_dir.join("mpv.conf").exists() {
        let _ = atomic::create_snapshot(&paths.root_dir, &paths.config_dir)?;
    }
    atomic::apply_staged_config(&staging, &paths.root_dir, &paths.config_dir)?;
    ui::ok(&format!("wrote configs to {}", paths.config_dir.display()));

    if !opts.offline && !opts.skip_calibrate {
        ui::section("GPU calibration");
        if let Err(e) = apply_calibration(paths, &hw) {
            ui::warn(&format!("calibration skipped ({e})"));
        }
    }

    if !opts.offline && (!cfg!(windows) || !opts.skip_binaries) {
        ui::section("Desktop integration");
        match platform::register_file_associations(paths) {
            Ok(()) => ui::ok("registered Neon desktop entry and file associations"),
            Err(e) => ui::warn(&format!("desktop registration skipped ({e})")),
        }
    }

    ui::outro("Ready. Open \"Neon\" from your app launcher or run `neon open`.");
    Ok(())
}

struct Cleanup(PathBuf);

impl Drop for Cleanup {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn stage_config(cfg: &NeonConfig, stage: &Path) -> Result<(), String> {
    let raw = cfg.to_toml_string().map_err(|e| e.to_string())?;
    std::fs::write(stage.join("neon.toml"), raw).map_err(|e| e.to_string())
}

fn compile_stage(cfg: &NeonConfig, paths: &InstallPaths, stage: &Path) -> Result<(), String> {
    ensure_user_conf(&paths.config_dir)?;
    let overrides = paths.config_dir.join("user-input.conf");
    if overrides.try_exists().map_err(|e| e.to_string())? {
        std::fs::copy(overrides, stage.join("user-input.conf")).map_err(|e| e.to_string())?;
    }
    compile_into_dir(cfg, stage)
}

fn cmd_update(
    paths: &InstallPaths,
    channel: Option<CliChannel>,
    offline: bool,
    force: bool,
    no_header: bool,
) -> Result<(), String> {
    if !no_header {
        ui::header("Neon Update");
    }
    let mut cfg = load_or_create_config(paths)?;
    if let Some(ch) = channel {
        cfg.updates.channel = match ch {
            CliChannel::Stable => UpdateChannel::Stable,
            CliChannel::Beta => UpdateChannel::Beta,
        };
    }
    let staging = atomic::staging(&paths.root_dir)?;
    let _cleanup = Cleanup(staging.clone());
    if !offline {
        for dir in ["fonts", "shaders"] {
            std::fs::create_dir(staging.join(dir)).map_err(|e| e.to_string())?;
        }
        let release = staging.join("bundle");
        let mut versions = provision::Versions::load(paths, force);
        let ch_label = match cfg.updates.channel {
            UpdateChannel::Stable => "stable",
            UpdateChannel::Beta => "beta",
        };
        ui::section(&format!("Downloading release ({ch_label})"));
        provision::fetch_and_stage_neon_release(
            cfg.updates.channel,
            &release,
            &paths.root_dir,
            &mut versions,
        )?;
        if !release.join(paths.plugin_filename).is_file()
            || !release.join("ui/neon_ui/main.lua").is_file()
        {
            return Err("Release lacks plugin or UI".into());
        }
        stage_bundled_plugin_and_ui(paths, Some(&release), &staging)?;
        let raw = std::fs::read_to_string(release.join("manifest.json"))
            .map_err(|e| format!("Missing release manifest: {e}"))?;
        let manifest = Manifest::from_json_str(&raw).map_err(|e| e.to_string())?;
        ui::section("Runtime binaries");
        provision::provision_runtime_binaries(
            &manifest,
            hardware::detect_avx2(),
            paths,
            &staging,
            &mut versions,
        )?;
        ui::section(&format!(
            "Upstream assets ({})",
            cfg.effective_tier().as_str()
        ));
        provision::provision_manifest_assets(
            &manifest,
            cfg.effective_tier(),
            &staging,
            paths,
            &mut versions,
        )?;
        versions.save(&staging)?;
        let bin = if cfg!(windows) { "neon.exe" } else { "neon" };
        std::fs::rename(release.join(bin), staging.join("manager")).map_err(|e| e.to_string())?;
    }
    ui::section("Applying update");
    compile_stage(&cfg, paths, &staging)?;
    if channel.is_some() {
        stage_config(&cfg, &staging)?;
    }
    let snap = atomic::create_snapshot(&paths.root_dir, &paths.config_dir)?;
    ui::ok(&format!("snapshot saved: {}", snap.display()));
    atomic::apply_staged_config(&staging, &paths.root_dir, &paths.config_dir)?;
    ui::outro("Update complete.");
    Ok(())
}

fn cmd_rollback(paths: &InstallPaths, snapshot: Option<&str>) -> Result<(), String> {
    let restored = atomic::rollback(&paths.root_dir, &paths.config_dir, snapshot)?;
    ui::ok(&format!("rolled back to {}", restored.display()));
    Ok(())
}

fn apply_calibration(paths: &InstallPaths, hw: &HardwareProfile) -> Result<(), String> {
    let result = calibrate::run_calibration(paths, hw);
    let mut cfg = load_or_create_config(paths)?;
    let prev_tier = cfg.hardware.calibrated_tier;
    cfg.hardware.calibrated_tier = result.chosen_tier;
    save_config(paths, &cfg)?;
    compile_into_dir(&cfg, &paths.config_dir)?;

    if result.used_live_benchmark {
        ui::ok(&format!(
            "selected: {} (live benchmark)",
            result.chosen_tier.as_str()
        ));
    } else {
        ui::info(&format!(
            "selected: {} (heuristic fallback for {})",
            result.chosen_tier.as_str(),
            hw.gpu_name
        ));
    }

    if result.chosen_tier != prev_tier
        && let Ok(manifest) = Manifest::from_json_str(EMBEDDED_MANIFEST)
    {
        let missing: Vec<&str> = manifest
            .assets_for_tier(result.chosen_tier)
            .into_iter()
            .filter(|a| a.kind == AssetKind::Shader)
            .filter(|a| !paths.config_dir.join(&a.dest).is_file())
            .map(|a| a.dest.as_str())
            .collect();
        if !missing.is_empty() {
            ui::warn(&format!(
                "tier '{}' needs shaders ({}) - run `neon update` or `neon install`",
                result.chosen_tier.as_str(),
                missing.join(", ")
            ));
        }
    }
    Ok(())
}

fn cmd_calibrate(paths: &InstallPaths) -> Result<(), String> {
    ui::header("Neon Calibrate");
    let hw = HardwareProfile::detect();
    ui::section("GPU calibration");
    apply_calibration(paths, &hw)?;
    ui::outro("Calibration applied.");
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
        "installed-versions.json",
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
            "neon-history.jsonl",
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
