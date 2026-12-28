use crate::{Cleanup, InstallPaths, NeonConfig, atomic, compile_stage, settings};
use sha2::{Digest, Sha256};
use std::path::Path;

pub fn stamp(cfg: &NeonConfig, bindings: Option<&str>) -> Result<String, String> {
    let mut hash = Sha256::new();
    hash.update(include_bytes!("../../core/src/config/compiler.rs"));
    hash.update(include_bytes!("../../core/src/config/presets.rs"));
    hash.update(serde_json::to_vec(cfg).map_err(|e| e.to_string())?);
    hash.update([0]);
    hash.update(bindings.unwrap_or_default().as_bytes());
    Ok(format!(
        "# neon-settings-v1 {}",
        hex::encode(hash.finalize())
    ))
}

const MARKER: &str = "# neon-output-v1 ";

pub fn generated(body: &str) -> String {
    format!(
        "{MARKER}{}\n{body}",
        hex::encode(Sha256::digest(body.as_bytes()))
    )
}

fn verified_body(text: &str) -> Option<&str> {
    let body = if text.starts_with("# neon-settings-v1 ") {
        text.split_once('\n').map_or("", |(_, rest)| rest)
    } else {
        text
    };
    body.strip_prefix(MARKER)
        .and_then(|s| s.split_once('\n'))
        .filter(|(hash, content)| *hash == hex::encode(Sha256::digest(content.as_bytes())))
        .map(|(_, content)| content)
}

fn intact(text: &str) -> bool {
    verified_body(text).is_some()
}

pub(crate) fn verified_generated_file(path: &Path) -> bool {
    settings::read(path).is_ok_and(|text| intact(&text))
}

pub fn drifted(path: &Path) -> bool {
    settings::read(path).is_ok_and(|text| !text.is_empty() && !intact(&text))
}

pub fn preserve_output(dst: &Path, previous: &Path, next: &Path) -> Result<(), String> {
    use std::io::Write;
    let Some(name) = dst.file_name().and_then(|s| s.to_str()) else {
        return Ok(());
    };
    let script_opt = dst
        .parent()
        .and_then(Path::file_name)
        .and_then(|s| s.to_str())
        == Some("script-opts")
        && REQUIRED_SCRIPT_OPTS.contains(&name);
    if !matches!(name, "mpv.conf" | "input.conf") && !script_opt {
        return Ok(());
    }
    let Ok(next_text) = settings::read(next) else {
        return Ok(());
    };
    let Some(body) = verified_body(&next_text) else {
        return Ok(());
    };
    let old = settings::read(previous)?;
    if intact(&old) || old == body {
        return Ok(());
    }
    let digest = hex::encode(Sha256::digest(old.as_bytes()));
    let saved = dst.with_file_name(format!("{name}.saved-{}", &digest[..12]));
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    match opts.open(&saved) {
        Ok(mut f) => {
            if let Err(e) = f.write_all(old.as_bytes()).and_then(|_| f.sync_all()) {
                drop(f);
                let _ = std::fs::remove_file(&saved);
                return Err(format!("Cannot preserve {name}: {e}"));
            }
        }
        Err(e)
            if e.kind() == std::io::ErrorKind::AlreadyExists
                && settings::read(&saved).as_ref() == Ok(&old) => {}
        Err(e) => return Err(format!("Cannot preserve {name}: {e}")),
    }
    eprintln!("Previous {name} saved at {}", saved.display());
    Ok(())
}

#[derive(PartialEq, Eq)]
pub struct UpdateInputs {
    bindings: Option<String>,
    calibration: Option<String>,
    battery: Option<String>,
    calibration_matrix: Option<String>,
    battery_matrix: Option<String>,
}
impl UpdateInputs {
    pub fn binding_digest(&self) -> String {
        self.bindings
            .as_deref()
            .map_or_else(String::new, settings::content_sha256)
    }

    pub fn capture(dir: &Path) -> Result<Self, String> {
        Ok(Self {
            bindings: optional(&dir.join("user-input.conf"))?,
            battery: optional(&dir.join("neon-battery.json"))?,
            calibration: optional(&dir.join("neon-calibration.json"))?,
            calibration_matrix: optional(&dir.join(neon_core::workload::CALIBRATION_MATRIX))?,
            battery_matrix: optional(&dir.join(neon_core::workload::BATTERY_MATRIX))?,
        })
    }
}

