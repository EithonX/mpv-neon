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
    if let Err(e) = paths.validate_target_dir() {
        eprintln!("error: {e}");
        return ExitCode::FAILURE;
    }
    let mut guard = match atomic::lock(&paths.root_dir) {
        Ok(file) => Some(file),
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::FAILURE;
        }
    };
    if let Err(e) = atomic::recover_interrupted_transaction(&paths.root_dir) {
        eprintln!("error: {e}");
        return ExitCode::FAILURE;
    }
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
        } => cmd_update(&paths, explicit_dir, channel, offline, force, no_header),
        Commands::Open { .. } => unreachable!(),
        Commands::Rollback { snapshot } => cmd_rollback(&paths, snapshot.as_deref()),
        Commands::Calibrate => cmd_calibrate(&paths),
        Commands::Apply => cmd_apply(&paths),
        Commands::Preset { name } => cmd_preset(&paths, name),
        Commands::Doctor { markdown, json } => return cmd_doctor(&paths, markdown, json),
        Commands::Register => cmd_register(&paths),
        Commands::Uninstall { purge_user } => {
            let touch_host = !explicit_dir || platform::is_registered_install(&paths.root_dir);
            cmd_uninstall(&paths, purge_user, guard.take(), touch_host)
        }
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
    let serialized = cfg.to_toml_string().map_err(|e| e.to_string())?;
    let toml_path = paths.neon_toml_path();
    atomic::write_atomic(&toml_path, serialized.as_bytes())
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
    atomic::write_atomic(&config_dir.join("mpv.conf"), compiled.mpv_conf.as_bytes())
        .map_err(|e| format!("write mpv.conf: {e}"))?;
    atomic::write_atomic(
        &config_dir.join("input.conf"),
        compiled.input_conf.as_bytes(),
    )
    .map_err(|e| format!("write input.conf: {e}"))?;

    for (name, body) in compiled.script_opts {
        atomic::write_atomic(&config_dir.join("script-opts").join(name), body.as_bytes())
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

fn format_runtime_summary(summary: &provision::ProvisionSummary) -> String {
    if summary.downloaded_count > 0 {
        format!(
            "{} binaries ({} in {:.1}s)",
            summary.count,
            provision::format_size(summary.total_bytes),
            summary.elapsed_secs
        )
    } else if cfg!(windows) {
        format!("{} binaries (up to date)", summary.count)
    } else {
        "system mpv ready".to_string()
    }
}

fn format_assets_summary(tier: HardwareTier, summary: &provision::ProvisionSummary) -> String {
    if summary.downloaded_count > 0 {
        format!(
            "{} assets ({}, {} in {:.1}s)",
            summary.count,
            tier.as_str(),
            provision::format_size(summary.total_bytes),
            summary.elapsed_secs
        )
    } else {
        format!("{} assets ({}, up to date)", summary.count, tier.as_str())
    }
}

fn suppress_header(flag: bool) -> bool {
    flag || std::env::var_os("NEON_NO_HEADER").is_some()
}

fn cmd_install(paths: &InstallPaths, opts: InstallOpts) -> Result<(), String> {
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
    let ch_label = match cfg.updates.channel {
        UpdateChannel::Stable => "stable",
        UpdateChannel::Beta => "beta",
    };
    if !suppress_header(opts.no_header) {
        ui::header(&format!("Neon ({ch_label})"));
        ui::subtitle(&format!(
            "{} · {}",
            provision::current_release_target().0,
            paths.root_dir.display()
        ));
    }

    let staging = atomic::staging(&paths.root_dir)?;
    let _cleanup = Cleanup(staging.clone());
    let mut versions = provision::Versions::load(paths, false);
    if opts.offline && paths.config_dir.join("scripts").exists() {
        return Err("Use update --offline to preserve installed assets".into());
    }

    ui::status_live("Plugin", "staging plugin and UI...");
    stage_bundled_plugin_and_ui(paths, opts.bundle_dir.as_deref(), &staging)?;
    ui::phase_done("Plugin", &format!("{} + neon_ui", paths.plugin_filename));
    if created_new || opts.tier.is_some() || opts.preset.is_some() || opts.channel.is_some() {
        stage_config(&cfg, &staging)?;
    }

    let explicit_fixed_tier = opts.tier.is_some_and(|t| !matches!(t, CliTier::Auto));

    if !opts.offline {
        for dir in ["fonts", "shaders"] {
            std::fs::create_dir_all(staging.join(dir)).map_err(|e| e.to_string())?;
        }
        let manifest = Manifest::from_json_str(EMBEDDED_MANIFEST).map_err(|e| e.to_string())?;
        if !opts.skip_binaries {
            let rt = provision::provision_runtime_binaries(
                &manifest,
                hw.avx2,
                paths,
                &staging,
                &mut versions,
            )?;
            if rt.count > 0 {
                ui::phase_done("Runtime", &format_runtime_summary(&rt));
            }
        }
        let provision_tier = if cfg.hardware.tier == TierSetting::Auto
            && !opts.skip_calibrate
            && !explicit_fixed_tier
        {
            HardwareTier::High
        } else {
            cfg.effective_tier()
        };
        let assets = provision::provision_manifest_assets(
            &manifest,
            provision_tier,
            &staging,
            paths,
            &mut versions,
        )?;
        versions.record_install()?;
        versions.save(&staging)?;
        ui::phase_done("Assets", &format_assets_summary(provision_tier, &assets));
    }

    ui::status_live("Config", "compiling configuration...");
    compile_stage(&cfg, paths, &staging)?;
    if paths.config_dir.join("mpv.conf").exists() {
        let _ = atomic::create_snapshot(&paths.root_dir, &paths.config_dir)?;
    }
    atomic::apply_staged_config(&staging, &paths.root_dir, &paths.config_dir)?;
    ui::phase_done("Config", &format!("wrote {}", paths.config_dir.display()));

    if !opts.offline
        && !opts.skip_calibrate
        && !explicit_fixed_tier
        && let Err(e) = apply_calibration(paths, &hw)
    {
        ui::phase_warn("Calibration", &format!("skipped ({e})"));
    }

    if !opts.offline && (!cfg!(windows) || !opts.skip_binaries) {
        ui::status_live("Desktop", "registering file associations...");
        match platform::register_file_associations(paths) {
            Ok(()) => ui::phase_done("Desktop", "registered app entry and file associations"),
            Err(e) => ui::phase_warn("Desktop", &format!("skipped ({e})")),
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
    explicit_dir: bool,
    channel: Option<CliChannel>,
    offline: bool,
    force: bool,
    no_header: bool,
) -> Result<(), String> {
    let mut cfg = load_or_create_config(paths)?;
    if let Some(ch) = channel {
        cfg.updates.channel = match ch {
            CliChannel::Stable => UpdateChannel::Stable,
            CliChannel::Beta => UpdateChannel::Beta,
        };
    }
    let ch_label = match cfg.updates.channel {
        UpdateChannel::Stable => "stable",
        UpdateChannel::Beta => "beta",
    };
    if !suppress_header(no_header) {
        ui::header(&format!("Neon Update ({ch_label})"));
        ui::subtitle(&format!(
            "{} · {}",
            provision::current_release_target().0,
            paths.root_dir.display()
        ));
    }
    let staging = atomic::staging(&paths.root_dir)?;
    let _cleanup = Cleanup(staging.clone());
    if !offline {
        for dir in ["fonts", "shaders"] {
            std::fs::create_dir(staging.join(dir)).map_err(|e| e.to_string())?;
        }
        let release = staging.join("bundle");
        let mut versions = provision::Versions::load(paths, force);
        let rel = provision::fetch_and_stage_neon_release(
            cfg.updates.channel,
            &release,
            &paths.root_dir,
            &mut versions,
        )?;
        let rel_summary = if rel.downloaded_count > 0 {
            format!(
                "{ch_label} ({} in {:.1}s)",
                provision::format_size(rel.total_bytes),
                rel.elapsed_secs
            )
        } else {
            format!("{ch_label} (up to date)")
        };
        ui::phase_done("Release", &rel_summary);
        if !release.join(paths.plugin_filename).is_file()
            || !release.join("ui/neon_ui/main.lua").is_file()
        {
            return Err("Release lacks plugin or UI".into());
        }
        stage_bundled_plugin_and_ui(paths, Some(&release), &staging)?;
        let raw = std::fs::read_to_string(release.join("manifest.json"))
            .map_err(|e| format!("Missing release manifest: {e}"))?;
        let manifest = Manifest::from_json_str(&raw).map_err(|e| e.to_string())?;
        let rt = provision::provision_runtime_binaries(
            &manifest,
            hardware::detect_avx2(),
            paths,
            &staging,
            &mut versions,
        )?;
        if rt.count > 0 {
            ui::phase_done("Runtime", &format_runtime_summary(&rt));
        }
        let tier = cfg.effective_tier();
        let assets =
            provision::provision_manifest_assets(&manifest, tier, &staging, paths, &mut versions)?;
        ui::phase_done("Assets", &format_assets_summary(tier, &assets));
        versions.save(&staging)?;
        let bin = if cfg!(windows) { "neon.exe" } else { "neon" };
        std::fs::rename(release.join(bin), staging.join("manager")).map_err(|e| e.to_string())?;
    }
    ui::status_live("Config", "compiling and snapshotting...");
    compile_stage(&cfg, paths, &staging)?;
    if channel.is_some() {
        stage_config(&cfg, &staging)?;
    }
    let snap = atomic::create_snapshot(&paths.root_dir, &paths.config_dir)?;
    atomic::apply_staged_config(&staging, &paths.root_dir, &paths.config_dir)?;
    let snap_name = snap
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| snap.display().to_string());
    ui::phase_done("Config", &format!("applied (snapshot {snap_name})"));

    if !offline && (!explicit_dir || platform::is_registered_install(&paths.root_dir)) {
        ui::status_live("Desktop", "refreshing file associations...");
        match platform::register_file_associations(paths) {
            Ok(()) => ui::phase_done("Desktop", "refreshed desktop integration"),
            Err(e) => ui::phase_warn("Desktop", &format!("skipped ({e})")),
        }
    }

    ui::outro("Update complete.");
    Ok(())
}

fn cmd_rollback(paths: &InstallPaths, snapshot: Option<&str>) -> Result<(), String> {
    ui::header("Neon Rollback");
    let restored = atomic::rollback(&paths.root_dir, &paths.config_dir, snapshot)?;
    ui::phase_done("Snapshot", &format!("restored {}", restored.display()));
    ui::outro("Rollback complete.");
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
        ui::phase_done(
            "Calibration",
            &format!(
                "{} ({})",
                result.chosen_tier.as_str(),
                result.summary_detail
            ),
        );
    } else {
        ui::phase_info(
            "Calibration",
            &format!(
                "{} ({})",
                result.chosen_tier.as_str(),
                result.summary_detail
            ),
        );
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
            ui::phase_warn(
                "Shaders",
                &format!(
                    "tier '{}' needs {} - run `neon update`",
                    result.chosen_tier.as_str(),
                    missing.join(", ")
                ),
            );
        }
    }
    Ok(())
}

