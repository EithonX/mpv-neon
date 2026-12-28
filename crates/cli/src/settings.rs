use super::*;
use neon_core::config::sparse::{
    BaselineSnapshot, MigrationClassification, MigrationPreview, ResolvedConfig, SparseConfig,
    preview_v1_to_v2, render_settings_reference, reset_toml_leaf, resolve_sparse, set_toml_leaf,
};
use neon_core::workload::{Calibration, SHADER_FINGERPRINT_FILES, Workload};
use std::fs;
use std::time::{Duration, Instant, SystemTime};

#[derive(Clone, Subcommand)]
pub enum Action {
    /// Preview or migrate legacy preferences to the current settings format.
    Migrate {
        /// Apply the reviewed migration.
        #[arg(long)]
        apply: bool,
        /// Let values matching the old generated template follow current and future defaults.
        #[arg(long, conflicts_with = "preserve_legacy_values")]
        inherit_legacy_defaults: bool,
        /// Keep all existing explicit values, including any old enabled online settings.
        #[arg(long, conflicts_with = "inherit_legacy_defaults")]
        preserve_legacy_values: bool,
    },
    /// Print the resolved path of a configuration file.
    Path {
        /// Configuration file to locate.
        #[arg(value_enum, default_value = "neon.toml")]
        file: ConfigFile,
    },
    /// Open a configuration file in your preferred editor.
    Edit {
        /// Configuration file to open.
        #[arg(value_enum, default_value = "neon.toml")]
        file: ConfigFile,
        /// Confirm editing generated output noninteractively.
        #[arg(long)]
        yes: bool,
    },
    /// List settings, accepted values and release defaults.
    Reference,
    /// Show effective settings and where they came from without changing files.
    Preview {
        /// Preview a replacement settings file.
        file: Option<PathBuf>,
        /// Emit structured setting values and their sources.
        #[arg(long)]
        json: bool,
    },
    /// Print the effective configuration as TOML.
    Show,
    /// Preview the last settings edit or swap back with --apply.
    Undo {
        /// Restore the previous preferences instead of only previewing them.
        #[arg(long)]
        apply: bool,
    },
    /// Explain one setting and whether it follows a default.
    Explain {
        /// Setting name, such as subtitles.always_dialogue.
        key: String,
    },
    /// Set a personal preference and rebuild the configuration.
    Set {
        /// Setting name in section.key form.
        key: String,
        /// New value (TOML literal or plain string).
        value: String,
    },
    /// Remove a personal override and follow the release default.
    Reset {
        /// Setting name in section.key form.
        key: String,
    },
    /// Export portable preferences without machine-specific measurements.
    Export {
        /// Destination preferences file.
        file: PathBuf,
        /// Let legacy default values follow current and future releases.
        #[arg(long, conflicts_with = "preserve_legacy_values")]
        inherit_legacy_defaults: bool,
        /// Keep all existing explicit legacy values.
        #[arg(long, conflicts_with = "inherit_legacy_defaults")]
        preserve_legacy_values: bool,
    },
    /// Preview or replace personal preferences from a file.
    Import {
        /// Portable preferences file.
        file: PathBuf,
        /// Review and apply the replacement.
        #[arg(long)]
        apply: bool,
        /// Confirm the replacement without an interactive prompt.
        #[arg(long, requires = "apply")]
        yes: bool,
        /// Let legacy default values follow current and future releases.
        #[arg(long, conflicts_with = "preserve_legacy_values")]
        inherit_legacy_defaults: bool,
        /// Keep all existing explicit legacy values.
        #[arg(long, conflicts_with = "inherit_legacy_defaults")]
        preserve_legacy_values: bool,
    },
}

impl Action {
    pub fn read_only(&self) -> bool {
        matches!(
            self,
            Self::Reference
                | Self::Show
                | Self::Preview { .. }
                | Self::Explain { .. }
                | Self::Export { .. }
                | Self::Migrate { apply: false, .. }
                | Self::Undo { apply: false }
                | Self::Import { apply: false, .. }
        )
    }
}

#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum ConfigFile {
    #[value(name = "neon.toml")]
    Neon,
    #[value(name = "user.conf")]
    User,
    #[value(name = "user-input.conf")]
    UserInput,
    #[value(name = "mpv.conf")]
    Mpv,
    #[value(name = "input.conf")]
    Input,
}
impl ConfigFile {
    pub fn filename(self) -> &'static str {
        match self {
            Self::Neon => "neon.toml",
            Self::User => "user.conf",
            Self::UserInput => "user-input.conf",
            Self::Mpv => "mpv.conf",
            Self::Input => "input.conf",
        }
    }
    pub fn generated(self) -> bool {
        matches!(self, Self::Mpv | Self::Input)
    }
}

pub fn file_action(paths: &InstallPaths, action: &Action) -> Option<Result<ExitCode, String>> {
    file_action_with_editor(paths, action, false)
}

pub fn terminal_file_action(
    paths: &InstallPaths,
    action: &Action,
) -> Option<Result<ExitCode, String>> {
    file_action_with_editor(paths, action, true)
}