fn optional(file: &Path) -> Result<Option<String>, String> {
    if file.is_symlink() {
        return Err("Linked settings file. Run neon doctor.".into());
    }
    if !file.try_exists().map_err(|e| e.to_string())? {
        return Ok(None);
    }
    settings::read(file).map(Some)
}

#[derive(Debug)]
pub enum SyncError {
    InvalidSettings(String),
    Update(String),
}

impl From<String> for SyncError {
    fn from(message: String) -> Self {
        Self::Update(message)
    }
}
impl From<SyncError> for String {
    fn from(error: SyncError) -> Self {
        match error {
            SyncError::InvalidSettings(message) | SyncError::Update(message) => message,
        }
    }
}

pub const REQUIRED_SCRIPT_OPTS: &[&str] = &[
    "modernz.conf",
    "thumbfast.conf",
    "pause_indicator_lite.conf",
    "console.conf",
];

pub fn script_opts_intact(dir: &Path) -> bool {
    REQUIRED_SCRIPT_OPTS.iter().all(|name| {
        let path = dir.join("script-opts").join(name);
        settings::read(&path).is_ok_and(|text| intact(&text))
    })
}

/// Compare the generated artifacts to the actual typed settings, rather than
/// treating a non-empty script options file or an old valid checksum as current.
pub fn generated_matches(paths: &InstallPaths, cfg: &NeonConfig) -> Result<bool, String> {
    let dir = &paths.config_dir;
    let bindings = optional(&dir.join("user-input.conf"))?;
    if crate::atomic::regular_file_metadata(&dir.join("user.conf"))
        .map_err(|e| e.to_string())?
        .is_none()
    {
        return Ok(false);
    }
    let expected = neon_core::config::compiler::compile_all(
        cfg,
        neon_core::config::TargetOs::current(),
        bindings.as_deref(),
    )
    .map_err(|e| e.to_string())?;
    let mpv = format!(
        "{}\n{}",
        stamp(cfg, bindings.as_deref())?,
        generated(&expected.mpv_conf)
    );
    if optional(&dir.join("mpv.conf"))?.as_deref() != Some(mpv.as_str())
        || optional(&dir.join("input.conf"))?.as_deref()
            != Some(generated(&expected.input_conf).as_str())
    {
        return Ok(false);
    }
    for (name, content) in expected.script_opts {
        if optional(&dir.join("script-opts").join(name))?.as_deref()
            != Some(generated(&content).as_str())
        {
            return Ok(false);
        }
    }
    Ok(true)
}

pub fn script_opts_match(dir: &Path, cfg: &NeonConfig) -> bool {
    neon_core::config::compiler::compile_all(cfg, neon_core::config::TargetOs::current(), None)
        .is_ok_and(|expected| {
            expected.script_opts.into_iter().all(|(name, content)| {
                optional(&dir.join("script-opts").join(name))
                    .ok()
                    .flatten()
                    .as_deref()
                    == Some(generated(&content).as_str())
            })
        })
}

fn source(paths: &InstallPaths) -> Result<(NeonConfig, String, String, String), SyncError> {
    settings::check_missing_config(paths).map_err(SyncError::InvalidSettings)?;
    let raw = settings::read(&paths.neon_toml_path())?;
    let cfg = NeonConfig::from_install(&raw, &paths.config_dir).map_err(|e| {
        SyncError::InvalidSettings(format!("Check neon.toml with neon config edit. {e}"))
    })?;
    let bindings = optional(&paths.config_dir.join("user-input.conf"))?;
    let fingerprint = stamp(&cfg, bindings.as_deref())?;
    let bindings_digest = bindings
        .as_deref()
        .map_or_else(String::new, settings::content_sha256);
    Ok((
        cfg,
        fingerprint,
        settings::content_sha256(&raw),
        bindings_digest,
    ))
}

fn lock_install(paths: &InstallPaths) -> Result<atomic::ManagerLock, SyncError> {
    paths.validate_target_dir()?;
    atomic::validate_destination_ancestors(
        &paths.root_dir,
        &atomic::ownership_path(&paths.config_dir),
    )?;
    let lock = atomic::lock(&paths.root_dir)?;
    atomic::recover_interrupted_transaction(&paths.root_dir)?;
    Ok(lock)
}

#[cfg(test)]
pub fn sync(paths: &InstallPaths) -> Result<bool, SyncError> {
    let _lock = lock_install(paths)?;
    sync_locked(paths)
}