fn cmd_calibrate(paths: &InstallPaths) -> Result<(), String> {
    ui::header("Neon Calibrate");
    let hw = HardwareProfile::detect();
    apply_calibration(paths, &hw)?;
    ui::outro("Calibration applied.");
    Ok(())
}

fn cmd_apply(paths: &InstallPaths) -> Result<(), String> {
    ui::header("Neon Apply");
    let cfg = load_or_create_config(paths)?;
    compile_into_dir(&cfg, &paths.config_dir)?;
    ui::phase_done(
        "Config",
        &format!("applied neon.toml to {}", paths.config_dir.display()),
    );
    ui::outro("Configuration updated.");
    Ok(())
}

fn cmd_preset(paths: &InstallPaths, name: CliPreset) -> Result<(), String> {
    ui::header("Neon Preset");
    let mut cfg = load_or_create_config(paths)?;
    cfg.input.preset = match name {
        CliPreset::Default => InputPreset::Default,
        CliPreset::Potplayer => InputPreset::Potplayer,
    };
    save_config(paths, &cfg)?;
    compile_into_dir(&cfg, &paths.config_dir)?;
    let label = match cfg.input.preset {
        InputPreset::Default => "default",
        InputPreset::Potplayer => "potplayer",
    };
    ui::phase_done("Preset", &format!("switched input bindings to {label}"));
    ui::outro("Preset applied.");
    Ok(())
}

