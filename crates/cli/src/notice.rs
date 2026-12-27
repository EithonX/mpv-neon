use crate::{InstallPaths, atomic, load_existing_config, provision, settings};
use neon_core::config::UpdateChannel;
use serde::{Deserialize, Serialize};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Serialize, Deserialize)]
struct Cache {
    channel: UpdateChannel,
    installed: String,
    checked: u64,
    candidate: Option<String>,
}
impl Cache {
    fn fresh(&self, channel: UpdateChannel, installed: &str, now: u64) -> bool {
        self.channel == channel
            && self.installed == installed
            && now.checked_sub(self.checked).is_some_and(|age| {
                age < if self.candidate.as_deref().is_some_and(valid_hash) {
                    86400
                } else {
                    300
                }
            })
    }
    fn available(&self) -> bool {
        self.candidate
            .as_ref()
            .is_some_and(|s| s != &self.installed && valid_hash(s))
    }
}

fn valid_hash(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit())
}

pub fn enabled() -> bool {
    !["NEON_PRIVATE", "NEON_OFFLINE", "NEON_METERED"]
        .iter()
        .any(|k| std::env::var(k).as_deref() == Ok("1"))
        && std::env::var("NEON_UPDATE_CHECK").as_deref() != Ok("0")
}

pub fn probe(paths: &InstallPaths) -> Result<bool, String> {
    if !enabled() || !atomic::has_install_marker(&paths.root_dir, &paths.config_dir) {
        return Ok(false);
    }
    paths.validate_target_dir()?;
    let file = paths.root_dir.join(".neon-check.json");
    atomic::validate_destination_ancestors(&paths.root_dir, &file)?;
    if file.is_symlink() {
        return Ok(false);
    }
    let lock = atomic::lock(&paths.root_dir)?;
    if atomic::has_transaction_journal(&paths.root_dir) {
        return Ok(false);
    }
    let cfg = load_existing_config(paths)?;
    let versions = provision::Versions::load(paths, false)?;
    let Some(installed) = versions.source("neon").filter(|s| valid_hash(s)) else {
        return Ok(false);
    };
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_secs();
    let channel = cfg.updates.channel;
    if let Ok(raw) = settings::read(&file)
        && let Ok(previous) = serde_json::from_str::<Cache>(&raw)
        && previous.fresh(channel, installed, now)
    {
        return Ok(previous.available());
    }
    let mut entry = Cache {
        channel,
        installed: installed.into(),
        checked: now,
        candidate: None,
    };
    let save = |cache: &Cache| {
        atomic::write_atomic(
            &file,
            &serde_json::to_vec(cache).map_err(|e| e.to_string())?,
        )
    };
    save(&entry)?;
    drop(lock);
    entry.candidate = Some(provision::resolve_release(channel)?.expected_hash);
    if !atomic::has_install_marker(&paths.root_dir, &paths.config_dir) {
        return Ok(false);
    }
    let _lock = atomic::lock(&paths.root_dir)?;
    if file.is_symlink()
        || atomic::has_transaction_journal(&paths.root_dir)
        || provision::Versions::load(paths, false)?.source("neon") != Some(installed)
        || load_existing_config(paths)?.updates.channel != channel
    {
        return Ok(false);
    }
    save(&entry)?;
    Ok(entry.available())
}

pub fn cached(paths: &InstallPaths) -> Result<Option<bool>, String> {
    let versions = provision::Versions::load(paths, false)?;
    let Some(installed) = versions.source("neon").filter(|s| valid_hash(s)) else {
        return Ok(Some(false));
    };
    let channel = load_existing_config(paths)?.updates.channel;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_secs();
    Ok(settings::read(&paths.root_dir.join(".neon-check.json"))
        .ok()
        .and_then(|raw| serde_json::from_str::<Cache>(&raw).ok())
        .filter(|previous| previous.fresh(channel, installed, now))
        .map(|previous| previous.available()))
}

pub fn schedule(paths: &InstallPaths) {
    use std::process::{Command, Stdio};
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let mut cmd = Command::new(exe);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let _ = cmd
        .arg("--dir")
        .arg(&paths.root_dir)
        .arg("probe-update")
        .env_remove("GITHUB_TOKEN")
        .env("NEON_BACKGROUND_PROBE", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn notice_bound_to_channel_digest_and_clock() {
        let hash = "a".repeat(64);
        let mut c = Cache {
            channel: UpdateChannel::Stable,
            installed: hash.clone(),
            checked: 100,
            candidate: None,
        };
        assert!(c.fresh(UpdateChannel::Stable, &hash, 399));
        assert!(!c.fresh(UpdateChannel::Stable, &hash, 400));
        assert!(!c.fresh(UpdateChannel::Stable, &hash, 99));
        assert!(!c.fresh(UpdateChannel::Beta, &hash, 101));
        assert!(!c.fresh(UpdateChannel::Stable, "other", 101));
        assert!(!c.available());
        c.candidate = Some(hash.clone());
        assert!(c.fresh(UpdateChannel::Stable, &hash, 86499));
        assert!(!c.fresh(UpdateChannel::Stable, &hash, 86500));
        assert!(!c.available());
        c.candidate = Some("b".repeat(64));
        assert!(c.available());
    }
}
