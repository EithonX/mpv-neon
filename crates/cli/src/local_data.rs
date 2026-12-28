use crate::{InstallPaths, approval, atomic, provision, settings, ui};
use clap::Subcommand;
use neon_core::history::{
    HISTORY_EPOCH_FILE, HistoryEntry, MAX_HISTORY_BYTES, MAX_HISTORY_RECORDS, new_history_id,
    parse_watch_history, repair_history, validate_neon_history,
};
use neon_core::moments::{MAX_STORE_BYTES, MomentStore, repair_moments};
use std::io::{Read, Write};
use std::path::Path;
use std::process::ExitCode;

#[derive(Clone, Subcommand)]
pub enum HistoryAction {
    /// Open an item by its stable identifier. Neon restores its saved position.
    Resume {
        /// Identifier from the history list.
        id: String,
    },
    /// Repair damaged history, retaining valid local records.
    Repair {
        /// Confirm repairing local history without prompting.
        #[arg(long)]
        yes: bool,
    },
    /// Clear the Neon history log; media and mpv's independent history stay intact.
    Clear {
        /// Confirm clearing Neon history without prompting.
        #[arg(long)]
        yes: bool,
    },
}

fn history_raw(paths: &InstallPaths) -> Result<Option<String>, String> {
    let path = paths.config_dir.join("neon-history.jsonl");
    atomic::validate_destination_ancestors(&paths.root_dir, &path)?;
    match atomic::read_regular_text(&path, MAX_HISTORY_BYTES as u64) {
        Ok(raw) => Ok(Some(raw)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("Read local history: {e}")),
    }
}

fn store_snapshot(paths: &InstallPaths, name: &str) -> Result<Option<(u64, String)>, String> {
    let path = paths.config_dir.join(name);
    atomic::validate_destination_ancestors(&paths.root_dir, &path)?;
    let Some(meta) = atomic::regular_file_metadata(&path).map_err(|e| e.to_string())? else {
        return Ok(None);
    };
    Ok(Some((meta.len(), provision::digest(&path)?)))
}

fn history_snapshot(paths: &InstallPaths) -> Result<Option<(u64, String)>, String> {
    store_snapshot(paths, "neon-history.jsonl")
}

const MAX_REPAIR_BYTES: u64 = 64 * 1024 * 1024;

fn read_repair_input(
    paths: &InstallPaths,
    name: &str,
    before: &(u64, String),
) -> Result<Vec<u8>, String> {
    if before.0 > MAX_REPAIR_BYTES {
        return Err(
            "Store is too large for bounded repair. Keep a copy manually or use clear.".into(),
        );
    }
    let file =
        atomic::open_regular_read(&paths.config_dir.join(name)).map_err(|e| e.to_string())?;
    let mut bytes = Vec::new();
    file.take(MAX_REPAIR_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    use sha2::{Digest, Sha256};
    if bytes.len() as u64 != before.0 || hex::encode(Sha256::digest(&bytes)) != before.1 {
        return Err("Store changed during review. Retry.".into());
    }
    Ok(bytes)
}

fn replace_private_store(paths: &InstallPaths, name: &str, bytes: &[u8]) -> Result<(), String> {
    let path = paths.config_dir.join(name);
    atomic::validate_destination_ancestors(&paths.root_dir, &path)?;
    atomic::regular_file_metadata(&path).map_err(|e| e.to_string())?;
    let stamp = atomic::stamp();
    let temp = paths
        .config_dir
        .join(format!("{name}.{}.{stamp}.tmp", std::process::id()));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&temp).map_err(|e| e.to_string())?;
    let write = file.write_all(bytes).and_then(|()| file.sync_all());
    drop(file);
    let result = write.and_then(|()| {
        atomic::regular_file_metadata(&path)?;
        std::fs::rename(&temp, &path)
    });
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result.map_err(|e| e.to_string())?;
    atomic::sync_dir(&paths.config_dir);
    Ok(())
}