fn verify_playback_components(paths: &InstallPaths) -> Result<(), SyncError> {
    let repair = |detail: String| {
        SyncError::Update(format!(
            "Neon playback files need repair: {detail}. Run neon repair, or use neon open --safe to play without Neon."
        ))
    };
    let ownership = atomic::load_ownership(&paths.config_dir)
        .map_err(repair)?
        .ok_or_else(|| repair("missing ownership receipt".into()))?;
    let versions = crate::provision::Versions::read_receipt(paths)
        .map_err(repair)?
        .ok_or_else(|| repair("missing versions receipt".into()))?;
    let plugin = format!("scripts/{}", paths.plugin_filename);
    let mut required = vec![plugin.clone()];
    required.extend(
        [
            "main.lua",
            "pages.lua",
            "renderer.lua",
            "widgets.lua",
            "neon_i18n.lua",
        ]
        .into_iter()
        .map(|name| format!("scripts/neon_ui/{name}")),
    );
    for relative in required {
        let path = paths.config_dir.join(&relative);
        atomic::validate_destination_ancestors(&paths.root_dir, &path).map_err(repair)?;
        if !ownership.config_files.contains(&relative) {
            return Err(repair(format!("{relative} is not recorded as managed")));
        }
        let expected = versions
            .recorded_digest(&relative)
            .ok_or_else(|| repair(format!("{relative} has no integrity record")))?;
        if !atomic::regular_file_metadata(&path)
            .map_err(|error| repair(error.to_string()))?
            .is_some_and(|metadata| metadata.len() > 0)
            || (relative == plugin && !crate::native_binary_ok(&path))
            || !crate::provision::digest(&path)
                .is_ok_and(|actual| actual.eq_ignore_ascii_case(expected))
        {
            return Err(repair(format!(
                "{relative} is missing, damaged or unverified"
            )));
        }
    }
    #[cfg(windows)]
    {
        let expected = versions
            .recorded_digest("mpv.exe")
            .ok_or_else(|| repair("mpv.exe has no integrity record".into()))?;
        if !ownership.runtime_files.iter().any(|name| name == "mpv.exe")
            || atomic::validate_destination_ancestors(&paths.root_dir, &paths.mpv_bin).is_err()
            || !crate::native_binary_ok(&paths.mpv_bin)
            || !crate::provision::digest(&paths.mpv_bin)
                .is_ok_and(|actual| actual.eq_ignore_ascii_case(expected))
        {
            return Err(repair("mpv.exe is missing, damaged or unverified".into()));
        }
    }
    Ok(())
}

pub fn prepare_open(paths: &InstallPaths) -> Result<atomic::ManagerLock, SyncError> {
    let lock = lock_install(paths)?;
    verify_playback_components(paths)?;
    crate::provision::require_supported_mpv(&paths.mpv_bin).map_err(|error| {
        SyncError::Update(format!(
            "{error} Use neon open --safe to play without Neon."
        ))
    })?;
    let (cfg, _, _, _) = source(paths)?;
    crate::provision::require_profile_shaders(paths, cfg.effective_tier()).map_err(|error| {
        SyncError::Update(format!(
            "{error} Use neon open --safe to play without Neon."
        ))
    })?;
    if crate::provision::complete_generated_adapter_receipts(paths, &lock, cfg.effective_tier())? {
        crate::ui::phase_info("Upgrade", "verified generated script receipts completed");
    }
    crate::provision::verify_playback_adapters(paths).map_err(|error| {
        SyncError::Update(format!(
            "{error} Use neon open --safe to play without Neon."
        ))
    })?;
    sync_locked(paths)?;
    Ok(lock)
}

