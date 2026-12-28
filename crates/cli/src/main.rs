mod approval;
mod atomic;
mod calibrate;
mod calibration_cache;
#[cfg(all(test, unix))]
mod calibration_journeys;
mod check;
mod doctor;
mod hardware;
mod inspect;
mod launch;
mod local_data;
mod notice;
mod platform;
#[path = "../../power_source.rs"]
mod power_source;
mod proc;
mod provision;
mod settings;
mod settings_window;
mod setup;
mod ui;
#[cfg(windows)]
#[path = "../../windows_directory.rs"]
mod windows_directory;
#[cfg(windows)]
#[path = "../../windows_session.rs"]
mod windows_session;

use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

use clap::{Parser, Subcommand, ValueEnum};
#[cfg(test)]
use neon_core::config::HardwareTier;
use neon_core::config::{InputPreset, NeonConfig, TargetOs, TierSetting, UpdateChannel, compiler};
use neon_core::manifest::{AssetKind, Manifest};

use crate::hardware::HardwareProfile;
use crate::platform::InstallPaths;
use crate::provision::EMBEDDED_MANIFEST;

const BUILD_TAG: &str = match (
    option_env!("NEON_BUILD_TAG"),
    option_env!("NEON_BUILD_VERSION"),
) {
    (Some(tag), Some(_)) => tag,
    _ => concat!(env!("CARGO_PKG_VERSION"), "-dev"),
};
const BUILD_VERSION: &str = match (
    option_env!("NEON_BUILD_TAG"),
    option_env!("NEON_BUILD_VERSION"),
) {
    (Some(_), Some(version)) => version,
    _ => BUILD_TAG,
};

#[derive(Parser)]
#[command(
    name = "neon",
    version = BUILD_TAG,
    long_version = BUILD_VERSION,
    about = "mpv, made personal.",
    help_template = "Neon {version}\n{about}\n\n{usage-heading} {usage}\n\nWatch\n  open        Play a file or URL\n  inspect     Preview media treatment\n  history     Browse local viewing history\n  moments     Manage saved moments\n\nTune\n  settings    Open Neon preferences\n  calibrate   Measure device capabilities\n  config      Inspect or edit configuration\n  preset      Switch control preset\n  apply       Rebuild generated configuration\n\nMaintain\n  status      Inspect the local installation\n  check       Check for updates\n  update      Install the selected release\n  repair      Restore the exact installed release\n  rollback    Restore a previous snapshot\n  recover     Review damaged installation records\n  doctor      Diagnose an issue\n  cache       Inspect or clear verified cache\n\nManage\n  install     Install Neon\n  register    Register desktop integration\n  default-apps Open default player settings\n  uninstall   Remove Neon\n\nOptions:\n{options}\nUse neon <command> --help for details.\n",
    disable_help_subcommand = true
)]
struct Cli {
    /// Override installation root directory.
    #[arg(long, global = true)]
    dir: Option<PathBuf>,

    /// Control terminal color.
    #[arg(long, global = true, value_enum, default_value = "auto")]
    color: ui::Color,
    /// Disable live activity and download progress.
    #[arg(long, global = true)]
    no_progress: bool,
    /// Use accessible text prompts and output without cursor movement.
    #[arg(long, global = true)]
    plain: bool,
    /// Show technical details.
    #[arg(long, short, global = true)]
    verbose: bool,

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
    setup: Option<setup::Profile>,
}

#[derive(Subcommand)]
enum RecoveryAction {
    /// Archive an invalid transaction journal without changing its backups.
    Journal {
        /// Confirm archiving the journal without prompting.
        #[arg(long)]
        yes: bool,
    },
    /// Reconstruct missing ownership using only verified evidence.
    Ownership {
        /// Confirm the reviewed ownership recovery without prompting.
        #[arg(long)]
        yes: bool,
    },
}

#[derive(Subcommand)]
enum Commands {
    /// Install Neon and prepare playback.
    Install {
        /// Automatic hardware recommendation or a fixed picture-processing limit.
        #[arg(long, value_enum)]
        tier: Option<CliTier>,
        /// Choose the default keyboard and mouse controls.
        #[arg(long, value_enum)]
        preset: Option<CliPreset>,
        /// Choose a release channel.
        #[arg(long, value_enum)]
        channel: Option<CliChannel>,
        /// Use an extracted Neon release bundle.
        #[arg(long)]
        bundle_dir: Option<PathBuf>,
        /// Install using locally available, verified files only.
        #[arg(long)]
        offline: bool,
        /// Skip runtime provisioning and verification (advanced).
        #[arg(long)]
        skip_binaries: bool,
        /// Skip the requested install benchmark.
        #[arg(long)]
        skip_calibrate: bool,
        #[arg(long, hide = true)]
        no_header: bool,
    },
    /// Check the selected release channel without installing anything.
    Check {
        /// Emit a structured update and integrity report.
        #[arg(long)]
        json: bool,
    },
    /// Inspect the local installation without contacting release servers.
    Status {
        /// Emit a structured local installation report.
        #[arg(long)]
        json: bool,
    },
    /// Install the selected release, preserving personal files.
    Update {
        /// Switch release channel after reviewing the target.
        #[arg(long, value_enum, conflicts_with = "offline")]
        channel: Option<CliChannel>,
        /// Refresh verified managed files even if the release is current.
        #[arg(long, conflicts_with = "offline")]
        force: bool,
        /// Confirm a channel change, downgrade, or unknown installed release.
        #[arg(long)]
        yes: bool,
        /// Rebuild local configuration without contacting release servers.
        #[arg(long)]
        offline: bool,
        #[arg(long, hide = true)]
        no_header: bool,
    },
    /// Restore managed files from the exact installed release.
    Repair {
        /// Confirm replacing managed files; retain personal files.
        #[arg(long)]
        yes: bool,
    },
    /// Launch Neon in GUI mode with optional files or URLs.
    Open {
        /// Play without saving watch history or using online discovery.
        #[arg(long)]
        private: bool,
        /// Start mpv without Neon scripts or configuration.
        #[arg(long)]
        safe: bool,
        /// Enable bounded disk read-ahead for compatible direct files.
        #[arg(long, conflicts_with_all = ["safe", "private"])]
        disk_buffer: bool,
        /// Request isolated hover previews for eligible buffered direct links (implies --disk-buffer).
        #[arg(long, conflicts_with_all = ["safe", "private"])]
        online_previews: bool,
        /// Files or URLs to add to playback.
        paths: Vec<String>,
    },
    /// Preview media treatment using local container metadata.
    Inspect {
        /// Local media file to inspect.
        file: PathBuf,
        /// Hypothetical display dimensions, e.g. 1920x1080.
        #[arg(long, value_parser = inspect::parse_display)]
        display: Option<[u32; 2]>,
        /// Explicit audio container stream index.
        #[arg(long)]
        audio_stream: Option<i64>,
        /// Choose a local metadata reader (default: mpv on Windows, FFprobe elsewhere).
        #[arg(long, value_enum, default_value_t)]
        metadata_source: inspect::MetadataSource,
        /// Emit a structured media-treatment report.
        #[arg(long)]
        json: bool,
    },
    /// Browse your local viewing history.
    History {
        /// Filter by title or path.
        #[arg(long)]
        search: Option<String>,
        /// Emit structured local history records.
        #[arg(long)]
        json: bool,
        #[command(subcommand)]
        action: Option<local_data::HistoryAction>,
    },
    /// Manage saved moments, including those for unavailable media.
    Moments {
        #[command(subcommand)]
        action: Option<local_data::MomentsAction>,
    },
    /// Inspect managed cache storage.
    Cache {
        /// Emit a structured cache report.
        #[arg(long)]
        json: bool,
        #[command(subcommand)]
        action: Option<local_data::CacheAction>,
    },
    /// Open Neon preferences in a desktop window.
    Settings {
        /// Edit preferences in the terminal instead.
        #[arg(long, conflicts_with = "page")]
        terminal: bool,
        /// Open a particular preferences page.
        #[arg(long, value_enum)]
        page: Option<settings_window::Page>,
    },
    /// Inspect, edit and transfer preferences.
    Config {
        #[command(subcommand)]
        action: settings::Action,
    },
    #[command(hide = true)]
    CompileBundle { stage: PathBuf },
    #[command(hide = true)]
    ProbeUpdate,
    /// Roll back to a previous snapshot.
    Rollback {
        /// Optional snapshot directory name.
        snapshot: Option<String>,
        /// Confirm restoring the selected snapshot noninteractively.
        #[arg(long)]
        yes: bool,
    },
    /// Review and preserve damaged installation records.
    Recover {
        #[command(subcommand)]
        action: RecoveryAction,
    },
    /// Measure shader limits for the current power source.
    Calibrate {
        /// Measure a specific playback workload without replacing other valid measurements.
        #[arg(long, value_enum, default_value = "standard")]
        workload: calibrate::CalibrationWorkload,
        /// SDR sample depth. Ten-bit measurements require a targeted workload.
        #[arg(long, value_enum, default_value = "8")]
        bit_depth: calibrate::CalibrationBitDepth,
    },
    /// Compile neon.toml into mpv.conf, input.conf, and script-opts/*.conf.
    Apply,
    /// Switch input preset (default or potplayer) and re-apply.
    Preset {
        /// Control preset to apply.
        #[arg(value_enum)]
        name: CliPreset,
    },
    /// Run system, mpv, plugin, shader, and font diagnostics.
    Doctor {
        /// Format the local diagnostic report as Markdown.
        #[arg(long)]
        markdown: bool,
        /// Emit structured local diagnostics.
        #[arg(long, conflicts_with = "markdown")]
        json: bool,
        /// Only include safe, structured fields for an issue report.
        #[arg(long, conflicts_with_all=["markdown","json"])]
        share: bool,
    },
    #[command(about = "Register Neon with the desktop app launcher and file associations.")]
    Register,
    /// Register Neon and open or explain your system's default app settings.
    DefaultApps,
    /// Remove Neon, preserving personal files by default.
    Uninstall {
        /// Also remove personal preferences, calibration, local history, and saved moments.
        #[arg(long)]
        purge_user: bool,
        /// Confirm removal without an interactive prompt.
        #[arg(long)]
        yes: bool,
        /// Preview this exact removal scope without changing the installation.
        #[arg(long, conflicts_with = "yes")]
        dry_run: bool,
    },
}

fn main() -> ExitCode {
    run_cli(Cli::parse())
}

fn run_cli(mut cli: Cli) -> ExitCode {
    ui::configure(ui::Options {
        color: cli.color,
        no_progress: cli.no_progress,
        plain: cli.plain,
        verbose: cli.verbose,
        machine: matches!(
            &cli.command,
            Commands::Check { json: true }
                | Commands::Status { json: true }
                | Commands::Inspect { json: true, .. }
                | Commands::History { json: true, .. }
                | Commands::Cache { json: true, .. }
                | Commands::Doctor { json: true, .. }
                | Commands::Config {
                    action: settings::Action::Preview { json: true, .. }
                }
        ),
    });
    if let Commands::CompileBundle { stage } = &cli.command {
        let result = std::fs::read_to_string(stage.join("target-settings.toml"))
            .map_err(|e| e.to_string())
            .and_then(|s| NeonConfig::from_install(&s, stage).map_err(|e| e.to_string()))
            .and_then(|cfg| compile_into_dir(&cfg, stage))
            .and_then(|()| stage_script_adapters(stage));
        return match result {
            Ok(()) => {
                println!("neon-compiled-v1");
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("{e}");
                ExitCode::FAILURE
            }
        };
    }
    if matches!(
        &cli.command,
        Commands::Config {
            action: settings::Action::Reference
        }
    ) {
        settings::print_reference();
        return ExitCode::SUCCESS;
    }
    let explicit_dir = cli.dir.is_some();
    let paths = InstallPaths::resolve(cli.dir.as_deref());
    if let Some(error) = &paths.resolve_error {
        return ui::command_error(&format!("error: {error}"));
    }

    if matches!(cli.command, Commands::ProbeUpdate) {
        return match notice::probe(&paths) {
            Ok(true) => {
                println!("neon-update-available");
                ExitCode::SUCCESS
            }
            Ok(false) => ExitCode::SUCCESS,
            Err(error) => ui::command_error(&error),
        };
    }
    if let Commands::Doctor {
        markdown,
        json,
        share,
    } = &cli.command
    {
        return cmd_doctor(&paths, *markdown, *json, *share);
    }
    if let Commands::Open {
        paths: media_paths,
        private,
        safe,
        disk_buffer,
        online_previews,
    } = &cli.command
    {
        return match cmd_open(
            &paths,
            explicit_dir,
            OpenRequest {
                media_paths,
                private: *private,
                safe: *safe,
                disk_buffer: *disk_buffer || *online_previews,
                online_previews: *online_previews,
                history_resume: None,
            },
        ) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => ui::command_error(&format!("error: {e}")),
        };
    }
    if let Err(e) = paths.validate_target_dir() {
        return ui::command_error(&format!("error: {e}"));
    }
    if let Err(e) = atomic::validate_destination_ancestors(
        &paths.root_dir,
        &atomic::ownership_path(&paths.config_dir),
    ) {
        return ui::command_error(&format!("error: {e}"));
    }
    if let Commands::Recover { action } = &cli.command {
        return match cmd_recover(&paths, action) {
            Ok(code) => code,
            Err(error) => ui::command_error(&error),
        };
    }
    let is_install = matches!(cli.command, Commands::Install { .. });
    let is_uninstall = matches!(cli.command, Commands::Uninstall { .. });
    if is_install && let Err(error) = ensure_fresh_install(&paths) {
        return ui::command_error(&error);
    }
    if !is_install
        && !atomic::has_install_marker(&paths.root_dir, &paths.config_dir)
        && !paths.neon_toml_path().is_file()
        && !atomic::has_transaction_journal(&paths.root_dir)
        && atomic::list_snapshots(&paths.root_dir).is_empty()
    {
        return ui::command_error(&format!(
            "No Neon installation found at {}; run neon install first",
            paths.root_dir.display()
        ));
    }
    if let Commands::Uninstall {
        purge_user,
        dry_run: true,
        ..
    } = &cli.command
    {
        return match print_uninstall_preview(&paths, *purge_user, explicit_dir) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => ui::command_error(&error),
        };
    }
    if let Commands::History {
        action,
        search,
        json,
    } = &cli.command
    {
        if action.is_some() && (search.is_some() || *json) {
            return ui::command_error(
                "--search and --json are only available when listing history.",
            );
        }
        return match local_data::history(&paths, action.as_ref(), search.as_deref(), *json) {
            Ok(code) => code,
            Err(error) => ui::command_error(&error),
        };
    }
    if let Commands::Moments { action } = &cli.command {
        return match local_data::moments(&paths, action.as_ref()) {
            Ok(code) => code,
            Err(error) => ui::command_error(&error),
        };
    }
    if let Commands::Cache { action, json } = &cli.command {
        if action.is_some() && *json {
            return ui::command_error("--json is only available when inspecting cache.");
        }
        return match local_data::cache(&paths, *action, *json) {
            Ok(code) => code,
            Err(error) => ui::command_error(&error),
        };
    }
    if let Commands::Inspect {
        file,
        display,
        audio_stream,
        metadata_source,
        json,
    } = &cli.command
    {
        let file = match file.to_str() {
            Some(value) => match normalize_media_path(value, cfg!(windows)) {
                Ok(value) => PathBuf::from(value),
                Err(error) => return ui::command_error(&error),
            },
            None => file.clone(),
        };
        return match inspect::run(
            &paths,
            &file,
            *display,
            *audio_stream,
            *metadata_source,
            *json,
        ) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => ui::command_error(&e),
        };
    }
    if let Commands::Settings { terminal, page } = &cli.command {
        return match if *terminal {
            settings_window::terminal(&paths)
        } else {
            settings_window::open(&paths, page.unwrap_or_default())
        } {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => ui::command_error(&e),
        };
    }
    if let Commands::Config { action } = &cli.command
        && let Some(result) = settings::terminal_file_action(&paths, action)
    {
        return match result {
            Ok(code) => code,
            Err(e) => ui::command_error(&e),
        };
    }
    if let Commands::Config { action } = &cli.command
        && action.read_only()
    {
        if atomic::has_transaction_journal(&paths.root_dir) {
            return ui::command_error(
                "An update is incomplete. Run neon doctor to inspect or neon update to recover.",
            );
        }
        return match settings::run(&paths, action.clone()) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => ui::command_error(&e),
        };
    }
    if let Commands::Check { json } | Commands::Status { json } = &cli.command {
        let remote = matches!(&cli.command, Commands::Check { .. });
        if atomic::has_transaction_journal(&paths.root_dir) {
            return ui::command_error(
                "An update is incomplete. Run neon doctor to inspect or neon update to recover.",
            );
        }
        return match check::run(&paths, remote, *json) {
            Ok(code) => code,
            Err(e) => ui::command_error(&format!("error: {e}")),
        };
    }

    let mut install_setup = None;
    if let Commands::Install {
        tier,
        preset,
        channel,
        bundle_dir,
        offline,
        skip_binaries,
        skip_calibrate,
        no_header,
    } = &cli.command
        && !*offline
        && !*no_header
        && ui::can_prompt()
        && !paths.neon_toml_path().exists()
        && !atomic::has_install_marker(&paths.root_dir, &paths.config_dir)
        && !atomic::has_transaction_journal(&paths.root_dir)
    {
        let opts = InstallOpts {
            tier: *tier,
            preset: *preset,
            channel: *channel,
            bundle_dir: bundle_dir.clone(),
            offline: *offline,
            skip_binaries: *skip_binaries,
            skip_calibrate: *skip_calibrate,
            no_header: *no_header,
            setup: None,
        };
        if foreign_mpv_install(&paths, &opts) {
            ui::error_line("Existing non-Neon files found. Choose another directory with --dir.");
            return ExitCode::FAILURE;
        }
        let mut cfg = NeonConfig::default();
        apply_install_flags(&mut cfg, *tier, *preset, *channel, true, BUILD_TAG);
        match setup::run(
            cfg,
            &paths.root_dir,
            setup::Locked {
                tier: tier.is_some(),
                preset: preset.is_some(),
            },
        ) {
            Ok(Some(profile)) => install_setup = Some(profile),
            Ok(None) => {
                ui::error_line("Setup cancelled. Nothing was installed.");
                return ExitCode::from(130);
            }
            Err(e) => {
                ui::error_line(&e);
                return ExitCode::FAILURE;
            }
        }
    }

    // Destructive actions have a read-only review before taking the mutating
    // manager lock or recovering/pruning anything. Revalidate the accepted plan
    // after acquiring the lock.
    let mutation = match mutation_review(&paths, &mut cli.command, explicit_dir) {
        Ok(Some(ReviewDecision::Cancelled)) => {
            ui::error_line("Cancelled. Nothing was changed.");
            return ExitCode::from(130);
        }
        Ok(Some(ReviewDecision::Approved(plan))) => Some(*plan),
        Ok(None) => None,
        Err(e) => {
            ui::error_line(&e);
            return ExitCode::FAILURE;
        }
    };
    if !atomic::has_transaction_journal(&paths.root_dir)
        && let Err(error) = atomic::require_install_ownership(&paths.config_dir)
    {
        return ui::command_error(&error);
    }
    if let Some(plan @ MutationPlan::Uninstall { .. }) = &mutation
        && let Err(e) = plan.revalidate(&paths, explicit_dir)
    {
        ui::error_line(&e);
        return ExitCode::FAILURE;
    }
    let mut guard = match atomic::lock(&paths.root_dir) {
        Ok(file) => Some(file),
        Err(e) => {
            ui::error_line(&format!("error: {e}"));
            return ExitCode::FAILURE;
        }
    };
    if is_install && let Err(error) = ensure_fresh_install(&paths) {
        return ui::command_error(&error);
    }
    if install_setup.is_some()
        && (atomic::has_install_marker(&paths.root_dir, &paths.config_dir)
            || atomic::has_transaction_journal(&paths.root_dir)
            || paths.neon_toml_path().exists())
    {
        ui::error_line("Installation appeared during setup. Retry to review it.");
        return ExitCode::FAILURE;
    }
    if let Some(plan) = &mutation {
        if let Err(e) = plan.revalidate(&paths, explicit_dir) {
            ui::error_line(&e);
            return ExitCode::FAILURE;
        }
    } else if let Err(e) = atomic::recover_interrupted_transaction(&paths.root_dir) {
        ui::error_line(&format!("error: {e}"));
        return ExitCode::FAILURE;
    }
    if (mutation.is_none() || matches!(&mutation, Some(MutationPlan::Update { .. })))
        && let Err(e) = atomic::cleanup_removable_swaps(&paths.root_dir, &paths.config_dir)
    {
        ui::phase_warn("Cleanup", &e);
    }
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
            &InstallOpts {
                tier,
                preset,
                channel,
                bundle_dir,
                offline,
                skip_binaries,
                skip_calibrate,
                no_header,
                setup: install_setup,
            },
        ),
        Commands::Check { .. }
        | Commands::Status { .. }
        | Commands::Settings { .. }
        | Commands::Inspect { .. }
        | Commands::History { .. }
        | Commands::Moments { .. }
        | Commands::Cache { .. } => {
            unreachable!("read-only check handled above")
        }
        Commands::Update {
            channel,
            offline,
            force,
            yes,
            no_header,
        } => cmd_update_reviewed(
            &paths,
            explicit_dir,
            channel,
            offline,
            force,
            no_header,
            yes,
            mutation.as_ref(),
        ),
        Commands::Repair { .. } => cmd_update_reviewed(
            &paths,
            explicit_dir,
            None,
            false,
            false,
            false,
            true,
            mutation.as_ref(),
        ),
        Commands::Config { action } => settings::run(&paths, action),
        Commands::ProbeUpdate
        | Commands::Open { .. }
        | Commands::CompileBundle { .. }
        | Commands::Recover { .. } => {
            unreachable!()
        }
        Commands::Rollback { snapshot, .. } => cmd_rollback(&paths, snapshot.as_deref()),
        Commands::Calibrate {
            workload,
            bit_depth,
        } => match cmd_calibrate(&paths, workload.mode(), bit_depth.depth()) {
            Ok(code) => return code,
            Err(e) => Err(e),
        },
        Commands::Apply => cmd_apply(&paths),
        Commands::Preset { name } => cmd_preset(&paths, name),
        Commands::Doctor {
            markdown,
            json,
            share,
        } => return cmd_doctor(&paths, markdown, json, share),
        Commands::Register => cmd_register(&paths),
        Commands::DefaultApps => cmd_default_apps(&paths),
        Commands::Uninstall { purge_user, .. } => {
            let touch_host = !explicit_dir || platform::is_registered_install(&paths.root_dir);
            cmd_uninstall(&paths, purge_user, guard.take(), touch_host)
        }
    };

    match res {
        Ok(()) => {
            if !is_uninstall
                && (!explicit_dir || platform::is_registered_install(&paths.root_dir))
                && std::env::current_exe().is_ok_and(|exe| {
                    platform::env_absolute_path("HOME").is_some_and(|home| {
                        home.join(".local")
                            .join("bin")
                            .join("neon")
                            .canonicalize()
                            .is_ok_and(|manager| manager == exe)
                    })
                })
            {
                atomic::record_path_manager_ownership(&paths.root_dir);
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            if !ui::fail_session(&e, &paths.root_dir.join("install.log")) {
                ui::error_line(&format!("error: {e}"));
            }
            ExitCode::FAILURE
        }
    }
}

fn load_existing_config(paths: &InstallPaths) -> Result<NeonConfig, String> {
    let toml_path = paths.neon_toml_path();
    if toml_path.is_file() {
        let raw =
            settings::read(&toml_path).map_err(|e| format!("read {}: {e}", toml_path.display()))?;
        NeonConfig::from_install(&raw, &paths.config_dir)
            .map_err(|e| format!("parse {}: {e}", toml_path.display()))
    } else if toml_path.exists() {
        Err(format!(
            "{} exists but is not a file; refusing to replace it",
            toml_path.display()
        ))
    } else {
        Err(format!(
            "No Neon installation found at {}; run neon install first",
            paths.root_dir.display()
        ))
    }
}