fn file_action_with_editor(
    paths: &InstallPaths,
    action: &Action,
    wait_for_editor: bool,
) -> Option<Result<ExitCode, String>> {
    if let Action::Import {
        file,
        apply: true,
        yes,
        inherit_legacy_defaults,
        preserve_legacy_values,
    } = action
    {
        return Some(import_reviewed(
            paths,
            file,
            *yes,
            *inherit_legacy_defaults,
            *preserve_legacy_values,
        ));
    }
    let (target, edit, yes) = match action {
        Action::Path { file } => (*file, false, false),
        Action::Edit { file, yes } => (*file, true, *yes),
        _ => return None,
    };
    Some((|| {
        let path = paths.config_dir.join(target.filename());
        atomic::validate_destination_ancestors(&paths.root_dir, &path)?;
        let metadata = atomic::regular_file_metadata(&path).map_err(|e| e.to_string())?;
        if !edit {
            println!("{}", path.display());
            return Ok(ExitCode::SUCCESS);
        }
        if atomic::has_transaction_journal(&paths.root_dir) {
            return Err("An update is incomplete. Run neon doctor to inspect or neon update to recover before editing.".into());
        }
        if !paths.config_dir.is_dir()
            || (!matches!(target, ConfigFile::User | ConfigFile::UserInput) && metadata.is_none())
        {
            return Err(format!("Configuration file not found: {}", path.display()));
        }
        if target.generated() {
            let before = provision::digest(&path)?;
            let preferred = if matches!(target, ConfigFile::Mpv) {
                "user.conf"
            } else {
                "user-input.conf"
            };
            if !approval::confirm(
                "Edit generated configuration?",
                &[
                    format!("File: {}", path.display()),
                    format!("Persistent custom edits belong in {preferred}."),
                    "Neon preserves a backup of modified generated output when rebuilding.".into(),
                ],
                "Open generated file",
                yes,
                false,
            )? {
                ui::error_line("Cancelled. Nothing was changed.");
                return Ok(ExitCode::from(130));
            }
            atomic::validate_destination_ancestors(&paths.root_dir, &path)?;
            if provision::digest(&path)? != before {
                return Err("The configuration changed during review. Retry.".into());
            }
        }
        // Desktop file openers cannot open a nonexistent override. Create only the
        // explicitly requested file and never replace an existing or linked path.
        if metadata.is_none() {
            let _manager = atomic::lock(&paths.root_dir)?;
            if atomic::has_transaction_journal(&paths.root_dir) {
                return Err(
                    "An update is incomplete. Recover it before creating an override.".into(),
                );
            }
            atomic::validate_destination_ancestors(&paths.root_dir, &path)?;
            let mut options = std::fs::OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            options
                .open(&path)
                .map_err(|e| format!("Create override {}: {e}", path.display()))?;
            atomic::sync_dir(&paths.config_dir);
            if wait_for_editor {
                println!(
                    "Created override: {}",
                    ui::single_line(&path.to_string_lossy())
                );
            }
        }
        let editor = std::env::var_os("EDITOR")
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| {
                if cfg!(windows) {
                    "notepad.exe"
                } else if cfg!(target_os = "macos") {
                    "open"
                } else {
                    "xdg-open"
                }
                .into()
            });
        let mut command = neon_core::child_env::command(&editor);
        command.arg(&path);
        if wait_for_editor {
            let status = command.status().map_err(|e| format!("Open editor: {e}"))?;
            if !status.success() {
                return Err(format!(
                    "Editor exited unsuccessfully ({status}). Review {} before applying changes.",
                    path.display()
                ));
            }
        } else {
            command.spawn().map_err(|e| format!("Open editor: {e}"))?;
        }
        if target.generated() {
            println!(
                "Editor launched. Persistent overrides belong in {}.",
                if matches!(target, ConfigFile::Mpv) {
                    "user.conf"
                } else {
                    "user-input.conf"
                }
            );
        } else {
            println!("After saving, run neon apply.");
        }
        Ok(ExitCode::SUCCESS)
    })())
}

fn import_reviewed(
    paths: &InstallPaths,
    file: &Path,
    yes: bool,
    inherit: bool,
    preserve: bool,
) -> Result<ExitCode, String> {
    check_missing_config(paths)?;
    let revision = Revision::capture(paths)?;
    let ownership = atomic::require_install_ownership(&paths.config_dir)?;
    let source = read(file)?;
    let updated = transfer_preferences(&source, inherit, preserve, false, true)?;
    NeonConfig::from_install(&updated, &paths.config_dir).map_err(|e| e.to_string())?;
    if updated == revision.raw {
        println!("Preferences already match. Nothing changed.");
        return Ok(ExitCode::SUCCESS);
    }
    if !approval::confirm(
        "Replace Neon preferences?",
        &[
            format!("Source: {}", file.display()),
            format!("Target: {}", paths.neon_toml_path().display()),
            "Replace all explicit preferences; unspecified settings follow release defaults."
                .into(),
            "Keep the current preferences as neon.previous.toml, replacing the previous backup."
                .into(),
            "Keep calibration, personal overrides, viewing history, saved moments and media files."
                .into(),
        ],
        "Import preferences",
        yes,
        false,
    )? {
        ui::error_line("Cancelled. Nothing was changed.");
        return Ok(ExitCode::from(130));
    }
    let _lock = atomic::lock(&paths.root_dir)?;
    if Revision::capture(paths)? != revision
        || read(file)? != source
        || atomic::require_install_ownership(&paths.config_dir)? != ownership
    {
        return Err(
            "Preferences or import source changed during review. Retry to review them.".into(),
        );
    }
    commit_reviewed(paths, &revision.raw, &updated, Some(&revision))?;
    ui::outro("Preferences imported.");
    Ok(ExitCode::SUCCESS)
}

pub fn read(file: &Path) -> Result<String, String> {
    atomic::read_regular_text(file, 1024 * 1024)
        .map_err(|e| format!("Read {}: {e}", file.display()))
}

pub fn stage(
    paths: &InstallPaths,
    stage: &Path,
    cfg: &NeonConfig,
    keys: &[&str],
) -> Result<(), String> {
    let file = paths.neon_toml_path();
    let mut raw = if file.try_exists().map_err(|e| e.to_string())? {
        read(&file)?
    } else {
        "schema_version = 2\n".into()
    };
    let fields = serde_json::to_value(cfg).map_err(|e| e.to_string())?;
    for path in keys {
        let (section, key) = path.split_once('.').ok_or("Invalid setting")?;
        raw = set_toml_leaf(&raw, section, key, &fields[section][key].to_string())
            .map_err(|e| e.to_string())?;
    }
    fs::write(stage.join("neon.toml"), raw).map_err(|e| e.to_string())
}

pub fn save_machine(stage: &Path, cfg: &NeonConfig) -> Result<(), String> {
    fs::write(
        stage.join("neon-calibration.json"),
        serde_json::to_vec(&cfg.hardware.calibrated_tier).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())
}

pub fn check_missing_config(paths: &InstallPaths) -> Result<(), String> {
    let file = paths.neon_toml_path();
    if file.is_file() {
        return Ok(());
    }
    let has_prev = paths.config_dir.join("neon.previous.toml").is_file();
    let has_pre_mig = paths.config_dir.join("neon.pre-migration.toml").is_file();
    let snaps = atomic::list_snapshots(&paths.root_dir);
    let existing = atomic::has_install_marker(&paths.root_dir, &paths.config_dir)
        || has_prev
        || has_pre_mig
        || !snaps.is_empty();
    if !existing {
        return Ok(());
    }
    let mut options = Vec::new();
    if has_prev {
        options.push("restore neon.previous.toml".to_string());
    }
    if has_pre_mig {
        options.push("restore neon.pre-migration.toml".to_string());
    }
    if let Some(latest) = snaps.last().and_then(|p| p.file_name()) {
        options.push(format!("run neon rollback {}", latest.to_string_lossy()));
    }
    let hint = if options.is_empty() {
        "restore your backup, or review neon uninstall before reinstalling with new preferences"
            .to_string()
    } else {
        options.join(", or ")
    };
    Err(format!(
        "Missing settings file at {} on an existing install; {hint}. Nothing was reset.",
        file.display()
    ))
}

pub fn content_sha256(content: &str) -> String {
    use sha2::{Digest, Sha256};
    hex::encode(Sha256::digest(content.as_bytes()))
}

fn commit(paths: &InstallPaths, original: &str, updated: &str) -> Result<(), String> {
    commit_reviewed(paths, original, updated, None)
}