fn mutate_store(
    paths: &InstallPaths,
    name: &str,
    expected: &(u64, String),
    replacement: Option<&[u8]>,
) -> Result<(), String> {
    let _manager = atomic::lock(&paths.root_dir)?;
    if atomic::has_transaction_journal(&paths.root_dir) {
        return Err("Recover the pending update before editing local data.".into());
    }
    let _player_guard = atomic::lock_closed_player(&paths.config_dir, "editing local data")?;
    let lock = paths.config_dir.join(format!("{name}.lock"));
    atomic::validate_destination_ancestors(&paths.root_dir, &lock)?;
    let _store_lock = atomic::lock_file(&lock)?;
    if store_snapshot(paths, name)?.as_ref() != Some(expected) {
        return Err("Store changed during review. Retry to review the current data.".into());
    }
    if name == "neon-history.jsonl" {
        let id = new_history_id().map_err(|_| "Cannot create history deletion marker")?;
        replace_private_store(paths, HISTORY_EPOCH_FILE, id.as_bytes())?;
    }
    if let Some(bytes) = replacement {
        replace_private_store(paths, name, bytes)
    } else {
        std::fs::remove_file(paths.config_dir.join(name)).map_err(|e| e.to_string())?;
        atomic::sync_dir(&paths.config_dir);
        Ok(())
    }
}

fn repair_local_history(paths: &InstallPaths, yes: bool) -> Result<ExitCode, String> {
    let Some(before) = history_snapshot(paths)? else {
        println!("No Neon history to repair.");
        return Ok(ExitCode::SUCCESS);
    };
    let name = "neon-history.jsonl";
    let bytes = read_repair_input(paths, name, &before)?;
    let repair = repair_history(&bytes);
    if repair.content.as_bytes() == bytes {
        println!("Neon history is already healthy.");
        return Ok(ExitCode::SUCCESS);
    }
    if !approval::confirm(
        "Repair Neon history?",
        &[
            format!("Target: {}", paths.config_dir.join(name).display()),
            format!("Valid local records to keep: {}", repair.retained),
            format!(
                "Invalid, duplicate or over-limit records to discard: {}",
                repair.discarded
            ),
            format!("Oversized titles to shorten: {}", repair.shortened_titles),
            "Discarded data cannot be recovered. No private backup is created.".into(),
            "Close playback before repairing.".into(),
        ],
        "Repair history",
        yes,
        false,
    )? {
        ui::error_line("Cancelled. History was kept.");
        return Ok(ExitCode::from(130));
    }
    mutate_store(paths, name, &before, Some(repair.content.as_bytes()))?;
    println!("History repaired. {} records retained.", repair.retained);
    Ok(ExitCode::SUCCESS)
}

#[derive(Clone, Subcommand)]
pub enum MomentsAction {
    /// Repair malformed records in the saved moments store.
    Repair {
        /// Confirm repairing saved moments without prompting.
        #[arg(long)]
        yes: bool,
    },
    /// Clear all saved moments, including those for unavailable media.
    Clear {
        /// Confirm clearing all saved moments without prompting.
        #[arg(long)]
        yes: bool,
    },
}