fn load_or_default_config(
    paths: &InstallPaths,
    hw: &HardwareProfile,
) -> Result<(NeonConfig, bool), String> {
    let toml_path = paths.neon_toml_path();
    if toml_path.is_file() {
        let raw = settings::read(&toml_path)?;
        let cfg = NeonConfig::from_install(&raw, &paths.config_dir)
            .map_err(|e| format!("parse {}: {e}", toml_path.display()))?;
        Ok((cfg, false))
    } else if toml_path.exists() {
        Err(format!(
            "{} exists but is not a file; refusing to replace it",
            toml_path.display()
        ))
    } else {
        let mut cfg = NeonConfig::default();
        cfg.hardware.calibrated_tier = hw.heuristic_tier();
        Ok((cfg, true))
    }
}

fn ensure_user_conf(dir: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("mkdir {}: {e}", dir.display()))?;
    let path = dir.join("user.conf");
    match std::fs::File::create_new(&path) {
        Ok(_) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && path.is_file() => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Err(format!(
            "{} exists but is not a file; refusing to replace it",
            path.display()
        )),
        Err(e) => Err(format!("create user.conf: {e}")),
    }
}

fn compile_into_dir(cfg: &NeonConfig, config_dir: &Path) -> Result<(), String> {
    ensure_user_conf(config_dir)?;
    let user_input_path = config_dir.join("user-input.conf");
    let user_input = match atomic::read_regular_text(&user_input_path, 1024 * 1024) {
        Ok(text) => Some(text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(format!("read user-input.conf: {e}")),
    };
    let compiled = compiler::compile_all(cfg, TargetOs::current(), user_input.as_deref())
        .map_err(|e| format!("compile config for {}: {e}", config_dir.display()))?;

    atomic::validate_destination_ancestors(config_dir, &config_dir.join("script-opts/neon"))?;
    std::fs::create_dir_all(config_dir.join("script-opts"))
        .map_err(|e| format!("create script-opts: {e}"))?;
    let header = launch::stamp(cfg, user_input.as_deref())?;
    let mpv_conf = format!("{header}\n{}", launch::generated(&compiled.mpv_conf));
    atomic::write_atomic(&config_dir.join("mpv.conf"), mpv_conf.as_bytes())
        .map_err(|e| format!("write mpv.conf: {e}"))?;
    atomic::write_atomic(
        &config_dir.join("input.conf"),
        launch::generated(&compiled.input_conf).as_bytes(),
    )
    .map_err(|e| format!("write input.conf: {e}"))?;

    for (name, body) in compiled.script_opts {
        atomic::write_atomic_in(
            config_dir,
            &config_dir.join("script-opts").join(name),
            launch::generated(&body).as_bytes(),
        )
        .map_err(|e| format!("write script-opts: {e}"))?;
    }
    Ok(())
}

pub(crate) fn native_binary_ok(path: &Path) -> bool {
    use std::io::Read;
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    use std::io::{Seek, SeekFrom};
    let Ok(mut file) = atomic::open_regular_read(path) else {
        return false;
    };
    if file.metadata().map_or(0, |m| m.len()) <= 4096 {
        return false;
    }
    let mut head = [0u8; 64];
    if file.read_exact(&mut head).is_err() {
        return false;
    }
    #[cfg(target_os = "windows")]
    {
        if head[..2] != *b"MZ" {
            return false;
        }
        let offset = u64::from(u32::from_le_bytes([head[60], head[61], head[62], head[63]]));
        if offset == 0 || offset > 1024 * 1024 {
            return false;
        }
        let mut pe = [0u8; 6];
        if file.seek(SeekFrom::Start(offset)).is_err() || file.read_exact(&mut pe).is_err() {
            return false;
        }
        let machine = u16::from_le_bytes([pe[4], pe[5]]);
        pe[..4] == *b"PE\0\0"
            && machine
                == if cfg!(target_arch = "x86_64") {
                    0x8664
                } else if cfg!(target_arch = "aarch64") {
                    0xaa64
                } else {
                    0
                }
    }
    #[cfg(target_os = "macos")]
    {
        let want: u32 = if cfg!(target_arch = "aarch64") {
            0x0100_000c
        } else if cfg!(target_arch = "x86_64") {
            0x0100_0007
        } else {
            0
        };
        let magic = [head[0], head[1], head[2], head[3]];
        if magic == [0xca, 0xfe, 0xba, 0xbe] || magic == [0xca, 0xfe, 0xba, 0xbf] {
            let count = u32::from_be_bytes([head[4], head[5], head[6], head[7]]);
            if count == 0 || count > 16 {
                return false;
            }
            let entry = if magic[3] == 0xbf { 32 } else { 20 };
            let mut table = vec![0u8; entry * count as usize];
            if file.seek(SeekFrom::Start(8)).is_err() || file.read_exact(&mut table).is_err() {
                return false;
            }
            return table
                .chunks_exact(entry)
                .any(|arch| u32::from_be_bytes([arch[0], arch[1], arch[2], arch[3]]) == want);
        }
        let cpu = match magic {
            [0xcf, 0xfa, 0xed, 0xfe] => u32::from_le_bytes([head[4], head[5], head[6], head[7]]),
            [0xfe, 0xed, 0xfa, 0xcf] => u32::from_be_bytes([head[4], head[5], head[6], head[7]]),
            _ => return false,
        };
        cpu == want
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        if head[..4] != [0x7f, b'E', b'L', b'F'] || head[4] != 2 {
            return false;
        }
        let machine = match head[5] {
            1 => u16::from_le_bytes([head[18], head[19]]),
            2 => u16::from_be_bytes([head[18], head[19]]),
            _ => return false,
        };
        machine
            == if cfg!(target_arch = "x86_64") {
                62
            } else if cfg!(target_arch = "aarch64") {
                183
            } else {
                0
            }
    }
}

fn bundle_candidate_ok(base: &Path, plugin_filename: &str) -> Option<PathBuf> {
    let plugin = base.join(plugin_filename);
    if plugin.is_symlink() || !native_binary_ok(&plugin) {
        return None;
    }
    let ui = [base.join("ui").join("neon_ui"), base.join("neon_ui")]
        .into_iter()
        .find(|dir| dir.is_dir() && !dir.is_symlink())?;
    for name in [
        "main.lua",
        "pages.lua",
        "renderer.lua",
        "widgets.lua",
        "neon_i18n.lua",
    ] {
        let file = ui.join(name);
        if file.is_symlink()
            || !file.is_file()
            || std::fs::metadata(&file).map_or(0, |m| m.len()) == 0
        {
            return None;
        }
    }
    Some(ui)
}

fn stage_bundled_plugin_and_ui(
    paths: &InstallPaths,
    bundle_dir: Option<&Path>,
    staging: &Path,
) -> Result<(), String> {
    let candidates: Vec<PathBuf> = if let Some(dir) = bundle_dir {
        vec![dir.to_path_buf()]
    } else {
        let mut list = Vec::new();
        if let Ok(exe) = std::env::current_exe()
            && let Some(parent) = exe.parent()
        {
            list.push(parent.to_path_buf());
        }
        list.push(paths.root_dir.clone());
        list
    };
    let scripts_dir = staging.join("scripts");
    std::fs::create_dir_all(&scripts_dir).map_err(|e| format!("create scripts dir: {e}"))?;
    for base in &candidates {
        let Some(ui_src) = bundle_candidate_ok(base, paths.plugin_filename) else {
            continue;
        };
        std::fs::copy(
            base.join(paths.plugin_filename),
            scripts_dir.join(paths.plugin_filename),
        )
        .map_err(|e| format!("copy plugin {}: {e}", base.display()))?;
        copy_dir_all(&ui_src, &scripts_dir.join("neon_ui"))?;
        return Ok(());
    }
    Err("Provide a complete release with --bundle-dir".into())
}

fn copy_dir_all(src: &Path, dst: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dst).map_err(|e| format!("mkdir {}: {e}", dst.display()))?;
    for entry in std::fs::read_dir(src).map_err(|e| format!("readdir {}: {e}", src.display()))? {
        let entry = entry.map_err(|e| format!("readdir {}: {e}", src.display()))?;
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

fn normalize_media_path(value: &str, windows: bool) -> Result<String, String> {
    const INVALID: &str = "Invalid local file URI. Use an absolute file URI or a raw local path.";
    if !value
        .get(..5)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("file:"))
    {
        return Ok(value.to_owned());
    }
    let rest = &value[5..];
    let path = if let Some(rest) = rest.strip_prefix("//") {
        let slash = rest.find('/').ok_or(INVALID)?;
        let authority = &rest[..slash];
        if !authority.is_empty() && !authority.eq_ignore_ascii_case("localhost") {
            return Err(
                "Remote file URI unsupported. Enter a native network path explicitly.".into(),
            );
        }
        &rest[slash..]
    } else if rest.starts_with('/') {
        rest
    } else {
        return Err(INVALID.into());
    };
    if path.contains(['?', '#']) {
        return Err(INVALID.into());
    }
    let bytes = path.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let mut byte = [0];
            hex::decode_to_slice(bytes.get(i + 1..i + 3).ok_or(INVALID)?, &mut byte)
                .map_err(|_| INVALID)?;
            decoded.push(byte[0]);
            i += 3;
        } else {
            decoded.push(bytes[i]);
            i += 1;
        }
    }
    let path = String::from_utf8(decoded).map_err(|_| INVALID)?;
    if path.chars().any(char::is_control) || path.starts_with("//") || path.starts_with("/\\") {
        return Err(INVALID.into());
    }
    if windows {
        let bytes = path.as_bytes();
        if !matches!(bytes, [b'/', drive, b':', b'/' | b'\\', ..] if drive.is_ascii_alphabetic()) {
            return Err(INVALID.into());
        }
        return Ok(path[1..].to_owned());
    }
    Ok(path)
}

fn open_args(
    paths: &InstallPaths,
    explicit_dir: bool,
    media_paths: &[String],
    private: bool,
    safe: bool,
) -> Vec<String> {
    let mut args = vec![
        "--player-operation-mode=pseudo-gui".to_string(),
        "--idle=yes".to_string(),
        "--force-window=yes".to_string(),
    ];
    if explicit_dir {
        args.push(format!("--config-dir={}", paths.config_dir.display()));
    }
    if safe {
        args.extend([
            "--no-config".to_string(),
            "--load-scripts=no".to_string(),
            "--no-osc".to_string(),
            "--no-resume-playback".to_string(),
            "--title=Neon".to_string(),
        ]);
    }
    if safe {
        args.push("--osd-playing-msg=Safe mode".to_string());
    }
    if private || safe {
        args.extend([
            "--save-watch-history=no".to_string(),
            "--save-position-on-quit=no".to_string(),
            "--resume-playback=no".to_string(),
            "--autocreate-playlist=no".to_string(),
            "--cache-on-disk=no".to_string(),
            "--ytdl=no".to_string(),
        ]);
    }
    if !media_paths.is_empty() {
        args.push("--".to_string());
        args.extend(media_paths.iter().cloned());
    }
    args
}

#[derive(Clone, Copy)]
struct OpenRequest<'a> {
    media_paths: &'a [String],
    private: bool,
    safe: bool,
    disk_buffer: bool,
    online_previews: bool,
    history_resume: Option<&'a neon_core::history::HistoryEntry>,
}

fn cmd_open(
    paths: &InstallPaths,
    explicit_dir: bool,
    request: OpenRequest<'_>,
) -> Result<(), String> {
    let OpenRequest {
        media_paths,
        private,
        safe,
        disk_buffer,
        online_previews,
        history_resume,
    } = request;
    let media_paths = media_paths
        .iter()
        .map(|path| normalize_media_path(path, cfg!(windows)))
        .collect::<Result<Vec<_>, _>>()?;
    let private = private || std::env::var("NEON_PRIVATE").as_deref() == Ok("1");
    if history_resume.is_some() && (private || safe) {
        return Err("Saved history is unavailable during private or safe playback.".into());
    }
    let launch_guard = if !safe {
        if !atomic::has_transaction_journal(&paths.root_dir)
            && !atomic::has_install_marker(&paths.root_dir, &paths.config_dir)
        {
            return Err(format!(
                "No Neon installation found at {}. Run neon install, or use neon open --safe to play without Neon.",
                paths.root_dir.display()
            ));
        }
        Some(launch::prepare_open(paths).map_err(|error| match error {
            launch::SyncError::InvalidSettings(message) => {
                format!("{message} Use neon open --safe to play without Neon.")
            }
            launch::SyncError::Update(message) => message,
        })?)
    } else {
        None
    };
    let mut cmd = Command::new(&paths.mpv_bin);
    neon_core::child_env::strip_secrets(
        &mut cmd,
        !private && !safe && std::env::var("NEON_OFFLINE").as_deref() != Ok("1"),
    );
    cmd.env_remove("NEON_CALIBRATION_DEVICE");
    if !safe {
        let measurements = neon_core::workload::PowerCalibration::load(&paths.config_dir);
        if measurements
            .ac
            .workload
            .iter()
            .chain(measurements.battery.iter())
            .flat_map(neon_core::workload::Workload::measurements)
            .any(neon_core::workload::Workload::permits_expensive_shaders)
        {
            let hardware = HardwareProfile::detect();
            if hardware.display_gpu_known
                && hardware.gpus.len() == 1
                && let Some(driver) = hardware.gpu_driver
            {
                let device = neon_core::workload::CalibrationDevice {
                    gpu: hardware.gpu_name,
                    driver,
                };
                if let Ok(value) = serde_json::to_string(&device) {
                    cmd.env("NEON_CALIBRATION_DEVICE", value);
                }
            }
        }
    }
    cmd.env_remove("NEON_HISTORY_RESUME");
    if let Some(entry) = history_resume {
        cmd.args(["--resume-playback=no", "--start=0"]);
        cmd.env(
            "NEON_HISTORY_RESUME",
            serde_json::json!({
                "path":entry.path, "time_pos":entry.time_pos, "duration":entry.duration, "record_id":entry.record_id
            })
            .to_string(),
        );
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .args(open_args(
            paths,
            explicit_dir
                || atomic::has_install_marker(&paths.root_dir, &paths.config_dir)
                || paths.neon_toml_path().is_file(),
            &media_paths,
            private,
            safe,
        ));
    cmd.env(
        "NEON_PREVIEW_FFMPEG",
        provision::resolve_tool(&paths.root_dir, "ffmpeg"),
    );
    if online_previews && !safe && !private {
        cmd.env("NEON_ONLINE_PREVIEWS", "1");
    }
    if disk_buffer && !safe && !private {
        cmd.env("NEON_DISK_BUFFER", "1");
    }
    if private || safe {
        cmd.env_remove("NEON_DISK_BUFFER");
        cmd.env_remove("NEON_ONLINE_PREVIEWS");
        cmd.env("NEON_PRIVATE", "1");
    }
    cmd.env_remove("NEON_UPDATE_AVAILABLE");
    let notify = !private
        && !safe
        && notice::enabled()
        && atomic::has_install_marker(&paths.root_dir, &paths.config_dir);
    let state = if notify {
        match notice::cached(paths) {
            Ok(state) => state,
            Err(error) => {
                eprintln!("Update notice unavailable: {error}");
                Some(false)
            }
        }
    } else {
        Some(false)
    };
    if state == Some(true) {
        cmd.env("NEON_UPDATE_AVAILABLE", "1");
    }
    cmd.spawn()
        .map_err(|e| format!("Launch mpv ({}): {e}", paths.mpv_bin.display()))?;
    drop(launch_guard);
    if state.is_none() && media_paths.is_empty() {
        notice::schedule(paths)
    }
    Ok(())
}

fn release_transfer_summary(
    installed: Option<&str>,
    target: &str,
    transfer: &provision::ProvisionSummary,
) -> String {
    let release = match installed {
        Some(from) if from != target => format!("{from} {} {target}", ui::glyph("→", "->")),
        _ => target.to_owned(),
    };
    if transfer.downloaded_count > 0 {
        format!(
            "{release} ({} in {:.1}s)",
            provision::format_size(transfer.total_bytes),
            transfer.elapsed_secs,
        )
    } else {
        format!("{release} (verified cached archive)")
    }
}

fn format_runtime_summary(summary: &provision::ProvisionSummary) -> String {
    let mut text = if summary.downloaded_count > 0 {
        format!(
            "{} binaries ({} in {:.1}s)",
            summary.count,
            provision::format_size(summary.total_bytes),
            summary.elapsed_secs
        )
    } else if cfg!(windows) {
        format!("{} binaries verified", summary.count)
    } else {
        "system mpv ready".to_string()
    };
    if summary.alternate_runtime_count > 0 {
        text.push_str(&format!(" · {} alternate", summary.alternate_runtime_count));
    }
    text
}

fn format_assets_summary(summary: &provision::ProvisionSummary) -> String {
    if summary.downloaded_count > 0 {
        format!(
            "{} assets (all profiles, {} in {:.1}s)",
            summary.count,
            provision::format_size(summary.total_bytes),
            summary.elapsed_secs
        )
    } else {
        format!("{} assets (all profiles, up to date)", summary.count)
    }
}

fn suppress_header(flag: bool) -> bool {
    flag || std::env::var_os("NEON_NO_HEADER").is_some_and(|value| !value.is_empty())
}

fn nonempty_file(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|meta| meta.is_file() && meta.len() > 0)
}

#[cfg(not(target_os = "windows"))]
fn executable_file(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).is_ok_and(|meta| {
        meta.is_file() && meta.len() > 0 && meta.permissions().mode() & 0o111 != 0
    })
}

fn font_file_ok(path: &Path) -> bool {
    use std::io::Read;
    let Ok(mut file) = atomic::open_regular_read(path) else {
        return false;
    };
    let len = file.metadata().map_or(0, |meta| meta.len());
    let mut head = [0u8; 12];
    if len < 12 || file.read_exact(&mut head).is_err() {
        return false;
    }
    if !matches!(&head[..4], b"\0\x01\0\0" | b"true" | b"OTTO" | b"ttcf") {
        return false;
    }
    if &head[..4] == b"ttcf" {
        return len > 4096;
    }
    let tables = u64::from(u16::from_be_bytes([head[4], head[5]]));
    if tables == 0 || 12 + tables * 16 > len {
        return false;
    }
    let mut record = [0u8; 16];
    for _ in 0..tables {
        if file.read_exact(&mut record).is_err() {
            return false;
        }
        let offset = u64::from(u32::from_be_bytes([
            record[8], record[9], record[10], record[11],
        ]));
        let size = u64::from(u32::from_be_bytes([
            record[12], record[13], record[14], record[15],
        ]));
        if offset.checked_add(size).is_none_or(|end| end > len) {
            return false;
        }
    }
    true
}

fn offline_asset_ok(asset: &neon_core::manifest::ManifestAsset, path: &Path) -> bool {
    if !nonempty_file(path) || path.is_symlink() {
        return false;
    }
    if asset.archive_member.is_some() {
        return font_file_ok(path);
    }
    asset.sha256.len() == 64
        && provision::digest(path).is_ok_and(|actual| actual.eq_ignore_ascii_case(&asset.sha256))
}

#[cfg(target_os = "windows")]
fn windows_tool_ok(path: &Path) -> bool {
    native_binary_ok(path)
}

fn install_files_complete(paths: &InstallPaths) -> bool {
    let Ok(Some(receipt)) = atomic::load_ownership(&paths.config_dir) else {
        return false;
    };
    native_binary_ok(&paths.plugin_dest())
        && [
            "main.lua",
            "pages.lua",
            "renderer.lua",
            "widgets.lua",
            "neon_i18n.lua",
        ]
        .iter()
        .all(|name| nonempty_file(&paths.config_dir.join("scripts/neon_ui").join(name)))
        && nonempty_file(&paths.config_dir.join("mpv.conf"))
        && nonempty_file(&paths.config_dir.join("input.conf"))
        && receipt
            .config_files
            .iter()
            .all(|rel| nonempty_file(&paths.config_dir.join(rel)))
        && receipt
            .runtime_files
            .iter()
            .all(|rel| nonempty_file(&paths.root_dir.join(rel)))
}

fn missing_offline_requirements(
    paths: &InstallPaths,
    cfg: &NeonConfig,
    skip_binaries: bool,
    manifest: &Manifest,
) -> Vec<String> {
    let mut missing = Vec::new();
    for asset in manifest.assets_for_tier(cfg.effective_tier()) {
        let dest = paths.config_dir.join(&asset.dest);
        if atomic::validate_destination_ancestors(&paths.root_dir, &dest).is_err()
            || !offline_asset_ok(asset, &dest)
        {
            missing.push(asset.dest.clone());
        }
    }
    if !skip_binaries {
        #[cfg(target_os = "windows")]
        for name in ["mpv.exe", "ffmpeg.exe", "yt-dlp.exe", "deno.exe"] {
            if !windows_tool_ok(&paths.root_dir.join(name)) {
                missing.push(name.to_string());
            }
        }
    }
    missing
}

fn apply_install_flags(
    cfg: &mut NeonConfig,
    tier: Option<CliTier>,
    preset: Option<CliPreset>,
    channel: Option<CliChannel>,
    created_new: bool,
    build_tag: &str,
) -> bool {
    if let Some(tier) = tier {
        cfg.hardware.tier = match tier {
            CliTier::Auto => TierSetting::Auto,
            CliTier::Lite => TierSetting::Lite,
            CliTier::Balanced => TierSetting::Balanced,
            CliTier::High => TierSetting::High,
        };
    }
    if let Some(preset) = preset {
        cfg.input.preset = match preset {
            CliPreset::Default => InputPreset::Default,
            CliPreset::Potplayer => InputPreset::Potplayer,
        };
    }
    let inferred_beta = channel.is_none() && created_new && provision::valid_beta(build_tag);
    cfg.updates.channel = if inferred_beta {
        UpdateChannel::Beta
    } else {
        selected_channel(channel, cfg.updates.channel)
    };
    channel.is_some() || inferred_beta
}

fn installed_open_command(paths: &InstallPaths) -> String {
    let manager = paths.root_dir.join(atomic::manager_filename());
    let Some(path) = manager
        .to_str()
        .filter(|path| !path.chars().any(neon_core::title::unsafe_display_char))
    else {
        return format!("Run the installed manager at {manager:?} with the open command.");
    };
    #[cfg(windows)]
    let path = platform::strip_unc_prefix(Path::new(path));
    if cfg!(windows) {
        let quoted = path
            .replace('\'', "''")
            .replace('‘', "‘‘")
            .replace('’', "’’");
        format!("Run & '{quoted}' open")
    } else {
        format!("Run '{}' open", path.replace('\'', "'\\''"))
    }
}

fn cmd_install(paths: &InstallPaths, opts: &InstallOpts) -> Result<(), String> {
    let manifest = Manifest::from_json_str(EMBEDDED_MANIFEST)
        .map_err(|e| format!("parse embedded manifest: {e}"))?;
    cmd_install_with_manifest(paths, opts, &manifest)
}

fn ensure_fresh_install(paths: &InstallPaths) -> Result<(), String> {
    if atomic::has_transaction_journal(&paths.root_dir) {
        return Err("An incomplete installation transaction exists. Run neon doctor and recover it before installing. No installation files were changed.".into());
    }
    if atomic::has_install_marker(&paths.root_dir, &paths.config_dir) {
        if !paths.neon_toml_path().is_file() {
            return Err("An existing installation is missing neon.toml. Restore your settings backup, or review neon uninstall before reinstalling. No installation files were changed.".into());
        }
        return Err(format!(
            "Neon is already installed at {}. Run neon update to change releases or neon repair to restore the installed release. No installation files were changed.",
            paths.root_dir.display()
        ));
    }
    Ok(())
}