fn commit_reviewed(
    paths: &InstallPaths,
    original: &str,
    updated: &str,
    revision: Option<&Revision>,
) -> Result<(), String> {
    let inputs = launch::UpdateInputs::capture(&paths.config_dir)?;
    let expected_digest = content_sha256(original);
    let mut cfg =
        NeonConfig::from_install(updated, &paths.config_dir).map_err(|e| e.to_string())?;
    let migrating = SparseConfig::from_toml_str(original)
        .map_err(|e| e.to_string())?
        .schema_version
        == 1
        && SparseConfig::from_toml_str(updated)
            .map_err(|e| e.to_string())?
            .schema_version
            == 2;
    if original == updated {
        return Ok(());
    }
    if migrating {
        cfg.hardware.calibrated_tier = load_existing_config(paths)?.hardware.calibrated_tier;
    }
    if atomic::has_install_marker(&paths.root_dir, &paths.config_dir)
        && load_existing_config(paths)?.effective_tier() != cfg.effective_tier()
    {
        provision::require_profile_shaders(paths, cfg.effective_tier())?;
    }
    let stage = atomic::staging(&paths.root_dir)?;
    let _cleanup = Cleanup(stage.clone());
    fs::write(stage.join("neon.toml"), updated).map_err(|e| e.to_string())?;
    if migrating {
        save_machine(&stage, &cfg)?;
    }
    compile_stage(&cfg, paths, &stage)?;
    fs::write(stage.join("neon.previous.toml"), original).map_err(|e| e.to_string())?;
    if migrating
        && !paths
            .config_dir
            .join("neon.pre-migration.toml")
            .try_exists()
            .map_err(|e| e.to_string())?
    {
        fs::write(stage.join("neon.pre-migration.toml"), original).map_err(|e| e.to_string())?;
    }
    if read(&paths.neon_toml_path())? != original
        || launch::UpdateInputs::capture(&paths.config_dir)? != inputs
    {
        return Err("Settings changed. Retry the edit.".into());
    }
    if let Some(expected) = revision
        && Revision::capture(paths)? != *expected
    {
        return Err("Installation changed during settings compilation. Review again.".into());
    }
    atomic::apply_staged_config_with_revision(
        &stage,
        &paths.root_dir,
        &paths.config_dir,
        &expected_digest,
        &inputs.binding_digest(),
    )
}

fn report_migration(previous: &NeonConfig, preview: &MigrationPreview) -> Result<(), String> {
    println!(
        "Preferences: {} pinned · {} follow release defaults",
        preview.preserved_pins.len(),
        preview.inherited_keys.len()
            - usize::from(preview.inherited_keys.contains("hardware.calibrated_tier"))
    );
    let before = serde_json::to_value(previous).map_err(|e| e.to_string())?;
    let after = serde_json::to_value(&preview.resolved.effective).map_err(|e| e.to_string())?;
    for key in &preview.inherited_keys {
        if key == "hardware.calibrated_tier" {
            continue;
        }
        let Some((section, field)) = key.split_once('.') else {
            continue;
        };
        if before[section][field] != after[section][field] {
            println!(
                "{key}: {} → {}",
                before[section][field], after[section][field]
            );
        }
    }
    if preview.resolved.effective.skip.aniskip {
        println!(
            "Online skip lookups stay enabled. Disable with neon config set skip.aniskip false."
        );
    }
    Ok(())
}

struct LegacyPlan {
    previous: NeonConfig,
    preview: MigrationPreview,
    unresolved: bool,
    follow_defaults: bool,
}