fn cmd_register(paths: &InstallPaths) -> Result<(), String> {
    ui::header("Neon Register");
    platform::register_file_associations(paths)?;
    ui::phase_done("Desktop", "registered app entry and file associations");
    ui::outro("Registration complete.");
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

fn remove_path(path: &Path, failures: &mut Vec<String>) {
    let meta = match std::fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
        Err(e) => {
            failures.push(format!("{}: {e}", path.display()));
            return;
        }
    };
    let res = if meta.is_dir() {
        std::fs::remove_dir_all(path)
    } else {
        std::fs::remove_file(path)
    };
    if let Err(e) = res
        && e.kind() != std::io::ErrorKind::NotFound
    {
        failures.push(format!("{}: {e}", path.display()));
    }
}

fn remove_prefixed_entries(dir: &Path, prefixes: &[&str], failures: &mut Vec<String>) {
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
        Err(e) => {
            failures.push(format!("read {}: {e}", dir.display()));
            return;
        }
    };
    for entry in entries.flatten() {
        let p = entry.path();
        let matched = p
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|name| prefixes.iter().any(|pre| name.starts_with(pre)));
        if matched {
            remove_path(&p, failures);
        }
    }
}

#[cfg(target_os = "windows")]
fn schedule_windows_self_cleanup(root_dir: &Path) -> Result<bool, String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const DETACHED_PROCESS: u32 = 0x0000_0008;

    let Ok(exe) = std::env::current_exe() else {
        return Ok(false);
    };
    let exe_clean = platform::strip_unc_prefix(&exe);
    let root_clean = platform::strip_unc_prefix(root_dir);
    if !Path::new(&exe_clean).starts_with(Path::new(&root_clean)) {
        let _ = std::fs::remove_dir(root_dir);
        return Ok(false);
    }
    let cmd_line =
        format!(r#"/C ping 127.0.0.1 -n 3 >NUL & del /F /Q "{exe_clean}" & rmdir "{root_clean}""#);
    Command::new("cmd.exe")
        .current_dir(std::env::temp_dir())
        .raw_arg(&cmd_line)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW | DETACHED_PROCESS)
        .spawn()
        .map_err(|e| format!("schedule self-cleanup: {e}"))?;
    Ok(true)
}