fn foreign_mpv_install(paths: &InstallPaths, opts: &InstallOpts) -> bool {
    if atomic::has_install_marker(&paths.root_dir, &paths.config_dir) {
        return false;
    }
    let root_manager = paths.root_dir.join(atomic::manager_filename());
    match std::fs::symlink_metadata(&root_manager) {
        Ok(meta) => {
            if !meta.is_file()
                || meta.is_symlink()
                || !std::env::current_exe()
                    .ok()
                    .and_then(|exe| provision::digest(&exe).ok())
                    .zip(provision::digest(&root_manager).ok())
                    .is_some_and(|(current, existing)| current == existing)
            {
                return true;
            }
        }
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => return true,
        Err(_) => {}
    }
    if paths.config_dir.join("mpv.conf").is_file() || paths.config_dir.join("input.conf").is_file()
    {
        return true;
    }
    if std::fs::symlink_metadata(paths.neon_toml_path()).is_ok()
        && settings::read(&paths.neon_toml_path())
            .and_then(|raw| {
                NeonConfig::from_install(&raw, &paths.config_dir).map_err(|e| e.to_string())
            })
            .is_err()
    {
        return true;
    }
    if !opts.offline
        && !paths.neon_toml_path().is_file()
        && ["scripts", "script-opts", "shaders", "fonts"]
            .iter()
            .any(|group| {
                let path = paths.config_dir.join(group);
                match std::fs::read_dir(&path) {
                    Ok(mut entries) => entries.next().is_some(),
                    Err(e) => e.kind() != std::io::ErrorKind::NotFound,
                }
            })
    {
        return true;
    }
    if !opts.offline
        && atomic::known_managed_files(&paths.config_dir)
            .iter()
            .any(|file| !matches!(file.as_str(), "neon-calibration.json" | "neon-battery.json"))
    {
        return true;
    }
    cfg!(windows)
        && !opts.offline
        && !opts.skip_binaries
        && ["mpv.exe", "ffmpeg.exe", "yt-dlp.exe", "deno.exe"]
            .iter()
            .any(|name| std::fs::symlink_metadata(paths.root_dir.join(name)).is_ok())
}

fn cmd_install_with_manifest(
    paths: &InstallPaths,
    opts: &InstallOpts,
    manifest: &Manifest,
) -> Result<(), String> {
    ensure_fresh_install(paths)?;
    if foreign_mpv_install(paths, opts) {
        return Err(format!(
            "Existing non-Neon files found at {}; choose another directory with --dir. Nothing was changed.",
            paths.root_dir.display()
        ));
    }
    if opts.offline && !opts.skip_binaries {
        provision::require_supported_mpv(&paths.mpv_bin)?;
    }
    std::fs::create_dir_all(&paths.config_dir)
        .map_err(|e| format!("Cannot create configuration directory: {e}"))?;
    let player_guard = atomic::lock_closed_player(&paths.config_dir, "installing")?;
    atomic::require_install_ownership(&paths.config_dir)?;
    let mut versions = provision::Versions::load(paths, false)?;
    let install_identity = versions.install_identity()?;
    let path = paths.neon_toml_path();
    let initial = match atomic::regular_file_metadata(&path).map_err(|e| e.to_string())? {
        Some(_) => Some(settings::read(&path)?),
        None => None,
    };
    let inputs = launch::UpdateInputs::capture(&paths.config_dir)?;
    let hw = HardwareProfile::detect();
    let (mut cfg, created_new) = load_or_default_config(paths, &hw)?;
    let pin_channel = apply_install_flags(
        &mut cfg,
        opts.tier,
        opts.preset,
        opts.channel,
        created_new,
        BUILD_TAG,
    );
    let mut profile_keys = Vec::new();
    if let Some(profile) = opts.setup.clone() {
        if !created_new {
            return Err(
                "Installation appeared during setup. Retry to review the current installation."
                    .into(),
            );
        }
        profile_keys = profile.apply(&mut cfg);
    }
    let ch_label = match cfg.updates.channel {
        UpdateChannel::Stable => "stable",
        UpdateChannel::Beta => "beta",
    };
    if !suppress_header(opts.no_header) {
        ui::header("Installing Neon");
        ui::subtitle(&format!("{} · {}", ch_label, paths.root_dir.display()));
    }
    ui::bootstrap_summaries();
    let staging = atomic::staging(&paths.root_dir)?;
    let _cleanup = Cleanup(staging.clone());
    let current_manager = std::env::current_exe().map_err(|e| format!("locate installer: {e}"))?;
    if let Some(bundle) = &opts.bundle_dir {
        let bundled_manager = bundle.join(atomic::manager_filename());
        if std::fs::symlink_metadata(&bundled_manager).is_ok()
            && provision::digest(&bundled_manager)? != provision::digest(&current_manager)?
        {
            return Err("Run the manager from the supplied bundle; the running installer belongs to a different build".into());
        }
    }
    atomic::copy_file_synced(&current_manager, &staging.join("manager"))?;
    #[cfg(unix)]
    if std::env::var("NEON_BOOTSTRAP_PATH_MANAGER").as_deref() == Ok("1") {
        atomic::write_atomic(&staging.join(".publish-path-manager"), b"1")?;
    }
    if opts.offline {
        let missing = missing_offline_requirements(paths, &cfg, opts.skip_binaries, manifest);
        if !missing.is_empty() {
            return Err(format!(
                "Offline install cannot finish without: {}. Run online once or pre-seed them; nothing was installed",
                missing.join(", ")
            ));
        }
    }

    ui::status_live("Plugin", "staging plugin and UI...");
    stage_bundled_plugin_and_ui(paths, opts.bundle_dir.as_deref(), &staging)?;
    ui::phase_done("Plugin", &format!("{} + neon_ui", paths.plugin_filename));
    if created_new || opts.tier.is_some() || opts.preset.is_some() || pin_channel {
        let mut keys = profile_keys;
        if opts.tier.is_some() {
            keys.push("hardware.tier");
        }
        if opts.preset.is_some() {
            keys.push("input.preset");
        }
        if pin_channel {
            keys.push("updates.channel");
        }
        settings::stage(paths, &staging, &cfg, &keys)?;
        if created_new {
            settings::save_machine(&staging, &cfg)?;
        }
    }

    let explicit_fixed_tier = opts.tier.is_some_and(|t| !matches!(t, CliTier::Auto));

    for &(upstream, adapter, bytes) in provision::SCRIPT_ADAPTERS {
        if manifest.assets.iter().any(|a| a.dest == upstream) {
            std::fs::write(staging.join(adapter), bytes).map_err(|e| e.to_string())?;
        }
    }
    if opts.offline {
        let required = manifest.assets_for_tier(cfg.effective_tier());
        for asset in manifest.distribution_assets() {
            if !atomic::is_safe_relative_path(&asset.dest)
                || !["scripts/", "fonts/", "shaders/"]
                    .iter()
                    .any(|prefix| asset.dest.starts_with(prefix))
            {
                return Err(format!("Invalid offline asset path: {}", asset.dest));
            }
            let source = paths.config_dir.join(&asset.dest);
            atomic::validate_destination_ancestors(&paths.root_dir, &source)?;
            if !required.contains(&asset)
                && (asset.archive_member.is_some() || !offline_asset_ok(asset, &source))
            {
                continue;
            }
            if source.is_symlink() {
                return Err(format!(
                    "Refusing linked offline asset: {}",
                    source.display()
                ));
            }
            let dest = staging.join(&asset.dest);
            if let Some(parent) = dest.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("stage offline assets: {e}"))?;
            }
            atomic::copy_file_synced(&source, &dest)?;
            if !offline_asset_ok(asset, &dest) {
                return Err(format!(
                    "Offline asset changed during staging: {}",
                    asset.dest
                ));
            }
            versions.record_offline_asset(asset, &dest)?;
        }
        #[cfg(windows)]
        versions.record_offline_runtime(paths)?;
        ui::phase_done("Assets", "using pre-seeded files");
    } else {
        for dir in ["fonts", "shaders"] {
            std::fs::create_dir_all(staging.join(dir))
                .map_err(|e| format!("mkdir {}: {e}", staging.join(dir).display()))?;
        }
        if !opts.skip_binaries {
            let rt = provision::provision_runtime_binaries(
                manifest,
                hw.avx2,
                paths,
                &staging,
                &mut versions,
            )?;
            if rt.count > 0 {
                ui::phase_done("Runtime", &format_runtime_summary(&rt));
            }
        }
        let assets =
            provision::provision_manifest_assets(manifest, &staging, paths, &mut versions)?;
        ui::phase_done("Assets", &format_assets_summary(&assets));
    }
    versions.record_install(&staging.join("manager"), install_identity)?;
    versions.record_bundle(&staging, paths.plugin_filename)?;
    versions.save(&staging)?;

    ui::status_live("Config", "compiling configuration...");
    compile_stage(&cfg, paths, &staging)?;
    let validate = || -> Result<(), String> {
        ensure_fresh_install(paths)?;
        let current = match atomic::regular_file_metadata(&path).map_err(|e| e.to_string())? {
            Some(_) => Some(settings::read(&path)?),
            None => None,
        };
        if current != initial || launch::UpdateInputs::capture(&paths.config_dir)? != inputs {
            return Err("Settings changed during install. Retry.".into());
        }
        Ok(())
    };
    validate()?;
    let expected = initial
        .as_deref()
        .map(settings::content_sha256)
        .unwrap_or_default();
    atomic::apply_staged_config_with_revision(
        &staging,
        &paths.root_dir,
        &paths.config_dir,
        &expected,
        &inputs.binding_digest(),
    )?;
    ui::phase_done("Config", &format!("wrote {}", paths.config_dir.display()));
    drop(player_guard);

    if cfg.hardware.tier == TierSetting::Auto
        && !opts.offline
        && !opts.skip_calibrate
        && !explicit_fixed_tier
        && std::env::var("NEON_CALIBRATE").as_deref() == Ok("1")
    {
        match apply_calibration(
            paths,
            &hw,
            neon_core::workload::WorkloadMode::StandardChroma,
            neon_core::workload::SampleDepth::Eight,
        ) {
            Ok(CalibrationApply::Terminated) => {
                return Err(
                    "Calibration terminated; install stopped before desktop registration"
                        .to_string(),
                );
            }
            Ok(_) => {}
            Err(e) => ui::phase_warn("Calibration", &format!("skipped ({e})")),
        }
    }

    let mut desktop_ready = false;
    if !opts.offline && (!cfg!(windows) || !opts.skip_binaries) {
        ui::status_live("Desktop", "registering app entry and file associations...");
        match platform::register_file_associations(paths) {
            Ok(()) => {
                desktop_ready = true;
                ui::phase_done("Desktop", "registered app entry and file associations");
            }
            Err(e) => ui::phase_warn(
                "Desktop",
                &format!(
                    "incomplete: {e}. Retry registration with the installed manager's register command"
                ),
            ),
        }
    }

    if opts.offline {
        let missing = missing_offline_requirements(paths, &cfg, opts.skip_binaries, manifest);
        if !missing.is_empty() {
            return Err(format!(
                "Installed the plugin and config, but assets are still missing: {}",
                missing.join(", ")
            ));
        }
        if opts.skip_binaries {
            ui::outro("Installation files ready. Runtime verification was skipped.");
        } else {
            ui::outro(&format!("Ready. {}", installed_open_command(paths)));
        }
    } else if std::env::var("NEON_BOOTSTRAP_HANDOFF").as_deref() == Ok("1") {
        ui::outro("Neon installed. Finishing shell setup.");
    } else if opts.skip_binaries {
        ui::outro("Installation files ready. Runtime verification was skipped.");
    } else if desktop_ready {
        ui::outro(&format!(
            "Ready. Open Neon from your app launcher. {}",
            installed_open_command(paths)
        ));
    } else {
        ui::outro(&format!("Ready. {}", installed_open_command(paths)));
    }
    Ok(())
}

struct Cleanup(PathBuf);

impl Drop for Cleanup {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn compile_stage(cfg: &NeonConfig, paths: &InstallPaths, stage: &Path) -> Result<(), String> {
    let overrides = paths.config_dir.join("user-input.conf");
    match atomic::read_regular_text(&overrides, 1024 * 1024) {
        Ok(text) => atomic::write_atomic(&stage.join("user-input.conf"), text.as_bytes())?,
        Err(e)
            if e.kind() == std::io::ErrorKind::NotFound
                && std::fs::symlink_metadata(&overrides).is_err() => {}
        Err(e) => return Err(format!("Read {}: {e}", overrides.display())),
    }
    compile_into_dir(cfg, stage)
}

fn stage_script_adapters(stage: &Path) -> Result<(), String> {
    for &(upstream, adapter, bytes) in provision::SCRIPT_ADAPTERS {
        if stage.join(upstream).is_file() {
            atomic::write_atomic(&stage.join(adapter), bytes)?;
        }
    }
    Ok(())
}

fn target_compile(paths: &InstallPaths, stage: &Path) -> Result<(), String> {
    let manager = stage.join("manager");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&manager, std::fs::Permissions::from_mode(0o700))
            .map_err(|e| e.to_string())?;
    }
    let source = if stage.join("neon.toml").is_file() {
        stage.join("neon.toml")
    } else {
        paths.neon_toml_path()
    };
    std::fs::copy(source, stage.join("target-settings.toml")).map_err(|e| e.to_string())?;
    for name in [
        "user-input.conf",
        "neon-calibration.json",
        "neon-battery.json",
        neon_core::workload::CALIBRATION_MATRIX,
        neon_core::workload::BATTERY_MATRIX,
    ] {
        let file = paths.config_dir.join(name);
        if file.try_exists().map_err(|e| e.to_string())? {
            if !std::fs::symlink_metadata(&file).is_ok_and(|m| m.is_file()) {
                return Err(format!("Invalid {name}"));
            }
            std::fs::copy(file, stage.join(name)).map_err(|e| e.to_string())?;
        }
    }
    #[cfg(windows)]
    let manager = {
        let exe = stage.join("target-compiler.exe");
        std::fs::copy(manager, &exe).map_err(|e| e.to_string())?;
        exe
    };
    let mut command = Command::new(&manager);
    command.arg("compile-bundle").arg(stage);
    let output = proc::run_output_timeout(&mut command, std::time::Duration::from_secs(30))
        .map_err(|e| format!("Target compiler failed: {e}"))?;
    if !output.status.success()
        || output.stdout.trim_ascii() != b"neon-compiled-v1"
        || ![
            "mpv.conf",
            "input.conf",
            "script-opts/modernz.conf",
            "script-opts/thumbfast.conf",
        ]
        .iter()
        .all(|f| std::fs::symlink_metadata(stage.join(f)).is_ok_and(|m| m.is_file() && m.len() > 0))
    {
        return Err(
            "Target compiler incompatible or settings rejected. Installation unchanged.".into(),
        );
    }
    Ok(())
}

