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
    Path,
    Edit,
    Reference,
    Show,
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

pub fn read(file: &Path) -> Result<String, String> {
    let meta = fs::symlink_metadata(file).map_err(|e| e.to_string())?;
    if !meta.is_file() || meta.len() > 1024 * 1024 {
        return Err("Expected a regular settings file under 1 MiB".into());
    }
    fs::read_to_string(file).map_err(|e| e.to_string())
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

fn commit(paths: &InstallPaths, original: &str, updated: &str) -> Result<(), String> {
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
    if read(&paths.neon_toml_path())? != original {
        return Err("Settings changed. Retry the edit.".into());
    }
    atomic::create_snapshot(&paths.root_dir, &paths.config_dir)?;
    if read(&paths.neon_toml_path())? != original {
        return Err("Settings changed during backup.".into());
    }
    atomic::apply_staged_config(&stage, &paths.root_dir, &paths.config_dir)
}

pub fn run(paths: &InstallPaths, action: Action) -> Result<(), String> {
    let file = paths.neon_toml_path();
    let raw = read(&file)?;
    match action {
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
        Action::Path => println!("{}", file.display()),
        Action::Edit => {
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
                .arg(file)
                .spawn()
                .map_err(|e| e.to_string())?;
            println!("After saving, run neon apply");
        }
        Action::Reference => print!("{}", render_settings_reference(&NeonConfig::default())),
        Action::Show => print!(
            "{}",
            load_existing_config(paths)?
                .to_toml_string()
                .map_err(|e| e.to_string())?
        ),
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
