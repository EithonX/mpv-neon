use super::*;
use neon_core::config::sparse::{
    SparseConfig, render_settings_reference, reset_toml_leaf, resolve_sparse, set_toml_leaf,
};
use std::fs;

#[derive(Subcommand)]
pub enum Action {
    Migrate {
        #[arg(long)]
        apply: bool,
    },
    /// Print the resolved path of a configuration file.
    Path {
        #[arg(value_enum, default_value = "neon.toml")]
        file: ConfigFile,
    },
    /// Open a configuration file in your preferred editor.
    Edit {
        #[arg(value_enum, default_value = "neon.toml")]
        file: ConfigFile,
        /// Confirm editing generated output noninteractively.
        #[arg(long)]
        yes: bool,
    },
    Reference,
    /// Show effective settings and where they came from without changing files.
    Preview {
        /// Preview a replacement settings file.
        file: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    Show,
    /// Preview the last settings edit or swap back with --apply.
    Undo {
        #[arg(long)]
        apply: bool,
    },
    Explain {
        key: String,
    },
    Set {
        key: String,
        value: String,
    },
    Reset {
        key: String,
    },
    Export {
        file: PathBuf,
    },
    Import {
        file: PathBuf,
        #[arg(long)]
        apply: bool,
    },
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
    fn filename(self) -> &'static str {
        match self {
            Self::Neon => "neon.toml",
            Self::User => "user.conf",
            Self::UserInput => "user-input.conf",
            Self::Mpv => "mpv.conf",
            Self::Input => "input.conf",
        }
    }
    fn generated(self) -> bool {
        matches!(self, Self::Mpv | Self::Input)
    }
}

pub fn file_action(paths: &InstallPaths, action: &Action) -> Option<Result<ExitCode, String>> {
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
        let editor = std::env::var_os("EDITOR").unwrap_or_else(|| {
            if cfg!(windows) {
                "notepad.exe"
            } else if cfg!(target_os = "macos") {
                "open"
            } else {
                "xdg-open"
            }
            .into()
        });
        Command::new(editor)
            .arg(&path)
            .spawn()
            .map_err(|e| format!("Open editor: {e}"))?;
        if target.generated() {
            println!(
                "Generated configuration opened. Persistent overrides belong in {}.",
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
        "restore your backup or run neon install to recreate it".to_string()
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
    let stage = atomic::staging(&paths.root_dir)?;
    let _cleanup = Cleanup(stage.clone());
    fs::write(stage.join("neon.toml"), updated).map_err(|e| e.to_string())?;
    if migrating {
        cfg.hardware.calibrated_tier = load_existing_config(paths)?.hardware.calibrated_tier;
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
    atomic::apply_staged_config_with_guard(
        &stage,
        &paths.root_dir,
        &paths.config_dir,
        Some(&expected_digest),
    )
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
            } else {
                println!("Previous settings (use --apply to restore)\n{previous}");
            }
        }
        Action::Migrate { apply } => {
            if SparseConfig::from_toml_str(&raw)
                .map_err(|e| e.to_string())?
                .schema_version
                == 2
            {
                println!("Already using sparse settings.");
                return Ok(());
            }
            let tier = load_existing_config(paths)?.hardware.calibrated_tier;
            let generated = set_toml_leaf(
                include_str!("bfabf07.toml"),
                "hardware",
                "calibrated_tier",
                &serde_json::to_string(&tier).map_err(|e| e.to_string())?,
            )
            .map_err(|e| e.to_string())?;
            let updated = if raw == generated {
                println!(
                    "Matches the generated bfabf07 defaults. Equal values will follow future defaults."
                );
                "schema_version = 2\n".to_owned()
            } else {
                println!(
                    "Unrecognized or edited settings. Keeping all explicit choices except machine calibration."
                );
                neon_core::config::sparse::portable(&raw).map_err(|e| e.to_string())?
            };
            if apply {
                commit(paths, &raw, &updated)?;
            } else {
                println!(
                    "Preview only. Use --apply to migrate and back up the original.\n{updated}"
                );
            }
        }
        Action::Path { .. } | Action::Edit { .. } => {
            unreachable!("file actions are handled before locking")
        }
        Action::Reference => print!("{}", render_settings_reference(&NeonConfig::default())),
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
            defaults.hardware.calibrated_tier =
                load_existing_config(paths)?.hardware.calibrated_tier;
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
        }
        Action::Reset { key } => {
            let (section, key) = key.split_once('.').ok_or("Use section.key")?;
            let updated = reset_toml_leaf(&raw, section, key).map_err(|e| e.to_string())?;
            commit(paths, &raw, &updated)?;
        }
        Action::Export { file } => {
            use std::io::Write;
            let portable = neon_core::config::sparse::portable(&raw).map_err(|e| e.to_string())?;
            fs::File::create_new(file)
                .and_then(|mut f| f.write_all(portable.as_bytes()))
                .map_err(|e| e.to_string())?;
        }
        Action::Import { file, apply } => {
            let updated =
                neon_core::config::sparse::portable(&read(&file)?).map_err(|e| e.to_string())?;
            if apply {
                commit(paths, &raw, &updated)?;
            } else {
                println!("Replacement preview (use --apply to replace settings)\n{updated}");
            }
        }
    }
    Ok(())
}