fn legacy_plan(raw: &str, inherit: bool, preserve: bool) -> Result<LegacyPlan, String> {
    let previous = NeonConfig::from_toml_str(raw).map_err(|e| e.to_string())?;
    let generated = set_toml_leaf(
        include_str!("legacy_v1_defaults.toml"),
        "hardware",
        "calibrated_tier",
        &serde_json::to_string(&previous.hardware.calibrated_tier).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    let exact = raw
        .strip_prefix('\u{feff}')
        .unwrap_or(raw)
        .replace("\r\n", "\n")
        == generated;
    let defaults = NeonConfig::default();
    let baseline = BaselineSnapshot {
        id: "bundled legacy template",
        generated_toml: generated,
    };
    let inferred = preview_v1_to_v2(raw, &[baseline], &defaults).map_err(|e| e.to_string())?;
    let generated_style =
        inferred.classification == MigrationClassification::KnownGeneratedBaseline;
    if inherit && !generated_style {
        return Err(
            "Settings do not match the full legacy template; explicit values must be preserved."
                .into(),
        );
    }
    let unresolved = generated_style && !exact && !inherit && !preserve;
    let follow_defaults = !preserve && (exact || inherit || unresolved);
    let preview = if follow_defaults {
        inferred
    } else {
        preview_v1_to_v2(raw, &[], &defaults).map_err(|e| e.to_string())?
    };
    Ok(LegacyPlan {
        previous,
        preview,
        unresolved,
        follow_defaults,
    })
}

fn report_legacy(plan: &LegacyPlan) -> Result<(), String> {
    if plan.unresolved {
        println!(
            "Edited legacy-template settings. Equal values may be generated defaults or intentional pins."
        );
        println!("Recommended preview: inherit matching defaults, keep differing values.");
        println!("Choose --inherit-legacy-defaults or --preserve-legacy-values before applying.");
    } else if plan.follow_defaults {
        println!("Matching legacy defaults will follow release defaults.");
    } else {
        println!("Keeping all explicit values except machine calibration.");
    }
    report_migration(&plan.previous, &plan.preview)
}

const LEGACY_CHOICE: &str = "No settings changed. Review and choose --inherit-legacy-defaults or --preserve-legacy-values explicitly.";

fn transfer_preferences(
    raw: &str,
    inherit: bool,
    preserve: bool,
    preview_only: bool,
    report: bool,
) -> Result<String, String> {
    if SparseConfig::from_toml_str(raw)
        .map_err(|e| e.to_string())?
        .schema_version
        == 2
    {
        return neon_core::config::sparse::portable(raw).map_err(|e| e.to_string());
    }
    let plan = legacy_plan(raw, inherit, preserve)?;
    if report {
        report_legacy(&plan)?;
    }
    if plan.unresolved && !preview_only {
        return Err(format!(
            "{LEGACY_CHOICE} Use the neon config import/export command to make this choice."
        ));
    }
    plan.preview
        .migrated_sparse
        .to_toml_string()
        .map_err(|e| e.to_string())
}

fn migrate(
    paths: &InstallPaths,
    raw: &str,
    apply: bool,
    inherit: bool,
    preserve: bool,
) -> Result<(), String> {
    if SparseConfig::from_toml_str(raw)
        .map_err(|e| e.to_string())?
        .schema_version
        == 2
    {
        println!("Already using sparse settings.");
        return Ok(());
    }
    let plan = legacy_plan(raw, inherit, preserve)?;
    report_legacy(&plan)?;
    let updated = plan
        .preview
        .migrated_sparse
        .to_toml_string()
        .map_err(|e| e.to_string())?;
    if apply {
        if plan.unresolved {
            return Err(format!("{LEGACY_CHOICE} Then use --apply."));
        }
        commit(paths, raw, &updated)?;
        ui::outro("Preferences migrated. Reopen Neon to use the updated configuration.");
    } else {
        println!("Preview only. Applying backs up the original.\n{updated}");
    }
    Ok(())
}

pub fn print_reference() {
    print!("{}", render_settings_reference(&NeonConfig::default()));
}

fn report_edit(original: &str, updated: &str, message: &str) {
    if original == updated {
        ui::outro("Preferences already match. Nothing changed.");
    } else {
        ui::outro(message);
    }
}

pub fn set_preset(paths: &InstallPaths, preset: InputPreset) -> Result<bool, String> {
    check_missing_config(paths)?;
    let raw = read(&paths.neon_toml_path())?;
    let value = serde_json::to_string(&preset).map_err(|e| e.to_string())?;
    let updated = set_toml_leaf(&raw, "input", "preset", &value).map_err(|e| e.to_string())?;
    commit(paths, &raw, &updated)?;
    Ok(raw != updated)
}

pub fn run(paths: &InstallPaths, action: Action) -> Result<(), String> {
    check_missing_config(paths)?;
    let file = paths.neon_toml_path();
    let raw = read(&file)?;
    match action {
        Action::Undo { apply } => {
            let previous = read(&paths.config_dir.join("neon.previous.toml"))
                .map_err(|_| "No readable previous settings")?;
            NeonConfig::from_install(&previous, &paths.config_dir).map_err(|e| e.to_string())?;
            if apply {
                commit(paths, &raw, &previous)?;
                report_edit(
                    &raw,
                    &previous,
                    "Previous preferences restored. Reopen Neon to use them.",
                );
            } else {
                println!("Previous settings (use --apply to restore)\n{previous}");
            }
        }
        Action::Migrate {
            apply,
            inherit_legacy_defaults,
            preserve_legacy_values,
        } => {
            migrate(
                paths,
                &raw,
                apply,
                inherit_legacy_defaults,
                preserve_legacy_values,
            )?;
        }
        Action::Path { .. } | Action::Edit { .. } => {
            unreachable!("file actions are handled before locking")
        }
        Action::Reference => print_reference(),
        Action::Show => print!(
            "{}",
            load_existing_config(paths)?
                .to_toml_string()
                .map_err(|e| e.to_string())?
        ),
        Action::Preview { file, json } => {
            let input = file
                .as_deref()
                .map(read)
                .transpose()?
                .unwrap_or_else(|| raw.clone());
            let sparse = SparseConfig::from_toml_str(&input).map_err(|e| e.to_string())?;
            let cfg =
                NeonConfig::from_install(&input, &paths.config_dir).map_err(|e| e.to_string())?;
            let mut defaults = NeonConfig::default();
            if sparse.schema_version == 2 {
                defaults.hardware.calibrated_tier = cfg.hardware.calibrated_tier;
            }
            let resolved = resolve_sparse(&sparse, &defaults).map_err(|e| e.to_string())?;
            let mut rows = Vec::new();
            for (key, trace) in &resolved.traces {
                let mut row = serde_json::to_value(trace).map_err(|e| e.to_string())?;
                if key == "hardware.calibrated_tier" && sparse.schema_version == 2 {
                    row["source"] = "machine".into();
                    row["release_default"] = serde_json::Value::Null;
                }
                if !json {
                    if row["source"] == "machine" {
                        println!(
                            "{key} · {} · machine",
                            cfg.hardware.calibrated_tier.as_str()
                        );
                    } else {
                        println!("{key} · {}", trace.explain());
                    }
                }
                rows.push(row);
            }
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&rows).map_err(|e| e.to_string())?
                );
            }
        }
        Action::Explain { key } => {
            let sparse = SparseConfig::from_toml_str(&raw).map_err(|e| e.to_string())?;
            let mut defaults = NeonConfig::default();
            if sparse.schema_version == 2 {
                defaults.hardware.calibrated_tier =
                    load_existing_config(paths)?.hardware.calibrated_tier;
            }
            if key == "hardware.calibrated_tier" && sparse.schema_version == 2 {
                println!(
                    "{} · machine tier",
                    defaults.hardware.calibrated_tier.as_str()
                );
                return Ok(());
            }
            let resolved = resolve_sparse(&sparse, &defaults).map_err(|e| e.to_string())?;
            println!("{}", resolved.explain(&key).ok_or("Unknown setting")?);
        }
        Action::Set { key, value } => {
            let (section, key) = key.split_once('.').ok_or("Use section.key")?;
            let updated = set_toml_leaf(&raw, section, key, &value)
                .or_else(|_| {
                    set_toml_leaf(
                        &raw,
                        section,
                        key,
                        &serde_json::Value::String(value).to_string(),
                    )
                })
                .map_err(|e| e.to_string())?;
            commit(paths, &raw, &updated)?;
            let message = if section == "updates" && key == "channel" {
                "Release channel saved. Run neon check to compare it."
            } else {
                "Preference saved. Reopen Neon to apply it."
            };
            report_edit(&raw, &updated, message);
        }
        Action::Reset { key } => {
            let (section, key) = key.split_once('.').ok_or("Use section.key")?;
            let updated = reset_toml_leaf(&raw, section, key).map_err(|e| e.to_string())?;
            commit(paths, &raw, &updated)?;
            let message = if section == "updates" && key == "channel" {
                "Release channel reset to the release default. Run neon check to compare it."
            } else {
                "Preference reset to the release default. Reopen Neon to apply it."
            };
            report_edit(&raw, &updated, message);
        }
        Action::Export {
            file,
            inherit_legacy_defaults,
            preserve_legacy_values,
        } => {
            export_portable(
                &raw,
                &file,
                inherit_legacy_defaults,
                preserve_legacy_values,
                true,
            )?;
            println!(
                "Preferences exported to {}. Device measurements were not included.",
                ui::single_line(&file.to_string_lossy())
            );
        }
        Action::Import {
            file,
            apply,
            yes: _,
            inherit_legacy_defaults,
            preserve_legacy_values,
        } => {
            if apply {
                return Err("Preference import requires reviewed confirmation.".into());
            }
            let updated = transfer_preferences(
                &read(&file)?,
                inherit_legacy_defaults,
                preserve_legacy_values,
                true,
                true,
            )?;
            println!(
                "Replacement preview (use --apply to review and confirm replacement)\n{updated}"
            );
        }
    }
    Ok(())
}