#[cfg(test)]
fn cmd_update(
    paths: &InstallPaths,
    explicit_dir: bool,
    channel: Option<CliChannel>,
    offline: bool,
    force: bool,
    no_header: bool,
) -> Result<(), String> {
    cmd_update_reviewed(
        paths,
        explicit_dir,
        channel,
        offline,
        force,
        no_header,
        true,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
fn cmd_update_reviewed(
    paths: &InstallPaths,
    explicit_dir: bool,
    channel: Option<CliChannel>,
    offline: bool,
    force: bool,
    no_header: bool,
    yes: bool,
    mutation: Option<&MutationPlan>,
) -> Result<(), String> {
    settings::check_missing_config(paths)?;
    let _player_guard = atomic::lock_closed_player(&paths.config_dir, "updating")?;
    atomic::require_install_ownership(&paths.config_dir)?;
    let original = settings::read(&paths.neon_toml_path())?;
    let expected_digest = settings::content_sha256(&original);
    let inputs = launch::UpdateInputs::capture(&paths.config_dir)?;
    let mut cfg =
        NeonConfig::from_install(&original, &paths.config_dir).map_err(|e| e.to_string())?;
    let previous = provision::Versions::load(paths, false)?;
    if offline && !install_files_complete(paths) {
        return Err(
            "Offline update needs a complete Neon installation; run neon install or neon update online first"
                .into(),
        );
    }
    if let Some(ch) = channel {
        cfg.updates.channel = match ch {
            CliChannel::Stable => UpdateChannel::Stable,
            CliChannel::Beta => UpdateChannel::Beta,
        };
    }
    let repair = matches!(mutation, Some(MutationPlan::Update { repair: true, .. }));
    if !suppress_header(no_header) {
        ui::header(if repair {
            "Repairing Neon"
        } else if offline {
            "Applying local configuration"
        } else {
            "Updating Neon"
        });
        ui::subtitle(&format!(
            "{} · {}",
            provision::current_release_target().0,
            paths.root_dir.display()
        ));
    }
    ui::bootstrap_summaries();
    let resolved = if offline {
        None
    } else if let Some(MutationPlan::Update { release, .. }) = mutation {
        Some(release.clone())
    } else {
        let release = provision::resolve_release(cfg.updates.channel)?;
        ui::clear_live();
        Some(release)
    };
    let validate = || -> Result<(), String> {
        if settings::read(&paths.neon_toml_path())? != original
            || launch::UpdateInputs::capture(&paths.config_dir)? != inputs
            || provision::Versions::load(paths, false)? != previous
        {
            return Err("Settings or release receipt changed during update. Retry.".into());
        }
        Ok(())
    };
    validate()?;
    if let Some(release) = &resolved {
        previous.require_release_checksum(&release.tag, &release.expected_hash)?;
        if mutation.is_none()
            && update_requires_consent(
                &previous,
                release,
                channel,
                load_existing_config(paths)?.updates.channel,
            )
            && !yes
        {
            return Err("This release change requires confirmation. Run neon update again to review the exact target.".into());
        }
    }
    let same_release_intact = resolved.as_ref().is_some_and(|release| {
        !force
            && !repair
            && channel.is_none()
            && BUILD_TAG == release.tag
            && previous.release_tag() == Some(release.tag.as_str())
            && previous
                .source("neon")
                .is_some_and(|hash| hash.eq_ignore_ascii_case(&release.expected_hash))
            && install_files_complete(paths)
            && Manifest::from_json_str(provision::EMBEDDED_MANIFEST).is_ok_and(|manifest| {
                previous.distribution_intact(paths, &manifest, cfg.effective_tier())
            })
            && launch::script_opts_intact(&paths.config_dir)
            && launch::script_opts_match(&paths.config_dir, &cfg)
            && !launch::drifted(&paths.config_dir.join("mpv.conf"))
            && !launch::drifted(&paths.config_dir.join("input.conf"))
    });
    let staging = atomic::staging(&paths.root_dir)?;
    let _cleanup = Cleanup(staging.clone());
    let mut runtime_review = None;
    if same_release_intact {
        let manifest =
            Manifest::from_json_str(provision::EMBEDDED_MANIFEST).map_err(|e| e.to_string())?;
        let mut versions = previous.clone();
        let rt = provision::provision_runtime_binaries(
            &manifest,
            hardware::detect_avx2(),
            paths,
            &staging,
            &mut versions,
        )?;
        if rt.downloaded_count == 0 {
            validate()?;
            if rt.alternate_runtime_count > 0
                && !previous.distribution_intact(paths, &manifest, cfg.effective_tier())
            {
                return Err("Managed files changed during runtime review. Retry.".into());
            }
            let tag = &resolved.as_ref().expect("same release resolved").tag;
            ui::phase_done("Release", &format!("{tag} (up to date)"));
            ui::phase_done("Runtime", &format_runtime_summary(&rt));
            if launch::sync_locked(paths)? {
                ui::phase_done("Config", "applied local edits");
            }
            ui::outro(if rt.alternate_runtime_count == 0 {
                "Already up to date."
            } else {
                "Release up to date. Verified alternate runtime retained."
            });
            return Ok(());
        }
        runtime_review = Some((versions, rt));
    }
    let mut pending_receipt = None;
    if !offline {
        for dir in ["fonts", "shaders"] {
            std::fs::create_dir(staging.join(dir))
                .map_err(|e| format!("mkdir {}: {e}", staging.join(dir).display()))?;
        }
        let release = staging.join("bundle");
        let (mut versions, reviewed_runtime) = if let Some((versions, rt)) = runtime_review {
            (versions, Some(rt))
        } else {
            (provision::Versions::load(paths, force)?, None)
        };
        let rel = provision::fetch_and_stage_neon_release(
            resolved.as_ref().expect("resolved when online"),
            &release,
            &paths.root_dir,
            &mut versions,
        )?;
        let target = &resolved.as_ref().expect("resolved when online").tag;
        let rel_summary = release_transfer_summary(previous.release_tag(), target, &rel);
        ui::phase_done("Release", &rel_summary);
        stage_bundled_plugin_and_ui(paths, Some(&release), &staging)?;
        let raw = std::fs::read_to_string(release.join("manifest.json"))
            .map_err(|e| format!("Missing release manifest: {e}"))?;
        let manifest = Manifest::from_json_str(&raw)
            .map_err(|e| format!("parse {}: {e}", release.join("manifest.json").display()))?;
        let rt = match reviewed_runtime {
            Some(rt) => rt,
            None => provision::provision_runtime_binaries(
                &manifest,
                hardware::detect_avx2(),
                paths,
                &staging,
                &mut versions,
            )?,
        };
        if rt.count > 0 {
            ui::phase_done("Runtime", &format_runtime_summary(&rt));
        }
        let assets =
            provision::provision_manifest_assets(&manifest, &staging, paths, &mut versions)?;
        ui::phase_done("Assets", &format_assets_summary(&assets));
        pending_receipt = Some(versions);
        let bin = if cfg!(windows) { "neon.exe" } else { "neon" };
        std::fs::rename(release.join(bin), staging.join("manager"))
            .map_err(|e| format!("rename {}: {e}", release.join(bin).display()))?;
    }
    ui::status_live("Config", "compiling and snapshotting...");
    if channel.is_some() {
        settings::stage(paths, &staging, &cfg, &["updates.channel"])?;
    }
    if offline {
        if let Err(error) = provision::require_profile_shaders(paths, cfg.effective_tier()) {
            ui::phase_warn("Quality profile", &error);
        }
        compile_stage(&cfg, paths, &staging)?;
    } else {
        validate()?;
        target_compile(paths, &staging)?;
        if let Some(mut versions) = pending_receipt {
            versions.record_bundle(&staging, paths.plugin_filename)?;
            versions.save(&staging)?;
        }
    }
    validate()?;
    let snap = atomic::create_snapshot(&paths.root_dir, &paths.config_dir)?;
    validate()?;
    atomic::apply_staged_config_with_revision(
        &staging,
        &paths.root_dir,
        &paths.config_dir,
        &expected_digest,
        &inputs.binding_digest(),
    )?;
    atomic::prune_after_snapshot(&paths.root_dir, &snap)?;
    let snap_name = snap.file_name().map_or_else(
        || snap.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    );
    ui::phase_done("Config", &format!("applied (snapshot {snap_name})"));

    if !offline && (!explicit_dir || platform::is_registered_install(&paths.root_dir)) {
        ui::status_live("Desktop", "refreshing file associations...");
        match platform::register_file_associations(paths) {
            Ok(()) => ui::phase_done("Desktop", "refreshed desktop integration"),
            Err(e) => ui::phase_warn(
                "Desktop",
                &format!("incomplete: {e}. Retry with the installed manager's register command"),
            ),
        }
    }

    ui::outro(if repair {
        "Neon repaired. Your preferences are intact."
    } else if offline {
        "Configuration updated. Installed release unchanged."
    } else {
        "Update complete."
    });
    Ok(())
}

fn cmd_recover(paths: &InstallPaths, action: &RecoveryAction) -> Result<ExitCode, String> {
    match action {
        RecoveryAction::Journal { yes } => {
            let plan = atomic::inspect_journal_quarantine(paths)?;
            let lines = [
                format!("Target: {}", paths.root_dir.display()),
                format!("Archive: {}", plan.destination.display()),
                "Current files and all recovery backups will be kept.".into(),
                "This does not repair the installation. Verify and repair it afterward.".into(),
            ];
            if !approval::confirm(
                "Archive the invalid transaction journal?",
                &lines,
                "Archive journal",
                *yes,
                false,
            )? {
                ui::error_line("Cancelled. Journal kept.");
                return Ok(ExitCode::from(130));
            }
            let _guard = atomic::lock(&paths.root_dir)?;
            let _player = atomic::lock_closed_player(
                &paths.config_dir,
                "quarantining the transaction journal",
            )?;
            atomic::quarantine_reviewed_journal(paths, &plan)?;
            ui::phase_done(
                "Journal",
                &format!("preserved at {}", plan.destination.display()),
            );
            ui::outro(
                "Journal archived; installation not repaired. Run neon doctor, then neon repair or restore a verified snapshot.",
            );
        }
        RecoveryAction::Ownership { yes } => {
            if atomic::has_transaction_journal(&paths.root_dir) {
                return Err(
                    "A transaction journal exists. Recover it before reconstructing ownership."
                        .into(),
                );
            }
            let plan = atomic::inspect_ownership_recovery(paths)?;
            let mut lines = vec![
                format!("Target: {}", paths.root_dir.display()),
                format!(
                    "Record {} verified components. No existing files will be overwritten or removed.",
                    plan.count()
                ),
            ];
            if !plan.unverified.is_empty() {
                lines.push(format!(
                    "Keep {} unverified files outside Neon ownership:",
                    plan.unverified.len()
                ));
                lines.extend(plan.unverified.iter().map(|name| format!("  {name}")));
            }
            if !approval::confirm(
                "Reconstruct the missing ownership receipt?",
                &lines,
                "Record verified ownership",
                *yes,
                false,
            )? {
                ui::error_line("Cancelled. Ownership unchanged.");
                return Ok(ExitCode::from(130));
            }
            let _guard = atomic::lock(&paths.root_dir)?;
            let _player =
                atomic::lock_closed_player(&paths.config_dir, "reconstructing ownership")?;
            if atomic::has_transaction_journal(&paths.root_dir) {
                return Err("A transaction appeared during review. Retry after recovery.".into());
            }
            atomic::restore_reviewed_ownership(paths, &plan)?;
            ui::phase_done(
                "Ownership",
                &format!("{} verified components recorded", plan.count()),
            );
            for name in &plan.unverified {
                ui::phase_info("Kept", &format!("Unverified: {name}"));
            }
            ui::outro("Ownership reconstructed. Run neon doctor to review installation health.");
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn cmd_rollback(paths: &InstallPaths, snapshot: Option<&str>) -> Result<(), String> {
    let snaps = atomic::list_snapshots(&paths.root_dir);
    match snapshot {
        Some(name)
            if !snaps
                .iter()
                .any(|p| p.file_name().and_then(|n| n.to_str()) == Some(name)) =>
        {
            return Err(format!("Snapshot '{name}' not found"));
        }
        None if snaps.is_empty() => {
            return Err("No snapshots available to roll back".into());
        }
        _ => {}
    }
    ui::header("Neon Rollback");
    let restored = atomic::rollback(&paths.root_dir, &paths.config_dir, snapshot, |stage| {
        target_compile(paths, stage)
            .map_err(|e| format!("Cannot restore this release with your current settings. {e}"))
    })?;
    ui::phase_done("Snapshot", &format!("restored {}", restored.display()));
    ui::outro("Rollback complete.");
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CalibrationApply {
    Applied,
    AppliedPartial,
    Cancelled,
    TimedOut,
    Incomplete,
    Terminated,
}

fn validate_existing_config(paths: &InstallPaths) -> Result<(), String> {
    let toml_path = paths.neon_toml_path();
    if toml_path.is_file() {
        let raw = settings::read(&toml_path)?;
        NeonConfig::from_install(&raw, &paths.config_dir)
            .map_err(|e| format!("parse {}: {e}", toml_path.display()))?;
    }
    Ok(())
}

fn apply_calibration(
    paths: &InstallPaths,
    hw: &HardwareProfile,
    mode: neon_core::workload::WorkloadMode,
    depth: neon_core::workload::SampleDepth,
) -> Result<CalibrationApply, String> {
    validate_existing_config(paths)?;
    let current = || config_revision(paths);
    let initial = current()?;
    let schema = neon_core::config::sparse::SparseConfig::from_toml_str(&initial.0)
        .map_err(|e| e.to_string())?
        .schema_version;
    let standard = mode.is_base();
    if standard && depth != neon_core::workload::SampleDepth::Eight {
        return Err("Run standard 8-bit calibration first; choose --workload anime-upscale-720p --bit-depth 10 or another matching targeted workload.".into());
    }
    if !standard {
        if schema != 2 {
            return Err(
                "Run neon config migrate --apply before adding workload measurements.".into(),
            );
        }
        let base = if crate::power_source::probe_power_source()
            == neon_core::governor::PowerSource::Battery
        {
            neon_core::workload::Workload::load_battery(&paths.config_dir)
        } else {
            neon_core::workload::Workload::load(&paths.config_dir)
        };
        if base.is_none() {
            return Err(
                "Run neon calibrate for this power mode before adding targeted workloads.".into(),
            );
        }
    }
    let mut result = match calibrate::run_calibration(paths, hw, mode, depth, schema == 2)? {
        calibrate::CalibrationOutcome::Completed(result) => result,
        calibrate::CalibrationOutcome::Cancelled => {
            ui::phase_info("Calibration", "cancelled; settings unchanged");
            return Ok(CalibrationApply::Cancelled);
        }
        calibrate::CalibrationOutcome::TimedOut => {
            ui::phase_warn("Calibration", "timed out; settings unchanged");
            return Ok(CalibrationApply::TimedOut);
        }
        calibrate::CalibrationOutcome::Incomplete(reason) => {
            ui::phase_warn("Calibration", &format!("{reason}; settings unchanged"));
            return Ok(CalibrationApply::Incomplete);
        }
        calibrate::CalibrationOutcome::Terminated => {
            ui::phase_warn("Calibration", "terminated; settings unchanged");
            return Ok(CalibrationApply::Terminated);
        }
    };
    let mut cfg = load_existing_config(paths)?;
    if !result.used_live_benchmark {
        ui::phase_warn("Calibration", &result.summary_detail);
        return Ok(CalibrationApply::Incomplete);
    }
    if current()? != initial {
        return Err("Settings changed during calibration. Run neon calibrate again.".into());
    }
    if result.profile.is_none()
        && neon_core::config::sparse::SparseConfig::from_toml_str(&initial.0)
            .map_err(|e| e.to_string())?
            .schema_version
            == 2
    {
        ui::phase_warn(
            "Calibration",
            "Both frame rates are required. Settings unchanged.",
        );
        return Ok(CalibrationApply::Incomplete);
    }
    let previous = if result.battery {
        neon_core::workload::Workload::load_battery(&paths.config_dir)
    } else {
        neon_core::workload::Workload::load(&paths.config_dir)
    };
    if let Some(issue) = previous.as_ref().and_then(|p| p.matrix_issue.as_deref()) {
        ui::phase_warn("Calibration", issue);
    }
    if let (Some(fresh), Some(prior)) = (result.profile.as_mut(), previous.as_ref()) {
        let prior_record = if standard {
            Some(prior)
        } else {
            prior
                .additional
                .iter()
                .find(|record| record.mode == mode && record.bit_depth == depth)
        };
        if let Some(prior_record) = prior_record
            && calibrate::retain_verified_rates(
                fresh,
                prior_record,
                result.cinema_inconclusive,
                result.fast_inconclusive,
            )
        {
            result.chosen_tier = fresh.cinema;
            ui::phase_info(
                "Calibration",
                "Retained compatible prior rate evidence where this comparison was inconclusive.",
            );
        }
    }
    let partial = result.cinema_inconclusive || result.fast_inconclusive;
    if partial {
        let rates = match (result.cinema_inconclusive, result.fast_inconclusive) {
            (true, true) => "24 and 60 fps",
            (true, false) => "24 fps",
            (false, true) => "60 fps",
            (false, false) => unreachable!(),
        };
        ui::phase_warn(
            "Partial comparison",
            &format!(
                "{rates}: unmeasured upper tiers have not been rejected. Saving only verified evidence and conservative caps."
            ),
        );
    }
    if let Some(measurement) = result.profile.take() {
        if standard {
            let mut base = measurement;
            if let Some(previous) = previous {
                let mut retained = 0;
                let mut prior_records = previous.additional.clone();
                if previous.mode == neon_core::workload::WorkloadMode::Standard
                    && !previous.invalid_base
                {
                    let mut legacy = previous;
                    legacy.matrix_version = 1;
                    legacy.additional.clear();
                    prior_records.push(legacy);
                }
                for record in prior_records {
                    if base.additional.iter().any(|fresh| {
                        fresh.mode == record.mode && fresh.bit_depth == record.bit_depth
                    }) {
                        continue;
                    }
                    if base.merge_measurement(record).is_err() {
                        ui::phase_info("Calibration", "Incompatible prior measurement not reused.");
                    } else {
                        retained += 1;
                    }
                }
                if retained > 0 {
                    ui::phase_info(
                        "Retained",
                        &format!("{retained} previous compatible workload records"),
                    );
                }
            }
            result.profile = Some(base);
        } else {
            let mut base = previous
                .ok_or("Power mode or calibration changed; run standard calibration first.")?;
            base.merge_measurement(measurement).map_err(str::to_owned)?;
            result.profile = Some(base);
        }
    }
    if !standard {
        let matrix = result
            .profile
            .as_ref()
            .ok_or("No targeted measurement; previous settings kept.")?;
        let measured = matrix
            .additional
            .iter()
            .find(|record| record.mode == mode && record.bit_depth == depth)
            .ok_or("Targeted measurement missing")?;
        ui::phase_info("Measured", &measured.summary());
        ui::phase_info(
            "Calibration",
            &format!(
                "{} workload records retained for this power mode.",
                matrix.additional.len() + 1
            ),
        );
    }
    if standard
        && let Some(command) = result
            .profile
            .as_ref()
            .and_then(neon_core::workload::Workload::chroma_followup)
    {
        ui::phase_info(
            "Lighter 720p",
            &format!("Measure chroma separately: {command}"),
        );
    }
    if result.battery {
        let Some(profile) = result.profile else {
            return Ok(CalibrationApply::Incomplete);
        };
        let stage = atomic::staging(&paths.root_dir)?;
        let _cleanup = Cleanup(stage.clone());
        stage_calibration_records(paths, &stage, &profile, true, standard)?;
        if current()? != initial {
            return Err("Settings changed during calibration. Run neon calibrate again.".into());
        }
        atomic::apply_staged_config_with_revision(
            &stage,
            &paths.root_dir,
            &paths.config_dir,
            &settings::content_sha256(&initial.0),
            &initial.1.binding_digest(),
        )?;
        ui::phase_done(
            "Battery",
            &format!(
                "24 fps · {}{}    60 fps · {}{}",
                profile.cinema.as_str(),
                if profile.cinema_tight { " (tight)" } else { "" },
                profile.fast.as_str(),
                if profile.fast_qualified == Some(false) {
                    " (safety cap; not qualified)"
                } else {
                    ""
                }
            ),
        );
        if standard && !profile.additional.is_empty() {
            ui::phase_info(
                "Workloads",
                &format!(
                    "{} records · peak {}",
                    profile.additional.len() + 1,
                    profile.maximum_tier().as_str()
                ),
            );
        }
        return Ok(if partial {
            CalibrationApply::AppliedPartial
        } else {
            CalibrationApply::Applied
        });
    }
    let prev_tier = cfg.hardware.calibrated_tier;
    cfg.hardware.calibrated_tier = result.profile.as_ref().map_or(
        result.chosen_tier,
        neon_core::workload::Workload::maximum_tier,
    );
    apply_config_transaction(
        paths,
        &cfg,
        true,
        result.profile.as_ref(),
        standard,
        &initial,
    )?;
    if standard && let Some(profile) = result.profile.as_ref() {
        if profile.fast_qualified == Some(false) {
            ui::phase_warn("60 fps", "Lite safety cap · not qualified");
        } else {
            ui::phase_info(
                "60 fps",
                &format!(
                    "{} · {}×{} · {}",
                    profile.fast.as_str(),
                    profile.width,
                    profile.height,
                    profile.api
                ),
            );
        }
    }

    let summary = match result.profile.as_ref() {
        Some(profile) if standard && !profile.additional.is_empty() => format!(
            "{} workload records · standard {} · peak {} ({})",
            profile.additional.len() + 1,
            profile.cinema.as_str(),
            profile.maximum_tier().as_str(),
            result.summary_detail,
        ),
        _ => format!(
            "{} ({})",
            result.chosen_tier.as_str(),
            result.summary_detail
        ),
    };
    if partial {
        ui::phase_info("Calibration", &summary);
    } else {
        ui::phase_done("Calibration", &summary);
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
    Ok(if partial {
        CalibrationApply::AppliedPartial
    } else {
        CalibrationApply::Applied
    })
}

fn cmd_calibrate(
    paths: &InstallPaths,
    mode: neon_core::workload::WorkloadMode,
    depth: neon_core::workload::SampleDepth,
) -> Result<ExitCode, String> {
    load_existing_config(paths)?;
    ui::header("Neon Calibrate");
    let hw = HardwareProfile::detect();
    match apply_calibration(paths, &hw, mode, depth)? {
        CalibrationApply::Applied => {
            ui::outro("Calibration applied.");
            Ok(ExitCode::SUCCESS)
        }
        CalibrationApply::AppliedPartial => {
            ui::outro("Partial calibration applied. Unmeasured tiers remain unknown.");
            Ok(ExitCode::SUCCESS)
        }
        CalibrationApply::Cancelled => {
            ui::outro("Calibration cancelled.");
            Ok(ExitCode::from(130))
        }
        CalibrationApply::TimedOut => {
            ui::outro("Calibration timed out. Settings unchanged.");
            Ok(ExitCode::FAILURE)
        }
        CalibrationApply::Incomplete => {
            ui::outro("Calibration did not finish. Settings unchanged.");
            Ok(ExitCode::FAILURE)
        }
        CalibrationApply::Terminated => {
            ui::outro("Calibration terminated. Settings unchanged.");
            Ok(ExitCode::from(143))
        }
    }
}

fn stage_calibration_records(
    paths: &InstallPaths,
    stage: &std::path::Path,
    profile: &neon_core::workload::Workload,
    battery: bool,
    standard: bool,
) -> Result<(), String> {
    use neon_core::workload::{BATTERY_MATRIX, CALIBRATION_MATRIX};
    let (primary, companion) = if battery {
        ("neon-battery.json", BATTERY_MATRIX)
    } else {
        ("neon-calibration.json", CALIBRATION_MATRIX)
    };
    let base = if standard {
        let bytes = profile.base_bytes().map_err(|e| e.to_string())?;
        std::fs::write(stage.join(primary), &bytes).map_err(|e| e.to_string())?;
        bytes
    } else {
        atomic::read_regular_text(&paths.config_dir.join(primary), 1024)
            .map_err(|e| e.to_string())?
            .into_bytes()
    };
    if !profile.additional.is_empty()
        || paths
            .config_dir
            .join(companion)
            .try_exists()
            .map_err(|e| e.to_string())?
    {
        std::fs::write(
            stage.join(companion),
            profile.matrix_bytes(&base).map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn config_revision(paths: &InstallPaths) -> Result<(String, launch::UpdateInputs), String> {
    Ok((
        settings::read(&paths.neon_toml_path())?,
        launch::UpdateInputs::capture(&paths.config_dir)?,
    ))
}

fn apply_config_transaction(
    paths: &InstallPaths,
    cfg: &NeonConfig,
    write_toml: bool,
    profile: Option<&neon_core::workload::Workload>,
    standard: bool,
    expected: &(String, launch::UpdateInputs),
) -> Result<(), String> {
    if config_revision(paths)? != *expected {
        return Err("Settings changed during apply; retry from the updated file.".into());
    }
    let staging = atomic::staging(&paths.root_dir)?;
    let _cleanup = Cleanup(staging.clone());
    if write_toml {
        if neon_core::config::sparse::SparseConfig::from_toml_str(&expected.0)
            .map_err(|e| e.to_string())?
            .schema_version
            == 2
        {
            if let Some(profile) = profile {
                stage_calibration_records(paths, &staging, profile, false, standard)?;
            } else {
                settings::save_machine(&staging, cfg)?;
            }
        } else {
            settings::stage(paths, &staging, cfg, &["hardware.calibrated_tier"])?;
        }
    }
    compile_stage(cfg, paths, &staging)?;
    if config_revision(paths)? != *expected {
        return Err("Settings changed during apply; retry from the updated file.".into());
    }
    atomic::apply_staged_config_with_revision(
        &staging,
        &paths.root_dir,
        &paths.config_dir,
        &settings::content_sha256(&expected.0),
        &expected.1.binding_digest(),
    )
}

fn cmd_apply(paths: &InstallPaths) -> Result<(), String> {
    settings::check_missing_config(paths)?;
    let expected = config_revision(paths)?;
    let cfg = NeonConfig::from_install(&expected.0, &paths.config_dir)
        .map_err(|e| format!("parse {}: {e}", paths.neon_toml_path().display()))?;
    ui::header("Neon Apply");
    if atomic::has_install_marker(&paths.root_dir, &paths.config_dir)
        && let Err(error) = provision::require_profile_shaders(paths, cfg.effective_tier())
    {
        ui::phase_warn("Quality profile", &error);
    }
    apply_config_transaction(paths, &cfg, false, None, true, &expected)?;
    ui::phase_done(
        "Config",
        &format!("applied neon.toml to {}", paths.config_dir.display()),
    );
    ui::outro("Configuration updated.");
    Ok(())
}

fn cmd_preset(paths: &InstallPaths, name: CliPreset) -> Result<(), String> {
    ui::header("Neon Preset");
    let (preset, label) = match name {
        CliPreset::Default => (InputPreset::Default, "Default"),
        CliPreset::Potplayer => (InputPreset::Potplayer, "PotPlayer"),
    };
    if settings::set_preset(paths, preset)? {
        ui::outro(&format!("{label} preset saved. Reopen Neon to apply it."));
    } else {
        ui::outro(&format!(
            "{label} preset already selected. Nothing changed."
        ));
    }
    Ok(())
}

fn cmd_register(paths: &InstallPaths) -> Result<(), String> {
    if !atomic::has_install_marker(&paths.root_dir, &paths.config_dir) {
        return Err(format!(
            "No Neon installation found at {}; run neon install first",
            paths.root_dir.display()
        ));
    }
    ui::header("Neon Register");
    platform::register_file_associations(paths)?;
    ui::phase_done("Desktop", "registered app entry and file associations");
    ui::outro("Registration complete.");
    Ok(())
}

fn cmd_default_apps(paths: &InstallPaths) -> Result<(), String> {
    if !atomic::has_install_marker(&paths.root_dir, &paths.config_dir) {
        return Err(format!(
            "No Neon installation found at {}; run neon install first",
            paths.root_dir.display()
        ));
    }
    ui::header("Neon Default Apps");
    platform::register_file_associations(paths)?;
    ui::phase_done("Desktop", "registered app and supported file types");
    ui::outro(platform::open_default_apps()?);
    Ok(())
}

fn cmd_doctor(paths: &InstallPaths, markdown: bool, json: bool, share: bool) -> ExitCode {
    let report = doctor::run_doctor(paths);
    if share {
        println!("{}", report.share());
    } else if json {
        if let Ok(s) = serde_json::to_string_pretty(&report) {
            ui::print_text(&format!("{s}\n"));
        }
    } else if markdown {
        ui::print_text(&format!("{}\n", report.format_markdown()));
    } else {
        ui::print_text(&report.format_table());
    }
    if report.has_failures() {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

fn blocked_by_file(path: &Path) -> bool {
    path.ancestors().skip(1).any(|ancestor| {
        std::fs::symlink_metadata(ancestor).is_ok()
            && !std::fs::metadata(ancestor).is_ok_and(|meta| meta.is_dir())
    })
}

fn remove_path(path: &Path, failures: &mut Vec<String>) {
    let meta = match std::fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && !blocked_by_file(path) => return,
        Err(e) => {
            failures.push(format!("{}: {e}", path.display()));
            return;
        }
    };
    if !meta.is_file() || atomic::regular_file_metadata(path).is_err() {
        failures.push(format!(
            "Refusing to remove a non-regular file: {}",
            path.display()
        ));
        return;
    }
    let res = std::fs::remove_file(path);
    if let Err(e) = res
        && e.kind() != std::io::ErrorKind::NotFound
    {
        failures.push(format!("{}: {e}", path.display()));
    }
}

fn remove_prefixed_entries(dir: &Path, failures: &mut Vec<String>) {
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
            .is_some_and(atomic::is_orphan_name);
        if matched {
            remove_dir_if_empty(&p);
            if p.is_dir() {
                ui::phase_info(
                    "Files",
                    &format!("unverified directory kept: {}", p.display()),
                );
            }
        }
    }
}

#[cfg(target_os = "windows")]
fn schedule_windows_self_cleanup(
    root_dir: &Path,
    expected: Option<&str>,
    guard: &atomic::ManagerLock,
) -> Result<bool, String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const DETACHED_PROCESS: u32 = 0x0000_0008;

    let manager = root_dir.join("neon.exe");
    let verified = match atomic::regular_file_metadata(&manager) {
        Ok(None) => return Ok(false),
        Ok(Some(_)) => expected.is_some_and(|hash| {
            provision::digest(&manager).is_ok_and(|actual| actual.eq_ignore_ascii_case(hash))
        }),
        Err(_) => false,
    };
    if !verified {
        ui::phase_warn(
            "Binary",
            &format!(
                "manager kept at {} (not verified by installation receipt; remove it manually)",
                manager.display()
            ),
        );
        return Ok(false);
    }

    let root = root_dir.canonicalize().map_err(|e| e.to_string())?;
    let exe = std::env::current_exe()
        .and_then(|path| path.canonicalize())
        .map_err(|e| format!("locate running manager: {e}"))?;
    let installed = manager.canonicalize().map_err(|e| e.to_string())?;
    if exe != installed {
        std::fs::remove_file(&manager).map_err(|e| format!("remove manager: {e}"))?;
        ui::phase_done("Binary", &format!("removed {}", manager.display()));
        return Ok(false);
    }

    let root = root.to_str().ok_or("Install path is not valid Unicode")?;
    let root = if let Some(unc) = root.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc}")
    } else {
        root.strip_prefix(r"\\?\").unwrap_or(root).to_owned()
    };
    let token = match guard.prepare_cleanup_token() {
        Ok(token) => token,
        Err(error) => {
            ui::phase_warn(
                "Binary",
                &format!("{error}; remove neon.exe manually after closing Neon"),
            );
            return Ok(false);
        }
    };
    let scheduled = platform::system_command("WindowsPowerShell/v1.0/powershell.exe")?
        .current_dir(std::env::temp_dir())
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            include_str!("windows_cleanup.ps1"),
        ])
        .env("NEON_CLEANUP_ROOT", root)
        .env("NEON_CLEANUP_PID", std::process::id().to_string())
        .env("NEON_CLEANUP_TOKEN", token)
        .env(
            "NEON_CLEANUP_DIGEST",
            expected.ok_or("Missing manager receipt")?,
        )
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW | DETACHED_PROCESS)
        .spawn();
    if let Err(error) = scheduled {
        ui::phase_warn(
            "Binary",
            &format!(
                "could not schedule removal ({error}); remove neon.exe manually after closing Neon"
            ),
        );
        return Ok(false);
    }
    Ok(true)
}

fn remove_dir_if_empty(dir: &Path) {
    if UninstallIdentity::capture(dir).is_ok()
        && std::fs::read_dir(dir).is_ok_and(|mut it| it.next().is_none())
    {
        let _ = std::fs::remove_dir(dir);
    }
}

fn uninstall_outro(
    purge_user: bool,
    root_dir: &Path,
    config_dir: &Path,
    pending_manager: bool,
) -> String {
    let pending = if pending_manager {
        " Manager removal is scheduled after exit."
    } else {
        ""
    };
    if !purge_user {
        return format!(
            "Neon managed files removed from {}; user files kept in {}.{pending}",
            root_dir.display(),
            config_dir.display()
        );
    }
    let additional = match std::fs::read_dir(root_dir) {
        Ok(entries) => entries.into_iter().any(|entry| {
            entry.is_err()
                || entry.is_ok_and(|entry| {
                    entry.file_name() != atomic::ROOT_MANAGER_LOCK
                        && !(pending_manager && entry.file_name() == atomic::manager_filename())
                })
        }),
        Err(error) => error.kind() != std::io::ErrorKind::NotFound,
    };
    if additional {
        format!(
            "Neon uninstalled from {}; additional or unverified files remain.{pending}",
            root_dir.display()
        )
    } else {
        format!("Neon uninstalled from {}.{pending}", root_dir.display())
    }
}

#[derive(Debug, PartialEq, Eq)]
struct UninstallPlan {
    managed: Vec<PathBuf>,
    user: Vec<PathBuf>,
    internal: Vec<PathBuf>,
    deferred: Vec<PathBuf>,
    prune_dirs: Vec<PathBuf>,
}

enum ReviewDecision {
    Cancelled,
    Approved(Box<MutationPlan>),
}

enum MutationPlan {
    Uninstall {
        purge: bool,
        receipt: Option<atomic::OwnershipReceipt>,
        versions_digest: Option<String>,
        plan: UninstallPlan,
        identity: (UninstallIdentity, UninstallIdentity),
        host: bool,
        path_manager: Option<atomic::PathManagerStatus>,
    },
    Rollback {
        chosen: PathBuf,
        inventory: String,
        versions: provision::Versions,
    },
    Update {
        release: provision::ReleaseRef,
        settings: String,
        inputs: launch::UpdateInputs,
        versions: provision::Versions,
        repair: bool,
    },
}

#[derive(Debug, PartialEq, Eq)]
struct UninstallIdentity {
    canonical: PathBuf,
    #[cfg(unix)]
    device_inode: (u64, u64),
    #[cfg(windows)]
    directory: windows_directory::DirectoryIdentity,
}

impl UninstallIdentity {
    fn capture(path: &Path) -> Result<Self, String> {
        let meta = std::fs::symlink_metadata(path).map_err(|e| e.to_string())?;
        #[cfg(windows)]
        let redirected = {
            use std::os::windows::fs::MetadataExt;
            meta.file_attributes() & 0x400 != 0
        };
        #[cfg(unix)]
        let redirected = meta.is_symlink();
        if redirected || !meta.is_dir() {
            return Err(format!(
                "Refusing redirected or blocked install directory: {}",
                path.display()
            ));
        }
        Ok(Self {
            canonical: path.canonicalize().map_err(|e| e.to_string())?,
            #[cfg(unix)]
            device_inode: {
                use std::os::unix::fs::MetadataExt;
                (meta.dev(), meta.ino())
            },
            #[cfg(windows)]
            directory: windows_directory::DirectoryIdentity::capture(path)
                .map_err(|e| format!("Cannot identify install directory: {e}"))?,
        })
    }
}

fn uninstall_review(
    paths: &InstallPaths,
    purge: bool,
    explicit_dir: bool,
) -> Result<MutationPlan, String> {
    if !atomic::has_install_marker(&paths.root_dir, &paths.config_dir) {
        return Err(format!(
            "No Neon installation found at {}",
            paths.root_dir.display()
        ));
    }
    let identity = (
        UninstallIdentity::capture(&paths.root_dir)?,
        UninstallIdentity::capture(&paths.config_dir)?,
    );
    let receipt = atomic::require_install_ownership(&paths.config_dir)?;
    let versions_path = paths.config_dir.join("installed-versions.json");
    let versions_digest = atomic::regular_file_metadata(&versions_path)
        .map_err(|e| e.to_string())?
        .map(|_| provision::digest(&versions_path))
        .transpose()?;
    let known = if receipt.is_none() {
        atomic::known_managed_files(&paths.config_dir)
    } else {
        Vec::new()
    };
    let host = !explicit_dir || platform::is_registered_install(&paths.root_dir);
    let path_manager = if host {
        atomic::path_manager_status(&paths.root_dir, receipt.is_some())
    } else {
        None
    };
    let plan = uninstall_plan(paths, purge, receipt.as_ref(), &known, cfg!(windows));
    atomic::validate_destination_ancestors(
        &paths.root_dir,
        &paths.root_dir.join("snapshots/entry"),
    )?;
    for target in plan
        .managed
        .iter()
        .chain(&plan.user)
        .chain(&plan.internal)
        .chain(&plan.deferred)
    {
        atomic::validate_destination_ancestors(&paths.root_dir, target)?;
    }
    Ok(MutationPlan::Uninstall {
        purge,
        receipt,
        versions_digest,
        plan,
        identity,
        host,
        path_manager,
    })
}

fn print_uninstall_preview(
    paths: &InstallPaths,
    purge: bool,
    explicit_dir: bool,
) -> Result<(), String> {
    if atomic::has_transaction_journal(&paths.root_dir) {
        return Err("An update is incomplete. Run neon doctor or neon update to recover before uninstalling.".into());
    }
    let MutationPlan::Uninstall {
        plan,
        host,
        path_manager,
        receipt,
        ..
    } = uninstall_review(paths, purge, explicit_dir)?
    else {
        unreachable!()
    };
    ui::header("Neon Uninstall Preview");
    ui::phase_info("Target", &paths.root_dir.display().to_string());
    for target in plan
        .managed
        .iter()
        .chain(&plan.user)
        .chain(&plan.internal)
        .chain(&plan.deferred)
    {
        if atomic::regular_file_metadata(target)
            .map_err(|error| error.to_string())?
            .is_some()
        {
            ui::phase_info("Remove", &target.display().to_string());
        }
    }
    let manager = paths.root_dir.join(atomic::manager_filename());
    if receipt.is_some()
        && provision::Versions::read_receipt(paths)?.is_some_and(|v| {
            v.recorded_digest("neon").is_some_and(|expected| {
                provision::digest(&manager)
                    .is_ok_and(|actual| actual.eq_ignore_ascii_case(expected))
            })
        })
    {
        ui::phase_info(
            "Remove",
            &format!("{} (after exit if running)", manager.display()),
        );
    }
    if let Some(status) = path_manager
        && status.owned
        && status.present
    {
        ui::phase_info(
            "Remove",
            &format!("Verified PATH manager {}", status.manager.display()),
        );
    }
    ui::phase_info(
        "Remove",
        "Verified snapshots and empty manager-created directories",
    );
    if host {
        ui::phase_info(
            "Desktop",
            "Remove only verified Neon launchers, registration and PATH integration",
        );
    }
    if !purge {
        ui::phase_info(
            "Keep",
            "Preferences, calibration, overrides, history and saved moments",
        );
    }
    ui::phase_info(
        "Keep",
        "Current system default choices, media, unverified files and the coordination lock",
    );
    ui::outro("Preview only. No files or registration changed.");
    Ok(())
}

impl MutationPlan {
    fn revalidate(&self, paths: &InstallPaths, explicit_dir: bool) -> Result<(), String> {
        if atomic::has_transaction_journal(&paths.root_dir) {
            return Err("Installation changed or a transaction is pending. Nothing was removed; recover with neon update first.".into());
        }
        let same = match self {
            Self::Uninstall {
                purge,
                receipt,
                versions_digest,
                plan,
                identity,
                host,
                path_manager,
            } => {
                let Self::Uninstall {
                    receipt: next_receipt,
                    versions_digest: next_versions_digest,
                    plan: next_plan,
                    identity: next_identity,
                    host: next_host,
                    path_manager: next_manager,
                    ..
                } = uninstall_review(paths, *purge, explicit_dir)?
                else {
                    unreachable!()
                };
                *receipt == next_receipt
                    && *versions_digest == next_versions_digest
                    && *plan == next_plan
                    && *identity == next_identity
                    && *host == next_host
                    && *path_manager == next_manager
            }
            Self::Rollback {
                chosen,
                inventory,
                versions,
            } => {
                let name = chosen
                    .file_name()
                    .and_then(|n| n.to_str())
                    .ok_or("Invalid snapshot name")?;
                atomic::list_snapshots(&paths.root_dir)
                    .iter()
                    .any(|candidate| {
                        candidate == chosen
                            && candidate.file_name().and_then(|n| n.to_str()) == Some(name)
                    })
                    && provision::digest(&chosen.join("complete"))? == *inventory
                    && provision::Versions::load(paths, false)? == *versions
            }
            Self::Update {
                settings: original,
                inputs,
                versions,
                ..
            } => {
                settings::read(&paths.neon_toml_path())? == *original
                    && launch::UpdateInputs::capture(&paths.config_dir)? == *inputs
                    && provision::Versions::load(paths, false)? == *versions
            }
        };
        if same {
            Ok(())
        } else {
            Err("Installation changed during review. Retry to review the new plan; nothing was changed.".into())
        }
    }
}

fn channel_name(channel: UpdateChannel) -> &'static str {
    match channel {
        UpdateChannel::Stable => "stable",
        UpdateChannel::Beta => "beta",
    }
}

fn selected_channel(channel: Option<CliChannel>, current: UpdateChannel) -> UpdateChannel {
    match channel {
        Some(CliChannel::Stable) => UpdateChannel::Stable,
        Some(CliChannel::Beta) => UpdateChannel::Beta,
        None => current,
    }
}

fn update_requires_consent(
    versions: &provision::Versions,
    release: &provision::ReleaseRef,
    channel: Option<CliChannel>,
    current: UpdateChannel,
) -> bool {
    selected_channel(channel, current) != current
        || !matches!(
            versions
                .release_tag()
                .and_then(|tag| provision::compare_release_tags(tag, &release.tag)),
            Some(std::cmp::Ordering::Less | std::cmp::Ordering::Equal)
        )
}

fn repair_identity(versions: &provision::Versions) -> Result<(&str, &str), String> {
    let tag = versions
        .release_tag()
        .ok_or("The installed release tag is unknown. Run neon doctor.")?;
    let hash = versions
        .source("neon")
        .filter(|hash| hash.len() == 64 && hash.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .ok_or("The installed release checksum is missing or invalid. Run neon doctor.")?;
    Ok((tag, hash))
}

fn mutation_review(
    paths: &InstallPaths,
    command: &mut Commands,
    explicit_dir: bool,
) -> Result<Option<ReviewDecision>, String> {
    let pending = atomic::has_transaction_journal(&paths.root_dir);
    let approved = |plan| Ok(Some(ReviewDecision::Approved(Box::new(plan))));
    match command {
        Commands::Uninstall {
            purge_user, yes, ..
        } => {
            if pending {
                return Err("An update is incomplete. Run neon doctor or neon update to recover before uninstalling.".into());
            }
            let plan = uninstall_review(paths, *purge_user, explicit_dir)?;
            let mut lines = vec![
                format!("Target: {}", paths.root_dir.display()),
                "Remove: managed components and generated caches".into(),
                "Remove: installation records and verified snapshots".into(),
            ];
            if *purge_user {
                lines.push("Remove permanently: preferences, calibration and overrides".into());
                lines.push("Remove permanently: viewing history and saved moments".into());
                lines.push(
                    "Keep: media files, unverified or unrelated data, and coordination lock".into(),
                );
            } else {
                lines.push(
                    "Keep: preferences, calibration, overrides, viewing history, saved moments"
                        .into(),
                );
                lines.push("Keep: media files and unverified data".into());
            }
            if let MutationPlan::Uninstall { host: true, .. } = &plan {
                lines.push("Remove Neon-owned desktop and PATH integration where present".into());
            }
            let title = if *purge_user {
                "Remove Neon and its user data?"
            } else {
                "Uninstall Neon?"
            };
            if approval::confirm(title, &lines, "Uninstall Neon", *yes, *purge_user)? {
                approved(plan)
            } else {
                Ok(Some(ReviewDecision::Cancelled))
            }
        }
        Commands::Rollback { snapshot, yes } => {
            if pending {
                return Err("An update is incomplete. Recover before restoring a snapshot.".into());
            }
            let chosen = atomic::select_rollback_snapshot(&paths.root_dir, snapshot.as_deref())?;
            let name = chosen
                .file_name()
                .and_then(|n| n.to_str())
                .ok_or("Invalid snapshot name")?
                .to_owned();
            let versions = provision::Versions::load(paths, false)?;
            let target_versions =
                provision::Versions::read_receipt_at(&chosen.join("installed-versions.json"))?;
            let lines = vec![
                format!("Target: {}", paths.root_dir.display()),
                format!("Snapshot: {name}"),
                format!(
                    "Release: {} -> {}",
                    versions.release_tag().unwrap_or("unknown"),
                    target_versions
                        .as_ref()
                        .and_then(provision::Versions::release_tag)
                        .unwrap_or("unverified tag")
                ),
                "Keep: current preferences, user overrides and media files".into(),
            ];
            let inventory = provision::digest(&chosen.join("complete"))?;
            if !approval::confirm(
                "Restore this snapshot?",
                &lines,
                "Restore snapshot",
                *yes,
                false,
            )? {
                return Ok(Some(ReviewDecision::Cancelled));
            }
            *snapshot = Some(name);
            approved(MutationPlan::Rollback {
                chosen,
                inventory,
                versions,
            })
        }
        Commands::Repair { yes } => {
            if pending {
                return Err(
                    "An update is incomplete. Recover it with neon update before repair.".into(),
                );
            }
            let original = settings::read(&paths.neon_toml_path())?;
            let inputs = launch::UpdateInputs::capture(&paths.config_dir)?;
            let versions = provision::Versions::read_receipt(paths)?
                .ok_or("No installed release receipt. Run neon doctor.")?;
            let (tag, hash) = repair_identity(&versions)?;
            let result = provision::resolve_release_tag(tag);
            ui::clear_live();
            let release = result?;
            if !hash.eq_ignore_ascii_case(&release.expected_hash) {
                return Err("The published checksum does not match the installed receipt. No repair was performed.".into());
            }
            let lines = [
                format!("Release: {}", release.tag),
                format!("Target: {}", paths.root_dir.display()),
                "Restore managed components from this exact release, not the latest channel."
                    .into(),
                "Keep preferences, personal overrides and media files.".into(),
                "Modified generated configuration is backed up before replacement.".into(),
            ];
            if !approval::confirm(
                "Repair this installation?",
                &lines,
                "Repair Neon",
                *yes,
                false,
            )? {
                return Ok(Some(ReviewDecision::Cancelled));
            }
            approved(MutationPlan::Update {
                release,
                settings: original,
                inputs,
                versions,
                repair: true,
            })
        }
        Commands::Update {
            channel,
            offline: false,
            yes,
            ..
        } if !pending => {
            let original = settings::read(&paths.neon_toml_path())?;
            let cfg = load_existing_config(paths)?;
            let inputs = launch::UpdateInputs::capture(&paths.config_dir)?;
            let versions = provision::Versions::load(paths, false)?;
            let target_channel = selected_channel(*channel, cfg.updates.channel);
            let release = provision::resolve_release(target_channel);
            ui::clear_live();
            let release = release?;
            versions.require_release_checksum(&release.tag, &release.expected_hash)?;
            if update_requires_consent(&versions, &release, *channel, cfg.updates.channel) {
                let lines = vec![
                    format!("Target: {}", paths.root_dir.display()),
                    format!(
                        "Release: {} -> {}",
                        versions.release_tag().unwrap_or("unknown"),
                        release.tag
                    ),
                    format!(
                        "Channel: {} -> {}",
                        channel_name(cfg.updates.channel),
                        channel_name(target_channel)
                    ),
                    "Replace managed files; preserve preferences and user overrides.".into(),
                ];
                if !approval::confirm(
                    "Change installed release?",
                    &lines,
                    "Change release",
                    *yes,
                    false,
                )? {
                    return Ok(Some(ReviewDecision::Cancelled));
                }
            }
            approved(MutationPlan::Update {
                release,
                settings: original,
                inputs,
                versions,
                repair: false,
            })
        }
        Commands::Update {
            channel: Some(_), ..
        } if pending => Err(
            "An update is incomplete. Run neon update to recover before switching channels.".into(),
        ),
        _ => Ok(None),
    }
}

fn digest_named_output_backup(path: &Path, output_names: &[&str]) -> bool {
    let Some((base, hash)) = path
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.rsplit_once(".saved-"))
    else {
        return false;
    };
    output_names.contains(&base)
        && hash.len() == 12
        && hash.bytes().all(|b| b.is_ascii_hexdigit())
        && atomic::regular_file_metadata(path).is_ok_and(|meta| meta.is_some())
        && provision::digest(path).is_ok_and(|actual| actual.starts_with(hash))
}

fn purge_extra_user_files(paths: &InstallPaths) -> Vec<PathBuf> {
    let mut files = Vec::new();
    if let Ok(entries) = std::fs::read_dir(&paths.config_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            if !atomic::regular_file_metadata(&path).is_ok_and(|meta| meta.is_some()) {
                continue;
            }
            let saved = digest_named_output_backup(&path, &["mpv.conf", "input.conf"]);
            let temp = [
                "neon-state.json.",
                "neon-history.jsonl.",
                "neon-history.epoch.",
                "neon-moments.json.",
            ]
            .iter()
            .any(|prefix| {
                name.strip_prefix(prefix)
                    .and_then(|rest| rest.strip_suffix(".tmp"))
                    .is_some_and(|rest| {
                        rest.split_once('.').is_some_and(|(pid, suffix)| {
                            !pid.is_empty()
                                && pid.bytes().all(|b| b.is_ascii_digit())
                                && !suffix.is_empty()
                                && if *prefix == "neon-moments.json." {
                                    suffix.len() == 32
                                        && suffix.bytes().all(|b| b.is_ascii_hexdigit())
                                } else {
                                    suffix.bytes().all(|b| b.is_ascii_digit())
                                }
                        })
                    })
            });
            let corrupt = name == "neon-state.json.corrupt"
                || name
                    .strip_prefix("neon-state.json.corrupt.")
                    .is_some_and(|suffix| {
                        !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_digit())
                    });
            if saved || temp || corrupt {
                files.push(path);
            }
        }
    }
    let script_opts = paths.config_dir.join("script-opts");
    if atomic::validate_destination_ancestors(&paths.root_dir, &script_opts.join("entry")).is_ok()
        && let Ok(entries) = std::fs::read_dir(&script_opts)
    {
        files.extend(
            entries
                .flatten()
                .map(|entry| entry.path())
                .filter(|path| digest_named_output_backup(path, launch::REQUIRED_SCRIPT_OPTS)),
        );
    }
    let watch = paths.config_dir.join("watch_later");
    if atomic::validate_destination_ancestors(&paths.root_dir, &watch.join("entry")).is_ok()
        && let Ok(entries) = std::fs::read_dir(&watch)
    {
        for entry in entries.flatten() {
            let path = entry.path();
            if path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.len() == 32 && name.bytes().all(|b| b.is_ascii_hexdigit()))
                && atomic::regular_file_metadata(&path).is_ok_and(|meta| meta.is_some())
            {
                files.push(path);
            }
        }
    }
    files.sort();
    files
}

fn generated_shader_cache_files(paths: &InstallPaths) -> Vec<PathBuf> {
    // mpv 0.42 gpu-next stores flat shader_<16 hexadecimal digits> objects.
    // Neon explicitly owns only this generated cache directory, not mpv's
    // general-purpose cache or arbitrary legacy cache trees.
    let directory = paths.config_dir.join("cache/shaders");
    if atomic::validate_destination_ancestors(&paths.root_dir, &directory.join("entry")).is_err() {
        return Vec::new();
    }
    let Ok(entries) = std::fs::read_dir(&directory) else {
        return Vec::new();
    };
    let mut files: Vec<_> = entries
        .take(100_001)
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            let name = entry.file_name();
            let recognized = name
                .to_str()
                .and_then(|name| name.strip_prefix("shader_"))
                .is_some_and(|suffix| {
                    suffix.len() == 16 && suffix.bytes().all(|b| b.is_ascii_hexdigit())
                });
            (recognized && atomic::regular_file_metadata(&path).is_ok_and(|meta| meta.is_some()))
                .then_some(path)
        })
        .collect();
    files.sort();
    files
}