pub fn sync_locked(paths: &InstallPaths) -> Result<bool, SyncError> {
    let dir = &paths.config_dir;
    if !atomic::has_install_marker(&paths.root_dir, dir) {
        return Ok(false);
    }
    for _ in 0..2 {
        let (cfg, expected, toml_digest, bindings_digest) = source(paths)?;
        if generated_matches(paths, &cfg)? {
            if source(paths)?.1 == expected {
                return Ok(false);
            }
            continue;
        }
        let stage = atomic::staging(&paths.root_dir)?;
        let _cleanup = Cleanup(stage.clone());
        compile_stage(&cfg, paths, &stage)?;
        if source(paths)?.1 != expected
            || !settings::read(&stage.join("mpv.conf"))?.starts_with(&expected)
        {
            continue;
        }
        atomic::apply_staged_config_with_revision(
            &stage,
            &paths.root_dir,
            dir,
            &toml_digest,
            &bindings_digest,
        )?;
        return Ok(true);
    }
    Err(SyncError::Update(
        "Settings changed while opening. Finish editing and try again.".into(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn output_edits_survive_recompile_and_a_collision_aborts_the_swap() {
        let root = std::env::temp_dir().join(format!("neon-output-{}", std::process::id()));
        let paths = InstallPaths::resolve(Some(&root));
        let dir = &paths.config_dir;
        fs::create_dir_all(dir).unwrap();
        fs::write(paths.neon_toml_path(), "schema_version = 2\n").unwrap();
        fs::write(dir.join("installed-versions.json"), r#"{"files":{}}"#).unwrap();
        fs::write(
            atomic::ownership_path(&paths.config_dir),
            r#"{"schema_version":1,"config_files":["installed-versions.json"],"runtime_files":[]}"#,
        )
        .unwrap();
        assert!(sync(&paths).unwrap());
        let input = dir.join("input.conf");
        let mpv = dir.join("mpv.conf");
        let old = fs::read_to_string(&mpv).unwrap() + "volume=32\n";
        fs::write(&mpv, &old).unwrap();
        fs::write(&input, "manual").unwrap();
        assert!(drifted(&mpv) && drifted(&input));
        let key = hex::encode(Sha256::digest(b"manual"));
        let collision = dir.join(format!("input.conf.saved-{}", &key[..12]));
        fs::write(&collision, "mine").unwrap();
        assert!(sync(&paths).is_err());
        assert_eq!(fs::read_to_string(&mpv).unwrap(), old);
        assert_eq!(fs::read_to_string(&input).unwrap(), "manual");
        assert_eq!(fs::read_to_string(&collision).unwrap(), "mine");
        fs::remove_file(&collision).unwrap();
        assert!(sync(&paths).unwrap());
        assert_eq!(fs::read_to_string(&collision).unwrap(), "manual");
        let key = hex::encode(Sha256::digest(old.as_bytes()));
        assert_eq!(
            fs::read_to_string(dir.join(format!("mpv.conf.saved-{}", &key[..12]))).unwrap(),
            old
        );
        assert!(!drifted(&mpv) && !drifted(&input));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn generated_health_detects_nonempty_corruption_and_valid_but_stale_settings() {
        let root =
            std::env::temp_dir().join(format!("neon-generated-health-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let paths = InstallPaths::resolve(Some(&root));
        let dir = &paths.config_dir;
        fs::create_dir_all(dir).unwrap();
        fs::write(paths.neon_toml_path(), "schema_version = 2\n").unwrap();
        fs::write(dir.join("installed-versions.json"), r#"{"files":{}}"#).unwrap();
        fs::write(
            atomic::ownership_path(&paths.config_dir),
            r#"{"schema_version":1,"config_files":["installed-versions.json"],"runtime_files":[]}"#,
        )
        .unwrap();
        assert!(sync(&paths).unwrap());
        let cfg = crate::load_existing_config(&paths).unwrap();
        assert!(generated_matches(&paths, &cfg).unwrap());
        let osc = dir.join("script-opts/modernz.conf");
        fs::write(&osc, "broken-but-nonempty").unwrap();
        assert!(!script_opts_intact(dir));
        assert!(!script_opts_match(dir, &cfg));
        assert!(!generated_matches(&paths, &cfg).unwrap());
        assert!(sync(&paths).unwrap());
        let hash = hex::encode(Sha256::digest(b"broken-but-nonempty"));
        let saved = osc.with_file_name(format!("modernz.conf.saved-{}", &hash[..12]));
        assert_eq!(fs::read_to_string(&saved).unwrap(), "broken-but-nonempty");
        assert!(generated_matches(&paths, &cfg).unwrap());
        assert!(!sync(&paths).unwrap());
        fs::write(
            paths.neon_toml_path(),
            "schema_version = 2\n[audio]\nalang=['ja']",
        )
        .unwrap();
        let new_cfg = crate::load_existing_config(&paths).unwrap();
        assert!(!generated_matches(&paths, &new_cfg).unwrap());
        assert!(sync(&paths).unwrap());
        assert!(generated_matches(&paths, &new_cfg).unwrap());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn script_options_upgrade_and_backup_all_four_without_misclassifying_unchanged_output() {
        let root =
            std::env::temp_dir().join(format!("neon-script-opts-preserve-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let paths = InstallPaths::resolve(Some(&root));
        fs::create_dir_all(&paths.config_dir).unwrap();
        fs::write(paths.neon_toml_path(), "schema_version = 2\n").unwrap();
        fs::write(
            paths.config_dir.join("installed-versions.json"),
            r#"{"files":{}}"#,
        )
        .unwrap();
        fs::write(
            atomic::ownership_path(&paths.config_dir),
            r#"{"schema_version":1,"config_files":["installed-versions.json"],"runtime_files":[]}"#,
        )
        .unwrap();
        assert!(sync(&paths).unwrap());
        let opts = paths.config_dir.join("script-opts");
        for name in REQUIRED_SCRIPT_OPTS {
            let file = opts.join(name);
            let stamped = fs::read_to_string(&file).unwrap();
            fs::write(&file, verified_body(&stamped).unwrap()).unwrap();
        }
        assert!(sync(&paths).unwrap());
        assert_eq!(
            fs::read_dir(&opts).unwrap().count(),
            REQUIRED_SCRIPT_OPTS.len()
        );
        let mut backups = Vec::new();
        for name in REQUIRED_SCRIPT_OPTS {
            let file = opts.join(name);
            let edited = fs::read_to_string(&file).unwrap() + "# deliberate edit\n";
            fs::write(&file, &edited).unwrap();
            let hash = hex::encode(Sha256::digest(edited.as_bytes()));
            backups.push((opts.join(format!("{name}.saved-{}", &hash[..12])), edited));
        }
        assert!(sync(&paths).unwrap());
        assert!(!sync(&paths).unwrap());
        for (path, content) in &backups {
            assert_eq!(fs::read_to_string(path).unwrap(), *content);
        }
        let tampered = opts.join("modernz.conf.saved-000000000000");
        fs::write(&tampered, "unrelated contents").unwrap();
        let purge = crate::purge_extra_user_files(&paths);
        assert!(backups.iter().all(|(path, _)| purge.contains(path)));
        assert!(!purge.contains(&tampered));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn managed_open_tracks_user_input_and_preserves_invalid_edits() {
        let root = std::env::temp_dir().join(format!("neon-launch-sync-{}", std::process::id()));
        let paths = InstallPaths::resolve(Some(&root));
        let dir = &paths.config_dir;
        fs::create_dir_all(dir).unwrap();
        fs::write(paths.neon_toml_path(), "schema_version = 2\n").unwrap();
        fs::write(dir.join("installed-versions.json"), r#"{"files":{}}"#).unwrap();
        fs::write(
            atomic::ownership_path(&paths.config_dir),
            r#"{"schema_version":1,"config_files":["installed-versions.json"],"runtime_files":[]}"#,
        )
        .unwrap();
        fs::write(dir.join("user.conf"), "keep-open=yes\n").unwrap();
        assert!(sync(&paths).unwrap());
        assert!(!sync(&paths).unwrap());
        let original = fs::read(dir.join("mpv.conf")).unwrap();
        let hand_edit = "\u{feff}schema_version = 2\r\n[audio]\r\nalang = [\"fr\"] # keep\r\n";
        fs::write(paths.neon_toml_path(), hand_edit).unwrap();
        assert!(sync(&paths).unwrap());
        assert_ne!(fs::read(dir.join("mpv.conf")).unwrap(), original);
        assert_eq!(
            fs::read_to_string(paths.neon_toml_path()).unwrap(),
            hand_edit
        );
        let keys = "Ctrl+9 show-text \"custom\"\n";
        fs::write(dir.join("user-input.conf"), keys).unwrap();
        assert!(sync(&paths).unwrap());
        assert!(
            fs::read_to_string(dir.join("input.conf"))
                .unwrap()
                .contains("custom")
        );
        assert!(!sync(&paths).unwrap());
        let before = fs::read(dir.join("mpv.conf")).unwrap();
        fs::write(paths.neon_toml_path(), "schema_version = [").unwrap();
        assert!(sync(&paths).is_err());
        assert_eq!(fs::read(dir.join("mpv.conf")).unwrap(), before);
        assert_eq!(
            fs::read_to_string(paths.neon_toml_path()).unwrap(),
            "schema_version = ["
        );
        assert_eq!(
            fs::read_to_string(dir.join("user.conf")).unwrap(),
            "keep-open=yes\n"
        );
        fs::remove_dir_all(root).unwrap();
    }
}