fn remove_dir_if_empty(dir: &Path) {
    if dir.is_dir()
        && !dir.is_symlink()
        && std::fs::read_dir(dir).is_ok_and(|mut it| it.next().is_none())
    {
        let _ = std::fs::remove_dir(dir);
    }
}

fn run_uninstall(
    paths: &InstallPaths,
    purge_user: bool,
    guard: Option<std::fs::File>,
    touch_host_integration: bool,
) -> Result<(), String> {
    paths.validate_target_dir()?;
    if !atomic::has_install_marker(&paths.root_dir, &paths.config_dir) {
        return Err(format!(
            "No Neon installation found at {}",
            paths.root_dir.display()
        ));
    }
    ui::header("Neon Uninstall");
    atomic::verify_unlocked_for_uninstall(&paths.root_dir, &paths.config_dir)?;

    if touch_host_integration {
        platform::unregister_file_associations(paths)?;
        platform::remove_from_user_path(&paths.root_dir)?;
        #[cfg(target_os = "windows")]
        ui::phase_done(
            "Desktop",
            "removed registry entries, shortcut, and User PATH",
        );
        #[cfg(not(target_os = "windows"))]
        ui::phase_done("Desktop", "removed desktop entry");
    }

    let mut failures = Vec::new();
    if let Some(receipt) = atomic::load_ownership(&paths.config_dir) {
        for rel in &receipt.config_files {
            let p = Path::new(rel);
            if !p.is_absolute()
                && p.components()
                    .all(|c| matches!(c, std::path::Component::Normal(_)))
            {
                remove_path(&paths.config_dir.join(p), &mut failures);
            }
        }
        for rel in &receipt.runtime_files {
            let p = Path::new(rel);
            if !p.is_absolute()
                && p.components()
                    .all(|c| matches!(c, std::path::Component::Normal(_)))
            {
                remove_path(&paths.root_dir.join(p), &mut failures);
            }
        }
        remove_path(&atomic::ownership_path(&paths.config_dir), &mut failures);
    } else {
        for rel in [
            "mpv.conf",
            "input.conf",
            "installed-versions.json",
            "scripts/neon_ui",
            "script-opts/modernz.conf",
            "script-opts/thumbfast.conf",
            "script-opts/pause_indicator_lite.conf",
            "script-opts/console.conf",
        ] {
            remove_path(&paths.config_dir.join(rel), &mut failures);
        }
        remove_path(&paths.plugin_dest(), &mut failures);
    }

    for rel in ["cache/neon_cache", "cache/shaders"] {
        remove_path(&paths.config_dir.join(rel), &mut failures);
    }
    for sub in ["script-opts", "scripts", "shaders", "fonts", "cache"] {
        let dir = paths.config_dir.join(sub);
        atomic::prune_empty_dirs(&dir, &dir);
        remove_dir_if_empty(&dir);
    }
    remove_path(&paths.root_dir.join(".neon-tx.json"), &mut failures);
    remove_path(&paths.root_dir.join("snapshots"), &mut failures);
    remove_path(&paths.root_dir.join(".neon-release"), &mut failures);
    remove_prefixed_entries(
        &paths.root_dir,
        &[".neon-stage-", ".neon-swap-"],
        &mut failures,
    );
    if paths.config_dir != paths.root_dir {
        remove_prefixed_entries(
            &paths.config_dir,
            &[".neon-stage-", ".neon-swap-"],
            &mut failures,
        );
    }
    #[cfg(target_os = "windows")]
    for rel in [
        "mpv.exe",
        "ffmpeg.exe",
        "yt-dlp.exe",
        "deno.exe",
        "neon-update.bat",
        "neon-uninstall.bat",
    ] {
        remove_path(&paths.root_dir.join(rel), &mut failures);
    }

    if purge_user {
        for rel in [
            "neon.toml",
            "user.conf",
            "user-input.conf",
            "neon-state.json",
            "neon-history.jsonl",
            "watch-history",
            "watch_later",
        ] {
            remove_path(&paths.config_dir.join(rel), &mut failures);
        }
        if let Ok(entries) = std::fs::read_dir(&paths.config_dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                let is_neon_tmp = p.file_name().and_then(|n| n.to_str()).is_some_and(|name| {
                    name.ends_with(".tmp")
                        && (name.starts_with("neon-state.json.")
                            || name.starts_with("neon-history.jsonl."))
                });
                if is_neon_tmp {
                    remove_path(&p, &mut failures);
                }
            }
        }
        if paths.config_dir != paths.root_dir
            && paths.config_dir.is_dir()
            && std::fs::read_dir(&paths.config_dir).is_ok_and(|mut it| it.next().is_none())
            && let Err(e) = std::fs::remove_dir(&paths.config_dir)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            failures.push(format!("{}: {e}", paths.config_dir.display()));
        }
        ui::phase_done("Files", "removed managed and user files");
    } else {
        ui::phase_done("Files", "removed managed files");
        if touch_host_integration {
            ui::phase_info(
                "User config",
                &format!(
                    "kept in {} (delete manually if no longer needed)",
                    paths.config_dir.display()
                ),
            );
        } else {
            ui::phase_info(
                "User config",
                "kept overrides (pass --purge-user to remove)",
            );
        }
    }

    drop(guard);
    remove_path(&paths.root_dir.join(".neon-manager"), &mut failures);

    if touch_host_integration {
        #[cfg(unix)]
        if let Ok(exe) = std::env::current_exe()
            && let Some(home) = std::env::var_os("HOME")
        {
            let expected = PathBuf::from(home).join(".local").join("bin").join("neon");
            let same_bin = exe == expected
                || (exe.file_name().is_some_and(|n| n == "neon")
                    && matches!(
                        (exe.canonicalize(), expected.canonicalize()),
                        (Ok(a), Ok(b)) if a == b
                    ));
            if same_bin {
                remove_path(&exe, &mut failures);
                ui::phase_done("Binary", &format!("removed {}", exe.display()));
            }
        }
        #[cfg(target_os = "windows")]
        if failures.is_empty() && schedule_windows_self_cleanup(&paths.root_dir)? {
            ui::phase_done("Binary", "scheduled neon.exe and install directory cleanup");
        }
    }

    if !failures.is_empty() {
        return Err(format!(
            "Failed to remove some files:\n  {}",
            failures.join("\n  ")
        ));
    }

    ui::outro(&format!(
        "Neon uninstalled from {}.",
        paths.root_dir.display()
    ));
    Ok(())
}