pub fn moments(paths: &InstallPaths, action: Option<&MomentsAction>) -> Result<ExitCode, String> {
    let name = "neon-moments.json";
    if action.is_none() && std::env::var("NEON_PRIVATE").as_deref() == Ok("1") {
        return Err("Saved moments are unavailable during private playback.".into());
    }
    let Some(before) = store_snapshot(paths, name)? else {
        println!("No saved moments.");
        return Ok(ExitCode::SUCCESS);
    };
    match action {
        Some(MomentsAction::Clear { yes }) => {
            if !approval::confirm(
                "Clear all saved moments?",
                &[
                    format!("Target: {}", paths.config_dir.join(name).display()),
                    format!(
                        "Remove the entire store ({}), including moments for unavailable media.",
                        provision::format_size(before.0)
                    ),
                    "Media, viewing history and preferences are kept.".into(),
                    "Close playback before clearing.".into(),
                ],
                "Clear moments",
                *yes,
                false,
            )? {
                ui::error_line("Cancelled. Saved moments were kept.");
                return Ok(ExitCode::from(130));
            }
            mutate_store(paths, name, &before, None)?;
            println!("Saved moments cleared.");
        }
        Some(MomentsAction::Repair { yes }) => {
            let bytes = read_repair_input(paths, name, &before)?;
            if before.0 <= MAX_STORE_BYTES
                && serde_json::from_slice::<MomentStore>(&bytes)
                    .is_ok_and(|store| store.validate().is_ok())
            {
                println!("Saved moments are already healthy.");
                return Ok(ExitCode::SUCCESS);
            }
            let repair = repair_moments(&bytes).map_err(|error| {
                format!("{error}. No changes made. Keep a copy manually or run neon moments clear.")
            })?;
            let replacement =
                serde_json::to_vec_pretty(&repair.store).map_err(|e| e.to_string())?;
            if replacement.len() as u64 > MAX_STORE_BYTES {
                return Err(
                    "Repaired moments still exceed the storage limit. Nothing was changed.".into(),
                );
            }
            if !approval::confirm(
                "Repair saved moments?",
                &[
                    format!("Target: {}", paths.config_dir.join(name).display()),
                    format!("Moments to keep: {}", repair.store.count()),
                    format!(
                        "Invalid, duplicate or over-limit records to discard: {}",
                        repair.discarded_records
                    ),
                    format!(
                        "Malformed media groups to discard: {}",
                        repair.discarded_groups
                    ),
                    "Discarded data cannot be recovered. No private backup is created.".into(),
                    "Close playback before repairing.".into(),
                ],
                "Repair moments",
                *yes,
                false,
            )? {
                ui::error_line("Cancelled. Saved moments were kept.");
                return Ok(ExitCode::from(130));
            }
            mutate_store(paths, name, &before, Some(&replacement))?;
            println!("Saved moments repaired. {} retained.", repair.store.count());
        }
        None => {
            let raw = atomic::read_regular_text(&paths.config_dir.join(name), MAX_STORE_BYTES)
                .map_err(|e| format!("Cannot read saved moments: {e}. Run neon moments repair or neon moments clear."))?;
            let store: MomentStore = serde_json::from_str(&raw).map_err(
                |_| "Invalid saved moments. Run neon moments repair or neon moments clear.",
            )?;
            store.validate().map_err(
                |_| "Invalid saved moments. Run neon moments repair or neon moments clear.",
            )?;
            println!(
                "{} saved moments across {} media groups.",
                store.count(),
                store.media.len()
            );
            println!(
                "Use neon moments clear to remove all saved moments, including those for unavailable media."
            );
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn clear_history(paths: &InstallPaths, yes: bool) -> Result<ExitCode, String> {
    let Some(before) = history_snapshot(paths)? else {
        println!("No Neon history to clear.");
        return Ok(ExitCode::SUCCESS);
    };
    let summary = if before.0 > MAX_HISTORY_BYTES as u64 {
        format!(
            "History exceeds the read limit ({}).",
            provision::format_size(before.0)
        )
    } else {
        match history_raw(paths) {
            Ok(Some(raw)) => validate_neon_history(&raw).err().map_or_else(
                || format!("{} local history entries", local_entries(&raw).len()),
                |line| format!("History file contains invalid data at line {line}"),
            ),
            Ok(None) => return Err("History changed during review. Retry.".into()),
            Err(_) => "History contains unreadable data.".into(),
        }
    };
    if !approval::confirm(
        "Clear Neon history?",
        &[
            format!(
                "Target: {}",
                paths.config_dir.join("neon-history.jsonl").display()
            ),
            summary,
            "Media, preferences, and mpv's independent history are kept.".into(),
            "Close all player windows before clearing.".into(),
            "Running sessions can restore removed entries.".into(),
        ],
        "Clear history",
        yes,
        false,
    )? {
        ui::error_line("Cancelled. History was kept.");
        return Ok(ExitCode::from(130));
    }
    mutate_store(paths, "neon-history.jsonl", &before, None)?;
    println!("Neon history cleared.");
    Ok(ExitCode::SUCCESS)
}

fn history_id(entry: &HistoryEntry) -> String {
    let identity = entry
        .record_id
        .clone()
        .unwrap_or_else(|| format!("{}:{}", entry.duration, entry.time_pos));
    settings::content_sha256(&format!("{}:{}:{identity}", entry.path.len(), entry.path))[..12]
        .to_owned()
}

fn has_resume_position(entry: &HistoryEntry) -> bool {
    entry.time_pos.is_finite()
        && entry.duration.is_finite()
        && entry.duration > 30.0
        && entry.time_pos > 5.0
        && entry.time_pos < entry.duration - 5.0
}

#[derive(serde::Serialize)]
#[serde(rename_all = "snake_case")]
enum ResumeState {
    Unavailable,
    NoPosition,
    Ready,
}

fn resume_state(entry: &HistoryEntry) -> ResumeState {
    if !Path::new(&entry.path).is_file() {
        ResumeState::Unavailable
    } else if !has_resume_position(entry) {
        ResumeState::NoPosition
    } else {
        ResumeState::Ready
    }
}

fn local_entries(raw: &str) -> Vec<HistoryEntry> {
    parse_watch_history(raw, MAX_HISTORY_RECORDS)
        .into_iter()
        .filter(|entry| {
            let path = &entry.path;
            Path::new(path).is_absolute()
                && !path.contains("://")
                && !path.starts_with("//")
                && !path.starts_with(r"\\")
        })
        .collect()
}

pub fn history(
    paths: &InstallPaths,
    action: Option<&HistoryAction>,
    query: Option<&str>,
    json: bool,
) -> Result<ExitCode, String> {
    if matches!(action, None | Some(HistoryAction::Resume { .. }))
        && std::env::var("NEON_PRIVATE").as_deref() == Ok("1")
    {
        return Err("Saved history is unavailable during private playback.".into());
    }
    if let Some(HistoryAction::Clear { yes }) = action {
        return clear_history(paths, *yes);
    }
    if let Some(HistoryAction::Repair { yes }) = action {
        return repair_local_history(paths, *yes);
    }
    if !crate::load_existing_config(paths)?.ui.hub_history {
        return Err(
            "Saved history is disabled. Enable history to view or resume saved items.".into(),
        );
    }
    let before = history_raw(paths)
        .map_err(|e| format!("{e}. Run neon history repair or neon history clear."))?;
    let raw = before.as_deref().unwrap_or_default();
    let invalid = validate_neon_history(raw).err();
    if let Some(line) = invalid {
        return Err(format!(
            "History contains an invalid entry at line {line}. The file has not been changed. Run neon history repair or neon history clear."
        ));
    }
    let all = local_entries(raw);
    match action {
        Some(HistoryAction::Resume { id }) => {
            let mut matching = all.iter().filter(|entry| history_id(entry) == *id);
            let entry = matching
                .next()
                .ok_or("No such history item. Run neon history.")?;
            if matching.next().is_some() {
                return Err("Ambiguous history identifier. Open the file directly.".into());
            }
            match resume_state(entry) {
                ResumeState::Unavailable => return Err("Media file is no longer available.".into()),
                ResumeState::NoPosition => {
                    return Err(
                        "No saved resume position. Open the file directly to play it.".into(),
                    );
                }
                ResumeState::Ready => {}
            }
            crate::cmd_open(
                paths,
                true,
                crate::OpenRequest {
                    media_paths: std::slice::from_ref(&entry.path),
                    private: false,
                    safe: false,
                    disk_buffer: false,
                    online_previews: false,
                    history_resume: Some(entry),
                },
            )?;
            println!("Opening {}", ui::single_line(&entry.title));
        }
        Some(HistoryAction::Clear { .. } | HistoryAction::Repair { .. }) => {
            unreachable!("handled before listing history")
        }
        None => {
            let query = query.map(str::to_lowercase);
            let entries: Vec<_> = all
                .iter()
                .enumerate()
                .filter(|(_, e)| {
                    query.as_ref().is_none_or(|q| {
                        e.title.to_lowercase().contains(q) || e.path.to_lowercase().contains(q)
                    })
                })
                .collect();
            if json {
                let rows: Vec<_> = entries
                    .iter()
                    .map(|(_, e)| serde_json::json!({"id": history_id(e), "item":e, "resume": resume_state(e)}))
                    .collect();
                println!(
                    "{}",
                    serde_json::to_string_pretty(&rows).map_err(|e| e.to_string())?
                );
            } else if entries.is_empty() {
                println!(
                    "{}",
                    if query.is_some() {
                        "No matching history."
                    } else {
                        "No local viewing history yet."
                    }
                );
            } else {
                println!("Recently watched\n");
                let mut resumable = false;
                for (_, e) in entries {
                    let percent = e.progress * 100.0;
                    let status = match resume_state(e) {
                        ResumeState::Unavailable => " · unavailable",
                        ResumeState::NoPosition => " · no resume position",
                        ResumeState::Ready => {
                            resumable = true;
                            ""
                        }
                    };
                    println!(
                        "{}  {}  ·  {:.0}%{}",
                        history_id(e),
                        ui::single_line(&e.title),
                        percent,
                        status
                    );
                }
                if resumable {
                    println!("\nResume with neon history resume <id>.");
                } else {
                    println!("\nNo resumable local items. Open available media directly.");
                }
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}

#[derive(Clone, Copy, Subcommand)]
pub enum CacheAction {
    /// Clear only the verified inactive release download archive.
    Clear {
        /// Confirm deleting the verified inactive download without prompting.
        #[arg(long)]
        yes: bool,
    },
}

fn archive(paths: &InstallPaths) -> Result<Option<(u64, String)>, String> {
    let path = paths.root_dir.join(".neon-release");
    atomic::validate_destination_ancestors(&paths.root_dir, &path)?;
    let Some(meta) = atomic::regular_file_metadata(&path).map_err(|e| e.to_string())? else {
        return Ok(None);
    };
    let hash = provision::digest(&path)?;
    Ok(Some((meta.len(), hash)))
}

fn cache_size(paths: &InstallPaths, folder: &Path) -> Result<u64, String> {
    let mut stack = vec![folder.to_owned()];
    let mut count = 0usize;
    let mut bytes = 0u64;
    while let Some(path) = stack.pop() {
        count += 1;
        if count > 100_000 {
            return Err("Cache listing exceeds safe inspection limit.".into());
        }
        atomic::validate_destination_ancestors(&paths.root_dir, &path)?;
        match std::fs::symlink_metadata(&path) {
            #[cfg(windows)]
            Ok(meta)
                if {
                    use std::os::windows::fs::MetadataExt;
                    meta.file_attributes() & 0x400 != 0
                } =>
            {
                return Err("Cache contains redirected or special files.".into());
            }
            Ok(meta) if meta.is_dir() && !meta.is_symlink() => {
                for child in std::fs::read_dir(&path).map_err(|e| e.to_string())? {
                    stack.push(child.map_err(|e| e.to_string())?.path());
                }
            }
            Ok(meta) if meta.is_file() && !meta.is_symlink() => {
                bytes = bytes.saturating_add(meta.len())
            }
            Ok(_) => return Err("Cache contains redirected or special files.".into()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.to_string()),
        }
    }
    Ok(bytes)
}

pub fn cache(
    paths: &InstallPaths,
    action: Option<CacheAction>,
    json: bool,
) -> Result<ExitCode, String> {
    let before = archive(paths)?;
    let versions = provision::Versions::read_receipt(paths)?;
    let verified = before.as_ref().is_some_and(|(_, hash)| {
        versions
            .as_ref()
            .and_then(|v| v.source("neon"))
            .is_some_and(|recorded| recorded.eq_ignore_ascii_case(hash))
    });
    match action {
        Some(CacheAction::Clear { yes }) => {
            let Some((size, _)) = before.as_ref() else {
                println!("No release download to clear.");
                return Ok(ExitCode::SUCCESS);
            };
            if !verified {
                return Err("The release cache does not match the installed receipt. Run neon doctor; no cache was removed.".into());
            }
            if !approval::confirm(
                "Clear release download cache?",
                &[
                    format!("Target: {}", paths.root_dir.join(".neon-release").display()),
                    format!(
                        "Free {} of verified cached release data.",
                        provision::format_size(*size)
                    ),
                    "Keep installed files, shaders, media and active stream buffers.".into(),
                ],
                "Clear cache",
                yes,
                false,
            )? {
                ui::error_line("Cancelled. Cache was kept.");
                return Ok(ExitCode::from(130));
            }
            let _guard = atomic::lock(&paths.root_dir)?;
            if atomic::has_transaction_journal(&paths.root_dir)
                || archive(paths)? != before
                || provision::Versions::read_receipt(paths)? != versions
            {
                return Err("Release cache changed or an update is pending. Retry.".into());
            }
            std::fs::remove_file(paths.root_dir.join(".neon-release"))
                .map_err(|e| e.to_string())?;
            println!(
                "Freed {}. Installed files unchanged.",
                provision::format_size(*size)
            );
        }
        None => {
            let bytes = before.as_ref().map_or(0, |(size, _)| *size);
            let shader = cache_size(paths, &paths.config_dir.join("cache/shaders"));
            let calibration = crate::calibration_cache::owned_size(paths);
            let incomplete = shader.is_err() || calibration.is_err();
            let unverified = before.is_some() && !verified;
            if json {
                println!(
                    "{}",
                    serde_json::json!({"status":if incomplete { "partial" } else if unverified { "unverified" } else { "ok" },"release_present":before.is_some(),"release_bytes":bytes,"release_verified":verified,"shader_bytes":shader.as_ref().ok(),"shader_error":shader.err(),"calibration_shader_bytes":calibration.as_ref().ok(),"calibration_shader_error":calibration.err(),"active_stream_buffers":"not inspected or removed"})
                );
            } else {
                println!(
                    "Cache\nRelease download  {}{}",
                    provision::format_size(bytes),
                    if verified {
                        " · verified"
                    } else if unverified {
                        " · unverified"
                    } else {
                        ""
                    }
                );
                println!(
                    "Shader cache      {}",
                    shader.map_or_else(|e| format!("Not inspected: {e}"), provision::format_size)
                );
                println!(
                    "Calibration cache {}",
                    calibration
                        .map_or_else(|e| format!("Not inspected: {e}"), provision::format_size)
                );
                println!("Stream buffers    Temporary; released by playback.");
                if verified {
                    println!("\nRun neon cache clear to remove the verified release download.");
                } else if unverified {
                    println!(
                        "\nRelease download could not be verified. Run neon doctor; this file will not be cleared."
                    );
                }
                println!(
                    "Shader and reader files are not cleared while playback could be using them."
                );
            }
            if incomplete || unverified {
                return Ok(ExitCode::FAILURE);
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn history_ids_follow_record_identity_not_progress() {
        let line = neon_core::history::serialize_history_record(
            "/movie.mkv",
            "Movie",
            18.,
            40.,
            Some(&"a".repeat(32)),
        );
        let mut entry = parse_watch_history(&line, 1).pop().unwrap();
        let first = history_id(&entry);
        entry.time_pos = 20.;
        assert_eq!(history_id(&entry), first);
        entry.record_id = Some("b".repeat(32));
        assert_ne!(history_id(&entry), first);
    }

    #[test]
    fn disabled_history_blocks_listing_and_resume_not_clear() {
        let root =
            std::env::temp_dir().join(format!("neon-history-disabled-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = InstallPaths::resolve(Some(&root));
        std::fs::create_dir_all(&paths.config_dir).unwrap();
        std::fs::write(
            paths.neon_toml_path(),
            "schema_version=2\n[ui]\nhub_history=false\n",
        )
        .unwrap();
        let path = paths.config_dir.join("movie.mkv");
        std::fs::write(&path, "fixture").unwrap();
        let raw =
            neon_core::history::serialize_history_line(path.to_str().unwrap(), "Movie", 20., 100.);
        std::fs::write(paths.config_dir.join("neon-history.jsonl"), &raw).unwrap();
        let id = history_id(&parse_watch_history(&raw, 1)[0]);
        assert!(
            history(&paths, None, None, false)
                .unwrap_err()
                .contains("disabled")
        );
        assert!(
            history(&paths, Some(&HistoryAction::Resume { id }), None, false)
                .unwrap_err()
                .contains("disabled")
        );
        assert_eq!(
            history(
                &paths,
                Some(&HistoryAction::Clear { yes: true }),
                None,
                false
            )
            .unwrap(),
            ExitCode::SUCCESS
        );
        assert!(!paths.config_dir.join("neon-history.jsonl").exists());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn history_rejects_network_and_relative_entries() {
        let raw = r#"{"path":"https://host/private.mkv","title":"Private"}
{"path":"relative.mkv","title":"Relative"}
{"path":"//server/share/movie.mkv"}
"#;
        assert!(local_entries(raw).is_empty());
    }

    #[test]
    fn clear_handles_oversized_and_non_utf8_history_without_reading_it_as_text() {
        let root =
            std::env::temp_dir().join(format!("neon-history-bad-clear-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = InstallPaths::resolve(Some(&root));
        std::fs::create_dir_all(&paths.config_dir).unwrap();
        let history_file = paths.config_dir.join("neon-history.jsonl");
        let personal = paths.config_dir.join("user.conf");
        std::fs::write(&personal, "keep-open=yes").unwrap();
        let mut previous = None;
        for data in [vec![b'x'; 4 * 1024 * 1024 + 1], vec![0xff, 0xfe]] {
            std::fs::write(&history_file, &data).unwrap();
            assert!(history_raw(&paths).is_err());
            let cleared = clear_history(&paths, true);
            assert!(cleared.is_ok(), "{cleared:?}");
            assert!(!history_file.exists());
            let id = std::fs::read_to_string(paths.config_dir.join(HISTORY_EPOCH_FILE)).unwrap();
            assert!(neon_core::history::valid_history_id(&id));
            assert_ne!(previous.as_deref(), Some(id.as_str()));
            previous = Some(id);
            assert_eq!(std::fs::read_to_string(&personal).unwrap(), "keep-open=yes");
        }
        std::fs::write(&history_file, "before").unwrap();
        let before = history_snapshot(&paths).unwrap();
        std::fs::write(&history_file, "after!").unwrap();
        assert_ne!(history_snapshot(&paths).unwrap(), before);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn explicit_history_repair_recovers_valid_rows_from_oversized_record() {
        let root = std::env::temp_dir().join(format!("neon-history-repair-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = InstallPaths::resolve(Some(&root));
        std::fs::create_dir_all(&paths.config_dir).unwrap();
        let file = paths.config_dir.join("neon-history.jsonl");
        let path = root.join("movie.mkv");
        let raw = serde_json::json!({"path":path.to_str().unwrap(),"title":"x".repeat(5 * 1024 * 1024),"duration":100.0,"time_pos":30.0});
        std::fs::write(&file, format!("{raw}\n{{truncated")).unwrap();
        assert!(history_raw(&paths).is_err());
        assert_eq!(
            repair_local_history(&paths, true).unwrap(),
            ExitCode::SUCCESS
        );
        let text = history_raw(&paths).unwrap().unwrap();
        let items = local_entries(&text);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].time_pos, 30.0);
        assert_eq!(
            items[0].title.len(),
            neon_core::history::MAX_HISTORY_TITLE_BYTES
        );
        let before = history_snapshot(&paths).unwrap().unwrap();
        std::fs::write(&file, "changed").unwrap();
        assert!(mutate_store(&paths, "neon-history.jsonl", &before, None).is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "changed");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn explicit_moments_repair_and_clear_do_not_discard_healthy_data_silently() {
        let root = std::env::temp_dir().join(format!("neon-moments-repair-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = InstallPaths::resolve(Some(&root));
        std::fs::create_dir_all(&paths.config_dir).unwrap();
        let file = paths.config_dir.join("neon-moments.json");
        std::fs::write(&file, "{broken").unwrap();
        assert!(moments(&paths, None).is_err());
        assert!(moments(&paths, Some(&MomentsAction::Repair { yes: true })).is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "{broken");
        let raw = serde_json::json!({"version":1,"media":[{"key":"a".repeat(64),"items":[{"id":"b".repeat(32),"time_ms":20_000,"label":"Keep"},{"id":"bad","time_ms":30_000,"label":"Invalid"}]}]});
        std::fs::write(&file, raw.to_string()).unwrap();
        assert_eq!(
            moments(&paths, Some(&MomentsAction::Repair { yes: true })).unwrap(),
            ExitCode::SUCCESS
        );
        let store: MomentStore =
            serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(store.count(), 1);
        assert_eq!(store.validate(), Ok(()));
        assert_eq!(
            moments(&paths, Some(&MomentsAction::Clear { yes: true })).unwrap(),
            ExitCode::SUCCESS
        );
        assert!(!file.exists());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn history_keeps_exact_latest_local_record() {
        let path = if cfg!(windows) {
            "C:\\Movies\\a.mkv"
        } else {
            "/movies/a.mkv"
        };
        let raw = format!(
            "{}\n{}",
            neon_core::history::serialize_history_line(path, "Movie", 10.0, 100.0),
            neon_core::history::serialize_history_line(path, "Movie", 70.0, 100.0)
        );
        let entries = local_entries(&raw);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].time_pos, 70.0);
    }
}