fn uninstall_plan(
    paths: &InstallPaths,
    purge_user: bool,
    receipt: Option<&atomic::OwnershipReceipt>,
    known_managed: &[String],
    windows_binaries: bool,
) -> UninstallPlan {
    let deferred_names = [
        "mpv.conf",
        "installed-versions.json",
        "neon-calibration.json",
        "neon-battery.json",
    ];
    let mut managed = Vec::new();
    if let Some(receipt) = receipt {
        for rel in &receipt.config_files {
            if !deferred_names.contains(&rel.as_str()) && atomic::is_safe_relative_path(rel) {
                managed.push(paths.config_dir.join(rel));
            }
        }
        let versions = provision::Versions::read_receipt(paths).ok().flatten();
        for rel in &receipt.runtime_files {
            if !atomic::is_safe_relative_path(rel) {
                continue;
            }
            let path = paths.root_dir.join(rel);
            if versions
                .as_ref()
                .and_then(|v| v.recorded_digest(rel))
                .is_some_and(|hash| {
                    provision::digest(&path).is_ok_and(|actual| actual.eq_ignore_ascii_case(hash))
                })
            {
                managed.push(path);
            }
        }
    } else {
        for rel in known_managed {
            if !deferred_names.contains(&rel.as_str()) {
                managed.push(paths.config_dir.join(rel));
            }
        }
    }
    if windows_binaries && receipt.is_some() {
        for (rel, expected) in [
            (
                "neon-update.bat",
                "@echo off\r\n\"%~dp0neon.exe\" --dir \"%~dp0.\" update\r\npause\r\n",
            ),
            (
                "neon-uninstall.bat",
                "@echo off\r\ncd /d \"%TEMP%\"\r\n(\"%~dp0neon.exe\" --dir \"%~dp0.\" uninstall & exit /b)\r\n",
            ),
        ] {
            let path = paths.root_dir.join(rel);
            if atomic::read_regular_text(&path, 4096).is_ok_and(|text| text == expected) {
                managed.push(path);
            }
        }
    }
    let mut user: Vec<PathBuf> = if purge_user {
        [
            "user.conf",
            "user-input.conf",
            "neon-state.json",
            "neon-state.json.lock",
            "neon-history.jsonl",
            "neon-history.jsonl.lock",
            neon_core::history::HISTORY_EPOCH_FILE,
            "neon-moments.json",
            "neon-moments.json.lock",
            "watch-history",
            "neon.previous.toml",
            "neon.pre-migration.toml",
            "neon-calibration.json",
            "neon-battery.json",
            neon_core::workload::CALIBRATION_MATRIX,
            neon_core::workload::BATTERY_MATRIX,
        ]
        .iter()
        .map(|rel| paths.config_dir.join(rel))
        .collect()
    } else {
        Vec::new()
    };
    if purge_user {
        user.extend(purge_extra_user_files(paths));
    }
    let mut internal = vec![
        paths.root_dir.join(".neon-tx.json"),
        paths.root_dir.join(".neon-check.json"),
    ];
    if receipt.is_some_and(|r| r.config_files.iter().any(|rel| rel == "mpv.conf")) {
        internal.extend(generated_shader_cache_files(paths));
    }
    if calibration_cache::owned_size(paths).is_ok_and(|size| size > 0) {
        internal.push(paths.config_dir.join(calibration_cache::CACHE_PATH));
    }
    let log = paths.root_dir.join("install.log");
    if atomic::read_regular_text(&log, 1024 * 1024).is_ok_and(|text| {
        text.starts_with("step: ") && text.lines().any(|line| line.starts_with("error: "))
    }) {
        internal.push(log);
    }
    let cache = paths.root_dir.join(".neon-release");
    if provision::Versions::read_receipt(paths)
        .ok()
        .flatten()
        .and_then(|versions| versions.source("neon").map(str::to_owned))
        .is_some_and(|expected| {
            provision::digest(&cache).is_ok_and(|actual| actual.eq_ignore_ascii_case(&expected))
        })
    {
        internal.push(cache);
    }
    let mut deferred = Vec::new();
    if receipt.is_none_or(|r| r.config_files.iter().any(|rel| rel == "mpv.conf")) {
        deferred.push(paths.config_dir.join("mpv.conf"));
    }
    deferred.push(paths.config_dir.join("installed-versions.json"));
    if purge_user {
        deferred.push(paths.config_dir.join("neon.toml"));
    }
    deferred.push(atomic::ownership_path(&paths.config_dir));
    let prune_dirs = [
        "script-opts",
        "scripts/neon_ui",
        "scripts",
        "shaders",
        "fonts",
        "cache/neon_cache",
        "cache/shaders",
        "cache",
        "watch_later",
    ]
    .iter()
    .map(|sub| paths.config_dir.join(sub))
    .collect();
    UninstallPlan {
        managed,
        user,
        internal,
        deferred,
        prune_dirs,
    }
}