fn cmd_uninstall(
    paths: &InstallPaths,
    purge_user: bool,
    guard: Option<std::fs::File>,
    touch_host_integration: bool,
) -> Result<(), String> {
    run_uninstall(paths, purge_user, guard, touch_host_integration)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seed_install(root: &Path, config: &Path) {
        std::fs::create_dir_all(config.join("scripts/neon_ui")).unwrap();
        std::fs::create_dir_all(config.join("script-opts")).unwrap();
        std::fs::create_dir_all(config.join("shaders")).unwrap();
        std::fs::create_dir_all(config.join("fonts")).unwrap();
        std::fs::create_dir_all(config.join("cache/neon_cache")).unwrap();
        std::fs::create_dir_all(root.join("snapshots/snap-1")).unwrap();
        std::fs::create_dir_all(root.join(".neon-stage-123")).unwrap();
        std::fs::create_dir_all(root.join(".neon-swap-456")).unwrap();
        std::fs::write(config.join("mpv.conf"), "vo=gpu-next").unwrap();
        std::fs::write(config.join("input.conf"), "q quit").unwrap();
        std::fs::write(config.join("installed-versions.json"), "{}").unwrap();
        std::fs::write(root.join(".neon-release"), "archive").unwrap();
        std::fs::write(config.join("neon.toml"), "schema_version = 1").unwrap();
        std::fs::write(config.join("user.conf"), "# user").unwrap();
        std::fs::write(config.join("user-input.conf"), "# input").unwrap();
        std::fs::write(config.join("neon-state.json"), "{}").unwrap();
        std::fs::write(config.join("neon-history.jsonl"), "{}").unwrap();
        std::fs::write(config.join("watch-history"), "hist").unwrap();
        std::fs::write(config.join("scripts/neon_ui/main.lua"), "-- ui").unwrap();
        std::fs::write(config.join("scripts/user_custom.lua"), "-- keep").unwrap();
        std::fs::write(config.join("shaders/user_custom.glsl"), "// keep").unwrap();
    }

    #[test]
    fn uninstall_removes_managed_and_internal_files_but_keeps_user_overrides() {
        let base = std::env::temp_dir().join(format!("neon-uninstall-keep-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let paths = InstallPaths::resolve(Some(&base));
        seed_install(&paths.root_dir, &paths.config_dir);

        let guard = atomic::lock(&paths.root_dir).unwrap();
        run_uninstall(&paths, false, Some(guard), false).unwrap();

        for removed in [
            paths.config_dir.join("mpv.conf"),
            paths.config_dir.join("input.conf"),
            paths.config_dir.join("scripts/neon_ui"),
            paths.config_dir.join("script-opts"),
            paths.config_dir.join("fonts"),
            paths.config_dir.join("installed-versions.json"),
            paths.config_dir.join("cache"),
            paths.root_dir.join("snapshots"),
            paths.root_dir.join(".neon-release"),
            paths.root_dir.join(".neon-stage-123"),
            paths.root_dir.join(".neon-swap-456"),
            paths.root_dir.join(".neon-manager"),
        ] {
            assert!(!removed.exists(), "expected removed: {}", removed.display());
        }
        for kept in [
            paths.config_dir.join("neon.toml"),
            paths.config_dir.join("user.conf"),
            paths.config_dir.join("user-input.conf"),
            paths.config_dir.join("neon-state.json"),
            paths.config_dir.join("neon-history.jsonl"),
            paths.config_dir.join("watch-history"),
            paths.config_dir.join("scripts/user_custom.lua"),
            paths.config_dir.join("shaders/user_custom.glsl"),
        ] {
            assert!(kept.is_file(), "expected kept: {}", kept.display());
        }

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn uninstall_with_purge_user_removes_user_files_too() {
        let base =
            std::env::temp_dir().join(format!("neon-uninstall-purge-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let paths = InstallPaths::resolve(Some(&base));
        seed_install(&paths.root_dir, &paths.config_dir);
        std::fs::create_dir_all(paths.config_dir.join("watch_later")).unwrap();
        std::fs::write(paths.config_dir.join("watch_later/abc"), "start=10").unwrap();
        std::fs::write(paths.config_dir.join("neon-state.json.123.tmp"), "{}").unwrap();
        std::fs::write(paths.config_dir.join("neon-history.jsonl.456.tmp"), "{}").unwrap();

        let guard = atomic::lock(&paths.root_dir).unwrap();
        run_uninstall(&paths, true, Some(guard), false).unwrap();

        for removed in [
            paths.config_dir.join("mpv.conf"),
            paths.config_dir.join("scripts/neon_ui"),
            paths.config_dir.join("cache"),
            paths.root_dir.join("snapshots"),
            paths.root_dir.join(".neon-release"),
            paths.root_dir.join(".neon-manager"),
            paths.config_dir.join("neon.toml"),
            paths.config_dir.join("user.conf"),
            paths.config_dir.join("user-input.conf"),
            paths.config_dir.join("neon-state.json"),
            paths.config_dir.join("neon-history.jsonl"),
            paths.config_dir.join("watch-history"),
            paths.config_dir.join("watch_later"),
            paths.config_dir.join("neon-state.json.123.tmp"),
            paths.config_dir.join("neon-history.jsonl.456.tmp"),
        ] {
            assert!(!removed.exists(), "expected removed: {}", removed.display());
        }
        assert!(paths.config_dir.join("scripts/user_custom.lua").is_file());
        assert!(paths.config_dir.join("shaders/user_custom.glsl").is_file());

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn uninstall_refuses_directory_without_neon_marker() {
        let base =
            std::env::temp_dir().join(format!("neon-uninstall-nomarker-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("scripts")).unwrap();
        std::fs::write(base.join("scripts/other.lua"), "-- user").unwrap();
        let paths = InstallPaths::resolve(Some(&base));
        let err = run_uninstall(&paths, false, None, false).unwrap_err();
        assert!(err.contains("No Neon installation"));
        assert!(base.join("scripts/other.lua").is_file());
        let _ = std::fs::remove_dir_all(&base);
    }
}