fn export_portable(
    raw: &str,
    file: &Path,
    inherit: bool,
    preserve: bool,
    report: bool,
) -> Result<(), String> {
    use std::io::Write;
    let portable = transfer_preferences(raw, inherit, preserve, false, report)?;
    let mut output = fs::File::create_new(file).map_err(|e| {
        format!(
            "Create {}: {e}. Existing files are not overwritten.",
            file.display()
        )
    })?;
    output
        .write_all(portable.as_bytes())
        .and_then(|()| output.sync_all())
        .map_err(|e| format!("Write {}: {e}", file.display()))
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Revision {
    raw: String,
    related: Vec<Option<String>>,
}

impl Revision {
    fn capture(paths: &InstallPaths) -> Result<Self, String> {
        if atomic::has_transaction_journal(&paths.root_dir) {
            return Err("An update is incomplete. Recover it before changing preferences.".into());
        }
        let raw = read(&paths.neon_toml_path())?;
        let mut related = Vec::new();
        for name in [
            "user.conf",
            "user-input.conf",
            "mpv.conf",
            "input.conf",
            "neon-calibration.json",
            "neon-battery.json",
            neon_core::workload::CALIBRATION_MATRIX,
            neon_core::workload::BATTERY_MATRIX,
            "installed-versions.json",
            "neon.previous.toml",
        ] {
            let path = paths.config_dir.join(name);
            atomic::validate_destination_ancestors(&paths.root_dir, &path)?;
            let hash = atomic::regular_file_metadata(&path)
                .map_err(|e| e.to_string())?
                .map(|_| provision::digest(&path))
                .transpose()?;
            related.push(hash);
        }
        let shader_probe = paths
            .config_dir
            .join("shaders")
            .join(SHADER_FINGERPRINT_FILES[0]);
        for mode in [
            neon_core::workload::WorkloadMode::Standard,
            neon_core::workload::WorkloadMode::CinemaUpscale1080p,
            neon_core::workload::WorkloadMode::Downscale4k,
        ] {
            related.push(
                if atomic::validate_destination_ancestors(&paths.root_dir, &shader_probe).is_ok() {
                    Workload::fingerprint_for(&paths.config_dir, mode)
                } else {
                    None
                },
            );
        }
        Ok(Self { raw, related })
    }
}

const CALIBRATION_POLL: Duration = Duration::from_secs(1);
const CALIBRATION_VERIFY: Duration = Duration::from_secs(30);

#[derive(PartialEq, Eq)]
enum CalibrationInput {
    Missing,
    Invalid,
    File {
        bytes: u64,
        modified: Option<SystemTime>,
        created: Option<SystemTime>,
        #[cfg(unix)]
        identity: (u64, u64, i64, i64),
    },
}

impl CalibrationInput {
    fn capture(paths: &InstallPaths, file: &Path) -> Self {
        if atomic::validate_destination_ancestors(&paths.root_dir, file).is_err() {
            return Self::Invalid;
        }
        match atomic::regular_file_metadata(file) {
            Ok(Some(meta)) => Self::File {
                bytes: meta.len(),
                modified: meta.modified().ok(),
                created: meta.created().ok(),
                #[cfg(unix)]
                identity: {
                    use std::os::unix::fs::MetadataExt;
                    (meta.dev(), meta.ino(), meta.ctime(), meta.ctime_nsec())
                },
            },
            Ok(None) => Self::Missing,
            Err(_) => Self::Invalid,
        }
    }
}

struct CalibrationCache {
    value: Calibration,
    inputs: Vec<CalibrationInput>,
    dir: PathBuf,
    checked_at: Instant,
    verified_at: Instant,
}

impl CalibrationCache {
    fn inputs(paths: &InstallPaths) -> Vec<CalibrationInput> {
        std::iter::once(paths.config_dir.join("neon-calibration.json"))
            .chain(
                SHADER_FINGERPRINT_FILES
                    .iter()
                    .map(|name| paths.config_dir.join("shaders").join(name)),
            )
            .chain(std::iter::once(
                paths
                    .config_dir
                    .join(neon_core::workload::CALIBRATION_MATRIX),
            ))
            .chain(
                ["FSRCNNX_x2_8-0-4-1.glsl", "SSimDownscaler.glsl"]
                    .iter()
                    .map(|name| paths.config_dir.join("shaders").join(name)),
            )
            .map(|file| CalibrationInput::capture(paths, &file))
            .collect()
    }

    fn new(paths: &InstallPaths, now: Instant) -> Self {
        let inputs = Self::inputs(paths);
        let value = if matches!(inputs.first(), Some(CalibrationInput::Invalid)) {
            Calibration::default()
        } else if inputs
            .iter()
            .skip(1)
            .take(SHADER_FINGERPRINT_FILES.len())
            .any(|input| matches!(input, CalibrationInput::Invalid))
        {
            Calibration::legacy(&paths.config_dir)
        } else {
            Calibration::load(&paths.config_dir)
        };
        let value = if Self::inputs(paths) == inputs {
            value
        } else {
            Calibration::default()
        };
        Self {
            value,
            inputs,
            dir: paths.config_dir.clone(),
            checked_at: now,
            verified_at: now,
        }
    }

    fn refresh(&mut self, paths: &InstallPaths, now: Instant) -> bool {
        let same_dir = self.dir == paths.config_dir;
        if same_dir && now.duration_since(self.checked_at) < CALIBRATION_POLL {
            return false;
        }
        self.checked_at = now;
        if same_dir
            && Self::inputs(paths) == self.inputs
            && now.duration_since(self.verified_at) < CALIBRATION_VERIFY
        {
            return false;
        }
        let previous_tier = self.value.tier;
        *self = Self::new(paths, now);
        previous_tier != self.value.tier
    }
}

/// A settings draft is a format-preserving document plus the revision that was
/// reviewed. Views never write the installation directly.
pub struct Draft {
    baseline: Revision,
    raw: String,
    replacement: bool,
    baseline_resolved: ResolvedConfig,
    current_resolved: ResolvedConfig,
    calibration: CalibrationCache,
    pub paths: InstallPaths,
}

impl Draft {
    pub fn open(paths: &InstallPaths) -> Result<Self, String> {
        paths.validate_target_dir()?;
        check_missing_config(paths)?;
        let baseline = Revision::capture(paths)?;
        let calibration = CalibrationCache::new(paths, Instant::now());
        let resolved = Self::resolve(&baseline.raw, &calibration.value)?;
        Ok(Self {
            raw: baseline.raw.clone(),
            replacement: false,
            baseline_resolved: resolved.clone(),
            current_resolved: resolved,
            baseline,
            calibration,
            paths: paths.clone(),
        })
    }

    pub fn resolved(&self) -> Result<ResolvedConfig, String> {
        Ok(self.current_resolved.clone())
    }

    pub fn accent_color(&self) -> &str {
        &self.current_resolved.effective.ui.accent_color
    }

    pub fn workload(&self) -> Option<&Workload> {
        self.calibration.value.workload.as_ref()
    }

    pub fn refresh_calibration(&mut self, now: Instant) -> Result<(), String> {
        if self.calibration.refresh(&self.paths, now) {
            let before = Self::resolve(&self.baseline.raw, &self.calibration.value)?;
            let after = Self::resolve(&self.raw, &self.calibration.value)?;
            self.baseline_resolved = before;
            self.current_resolved = after;
        }
        Ok(())
    }

    fn resolve(raw: &str, calibration: &Calibration) -> Result<ResolvedConfig, String> {
        let sparse = SparseConfig::from_toml_str(raw).map_err(|e| e.to_string())?;
        let mut defaults = NeonConfig::default();
        if sparse.schema_version == 2
            && let Some(tier) = calibration.tier
        {
            defaults.hardware.calibrated_tier = tier;
        }
        resolve_sparse(&sparse, &defaults).map_err(|e| e.to_string())
    }

    pub fn edit(&mut self, key: &str, value: Option<&str>) -> Result<(), String> {
        let (section, field) = key.split_once('.').ok_or("Use section.key")?;
        if key == "hardware.calibrated_tier" {
            return Err("Calibration is machine state. Run neon calibrate.".into());
        }
        let candidate = match value {
            Some(value) => set_toml_leaf(&self.raw, section, field, value),
            None => reset_toml_leaf(&self.raw, section, field),
        }
        .map_err(|e| e.to_string())?;
        self.current_resolved = Self::resolve(&candidate, &self.calibration.value)?;
        self.raw = candidate;
        if !self.dirty() {
            self.replacement = false;
        }
        Ok(())
    }

    pub fn dirty(&self) -> bool {
        self.raw != self.baseline.raw
    }

    pub fn discard(&mut self) {
        self.raw.clone_from(&self.baseline.raw);
        self.current_resolved.clone_from(&self.baseline_resolved);
        self.replacement = false;
    }

    pub fn changes(&self) -> Result<Vec<Change>, String> {
        Ok(self
            .baseline_resolved
            .traces
            .iter()
            .filter_map(|(key, from)| {
                let to = self.current_resolved.traces.get(key)?;
                (from != to).then(|| Change {
                    from: from.clone(),
                    to: to.clone(),
                })
            })
            .collect())
    }

    pub fn external_change(&self) -> Result<bool, String> {
        Ok(Revision::capture(&self.paths)? != self.baseline)
    }

    /// Rebase only non-conflicting leaf edits onto the latest source document.
    /// Same-field edits are surfaced for explicit review instead of overwritten.
    pub fn reload_preserving_changes(&mut self) -> Result<(), String> {
        let mut next = Self::open(&self.paths)?;
        if !self.dirty() || next.baseline.raw == self.raw {
            *self = next;
            return Ok(());
        }
        if next.baseline.raw == self.baseline.raw {
            next.current_resolved = Self::resolve(&self.raw, &next.calibration.value)?;
            next.raw.clone_from(&self.raw);
            next.replacement = self.replacement;
            *self = next;
            return Ok(());
        }
        if self.replacement {
            return Err(
                "Saved preferences changed. This replacement draft cannot be merged. Export it to keep a copy, or discard and reload before selecting preferences again.".into(),
            );
        }
        let changes = self.changes()?;
        if changes.is_empty() {
            return Err(
                "Saved preferences changed while your draft document differs. Export or discard the draft before reloading.".into(),
            );
        }
        let current = next.resolved()?;
        let mut rebased = next;
        for change in changes {
            let key = &change.from.key;
            let now = current.traces.get(key).ok_or("Setting removed by update")?;
            if now == &change.to {
                continue;
            }
            if now != &change.from {
                return Err(format!(
                    "Conflict in {key}: disk {}, your draft {}. Copy your preference or discard the draft to reload.",
                    now.explain(),
                    change.to.explain()
                ));
            }
            let value = match change.to.source {
                neon_core::config::sparse::SettingSource::ReleaseDefault
                | neon_core::config::sparse::SettingSource::MigratedInherited => None,
                _ => Some(change.to.effective.as_str()),
            };
            rebased.edit(key, value)?;
        }
        *self = rebased;
        Ok(())
    }

    pub fn apply(&mut self) -> Result<(), String> {
        if !self.dirty() {
            return Ok(());
        }
        self.paths.validate_target_dir()?;
        let _lock = atomic::lock(&self.paths.root_dir)?;
        if self.external_change()? {
            return Err(
                "Settings or installation files changed. Reload and review before applying.".into(),
            );
        }
        commit_reviewed(
            &self.paths,
            &self.baseline.raw,
            &self.raw,
            Some(&self.baseline),
        )?;
        *self = Self::open(&self.paths)?;
        Ok(())
    }

    pub fn undo(&mut self) -> Result<(), String> {
        if self.dirty() {
            return Err("Apply or discard your draft before undoing a saved edit.".into());
        }
        if self.external_change()? {
            return Err("Installation changed. Reload before undoing.".into());
        }
        let previous = read(&self.paths.config_dir.join("neon.previous.toml"))?;
        self.current_resolved = Self::resolve(&previous, &self.calibration.value)?;
        self.raw = previous;
        self.replacement = self.dirty();
        Ok(())
    }

    /// Load portable preferences into the draft, never directly into the installation.
    pub fn import(&mut self, file: &Path) -> Result<(), String> {
        let candidate = transfer_preferences(&read(file)?, false, false, false, false)?;
        self.current_resolved = Self::resolve(&candidate, &self.calibration.value)?;
        self.raw = candidate;
        self.replacement = self.dirty();
        Ok(())
    }

    /// Export the draft (including intentional pins), excluding device calibration.
    pub fn export(&self, file: &Path) -> Result<(), String> {
        export_portable(&self.raw, file, false, false, false)
    }

    pub fn view_file(&self, file: ConfigFile) -> Result<String, String> {
        let path = self.paths.config_dir.join(file.filename());
        atomic::validate_destination_ancestors(&self.paths.root_dir, &path)?;
        read(&path)
    }
}

#[derive(Debug)]
pub struct Change {
    pub from: neon_core::config::sparse::SettingTrace,
    pub to: neon_core::config::sparse::SettingTrace,
}

#[cfg(test)]
mod draft_tests {
    use super::*;
    use neon_core::config::sparse::SettingSource;
    fn fixture(name: &str) -> (InstallPaths, Cleanup) {
        let root = std::env::temp_dir().join(format!("neon-draft-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let paths = InstallPaths::resolve(Some(&root));
        fs::create_dir_all(&paths.config_dir).unwrap();
        fs::write(
            paths.neon_toml_path(),
            "schema_version = 2\n# Keep this comment\n",
        )
        .unwrap();
        (paths, Cleanup(root))
    }

    #[test]
    fn calibration_cache_invalidates_assets_records_and_preserves_draft_edits() {
        let (paths, _cleanup) = fixture("calibration-cache");
        let shaders = paths.config_dir.join("shaders");
        fs::create_dir_all(&shaders).unwrap();
        let shader = shaders.join(SHADER_FINGERPRINT_FILES[0]);
        fs::write(&shader, b"measured shader").unwrap();
        let record_path = paths.config_dir.join("neon-calibration.json");
        let mut record = Workload {
            matrix_version: 0,
            mode: neon_core::workload::WorkloadMode::Standard,
            bit_depth: neon_core::workload::SampleDepth::Eight,
            additional: Vec::new(),
            matrix_issue: None,
            invalid_base: false,
            latest_attempt: None,
            source: [1280, 720],
            cinema: HardwareTier::High,
            fast: HardwareTier::Balanced,
            cinema_tight: false,
            fast_qualified: Some(true),
            width: 1920,
            height: 1080,
            api: "vulkan".into(),
            shaders: Workload::fingerprint(&paths.config_dir).unwrap(),
            gpu: Some("device-a".into()),
            driver: Some("driver-a".into()),
        };
        fs::write(&record_path, serde_json::to_vec(&record).unwrap()).unwrap();
        let mut draft = Draft::open(&paths).unwrap();
        let now = draft.calibration.checked_at;
        assert_eq!(draft.workload().unwrap().gpu.as_deref(), Some("device-a"));
        assert_eq!(
            draft.resolved().unwrap().effective.effective_tier(),
            HardwareTier::High
        );
        let verified = draft.calibration.verified_at;
        for _ in 0..20 {
            draft
                .refresh_calibration(now + Duration::from_millis(100))
                .unwrap();
            assert_eq!(
                draft.resolved().unwrap().effective.effective_tier(),
                HardwareTier::High
            );
        }
        assert_eq!(draft.calibration.verified_at, verified);
        fs::write(&shader, b"replacement shader bytes").unwrap();
        draft.refresh_calibration(now + CALIBRATION_POLL).unwrap();
        assert!(draft.workload().is_none());
        assert_eq!(
            draft.resolved().unwrap().effective.effective_tier(),
            HardwareTier::Balanced
        );
        assert!(!draft.dirty());
        draft.edit("hardware.tier", Some("\"high\"")).unwrap();
        assert!(draft.apply().unwrap_err().contains("changed"));
        draft.discard();

        record.shaders = Workload::fingerprint(&paths.config_dir).unwrap();
        record.cinema = HardwareTier::Lite;
        record.fast = HardwareTier::Lite;
        record.gpu = Some("device-b".into());
        record.driver = Some("driver-b".into());
        fs::write(&record_path, serde_json::to_vec(&record).unwrap()).unwrap();
        draft
            .refresh_calibration(now + CALIBRATION_POLL * 2)
            .unwrap();
        assert_eq!(draft.workload().unwrap().gpu.as_deref(), Some("device-b"));
        assert_eq!(
            draft.resolved().unwrap().effective.effective_tier(),
            HardwareTier::Lite
        );
        record.gpu = Some("device-c".into());
        record.driver = Some("driver-c-replacement".into());
        fs::write(&record_path, serde_json::to_vec(&record).unwrap()).unwrap();
        draft
            .refresh_calibration(now + CALIBRATION_POLL * 3)
            .unwrap();
        assert_eq!(draft.workload().unwrap().gpu.as_deref(), Some("device-c"));
        assert_eq!(
            draft.workload().unwrap().driver.as_deref(),
            Some("driver-c-replacement")
        );
        assert_eq!(
            draft.resolved().unwrap().effective.effective_tier(),
            HardwareTier::Lite
        );
        draft.edit("hardware.tier", Some("\"high\"")).unwrap();
        assert_eq!(
            draft.resolved().unwrap().effective.effective_tier(),
            HardwareTier::High
        );
        let changes = draft.changes().unwrap();
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].to.key, "hardware.tier");
        assert!(draft.apply().unwrap_err().contains("changed"));
        draft.reload_preserving_changes().unwrap();
        assert!(draft.dirty());
        assert_eq!(draft.workload().unwrap().gpu.as_deref(), Some("device-c"));
        draft.discard();
        assert_eq!(
            draft.resolved().unwrap().effective.effective_tier(),
            HardwareTier::Lite
        );

        let refreshed = draft.calibration.verified_at;
        fs::write(&shader, b"unobserved replacement").unwrap();
        draft.calibration.inputs = CalibrationCache::inputs(&paths);
        draft
            .refresh_calibration(refreshed + CALIBRATION_POLL)
            .unwrap();
        assert!(draft.workload().is_some());
        draft
            .refresh_calibration(refreshed + CALIBRATION_VERIFY)
            .unwrap();
        assert!(draft.workload().is_none());
        assert_eq!(
            draft.resolved().unwrap().effective.effective_tier(),
            HardwareTier::Balanced
        );
    }

    #[test]
    fn legacy_machine_tier_remains_independent_of_invalid_shader_asset() {
        let (paths, _cleanup) = fixture("legacy-calibration-assets");
        fs::create_dir_all(
            paths
                .config_dir
                .join("shaders")
                .join(SHADER_FINGERPRINT_FILES[0]),
        )
        .unwrap();
        fs::write(paths.config_dir.join("neon-calibration.json"), r#""lite""#).unwrap();
        let draft = Draft::open(&paths).unwrap();
        assert!(draft.workload().is_none());
        assert_eq!(
            draft.resolved().unwrap().effective.effective_tier(),
            HardwareTier::Lite
        );
    }

    #[test]
    fn explicit_default_is_a_real_pin_and_reset_inherits() {
        let (paths, _cleanup) = fixture("pin");
        let mut draft = Draft::open(&paths).unwrap();
        let key = "hardware.tier";
        let value = draft.resolved().unwrap().traces[key].effective.clone();
        draft.edit(key, Some(&value)).unwrap();
        assert!(draft.dirty());
        let change = draft.changes().unwrap();
        assert_eq!(change.len(), 1);
        assert_eq!(change[0].from.source, SettingSource::ReleaseDefault);
        assert_eq!(change[0].to.source, SettingSource::UserPin);
        draft.edit(key, None).unwrap();
        assert_eq!(
            draft.resolved().unwrap().traces[key].source,
            SettingSource::ReleaseDefault
        );
        assert!(!read(&paths.neon_toml_path()).unwrap().contains("hardware"));
    }

    #[test]
    fn portable_transfer_is_reviewed_and_does_not_overwrite() {
        let (paths, _cleanup) = fixture("transfer");
        let imported = paths.root_dir.join("import.toml");
        fs::write(
            &imported,
            "schema_version = 2\n[hardware]\ntier = \"high\"\ncalibrated_tier = \"lite\"\n",
        )
        .unwrap();
        let mut draft = Draft::open(&paths).unwrap();
        draft.import(&imported).unwrap();
        assert!(draft.dirty());
        assert_eq!(
            draft.resolved().unwrap().effective.hardware.tier,
            TierSetting::High
        );
        assert!(!read(&paths.neon_toml_path()).unwrap().contains("hardware"));
        let exported = paths.root_dir.join("export.toml");
        draft.export(&exported).unwrap();
        assert!(!read(&exported).unwrap().contains("calibrated_tier"));
        assert!(draft.export(&exported).is_err());
        let before = draft.raw.clone();
        fs::write(&imported, "not a config").unwrap();
        assert!(draft.import(&imported).is_err());
        assert_eq!(draft.raw, before);
    }

    #[test]
    fn ambiguous_legacy_transfer_cannot_bypass_review_in_settings_draft() {
        let (paths, _cleanup) = fixture("legacy-transfer-review");
        let raw = include_str!("legacy_v1_defaults.toml")
            .replace("default_volume = 70", "default_volume = 55");
        let source = paths.root_dir.join("legacy.toml");
        let target = paths.root_dir.join("portable.toml");
        fs::write(&source, &raw).unwrap();
        let mut draft = Draft::open(&paths).unwrap();
        let before = draft.raw.clone();
        assert!(
            draft
                .import(&source)
                .unwrap_err()
                .contains("--inherit-legacy-defaults")
        );
        assert_eq!(draft.raw, before);
        fs::write(paths.neon_toml_path(), &raw).unwrap();
        let draft = Draft::open(&paths).unwrap();
        assert!(
            draft
                .export(&target)
                .unwrap_err()
                .contains("--preserve-legacy-values")
        );
        assert!(!target.exists());
        assert_eq!(read(&paths.neon_toml_path()).unwrap(), raw);
    }

    #[test]
    fn replacement_reload_preserves_document_bytes_and_never_merges_external_source() {
        let (paths, _cleanup) = fixture("replacement-reload");
        let imported = paths.root_dir.join("portable.toml");
        fs::write(&imported, "schema_version=2\n").unwrap();
        let mut draft = Draft::open(&paths).unwrap();
        draft.import(&imported).unwrap();
        assert!(draft.dirty());
        assert!(draft.changes().unwrap().is_empty());
        let replacement = draft.raw.clone();
        fs::write(
            paths.config_dir.join("user.conf"),
            "# external personal edit\n",
        )
        .unwrap();
        draft.reload_preserving_changes().unwrap();
        assert_eq!(draft.raw, replacement);
        assert!(draft.dirty() && draft.replacement);
        let external = "schema_version = 2\n# Changed externally\n[ui]\nhub_history = false\n";
        fs::write(paths.neon_toml_path(), external).unwrap();
        assert!(
            draft
                .reload_preserving_changes()
                .unwrap_err()
                .contains("replacement")
        );
        assert_eq!(draft.raw, replacement);
        assert_eq!(read(&paths.neon_toml_path()).unwrap(), external);

        draft.discard();
        draft.reload_preserving_changes().unwrap();
        assert_eq!(draft.raw, external);
        assert!(!draft.dirty() && !draft.replacement);
        draft.import(&imported).unwrap();
        draft.apply().unwrap();
        assert_eq!(read(&paths.neon_toml_path()).unwrap(), replacement);
        assert!(!draft.dirty() && !draft.replacement);
        draft.undo().unwrap();
        assert!(draft.replacement && draft.dirty());
        assert_eq!(draft.raw, external);
        fs::write(
            paths.config_dir.join("user.conf"),
            "# later personal edit\n",
        )
        .unwrap();
        draft.reload_preserving_changes().unwrap();
        assert_eq!(draft.raw, external);
        fs::write(
            paths.neon_toml_path(),
            "schema_version=2\n# newer saved source\n",
        )
        .unwrap();
        assert!(
            draft
                .reload_preserving_changes()
                .unwrap_err()
                .contains("replacement")
        );
        assert_eq!(draft.raw, external);

        fs::write(paths.neon_toml_path(), external).unwrap();
        draft.reload_preserving_changes().unwrap();
        assert!(!draft.dirty() && !draft.replacement);
        assert_eq!(draft.raw, external);
    }

    #[test]
    fn nonconflicting_edit_rebases_without_losing_disk_comments() {
        let (paths, _cleanup) = fixture("merge");
        let mut draft = Draft::open(&paths).unwrap();
        draft.edit("hardware.tier", Some("\"high\"")).unwrap();
        fs::write(
            paths.neon_toml_path(),
            "schema_version = 2\n# External comment\n[audio]\ndefault_volume = 35\n",
        )
        .unwrap();
        assert!(draft.apply().is_err());
        draft.reload_preserving_changes().unwrap();
        let resolved = draft.resolved().unwrap();
        assert_eq!(resolved.effective.hardware.tier, TierSetting::High);
        assert_eq!(resolved.effective.audio.default_volume, 35);
        assert!(draft.raw.contains("# External comment"));
    }

    #[test]
    fn same_field_conflict_preserves_draft_and_disk() {
        let (paths, _cleanup) = fixture("conflict");
        let mut draft = Draft::open(&paths).unwrap();
        draft.edit("hardware.tier", Some("\"high\"")).unwrap();
        fs::write(
            paths.neon_toml_path(),
            "schema_version = 2\n[hardware]\ntier = \"lite\"\n",
        )
        .unwrap();
        assert!(
            draft
                .reload_preserving_changes()
                .unwrap_err()
                .contains("hardware.tier")
        );
        assert_eq!(
            draft.resolved().unwrap().effective.hardware.tier,
            TierSetting::High
        );
        assert!(read(&paths.neon_toml_path()).unwrap().contains("lite"));
    }

    #[test]
    fn generated_edit_is_a_revision_boundary_and_commit_preserves_user_file() {
        let (paths, _cleanup) = fixture("revision");
        fs::write(paths.config_dir.join("user.conf"), "volume=21\n").unwrap();
        let mut draft = Draft::open(&paths).unwrap();
        draft.edit("hardware.tier", Some("\"high\"")).unwrap();
        fs::write(paths.config_dir.join("mpv.conf"), "vo=gpu\n").unwrap();
        assert!(draft.apply().is_err());
        draft.reload_preserving_changes().unwrap();
        draft.apply().unwrap();
        assert!(!draft.dirty());
        assert_eq!(
            read(&paths.config_dir.join("user.conf")).unwrap(),
            "volume=21\n"
        );
        assert!(fs::read_dir(&paths.config_dir).unwrap().any(|e| {
            e.unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with("mpv.conf.saved-")
        }));
        draft.undo().unwrap();
        assert!(draft.dirty());
        assert_eq!(
            draft.resolved().unwrap().effective.hardware.tier,
            TierSetting::Auto
        );
    }
}