fn run_uninstall(
    paths: &InstallPaths,
    purge_user: bool,
    guard: Option<atomic::ManagerLock>,
    touch_host_integration: bool,
) -> Result<(), String> {
    paths.validate_target_dir()?;
    if !atomic::has_install_marker(&paths.root_dir, &paths.config_dir) {
        return Err(format!(
            "No Neon installation found at {}",
            paths.root_dir.display()
        ));
    }
    let _root_guard = match guard {
        Some(guard) => guard,
        None => atomic::lock(&paths.root_dir)?,
    };
    atomic::validate_destination_ancestors(
        &paths.root_dir,
        &atomic::ownership_path(&paths.config_dir),
    )?;
    UninstallIdentity::capture(&paths.root_dir)?;
    UninstallIdentity::capture(&paths.config_dir)?;
    let receipt = atomic::require_install_ownership(&paths.config_dir)?;
    let manager_digest =
        if receipt.is_some() && paths.root_dir.join(atomic::manager_filename()).is_file() {
            provision::Versions::read_receipt(paths)?
                .and_then(|versions| versions.recorded_digest("neon").map(str::to_owned))
        } else {
            None
        };

    let _shared_lock = if touch_host_integration
        && atomic::path_manager_status(&paths.root_dir, receipt.is_some())
            .is_some_and(|status| status.owned)
    {
        atomic::lock_shared_path_manager(false)?
    } else {
        None
    };
    let path_manager = if touch_host_integration {
        atomic::path_manager_status(&paths.root_dir, receipt.is_some())
            .filter(|status| !status.owned || _shared_lock.is_some())
    } else {
        None
    };
    let _player_session_guard =
        atomic::verify_unlocked_for_uninstall(&paths.root_dir, &paths.config_dir)?;

    let known_managed = if receipt.is_none() {
        atomic::known_managed_files(&paths.config_dir)
    } else {
        Vec::new()
    };
    let plan = uninstall_plan(
        paths,
        purge_user,
        receipt.as_ref(),
        &known_managed,
        cfg!(target_os = "windows"),
    );
    for path in plan
        .managed
        .iter()
        .chain(&plan.user)
        .chain(&plan.internal)
        .chain(&plan.deferred)
    {
        atomic::validate_destination_ancestors(&paths.root_dir, path).map_err(|e| {
            format!("{e}. Fix the directory and rerun uninstall; no files were removed")
        })?;
        atomic::regular_file_metadata(path).map_err(|e| format!("{e}. No files were removed."))?;
    }
    if let Some(receipt) = &receipt {
        for path in receipt
            .config_files
            .iter()
            .map(|rel| paths.config_dir.join(rel))
            .chain(
                receipt
                    .runtime_files
                    .iter()
                    .map(|rel| paths.root_dir.join(rel)),
            )
        {
            if std::fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_dir()) {
                return Err(format!(
                    "Expected a managed file, found a directory: {}. No files were removed",
                    path.display()
                ));
            }
        }
    }
    for path in plan.internal.iter().chain(
        [
            paths.config_dir.join("cache/neon_cache"),
            paths.config_dir.join("cache/shaders"),
            paths.config_dir.join("scripts/neon_ui"),
        ]
        .iter(),
    ) {
        if path.is_symlink() && path.is_dir() {
            return Err(format!(
                "Refusing to uninstall through a linked directory: {}. Remove the link and rerun uninstall; no files were removed",
                path.display()
            ));
        }
    }
    atomic::validate_destination_ancestors(
        &paths.root_dir,
        &paths.root_dir.join("snapshots/entry"),
    )?;
    if touch_host_integration {
        platform::preflight_path_removal(
            &paths.root_dir,
            path_manager.as_ref().is_some_and(|status| status.owned),
        )?;
    }
    ui::header("Neon Uninstall");
    let mut failures = Vec::new();
    if let Some(receipt) = &receipt {
        for rel in &receipt.runtime_files {
            let path = paths.root_dir.join(rel);
            if path.exists() && !plan.managed.contains(&path) {
                ui::phase_info(
                    "Runtime",
                    &format!("unverified file kept: {}", path.display()),
                );
            }
        }
    }
    for path in &plan.managed {
        remove_path(path, &mut failures);
    }
    if !failures.is_empty() {
        return Err(format!(
            "Failed to remove some files; installation marker kept, fix and rerun uninstall:\n  {}",
            failures.join("\n  ")
        ));
    }

    if touch_host_integration {
        let removed_registration = platform::unregister_file_associations(paths)?;
        let removed_path = platform::remove_from_user_path(
            &paths.root_dir,
            path_manager.as_ref().is_some_and(|status| status.owned),
        )?;
        #[cfg(target_os = "windows")]
        {
            let mut removed = Vec::new();
            if removed_registration {
                removed.push("verified Neon desktop registration");
            }
            if removed_path {
                removed.push("User PATH entry");
            }
            if removed.is_empty() {
                ui::phase_info(
                    "Desktop",
                    "no verified registry or User PATH entries for this install were found",
                );
            } else {
                ui::phase_done("Desktop", &format!("removed {}", removed.join(" and ")));
            }
            ui::phase_info(
                "Defaults",
                "Windows manages default apps. Choose a replacement in Settings if prompted.",
            );
        }
        #[cfg(not(target_os = "windows"))]
        {
            let mut removed = Vec::new();
            if removed_registration {
                #[cfg(target_os = "macos")]
                removed.push("Neon.app");
                #[cfg(not(target_os = "macos"))]
                removed.push("desktop entry");
            }
            if removed_path {
                removed.push("PATH entries from shell profiles");
            }
            if removed.is_empty() {
                ui::phase_info(
                    "Desktop",
                    "no desktop entry or PATH entries for this install were found",
                );
            } else {
                ui::phase_done("Desktop", &format!("removed {}", removed.join(" and ")));
            }
        }
    }

    if purge_user {
        for path in &plan.user {
            remove_path(path, &mut failures);
        }
        if !failures.is_empty() {
            return Err(format!(
                "Failed to remove some user files; installation marker kept, fix and rerun uninstall:\n  {}",
                failures.join("\n  ")
            ));
        }
    }

    for path in &plan.internal {
        remove_path(path, &mut failures);
    }
    if let Err(e) = atomic::remove_verified_snapshots(&paths.root_dir) {
        failures.push(e);
    }
    remove_prefixed_entries(&paths.root_dir, &mut failures);
    if paths.config_dir != paths.root_dir {
        remove_prefixed_entries(&paths.config_dir, &mut failures);
    }
    if !failures.is_empty() {
        return Err(format!(
            "Failed to remove some files; installation marker kept, fix and rerun uninstall:\n  {}",
            failures.join("\n  ")
        ));
    }

    for path in &plan.deferred {
        remove_path(path, &mut failures);
    }
    #[cfg(windows)]
    {
        drop(_player_session_guard);
        if matches!(std::fs::symlink_metadata(paths.plugin_dest()), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
        {
            let sentinel = paths.config_dir.join(windows_session::NAME);
            match atomic::regular_file_metadata(&sentinel) {
                Ok(Some(meta)) if meta.len() == 0 => remove_path(&sentinel, &mut failures),
                Ok(None) => (),
                _ => ui::phase_warn("Files", "Unexpected player lock file kept"),
            }
        }
    }
    for dir in &plan.prune_dirs {
        remove_dir_if_empty(dir);
    }
    if purge_user
        && paths.config_dir != paths.root_dir
        && paths.config_dir.is_dir()
        && std::fs::read_dir(&paths.config_dir).is_ok_and(|mut it| it.next().is_none())
        && let Err(e) = std::fs::remove_dir(&paths.config_dir)
        && e.kind() != std::io::ErrorKind::NotFound
    {
        failures.push(format!("{}: {e}", paths.config_dir.display()));
    }
    if !failures.is_empty() {
        return Err(format!(
            "Failed to remove some files; fix and rerun uninstall:\n  {}",
            failures.join("\n  ")
        ));
    }
    if purge_user {
        ui::phase_done("Files", "removed managed and user files");
    } else {
        ui::phase_done("Files", "removed managed files");
        let kept_user_files = [
            "neon.toml",
            "user.conf",
            "user-input.conf",
            "neon-state.json",
            "neon-history.jsonl",
            neon_core::history::HISTORY_EPOCH_FILE,
            "neon-moments.json",
        ]
        .iter()
        .any(|rel| paths.config_dir.join(rel).exists());
        if kept_user_files {
            ui::phase_info(
                "User config",
                &format!(
                    "kept in {} (pass --purge-user to remove)",
                    paths.config_dir.display()
                ),
            );
        }
    }

    #[cfg(unix)]
    {
        let manager = paths.root_dir.join("neon");
        if manager_digest.as_deref().is_some_and(|hash| {
            provision::digest(&manager).is_ok_and(|actual| actual.eq_ignore_ascii_case(hash))
        }) {
            remove_path(&manager, &mut failures);
            if !manager.exists() {
                ui::phase_done("Binary", &format!("removed {}", manager.display()));
            }
        } else if manager.is_file() {
            ui::phase_info(
                "Binary",
                &format!(
                    "manager binary kept at {} (not verified by installation receipt; remove it manually)",
                    manager.display()
                ),
            );
        }
    }

    if touch_host_integration {
        #[cfg(unix)]
        {
            if let Some(status) = &path_manager {
                if status.owned {
                    if status.present {
                        remove_path(&status.manager, &mut failures);
                        if std::fs::symlink_metadata(&status.manager).is_err() {
                            ui::phase_done(
                                "Binary",
                                &format!("removed {}", status.manager.display()),
                            );
                        }
                    }
                    remove_path(&status.marker, &mut failures);
                } else if status.present {
                    ui::phase_info(
                        "Binary",
                        &format!(
                            "manager binary kept at {} (not proven to belong to this installation; remove it and its PATH entry manually)",
                            status.manager.display()
                        ),
                    );
                }
            }
            if let Ok(exe) = std::env::current_exe()
                && exe.exists()
                && !exe.starts_with(&paths.root_dir)
                && path_manager
                    .as_ref()
                    .is_none_or(|status| status.manager.canonicalize().ok() != Some(exe.clone()))
                && exe.file_name().is_some_and(|name| name == "neon")
            {
                ui::phase_info(
                    "Binary",
                    &format!(
                        "manager binary kept at {} (remove it manually)",
                        exe.display()
                    ),
                );
            }
        }
    }
    #[cfg(target_os = "windows")]
    let pending_manager = failures.is_empty()
        && schedule_windows_self_cleanup(&paths.root_dir, manager_digest.as_deref(), &_root_guard)?;
    #[cfg(not(target_os = "windows"))]
    let pending_manager = false;
    if pending_manager {
        ui::phase_info(
            "Binary",
            "removal scheduled after exit; if neon.exe remains, remove it manually after closing Neon",
        );
    }

    if !failures.is_empty() {
        return Err(format!(
            "Failed to remove some files:\n  {}",
            failures.join("\n  ")
        ));
    }
    ui::phase_info(
        "Install directory",
        "coordination lock retained to prevent concurrent reinstall races; no playback data stored",
    );

    if ["cache/neon_cache", "cache/shaders", "watch_later"]
        .iter()
        .any(|rel| paths.config_dir.join(rel).is_dir())
        || paths.root_dir.join("snapshots").is_dir()
    {
        ui::phase_info(
            "Files",
            "unverified cache or snapshot contents kept; inspect them before manual removal",
        );
    }
    ui::outro(&uninstall_outro(
        purge_user,
        &paths.root_dir,
        &paths.config_dir,
        pending_manager,
    ));
    Ok(())
}

fn cmd_uninstall(
    paths: &InstallPaths,
    purge_user: bool,
    guard: Option<atomic::ManagerLock>,
    touch_host_integration: bool,
) -> Result<(), String> {
    run_uninstall(paths, purge_user, guard, touch_host_integration)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_cli_help_explains_commands_and_arguments() {
        use clap::CommandFactory;

        fn validate(command: &clap::Command) {
            assert!(command.get_about().is_some(), "{}", command.get_name());
            for arg in command.get_arguments().filter(|arg| !arg.is_hide_set()) {
                assert!(
                    arg.get_help().is_some(),
                    "{}: {} has no help",
                    command.get_name(),
                    arg.get_id()
                );
            }
            for child in command
                .get_subcommands()
                .filter(|child| !child.is_hide_set())
            {
                validate(child);
            }
        }

        let mut command = Cli::command();
        command.build();
        validate(&command);
        for value in ["audio", "sound"] {
            let cli = Cli::try_parse_from(["neon", "settings", "--page", value]).unwrap();
            assert!(matches!(
                cli.command,
                Commands::Settings {
                    page: Some(settings_window::Page::Sound),
                    ..
                }
            ));
        }
    }

    #[cfg(unix)]
    #[test]
    fn update_uses_target_bindings_and_rejects_incomplete_handoffs() {
        use std::fs;
        let root = std::env::temp_dir().join(format!("neon handoff {}", std::process::id()));
        let _cleanup = Cleanup(root.clone());
        let paths = InstallPaths::resolve(Some(&root));
        fs::create_dir_all(&paths.config_dir).unwrap();
        fs::write(paths.neon_toml_path(), "schema_version = 2\n").unwrap();
        fs::write(paths.config_dir.join("user-input.conf"), "y mute\n").unwrap();
        for (version, complete) in [("B", true), ("C", true), ("broken", false)] {
            let stage = root.join(version);
            fs::create_dir_all(&stage).unwrap();
            fs::write(
                stage.join("manager"),
                format!(
                    r#"#!/bin/sh
set -eu
test "$1" = compile-bundle
cd "$2"
grep -q 'schema_version = 2' target-settings.toml
mkdir -p script-opts
echo 'vo=gpu-next' > mpv.conf
echo 'x show-text {version}' > input.conf
cat user-input.conf >> input.conf
echo 'layout=modern' > script-opts/modernz.conf
if test '{version}' != broken; then echo 'network=no' > script-opts/thumbfast.conf; fi
echo neon-compiled-v1
"#
                ),
            )
            .unwrap();
            let result = target_compile(&paths, &stage);
            if complete {
                result.unwrap();
                atomic::apply_staged_config(&stage, &paths.root_dir, &paths.config_dir).unwrap();
            } else {
                assert!(result.is_err());
            }
            let active = if complete { version } else { "C" };
            assert_eq!(
                fs::read_to_string(paths.config_dir.join("input.conf")).unwrap(),
                format!("x show-text {active}\ny mute\n")
            );
        }
    }

    fn seed_install(root: &Path, config: &Path) {
        std::fs::create_dir_all(config.join("scripts/neon_ui")).unwrap();
        std::fs::create_dir_all(config.join("script-opts")).unwrap();
        std::fs::create_dir_all(config.join("shaders")).unwrap();
        std::fs::create_dir_all(config.join("fonts")).unwrap();
        std::fs::create_dir_all(config.join("cache/neon_cache")).unwrap();
        std::fs::create_dir_all(root.join("snapshots/snap-1")).unwrap();
        std::fs::create_dir_all(root.join(".neon-stage-123")).unwrap();
        std::fs::create_dir_all(root.join(".neon-swap-123-456-0")).unwrap();
        std::fs::write(config.join("mpv.conf"), "vo=gpu-next").unwrap();
        std::fs::write(config.join("input.conf"), "q quit").unwrap();
        std::fs::write(config.join("installed-versions.json"), r#"{"files":{}}"#).unwrap();
        std::fs::write(atomic::ownership_path(config), r#"{"schema_version":1,"config_files":["mpv.conf","input.conf","installed-versions.json","scripts/neon_ui/main.lua"],"runtime_files":[]}"#).unwrap();
        std::fs::write(root.join(".neon-release"), "archive").unwrap();
        std::fs::write(root.join("install.log"), "step: Install\nerror: fixture\n").unwrap();
        std::fs::write(config.join("neon.toml"), "schema_version = 1").unwrap();
        std::fs::write(config.join("user.conf"), "# user").unwrap();
        std::fs::write(config.join("user-input.conf"), "# input").unwrap();
        std::fs::write(config.join("neon-state.json"), "{}").unwrap();
        std::fs::write(config.join("neon-history.jsonl"), "{}").unwrap();
        std::fs::write(config.join("neon-moments.json"), "{}").unwrap();
        std::fs::write(config.join("neon-moments.json.lock"), "").unwrap();
        std::fs::write(config.join("watch-history"), "hist").unwrap();
        std::fs::write(config.join("scripts/neon_ui/main.lua"), "-- ui").unwrap();
        std::fs::write(config.join("scripts/user_custom.lua"), "-- keep").unwrap();
        std::fs::write(config.join("shaders/user_custom.glsl"), "// keep").unwrap();
    }

    pub(crate) fn native_plugin_bytes() -> Vec<u8> {
        let mut bytes = vec![0u8; 8192];
        #[cfg(target_os = "windows")]
        {
            bytes[..2].copy_from_slice(b"MZ");
            bytes[60..64].copy_from_slice(&128u32.to_le_bytes());
            bytes[128..132].copy_from_slice(b"PE\0\0");
            let machine: u16 = if cfg!(target_arch = "aarch64") {
                0xaa64
            } else {
                0x8664
            };
            bytes[132..134].copy_from_slice(&machine.to_le_bytes());
        }
        #[cfg(target_os = "macos")]
        {
            bytes[..4].copy_from_slice(&[0xcf, 0xfa, 0xed, 0xfe]);
            let cpu: u32 = if cfg!(target_arch = "aarch64") {
                0x0100_000c
            } else {
                0x0100_0007
            };
            bytes[4..8].copy_from_slice(&cpu.to_le_bytes());
        }
        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        {
            bytes[..4].copy_from_slice(&[0x7f, b'E', b'L', b'F']);
            bytes[4] = 2;
            bytes[5] = 1;
            let machine: u16 = if cfg!(target_arch = "aarch64") {
                183
            } else {
                62
            };
            bytes[18..20].copy_from_slice(&machine.to_le_bytes());
        }
        bytes
    }

    fn font_fixture() -> Vec<u8> {
        let mut bytes = vec![0u8; 64];
        bytes[..4].copy_from_slice(b"\0\x01\0\0");
        bytes[4..6].copy_from_slice(&1u16.to_be_bytes());
        bytes[20..24].copy_from_slice(&28u32.to_be_bytes());
        bytes[24..28].copy_from_slice(&4u32.to_be_bytes());
        bytes
    }

    fn plan_paths() -> InstallPaths {
        InstallPaths {
            root_dir: PathBuf::from("/opt/neon"),
            config_dir: PathBuf::from("/opt/neon/portable_config"),
            mpv_bin: PathBuf::from("/opt/neon/mpv"),
            plugin_filename: "libneon.so",
            resolve_error: None,
        }
    }

    #[test]
    fn uninstall_plan_orders_phases_and_defers_marker_files() {
        let paths = plan_paths();
        let receipt = atomic::OwnershipReceipt {
            schema_version: 1,
            config_files: vec![
                "mpv.conf".to_string(),
                "input.conf".to_string(),
                "installed-versions.json".to_string(),
                "../escape".to_string(),
                "/abs/path".to_string(),
            ],
            runtime_files: vec!["mpv".to_string(), "../escape".to_string()],
        };
        let plan = uninstall_plan(&paths, false, Some(&receipt), &[], false);
        assert_eq!(plan.managed, vec![paths.config_dir.join("input.conf")]);
        assert!(plan.user.is_empty());
        assert_eq!(
            plan.deferred,
            vec![
                paths.config_dir.join("mpv.conf"),
                paths.config_dir.join("installed-versions.json"),
                atomic::ownership_path(&paths.config_dir),
            ]
        );
        assert_eq!(
            plan.internal.first(),
            Some(&paths.root_dir.join(".neon-tx.json"))
        );
        assert_eq!(plan.prune_dirs.len(), 9);
    }

    #[test]
    fn uninstall_plan_purge_adds_user_files_and_neon_toml_last() {
        let paths = plan_paths();
        let known = vec!["mpv.conf".to_string(), "input.conf".to_string()];
        let plan = uninstall_plan(&paths, true, None, &known, true);
        assert_eq!(plan.managed[0], paths.config_dir.join("input.conf"));
        assert!(
            !plan
                .managed
                .contains(&paths.config_dir.join("scripts/neon_ui"))
        );
        assert!(!plan.managed.contains(&paths.root_dir.join("mpv.exe")));
        assert_eq!(plan.user.len(), 16);
        for rel in [
            "neon.previous.toml",
            "neon.pre-migration.toml",
            "neon-moments.json",
            "neon-moments.json.lock",
            neon_core::history::HISTORY_EPOCH_FILE,
        ] {
            assert!(
                plan.user.contains(&paths.config_dir.join(rel)),
                "missing {rel}"
            );
        }
        assert_eq!(
            plan.deferred[2],
            paths.config_dir.join("neon.toml"),
            "neon.toml is deferred, never in the managed phase"
        );
        assert!(!plan.managed.contains(&paths.config_dir.join("neon.toml")));
        assert!(!plan.managed.contains(&paths.config_dir.join("user.conf")));
    }

    #[cfg(unix)]
    #[test]
    fn remove_path_treats_symlinked_ancestor_as_directory() {
        let base = std::env::temp_dir().join(format!("neon-remove-link-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("real")).unwrap();
        std::os::unix::fs::symlink(base.join("real"), base.join("link")).unwrap();
        let mut failures = Vec::new();
        remove_path(&base.join("link/missing"), &mut failures);
        assert!(failures.is_empty(), "{failures:?}");
        std::fs::write(base.join("file"), "x").unwrap();
        remove_path(&base.join("file/missing"), &mut failures);
        assert_eq!(failures.len(), 1);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[cfg(windows)]
    #[test]
    fn uninstall_identity_rejects_renamed_then_recreated_directory() {
        let base =
            std::env::temp_dir().join(format!("neon-windows-uninstall-id-{}", std::process::id()));
        let old = base.with_extension("old");
        let _ = std::fs::remove_dir_all(&base);
        let _ = std::fs::remove_dir_all(&old);
        std::fs::create_dir_all(&base).unwrap();
        let original = UninstallIdentity::capture(&base).unwrap();
        std::fs::rename(&base, &old).unwrap();
        std::fs::create_dir_all(&base).unwrap();
        assert_ne!(original, UninstallIdentity::capture(&base).unwrap());
        drop(original);
        std::fs::remove_dir(&base).unwrap();
        std::fs::remove_dir(&old).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn uninstall_review_rejects_retargeted_parent_link() {
        let base =
            std::env::temp_dir().join(format!("neon-uninstall-retarget-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        for name in ["first", "second"] {
            let install = base.join(name).join("install");
            seed_install(&install, &install);
        }
        let parent = base.join("target");
        std::os::unix::fs::symlink(base.join("first"), &parent).unwrap();
        let paths = InstallPaths::resolve(Some(&parent.join("install")));
        let review = uninstall_review(&paths, false, true).unwrap();
        std::fs::remove_file(&parent).unwrap();
        std::os::unix::fs::symlink(base.join("second"), &parent).unwrap();
        assert!(review.revalidate(&paths, true).is_err());
        assert!(base.join("second/install/mpv.conf").is_file());
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn uninstall_removes_managed_and_internal_files_but_keeps_user_overrides() {
        let base = std::env::temp_dir().join(format!("neon-uninstall-keep-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let paths = InstallPaths::resolve(Some(&base));
        seed_install(&paths.root_dir, &paths.config_dir);

        for file in [
            paths.config_dir.join("cache/neon_cache/holiday.jpg"),
            paths.root_dir.join("snapshots/snap-1/notes.txt"),
            paths.root_dir.join(".neon-stage-123/user.txt"),
            paths.config_dir.join("scripts/neon_ui/user.lua"),
        ] {
            std::fs::write(file, "personal").unwrap();
        }
        std::fs::write(paths.config_dir.join("neon-calibration.json"), r#""high""#).unwrap();
        let guard = atomic::lock(&paths.root_dir).unwrap();
        run_uninstall(&paths, false, Some(guard), false).unwrap();

        for removed in [
            paths.config_dir.join("mpv.conf"),
            paths.config_dir.join("input.conf"),
            paths.config_dir.join("script-opts"),
            paths.config_dir.join("fonts"),
            paths.config_dir.join("installed-versions.json"),
            paths.root_dir.join("install.log"),
            paths.root_dir.join(".neon-swap-456"),
        ] {
            assert!(!removed.exists(), "expected removed: {}", removed.display());
        }
        for kept in [
            paths.root_dir.join(atomic::ROOT_MANAGER_LOCK),
            paths.config_dir.join("cache/neon_cache/holiday.jpg"),
            paths.root_dir.join("snapshots/snap-1/notes.txt"),
            paths.root_dir.join(".neon-stage-123/user.txt"),
            paths.config_dir.join("scripts/neon_ui/user.lua"),
            paths.config_dir.join("neon-calibration.json"),
            paths.config_dir.join("neon.toml"),
            paths.config_dir.join("user.conf"),
            paths.config_dir.join("user-input.conf"),
            paths.config_dir.join("neon-state.json"),
            paths.config_dir.join("neon-history.jsonl"),
            paths.config_dir.join("neon-moments.json"),
            paths.config_dir.join("neon-moments.json.lock"),
            paths.config_dir.join("watch-history"),
            paths.config_dir.join("scripts/user_custom.lua"),
            paths.config_dir.join("shaders/user_custom.glsl"),
        ] {
            assert!(kept.is_file(), "expected kept: {}", kept.display());
        }

        let opts = InstallOpts {
            tier: None,
            preset: None,
            channel: None,
            bundle_dir: None,
            offline: false,
            skip_binaries: true,
            skip_calibrate: true,
            no_header: true,
            setup: None,
        };
        assert!(
            !foreign_mpv_install(&paths, &opts),
            "retained preferences blocked reinstall"
        );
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
        std::fs::write(
            paths
                .config_dir
                .join("watch_later/0123456789abcdef0123456789abcdef"),
            "start=10",
        )
        .unwrap();
        std::fs::write(paths.config_dir.join("neon-state.json.123.456.tmp"), "{}").unwrap();
        std::fs::write(
            paths.config_dir.join("neon-history.jsonl.456.789.tmp"),
            "{}",
        )
        .unwrap();
        std::fs::write(
            paths
                .config_dir
                .join("neon-moments.json.789.0123456789abcdef0123456789abcdef.tmp"),
            "{}",
        )
        .unwrap();

        for file in [
            "neon.previous.toml",
            "neon.pre-migration.toml",
            "neon-calibration.json",
            "neon-battery.json",
            "neon-state.json.my-notes.tmp",
            "neon-state.json.corrupt",
            "neon-state.json.corrupt.1",
        ] {
            std::fs::write(paths.config_dir.join(file), "preferences").unwrap();
        }
        let saved = format!(
            "mpv.conf.saved-{}",
            &settings::content_sha256("saved preferences")[..12]
        );
        std::fs::write(paths.config_dir.join(&saved), "saved preferences").unwrap();
        std::fs::create_dir_all(paths.config_dir.join("neon-state.json.123.999.tmp")).unwrap();
        std::fs::write(
            paths
                .config_dir
                .join("neon-state.json.123.999.tmp/user.txt"),
            "keep",
        )
        .unwrap();
        let guard = atomic::lock(&paths.root_dir).unwrap();
        run_uninstall(&paths, true, Some(guard), false).unwrap();

        for removed in [
            paths.config_dir.join("mpv.conf"),
            paths.config_dir.join("scripts/neon_ui"),
            paths.config_dir.join("cache"),
            paths.config_dir.join("neon.toml"),
            paths.config_dir.join("neon.previous.toml"),
            paths.config_dir.join("neon.pre-migration.toml"),
            paths.config_dir.join("neon-calibration.json"),
            paths.config_dir.join("neon-battery.json"),
            paths.config_dir.join("neon-state.json.corrupt"),
            paths.config_dir.join("neon-state.json.corrupt.1"),
            paths.config_dir.join(&saved),
            paths.config_dir.join("user.conf"),
            paths.config_dir.join("user-input.conf"),
            paths.config_dir.join("neon-state.json"),
            paths.config_dir.join("neon-history.jsonl"),
            paths.config_dir.join("neon-moments.json"),
            paths.config_dir.join("neon-moments.json.lock"),
            paths.config_dir.join("watch-history"),
            paths.config_dir.join("watch_later"),
            paths.config_dir.join("neon-state.json.123.456.tmp"),
            paths.config_dir.join("neon-history.jsonl.456.789.tmp"),
            paths
                .config_dir
                .join("neon-moments.json.789.0123456789abcdef0123456789abcdef.tmp"),
        ] {
            assert!(!removed.exists(), "expected removed: {}", removed.display());
        }
        assert!(paths.root_dir.join(atomic::ROOT_MANAGER_LOCK).is_file());
        assert!(
            paths
                .config_dir
                .join("neon-state.json.my-notes.tmp")
                .is_file()
        );
        assert!(
            paths
                .config_dir
                .join("neon-state.json.123.999.tmp/user.txt")
                .is_file()
        );
        assert!(paths.config_dir.join("scripts/user_custom.lua").is_file());
        assert!(paths.config_dir.join("shaders/user_custom.glsl").is_file());

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn bundle_must_be_coherent_and_nonempty() {
        let base = std::env::temp_dir().join(format!("neon-bundle-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let paths = InstallPaths::resolve(Some(&base.join("root")));
        let plugin_only = base.join("plugin-only");
        let ui_only = base.join("ui-only");
        let zero = base.join("zero");
        let good = base.join("good");
        for dir in [&plugin_only, &ui_only, &zero, &good] {
            std::fs::create_dir_all(dir.join("ui/neon_ui")).unwrap();
            for name in [
                "main.lua",
                "pages.lua",
                "renderer.lua",
                "widgets.lua",
                "neon_i18n.lua",
            ] {
                std::fs::write(dir.join("ui/neon_ui").join(name), "-- ui").unwrap();
            }
        }
        std::fs::remove_dir_all(plugin_only.join("ui")).unwrap();
        let elf = native_plugin_bytes();
        std::fs::write(plugin_only.join(paths.plugin_filename), &elf).unwrap();
        std::fs::write(zero.join(paths.plugin_filename), b"").unwrap();
        std::fs::write(good.join(paths.plugin_filename), &elf).unwrap();
        let stage = base.join("stage");
        std::fs::create_dir_all(&stage).unwrap();
        assert!(stage_bundled_plugin_and_ui(&paths, Some(&plugin_only), &stage).is_err());
        assert!(stage_bundled_plugin_and_ui(&paths, Some(&ui_only), &stage).is_err());
        assert!(stage_bundled_plugin_and_ui(&paths, Some(&zero), &stage).is_err());
        std::fs::write(good.join("ui/neon_ui/main.lua"), b"").unwrap();
        assert!(stage_bundled_plugin_and_ui(&paths, Some(&good), &stage).is_err());
        std::fs::write(good.join("ui/neon_ui/main.lua"), "-- ui").unwrap();
        stage_bundled_plugin_and_ui(&paths, Some(&good), &stage).unwrap();
        assert!(stage.join("scripts").join(paths.plugin_filename).is_file());
        assert!(stage.join("scripts/neon_ui/main.lua").is_file());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn uninstall_refuses_corrupt_receipt_and_neon_toml_alone() {
        let base =
            std::env::temp_dir().join(format!("neon-uninstall-corrupt-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let paths = InstallPaths::resolve(Some(&base));
        seed_install(&paths.root_dir, &paths.config_dir);
        std::fs::write(atomic::ownership_path(&paths.config_dir), "{corrupt").unwrap();
        let err = run_uninstall(&paths, false, None, false).unwrap_err();
        assert!(err.contains("corrupt"), "{err}");
        assert!(paths.config_dir.join("scripts/user_custom.lua").is_file());
        assert!(paths.config_dir.join("mpv.conf").is_file());
        let _ = std::fs::remove_dir_all(&base);

        let base = std::env::temp_dir().join(format!("neon-uninstall-toml-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("scripts")).unwrap();
        std::fs::write(base.join("neon.toml"), "schema_version = 1").unwrap();
        std::fs::write(base.join("scripts/modernz.lua"), "-- user copy").unwrap();
        let paths = InstallPaths::resolve(Some(&base));
        assert!(run_uninstall(&paths, false, None, false).is_err());
        assert!(base.join("scripts/modernz.lua").is_file());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn uninstall_rejects_empty_receipt_path_without_removing_user_files() {
        let base =
            std::env::temp_dir().join(format!("neon-uninstall-empty-path-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let paths = InstallPaths::resolve(Some(&base));
        seed_install(&paths.root_dir, &paths.config_dir);
        std::fs::write(
            atomic::ownership_path(&paths.config_dir),
            r#"{"schema_version":1,"config_files":[""],"runtime_files":[]}"#,
        )
        .unwrap();
        let result = run_uninstall(&paths, false, None, false);
        let kept = paths.config_dir.join("user.conf").is_file();
        let _ = std::fs::remove_dir_all(&base);
        assert!(result.is_err());
        assert!(kept);
    }

    #[test]
    #[cfg(unix)]
    fn uninstall_refuses_managed_files_below_symlinked_directory() {
        let base = std::env::temp_dir().join(format!("neon-uninstall-link-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let paths = InstallPaths::resolve(Some(&base.join("install")));
        seed_install(&paths.root_dir, &paths.config_dir);
        let outside = base.join("external");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("main.lua"), "user data").unwrap();
        std::fs::remove_dir_all(paths.config_dir.join("scripts/neon_ui")).unwrap();
        std::os::unix::fs::symlink(&outside, paths.config_dir.join("scripts/neon_ui")).unwrap();
        std::fs::write(
            atomic::ownership_path(&paths.config_dir),
            r#"{"schema_version":1,"config_files":["input.conf","scripts/neon_ui/main.lua"],"runtime_files":[]}"#,
        ).unwrap();
        let result = run_uninstall(&paths, false, None, false);
        let kept = outside.join("main.lua").is_file();
        let untouched = paths.config_dir.join("input.conf").is_file();
        let _ = std::fs::remove_dir_all(&base);
        assert!(result.is_err());
        assert!(kept);
        assert!(untouched);
    }

    #[test]
    fn failed_uninstall_keeps_marker_and_reruns() {
        let base =
            std::env::temp_dir().join(format!("neon-uninstall-rerun-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let paths = InstallPaths::resolve(Some(&base));
        seed_install(&paths.root_dir, &paths.config_dir);
        std::fs::write(
            atomic::ownership_path(&paths.config_dir),
            r#"{"schema_version":1,"config_files":["mpv.conf","installed-versions.json","scripts/blocker/child.lua"],"runtime_files":[]}"#,
        )
        .unwrap();
        std::fs::write(paths.config_dir.join("scripts/blocker"), "not a dir").unwrap();
        let guard = atomic::lock(&paths.root_dir).unwrap();
        let err = run_uninstall(&paths, true, Some(guard), false).unwrap_err();
        assert!(err.contains("rerun"), "{err}");
        assert!(atomic::ownership_path(&paths.config_dir).is_file());
        assert!(paths.config_dir.join("installed-versions.json").is_file());
        assert!(paths.config_dir.join("mpv.conf").is_file());
        assert!(paths.config_dir.join("neon.toml").is_file());
        assert!(paths.root_dir.join("snapshots").is_dir());
        std::fs::remove_file(paths.config_dir.join("scripts/blocker")).unwrap();
        let guard = atomic::lock(&paths.root_dir).unwrap();
        run_uninstall(&paths, true, Some(guard), false).unwrap();
        assert!(!paths.config_dir.join("mpv.conf").exists());
        assert!(!atomic::ownership_path(&paths.config_dir).exists());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn apply_is_transactional_and_preserves_unrelated_script_opts() {
        let base = std::env::temp_dir().join(format!("neon-apply-tx-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let paths = InstallPaths::resolve(Some(&base));
        std::fs::create_dir_all(paths.config_dir.join("script-opts")).unwrap();
        std::fs::write(
            paths.neon_toml_path(),
            NeonConfig::default().to_toml_string().unwrap(),
        )
        .unwrap();
        std::fs::write(paths.config_dir.join("mpv.conf"), "old").unwrap();
        std::fs::write(paths.config_dir.join("script-opts/stale.conf"), "stale").unwrap();
        std::fs::write(paths.config_dir.join("script-opts/custom.conf"), "keep").unwrap();
        std::fs::write(
            atomic::ownership_path(&paths.config_dir),
            r#"{"schema_version":1,"config_files":["mpv.conf","script-opts/stale.conf","script-opts/modernz.conf"],"runtime_files":[]}"#,
        )
        .unwrap();
        cmd_apply(&paths).unwrap();
        assert_eq!(
            std::fs::read_to_string(paths.config_dir.join("script-opts/stale.conf")).unwrap(),
            "stale"
        );
        assert!(paths.config_dir.join("script-opts/custom.conf").is_file());
        assert!(paths.config_dir.join("script-opts/modernz.conf").is_file());
        assert_ne!(
            std::fs::read_to_string(paths.config_dir.join("mpv.conf")).unwrap(),
            "old"
        );
        let receipt = atomic::load_ownership(&paths.config_dir).unwrap().unwrap();
        assert!(
            receipt
                .config_files
                .contains(&"script-opts/stale.conf".to_string())
        );
        assert!(
            !receipt
                .config_files
                .contains(&"script-opts/custom.conf".to_string())
        );
        cmd_preset(&paths, CliPreset::Potplayer).unwrap();
        let toml = std::fs::read_to_string(paths.neon_toml_path()).unwrap();
        assert!(toml.contains("potplayer"), "{toml}");
        assert!(paths.config_dir.join("input.conf").is_file());
        assert_eq!(
            std::fs::read_to_string(paths.config_dir.join("script-opts/stale.conf")).unwrap(),
            "stale"
        );
        assert_eq!(
            std::fs::read_to_string(paths.config_dir.join("script-opts/custom.conf")).unwrap(),
            "keep"
        );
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

    #[test]
    fn offline_install_adopts_preseeded_assets_and_preserves_custom_scripts() {
        let base =
            std::env::temp_dir().join(format!("neon-offline-install-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let paths = InstallPaths::resolve(Some(&base.join("install")));
        let bundle = base.join("bundle");
        std::fs::create_dir_all(bundle.join("ui/neon_ui")).unwrap();
        let plugin = native_plugin_bytes();
        std::fs::write(bundle.join(paths.plugin_filename), plugin).unwrap();
        for name in [
            "main.lua",
            "pages.lua",
            "renderer.lua",
            "widgets.lua",
            "neon_i18n.lua",
        ] {
            std::fs::write(bundle.join("ui/neon_ui").join(name), "return {}").unwrap();
        }
        let script = paths.config_dir.join("scripts/modernz.lua");
        std::fs::create_dir_all(script.parent().unwrap()).unwrap();
        std::fs::write(&script, "asset").unwrap();
        let font = paths.config_dir.join("fonts/Test.ttf");
        std::fs::create_dir_all(font.parent().unwrap()).unwrap();
        std::fs::write(&font, font_fixture()).unwrap();
        let manifest = Manifest::from_json_str(&format!(
            r#"{{"schema_version":1,"assets":[
                {{"id":"script","kind":"script","repo":"example/script","version":"v1","url":"https://example.com/modernz.lua","dest":"scripts/modernz.lua","tiers":["lite"],"sha256":"{}"}},
                {{"id":"font","kind":"font","repo":"example/font","version":"v1","url":"https://example.com/font.zip","archive_member":"Test.ttf","dest":"fonts/Test.ttf","tiers":["lite"],"sha256":"{}"}}
            ]}}"#,
            provision::digest(&script).unwrap(),
            "0".repeat(64)
        ))
        .unwrap();
        let custom = paths.config_dir.join("scripts/custom.lua");
        std::fs::write(&custom, "return {}").unwrap();
        let opts = InstallOpts {
            tier: Some(CliTier::Lite),
            preset: None,
            channel: None,
            bundle_dir: Some(bundle),
            offline: true,
            skip_binaries: true,
            skip_calibrate: true,
            no_header: true,
            setup: None,
        };
        cmd_install_with_manifest(&paths, &opts, &manifest).unwrap();
        let manager = paths.root_dir.join(atomic::manager_filename());
        assert_eq!(
            provision::digest(&manager).unwrap(),
            provision::digest(&std::env::current_exe().unwrap()).unwrap()
        );
        let versions = provision::Versions::read_receipt(&paths).unwrap().unwrap();
        assert_eq!(versions.source("fonts/Test.ttf"), Some("offline-member"));
        #[cfg(not(windows))]
        assert!(versions.intact(&paths, &manifest, HardwareTier::Lite));
        let receipt = atomic::load_ownership(&paths.config_dir).unwrap().unwrap();
        for asset in manifest.assets_for_tier(HardwareTier::Lite) {
            assert!(receipt.config_files.contains(&asset.dest));
        }
        assert!(cmd_install_with_manifest(&paths, &opts, &manifest).is_err());
        std::fs::write(paths.config_dir.join("user.conf"), "keep-open=yes").unwrap();
        let retained = settings::read(&paths.neon_toml_path()).unwrap();
        run_uninstall(&paths, false, None, false).unwrap();
        assert!(custom.is_file());
        for asset in manifest.assets_for_tier(HardwareTier::Lite) {
            assert!(!paths.config_dir.join(&asset.dest).exists());
        }
        std::fs::create_dir_all(script.parent().unwrap()).unwrap();
        std::fs::write(&script, "asset").unwrap();
        std::fs::create_dir_all(font.parent().unwrap()).unwrap();
        std::fs::write(&font, font_fixture()).unwrap();
        cmd_install_with_manifest(&paths, &opts, &manifest).unwrap();
        assert_eq!(settings::read(&paths.neon_toml_path()).unwrap(), retained);
        assert_eq!(
            std::fs::read_to_string(paths.config_dir.join("user.conf")).unwrap(),
            "keep-open=yes"
        );
        assert!(custom.is_file());
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn offline_install_rejects_wrong_preseeded_assets_without_adopting_them() {
        let base = std::env::temp_dir().join(format!("neon-offline-wrong-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let paths = InstallPaths::resolve(Some(&base.join("install")));
        let bundle = base.join("bundle");
        std::fs::create_dir_all(bundle.join("ui/neon_ui")).unwrap();
        std::fs::write(bundle.join(paths.plugin_filename), native_plugin_bytes()).unwrap();
        for name in [
            "main.lua",
            "pages.lua",
            "renderer.lua",
            "widgets.lua",
            "neon_i18n.lua",
        ] {
            std::fs::write(bundle.join("ui/neon_ui").join(name), "return {}").unwrap();
        }
        let manifest = Manifest::from_json_str(EMBEDDED_MANIFEST).unwrap();
        for asset in manifest.assets_for_tier(HardwareTier::Lite) {
            let dest = paths.config_dir.join(&asset.dest);
            std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
            std::fs::write(dest, "wrong content").unwrap();
        }
        let opts = InstallOpts {
            tier: Some(CliTier::Lite),
            preset: None,
            channel: None,
            bundle_dir: Some(bundle),
            offline: true,
            skip_binaries: true,
            skip_calibrate: true,
            no_header: true,
            setup: None,
        };
        let result = cmd_install(&paths, &opts);
        let receipt = atomic::load_ownership(&paths.config_dir).unwrap();
        let kept = std::fs::read_to_string(paths.config_dir.join("scripts/modernz.lua"))
            .unwrap_or_default();
        let _ = std::fs::remove_dir_all(&base);
        assert!(result.is_err());
        assert!(receipt.is_none());
        assert_eq!(kept, "wrong content");
    }

    #[test]
    fn offline_install_requires_assets_and_mpv_before_ready() {
        let base = std::env::temp_dir().join(format!("neon-offline-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let paths = InstallPaths::resolve(Some(&base));
        std::fs::create_dir_all(&paths.config_dir).unwrap();
        let mut cfg = NeonConfig::default();
        cfg.hardware.tier = TierSetting::Lite;
        cfg.hardware.calibrated_tier = HardwareTier::Lite;
        let manifest = Manifest::from_json_str(EMBEDDED_MANIFEST).unwrap();
        let missing = missing_offline_requirements(&paths, &cfg, false, &manifest);
        assert!(!missing.is_empty(), "fresh offline install must list gaps");
        for asset in manifest.assets_for_tier(HardwareTier::Lite) {
            let dest = paths.config_dir.join(&asset.dest);
            std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
            std::fs::write(dest, "asset").unwrap();
        }
        #[cfg(target_os = "windows")]
        for name in ["mpv.exe", "ffmpeg.exe", "yt-dlp.exe", "deno.exe"] {
            std::fs::write(paths.root_dir.join(name), "bin").unwrap();
        }
        #[cfg(not(target_os = "windows"))]
        std::fs::write(paths.root_dir.join("mpv"), "mpv").unwrap();
        let missing = missing_offline_requirements(&paths, &cfg, false, &manifest);
        assert!(
            missing.iter().any(|item| item == "scripts/modernz.lua"),
            "wrong pre-seeded content must not count as ready: {missing:?}"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn phantom_install_commands_refuse_without_creating_config() {
        let base = std::env::temp_dir().join(format!("neon-phantom-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let paths = InstallPaths::resolve(Some(&base));
        std::fs::create_dir_all(&paths.config_dir).unwrap();
        assert!(cmd_update(&paths, true, None, true, false, true).is_err());
        assert!(cmd_apply(&paths).is_err());
        assert!(cmd_preset(&paths, CliPreset::Default).is_err());
        assert!(cmd_register(&paths).is_err());
        assert!(!paths.neon_toml_path().exists());
        assert!(!paths.config_dir.join("mpv.conf").exists());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn wrong_architecture_plugin_is_rejected() {
        let base = std::env::temp_dir().join(format!("neon-wrong-arch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let good = base.join("good");
        std::fs::write(&good, native_plugin_bytes()).unwrap();
        assert!(native_binary_ok(&good));
        let mut wrong = native_plugin_bytes();
        #[cfg(target_os = "windows")]
        wrong[132..134].copy_from_slice(&0xaa64u16.to_le_bytes());
        #[cfg(target_os = "macos")]
        wrong[4..8].copy_from_slice(&0x0100_000cu32.to_le_bytes());
        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        wrong[18..20].copy_from_slice(&183u16.to_le_bytes());
        if cfg!(target_arch = "aarch64") {
            #[cfg(target_os = "windows")]
            wrong[132..134].copy_from_slice(&0x8664u16.to_le_bytes());
            #[cfg(target_os = "macos")]
            wrong[4..8].copy_from_slice(&0x0100_0007u32.to_le_bytes());
            #[cfg(not(any(target_os = "windows", target_os = "macos")))]
            wrong[18..20].copy_from_slice(&62u16.to_le_bytes());
        }
        let bad = base.join("bad");
        std::fs::write(&bad, wrong).unwrap();
        assert!(!native_binary_ok(&bad));
        let text = base.join("text");
        std::fs::write(&text, vec![b'x'; 8192]).unwrap();
        assert!(!native_binary_ok(&text));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn up_to_date_requires_every_receipt_file() {
        let base = std::env::temp_dir().join(format!("neon-complete-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let paths = InstallPaths::resolve(Some(&base));
        seed_install(&paths.root_dir, &paths.config_dir);
        std::fs::write(paths.plugin_dest(), native_plugin_bytes()).unwrap();
        for name in ["pages.lua", "renderer.lua", "widgets.lua", "neon_i18n.lua"] {
            std::fs::write(paths.config_dir.join("scripts/neon_ui").join(name), "-- ui").unwrap();
        }
        std::fs::write(
            atomic::ownership_path(&paths.config_dir),
            r#"{"schema_version":1,"config_files":["mpv.conf","input.conf","scripts/modernz.lua"],"runtime_files":[]}"#,
        )
        .unwrap();
        assert!(!install_files_complete(&paths));
        std::fs::write(paths.config_dir.join("scripts/modernz.lua"), "-- modernz").unwrap();
        assert!(install_files_complete(&paths));
        std::fs::write(paths.config_dir.join("input.conf"), "").unwrap();
        assert!(!install_files_complete(&paths));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[cfg(unix)]
    #[test]
    fn uninstall_refuses_linked_snapshot_directory() {
        let base =
            std::env::temp_dir().join(format!("neon-uninstall-snaplink-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let paths = InstallPaths::resolve(Some(&base.join("install")));
        seed_install(&paths.root_dir, &paths.config_dir);
        let outside = base.join("external");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("keep.txt"), "keep").unwrap();
        std::fs::remove_dir_all(paths.root_dir.join("snapshots")).unwrap();
        std::os::unix::fs::symlink(&outside, paths.root_dir.join("snapshots")).unwrap();
        let result = run_uninstall(&paths, false, None, false);
        assert!(result.is_err());
        assert!(outside.join("keep.txt").is_file());
        assert!(paths.config_dir.join("mpv.conf").is_file());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn uninstall_removes_root_manager_and_reports_kept_files() {
        let base =
            std::env::temp_dir().join(format!("neon-uninstall-manager-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let paths = InstallPaths::resolve(Some(&base));
        seed_install(&paths.root_dir, &paths.config_dir);
        std::fs::write(
            atomic::ownership_path(&paths.config_dir),
            r#"{"schema_version":1,"config_files":["mpv.conf","installed-versions.json"],"runtime_files":[]}"#,
        )
        .unwrap();
        let manager = paths.root_dir.join(atomic::manager_filename());
        std::fs::write(&manager, "manager").unwrap();
        let digest = provision::digest(&manager).unwrap();
        std::fs::write(
            paths.config_dir.join("installed-versions.json"),
            serde_json::json!({"files":{"neon":["fixture", digest]}}).to_string(),
        )
        .unwrap();
        let guard = atomic::lock(&paths.root_dir).unwrap();
        run_uninstall(&paths, false, Some(guard), false).unwrap();
        assert!(!manager.exists());
        assert!(
            uninstall_outro(false, &paths.root_dir, &paths.config_dir, false)
                .contains("user files kept")
        );
        assert!(
            uninstall_outro(
                true,
                Path::new("/nonexistent-neon-root"),
                &paths.config_dir,
                false
            )
            .contains("uninstalled from")
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn uninstall_preserves_same_root_lock_for_waiting_managers() {
        let base = atomic::staging(&std::env::temp_dir()).unwrap();
        let paths = InstallPaths::resolve(Some(&base));
        seed_install(&paths.root_dir, &paths.config_dir);
        let guard = atomic::lock(&paths.root_dir).unwrap();
        let waiting = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(paths.root_dir.join(atomic::ROOT_MANAGER_LOCK))
            .unwrap();
        assert!(waiting.try_lock().is_err());
        run_uninstall(&paths, true, Some(guard), false).unwrap();
        waiting.try_lock().unwrap();
        assert!(
            atomic::lock(&paths.root_dir).is_err(),
            "a waiting manager and a new manager must contend on the same lock after uninstall"
        );
        waiting.unlock().unwrap();
        drop(waiting);
        drop(atomic::lock(&paths.root_dir).unwrap());
        std::fs::remove_dir_all(base).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn deferred_windows_cleanup_obeys_same_lock_and_generation() {
        use std::io::Read;

        let base = atomic::staging(&std::env::temp_dir()).unwrap();
        let paths = InstallPaths::resolve(Some(&base));
        let manager = paths.root_dir.join("neon.exe");
        std::fs::write(&manager, "manager").unwrap();
        let digest = provision::digest(&manager).unwrap();
        let system = platform::env_absolute_path("SystemRoot").unwrap();
        let mut parent = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--list",
                "--exact",
                "tests::deferred_windows_cleanup_obeys_same_lock_and_generation",
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let parent_id = parent.id().to_string();
        let status = parent.wait().unwrap();
        let mut listed = String::new();
        let mut error = String::new();
        parent
            .stdout
            .take()
            .unwrap()
            .read_to_string(&mut listed)
            .unwrap();
        parent
            .stderr
            .take()
            .unwrap()
            .read_to_string(&mut error)
            .unwrap();
        assert!(status.success(), "parent fixture failed: {status}: {error}");
        assert!(
            listed.contains("tests::deferred_windows_cleanup_obeys_same_lock_and_generation: test"),
            "parent fixture did not list expected test: {listed}"
        );
        let powershell = system.join("System32/WindowsPowerShell/v1.0/powershell.exe");
        let script = concat!(
            "Import-Module Microsoft.PowerShell.Management -ErrorAction Stop\n",
            "$PSModuleAutoLoadingPreference = 'None'\n",
            "if (Get-Module -Name Microsoft.PowerShell.Utility) { Remove-Module Microsoft.PowerShell.Utility -ErrorAction Stop }\n",
            "if (Get-Command -Name Get-FileHash -ErrorAction SilentlyContinue) { throw 'Get-FileHash should be unavailable in this test' }\n",
            include_str!("windows_cleanup.ps1"),
        );
        let run = |token: &str| {
            std::process::Command::new(&powershell)
                .args(["-NoProfile", "-NonInteractive", "-Command", script])
                .env("NEON_CLEANUP_ROOT", &base)
                .env("NEON_CLEANUP_PID", &parent_id)
                .env("NEON_CLEANUP_TOKEN", token)
                .env("NEON_CLEANUP_DIGEST", &digest)
                .output()
                .unwrap()
        };
        let guard = atomic::lock(&base).unwrap();
        let old = guard.prepare_cleanup_token().unwrap();
        assert!(!run(&old).status.success(), "helper entered held lock");
        assert!(manager.is_file());
        drop(guard);
        drop(atomic::lock(&base).unwrap());
        assert!(!run(&old).status.success(), "stale helper deleted manager");
        assert!(manager.is_file());

        let guard = atomic::lock(&base).unwrap();
        let fresh = guard.prepare_cleanup_token().unwrap();
        std::fs::create_dir_all(&paths.config_dir).unwrap();
        let receipt = paths.config_dir.join("installed-versions.json");
        std::fs::write(&receipt, "{}").unwrap();
        drop(guard);
        assert!(
            !run(&fresh).status.success(),
            "helper ignored reinstall receipt"
        );
        assert!(manager.is_file());
        std::fs::remove_file(receipt).unwrap();
        let guard = atomic::lock(&base).unwrap();
        let fresh = guard.prepare_cleanup_token().unwrap();
        drop(guard);
        std::fs::write(&manager, "changed").unwrap();
        assert!(
            !run(&fresh).status.success(),
            "helper removed manager with mismatched digest"
        );
        assert_eq!(std::fs::read_to_string(&manager).unwrap(), "changed");
        assert_eq!(
            std::fs::read_to_string(base.join(atomic::ROOT_MANAGER_LOCK)).unwrap(),
            fresh
        );
        std::fs::write(&manager, "manager").unwrap();
        let result = run(&fresh);
        assert!(
            result.status.success(),
            "cleanup failed: {}{}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
        assert!(!manager.exists());
        assert!(base.join(atomic::ROOT_MANAGER_LOCK).is_file());
        drop(parent);
        drop(atomic::lock(&base).unwrap());
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn u20_missing_config_on_existing_install_offers_recovery() {
        let base = std::env::temp_dir().join(format!("neon-u20-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let paths = InstallPaths::resolve(Some(&base));
        std::fs::create_dir_all(&paths.config_dir).unwrap();
        std::fs::write(
            atomic::ownership_path(&paths.config_dir),
            r#"{"schema_version":1,"config_files":["mpv.conf"],"runtime_files":[]}"#,
        )
        .unwrap();
        std::fs::write(
            paths.config_dir.join("neon.previous.toml"),
            "schema_version = 2\n",
        )
        .unwrap();
        let err = settings::check_missing_config(&paths).unwrap_err();
        assert!(err.contains("neon.previous.toml"), "{err}");
        assert!(err.contains("Nothing was reset"), "{err}");
        assert!(!paths.neon_toml_path().exists());
        let err2 = cmd_update(&paths, true, None, true, false, true).unwrap_err();
        assert!(err2.contains("neon.previous.toml"), "{err2}");
        assert!(!paths.neon_toml_path().exists());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn x08_foreign_mpv_dir_refuses_install_without_changes() {
        let base = std::env::temp_dir().join(format!("neon-x08-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let paths = InstallPaths::resolve(Some(&base));
        std::fs::create_dir_all(&paths.config_dir).unwrap();
        std::fs::write(paths.config_dir.join("mpv.conf"), "vo=gpu\n").unwrap();
        let manifest = Manifest::from_json_str(EMBEDDED_MANIFEST).unwrap();
        let opts = InstallOpts {
            tier: None,
            preset: None,
            channel: None,
            bundle_dir: None,
            offline: false,
            skip_binaries: true,
            skip_calibrate: true,
            no_header: true,
            setup: None,
        };
        let err = cmd_install_with_manifest(&paths, &opts, &manifest).unwrap_err();
        assert!(err.contains("non-Neon"), "{err}");
        assert_eq!(
            std::fs::read_to_string(paths.config_dir.join("mpv.conf")).unwrap(),
            "vo=gpu\n"
        );
        assert!(!atomic::ownership_path(&paths.config_dir).exists());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn online_install_refuses_script_only_foreign_mpv_directory() {
        let base =
            std::env::temp_dir().join(format!("neon-foreign-scripts-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let paths = InstallPaths::resolve(Some(&base));
        std::fs::create_dir_all(paths.config_dir.join("scripts")).unwrap();
        let user = paths.config_dir.join("scripts/custom.lua");
        std::fs::write(&user, "-- user's mpv script").unwrap();
        let opts = InstallOpts {
            tier: None,
            preset: None,
            channel: None,
            bundle_dir: None,
            offline: false,
            skip_binaries: true,
            skip_calibrate: true,
            no_header: true,
            setup: None,
        };
        let manifest = Manifest::from_json_str(EMBEDDED_MANIFEST).unwrap();
        assert!(
            cmd_install_with_manifest(&paths, &opts, &manifest)
                .unwrap_err()
                .contains("non-Neon")
        );
        assert_eq!(
            std::fs::read_to_string(&user).unwrap(),
            "-- user's mpv script"
        );
        assert!(!atomic::ownership_path(&paths.config_dir).exists());
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn unrelated_root_manager_is_not_replaced_by_install() {
        let base =
            std::env::temp_dir().join(format!("neon-foreign-manager-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let paths = InstallPaths::resolve(Some(&base));
        std::fs::create_dir_all(&paths.root_dir).unwrap();
        let manager = paths.root_dir.join(atomic::manager_filename());
        std::fs::write(&manager, "unrelated manager").unwrap();
        let manifest = Manifest::from_json_str(EMBEDDED_MANIFEST).unwrap();
        let opts = InstallOpts {
            tier: None,
            preset: None,
            channel: None,
            bundle_dir: None,
            offline: false,
            skip_binaries: true,
            skip_calibrate: true,
            no_header: true,
            setup: None,
        };
        let err = cmd_install_with_manifest(&paths, &opts, &manifest).unwrap_err();
        assert!(err.contains("non-Neon"), "{err}");
        assert_eq!(
            std::fs::read_to_string(&manager).unwrap(),
            "unrelated manager"
        );
        assert!(!atomic::ownership_path(&paths.config_dir).exists());
        std::fs::copy(std::env::current_exe().unwrap(), &manager).unwrap();
        assert!(!foreign_mpv_install(&paths, &opts));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn installed_open_command_quotes_custom_install_paths() {
        let root = std::env::temp_dir().join("Neon player user's path");
        let paths = InstallPaths::resolve(Some(&root));
        let text = installed_open_command(&paths);
        assert!(text.ends_with(" open"));
        if cfg!(windows) {
            assert!(text.starts_with("Run & '"));
            assert!(text.contains("user''s path"));
            assert!(text.contains("neon.exe'"));
        } else {
            assert!(text.starts_with("Run '"));
            assert!(text.contains("user'\\''s path"));
            assert!(text.contains("neon'"));
        }
    }

    #[test]
    fn release_transfer_feedback_uses_exact_target_not_channel_or_false_current_claim() {
        let mut transfer = provision::ProvisionSummary::default();
        let cached = release_transfer_summary(Some("v0.1.0-beta.1"), "v0.1.0-beta.2", &transfer);
        assert!(cached.contains("v0.1.0-beta.1") && cached.contains("v0.1.0-beta.2"));
        assert!(cached.contains("verified cached archive") && !cached.contains("up to date"));
        let repair = release_transfer_summary(Some("v0.1.0-beta.1"), "v0.1.0-beta.1", &transfer);
        assert_eq!(repair, "v0.1.0-beta.1 (verified cached archive)");
        transfer.downloaded_count = 1;
        transfer.total_bytes = 1024;
        transfer.elapsed_secs = 1.5;
        let downloaded = release_transfer_summary(None, "v0.1.0-beta.2", &transfer);
        assert!(downloaded.starts_with("v0.1.0-beta.2") && downloaded.contains("1.5s"));
    }

    #[test]
    fn fresh_beta_bundle_follows_beta_unless_the_user_chose_a_channel() {
        for (tag, fresh, requested, start, expected, pin) in [
            (
                "v0.1.0-beta.1",
                true,
                None,
                UpdateChannel::Stable,
                UpdateChannel::Beta,
                true,
            ),
            (
                "v0.1.0-beta.1",
                false,
                None,
                UpdateChannel::Stable,
                UpdateChannel::Stable,
                false,
            ),
            (
                "v0.1.0",
                true,
                None,
                UpdateChannel::Stable,
                UpdateChannel::Stable,
                false,
            ),
            (
                "0.1.0-dev",
                true,
                None,
                UpdateChannel::Stable,
                UpdateChannel::Stable,
                false,
            ),
            (
                "v0.1.0-beta.0",
                true,
                None,
                UpdateChannel::Stable,
                UpdateChannel::Stable,
                false,
            ),
            (
                "v0.1.0-beta.1",
                true,
                Some(CliChannel::Stable),
                UpdateChannel::Stable,
                UpdateChannel::Stable,
                true,
            ),
            (
                "v0.1.0",
                false,
                None,
                UpdateChannel::Beta,
                UpdateChannel::Beta,
                false,
            ),
            (
                "v0.1.0",
                true,
                Some(CliChannel::Beta),
                UpdateChannel::Stable,
                UpdateChannel::Beta,
                true,
            ),
        ] {
            let mut cfg = NeonConfig::default();
            cfg.updates.channel = start;
            assert_eq!(
                apply_install_flags(&mut cfg, None, None, requested, fresh, tag),
                pin
            );
            assert_eq!(cfg.updates.channel, expected);
        }
    }

    #[test]
    fn update_requires_review_for_unknown_or_newer_installed_release() {
        let release = provision::release_fixture("v0.1.0-beta.10", &"a".repeat(64));
        for (tag, expected) in [
            (None, true),
            (Some("unrecognized"), true),
            (Some("v0.1.0-beta.11"), true),
            (Some("v0.1.0-beta.10"), false),
            (Some("v0.1.0-beta.9"), false),
        ] {
            let versions: provision::Versions =
                serde_json::from_value(serde_json::json!({"release_tag": tag, "files": {}}))
                    .unwrap();
            assert_eq!(
                update_requires_consent(&versions, &release, None, UpdateChannel::Beta),
                expected,
                "{tag:?}"
            );
            assert!(update_requires_consent(
                &versions,
                &release,
                Some(CliChannel::Beta),
                UpdateChannel::Stable
            ));
        }
    }

    #[test]
    fn approved_update_cannot_replace_known_tag_checksum_with_force_or_yes() {
        let base =
            std::env::temp_dir().join(format!("neon-immutable-release-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let paths = InstallPaths::resolve(Some(&base));
        seed_install(&paths.root_dir, &paths.config_dir);
        let tag = "v0.1.0-beta.10";
        let receipt = paths.config_dir.join("installed-versions.json");
        let known = serde_json::json!({
            "release_tag": tag,
            "files": {"neon": ["a".repeat(64), "c".repeat(64)]}
        })
        .to_string();
        std::fs::write(&receipt, &known).unwrap();
        let settings = settings::read(&paths.neon_toml_path()).unwrap();
        let cache = paths.root_dir.join(".neon-release");
        std::fs::write(&cache, b"original cache").unwrap();
        for force in [false, true] {
            for yes in [false, true] {
                let plan = MutationPlan::Update {
                    release: provision::release_fixture(tag, &"b".repeat(64)),
                    settings: settings.clone(),
                    inputs: launch::UpdateInputs::capture(&paths.config_dir).unwrap(),
                    versions: provision::Versions::load(&paths, false).unwrap(),
                    repair: false,
                };
                let error =
                    cmd_update_reviewed(&paths, true, None, false, force, true, yes, Some(&plan))
                        .unwrap_err();
                assert!(error.contains("Published checksum"), "{error}");
                assert_eq!(std::fs::read_to_string(&receipt).unwrap(), known);
                assert_eq!(std::fs::read(&cache).unwrap(), b"original cache");
                assert_eq!(settings::read(&paths.neon_toml_path()).unwrap(), settings);
                assert!(!atomic::has_transaction_journal(&paths.root_dir));
            }
        }
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn u09_same_release_detects_corrupt_shader_missing_script_opts_and_drifted_input() {
        let base = std::env::temp_dir().join(format!("neon-u09-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let paths = InstallPaths::resolve(Some(&base));
        std::fs::create_dir_all(paths.config_dir.join("scripts/neon_ui")).unwrap();
        std::fs::create_dir_all(paths.config_dir.join("shaders")).unwrap();
        std::fs::create_dir_all(paths.config_dir.join("script-opts")).unwrap();
        std::fs::write(
            paths.config_dir.join("scripts").join(paths.plugin_filename),
            "plugin",
        )
        .unwrap();
        std::fs::write(paths.config_dir.join("scripts/neon_ui/main.lua"), "ui").unwrap();
        std::fs::write(paths.config_dir.join("shaders/CfL.glsl"), "good").unwrap();
        for name in launch::REQUIRED_SCRIPT_OPTS {
            std::fs::write(
                paths.config_dir.join("script-opts").join(name),
                launch::generated("k=v\n"),
            )
            .unwrap();
        }
        assert!(launch::script_opts_intact(&paths.config_dir));
        let plugin_key = format!("scripts/{}", paths.plugin_filename);
        let hash = settings::content_sha256("plugin");
        let ui_hash = settings::content_sha256("ui");
        let shader_hash = settings::content_sha256("good");
        let json = serde_json::json!({
            "files": {
                plugin_key: ["src", hash],
                "scripts/neon_ui/main.lua": ["src", ui_hash],
                "shaders/CfL.glsl": ["src", shader_hash],
            }
        });
        std::fs::write(
            paths.config_dir.join("installed-versions.json"),
            json.to_string(),
        )
        .unwrap();
        let manifest = Manifest::from_json_str(provision::EMBEDDED_MANIFEST).unwrap();
        let versions = provision::Versions::load(&paths, false).unwrap();
        assert!(versions.mismatched(&paths).is_empty());
        assert!(!versions.intact(&paths, &manifest, HardwareTier::Lite));
        assert!(
            versions
                .missing_coverage(&paths, &manifest, HardwareTier::Lite)
                .contains(&"scripts/neon_ui/pages.lua".into())
        );
        std::fs::write(paths.config_dir.join("shaders/CfL.glsl"), "corrupt").unwrap();
        assert_eq!(
            provision::Versions::load(&paths, false)
                .unwrap()
                .mismatched(&paths),
            vec!["shaders/CfL.glsl"]
        );
        std::fs::write(paths.config_dir.join("shaders/CfL.glsl"), "good").unwrap();
        std::fs::remove_file(paths.config_dir.join("script-opts/modernz.conf")).unwrap();
        assert!(!launch::script_opts_intact(&paths.config_dir));
        let input_path = paths.config_dir.join("input.conf");
        std::fs::write(&input_path, "# user edit\n").unwrap();
        assert!(launch::drifted(&input_path));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn open_local_file_uris_preserve_exact_identity() {
        for value in [
            "file:///tmp/Film%20%C3%A9%20%23%2525.mkv",
            "file:/tmp/Film%20%C3%A9%20%23%2525.mkv",
            "file://localhost/tmp/Film%20%C3%A9%20%23%2525.mkv",
            "FILE://LOCALHOST/tmp/Film%20%C3%A9%20%23%2525.mkv",
        ] {
            assert_eq!(
                normalize_media_path(value, false).unwrap(),
                "/tmp/Film é #%25.mkv"
            );
        }
        assert_eq!(
            normalize_media_path("file://localhost/C%3A/Movies/a%20b.mkv", true).unwrap(),
            "C:/Movies/a b.mkv"
        );
        assert_eq!(
            normalize_media_path("file:///C:%5CMovies/a.mkv", true).unwrap(),
            "C:\\Movies/a.mkv"
        );
        for raw in [
            "--no-pause",
            "বাংলা Film #100%.mkv",
            "trailing.mkv ",
            "./file:relative.mkv",
            r"\\server\share\a.mkv",
        ] {
            assert_eq!(normalize_media_path(raw, true).unwrap(), raw);
            assert_eq!(normalize_media_path(raw, false).unwrap(), raw);
        }
        for value in [
            "file://server/share/a.mkv",
            "file://user@localhost/a.mkv",
            "file://localhost",
            "file:relative.mkv",
            "file:",
            "file:///tmp/a%ZZ.mkv",
            "file:///tmp/a%2",
            "file:///tmp/a%.mkv",
            "file:///tmp/a%FF.mkv",
            "file:///tmp/a%00.mkv",
            "file:///tmp/a%0A.mkv",
            "file:///tmp/a%C2%85.mkv",
            "file:///tmp/a#fragment",
            "file:///tmp/a?query",
            "file:////server/share/a.mkv",
            "file://localhost/%2fserver/share/a.mkv",
            "file://localhost/%5cserver/share/a.mkv",
        ] {
            assert!(normalize_media_path(value, false).is_err(), "{value}");
            assert!(normalize_media_path(value, true).is_err(), "{value}");
        }
        assert!(normalize_media_path("file:///relative/drive.mkv", true).is_err());
        assert!(normalize_media_path("file:///C:drive.mkv", true).is_err());
        assert!(normalize_media_path("file:///C:/a%2523.mkv", true).is_ok());
    }

    #[test]
    fn j01_custom_path_with_spaces_keeps_single_file_and_config_dir() {
        let base = std::env::temp_dir().join("Neon Test Café");
        let paths = InstallPaths::resolve(Some(&base));
        let movie = vec!["D:\\Movies With Spaces\\film.mkv".to_string()];
        let args = open_args(&paths, true, &movie, false, false);
        assert!(
            args.contains(&format!("--config-dir={}", paths.config_dir.display())),
            "{args:?}"
        );
        let sep = args.iter().position(|a| a == "--").unwrap();
        assert_eq!(&args[sep + 1..], movie.as_slice());
        assert!(!args.iter().any(|a| a == "--no-config"));
    }

    #[test]
    fn j11_safe_mode_isolates_playback_without_reset_or_history() {
        let base = std::env::temp_dir().join("neon-safe-mode-check");
        let paths = InstallPaths::resolve(Some(&base));
        let movie = vec!["D:\\film.mkv".to_string()];
        let args = open_args(&paths, true, &movie, false, true);
        for required in [
            "--no-config",
            "--load-scripts=no",
            "--no-osc",
            "--no-resume-playback",
            "--title=Neon",
            "--save-watch-history=no",
            "--save-position-on-quit=no",
            "--autocreate-playlist=no",
            "--cache-on-disk=no",
            "--ytdl=no",
        ] {
            assert!(args.iter().any(|a| a == required), "missing {required}");
        }
        assert!(
            args.iter()
                .any(|a| a.starts_with("--osd-playing-msg=Safe mode"))
        );
    }

    #[test]
    fn x07_missing_versions_metadata_never_skips_or_enables_aniskip() {
        let base = std::env::temp_dir().join(format!("neon-x07-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let paths = InstallPaths::resolve(Some(&base));
        std::fs::create_dir_all(&paths.config_dir).unwrap();
        let versions = provision::Versions::load(&paths, false).unwrap();
        assert!(versions.source("neon").is_none());
        let manifest = Manifest::from_json_str(provision::EMBEDDED_MANIFEST).unwrap();
        assert!(!versions.intact(&paths, &manifest, HardwareTier::Lite));
        let cfg = NeonConfig::from_install("schema_version = 1\n", &paths.config_dir).unwrap();
        assert!(!cfg.skip.aniskip);
        let _ = std::fs::remove_dir_all(&base);
    }
}
