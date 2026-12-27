use crate::{InstallPaths, approval, atomic, provision, settings, ui};
use clap::Subcommand;
use neon_core::history::{HistoryEntry, parse_watch_history, validate_neon_history};
use std::path::Path;
use std::process::ExitCode;

#[derive(Clone, Subcommand)]
pub enum HistoryAction {
    /// Open an item by its stable identifier. Neon restores its saved position.
    Resume { id: String },
    /// Clear the Neon history log; media and mpv's independent history stay intact.
    Clear {
        #[arg(long)]
        yes: bool,
    },
}

fn history_raw(paths: &InstallPaths) -> Result<Option<String>, String> {
    let path = paths.config_dir.join("neon-history.jsonl");
    atomic::validate_destination_ancestors(&paths.root_dir, &path)?;
    match atomic::read_regular_text(&path, 4 * 1024 * 1024) {
        Ok(raw) => Ok(Some(raw)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("Read local history: {e}")),
    }
}

fn history_snapshot(paths: &InstallPaths) -> Result<Option<(u64, String)>, String> {
    let path = paths.config_dir.join("neon-history.jsonl");
    atomic::validate_destination_ancestors(&paths.root_dir, &path)?;
    let Some(meta) = atomic::regular_file_metadata(&path).map_err(|e| e.to_string())? else {
        return Ok(None);
    };
    Ok(Some((meta.len(), provision::digest(&path)?)))
}

fn clear_history(paths: &InstallPaths, yes: bool) -> Result<ExitCode, String> {
    let Some(before) = history_snapshot(paths)? else {
        println!("No Neon history to clear.");
        return Ok(ExitCode::SUCCESS);
    };
    let summary = if before.0 > 4 * 1024 * 1024 {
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
            "Close playback first if you do not want it to add a new entry.".into(),
        ],
        "Clear history",
        yes,
        false,
    )? {
        ui::error_line("Cancelled. History was kept.");
        return Ok(ExitCode::from(130));
    }
    let _manager = atomic::lock(&paths.root_dir)?;
    if atomic::has_transaction_journal(&paths.root_dir) {
        return Err("Recover the pending update before clearing history.".into());
    }
    let lock = paths.config_dir.join("neon-history.jsonl.lock");
    atomic::validate_destination_ancestors(&paths.root_dir, &lock)?;
    let _history_lock = atomic::lock_file(&lock)?;
    if history_snapshot(paths)?.as_ref() != Some(&before) {
        return Err("History changed during review. Retry to review the new entries.".into());
    }
    let path = paths.config_dir.join("neon-history.jsonl");
    atomic::regular_file_metadata(&path).map_err(|e| e.to_string())?;
    std::fs::remove_file(path).map_err(|e| e.to_string())?;
    println!("Neon history cleared.");
    Ok(ExitCode::SUCCESS)
}

fn history_id(path: &str) -> String {
    settings::content_sha256(path)[..12].to_owned()
}

fn local_entries(raw: &str) -> Vec<HistoryEntry> {
    parse_watch_history(raw, 200)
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
    if matches!(action, Some(HistoryAction::Resume { .. }))
        && std::env::var("NEON_PRIVATE").as_deref() == Ok("1")
    {
        return Err("Saved history is unavailable during private playback.".into());
    }
    if let Some(HistoryAction::Clear { yes }) = action {
        return clear_history(paths, *yes);
    }
    let before = history_raw(paths)?;
    let raw = before.as_deref().unwrap_or_default();
    let invalid = validate_neon_history(raw).err();
    if let Some(line) = invalid {
        return Err(format!(
            "History contains an invalid entry at line {line}. The file has not been changed."
        ));
    }
    let all = local_entries(raw);
    match action {
        Some(HistoryAction::Resume { id }) => {
            let mut matching = all.iter().filter(|entry| history_id(&entry.path) == *id);
            let entry = matching
                .next()
                .ok_or("No such history item. Run neon history.")?;
            if matching.next().is_some() {
                return Err("Ambiguous history identifier. Open the file directly.".into());
            }
            if !Path::new(&entry.path).is_file() {
                return Err("Media file is no longer available.".into());
            }
            if !entry.time_pos.is_finite()
                || !entry.duration.is_finite()
                || entry.duration <= 30.0
                || entry.time_pos <= 5.0
                || entry.time_pos >= entry.duration - 5.0
            {
                return Err("No saved resume position. Open the file directly to play it.".into());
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
            println!("Opening {}", ui::sanitize_text(&entry.title));
        }
        Some(HistoryAction::Clear { .. }) => unreachable!("handled before listing history"),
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
                    .map(|(_, e)| serde_json::json!({"id": history_id(&e.path), "item":e}))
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
                for (_, e) in entries {
                    let percent = e.progress * 100.0;
                    println!(
                        "{}  {}  ·  {:.0}%{}",
                        history_id(&e.path),
                        ui::sanitize_text(&e.title),
                        percent,
                        if Path::new(&e.path).is_file() {
                            ""
                        } else {
                            " · unavailable"
                        }
                    );
                }
                println!("\nResume with neon history resume <id>.");
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}

#[derive(Clone, Copy, Subcommand)]
pub enum CacheAction {
    /// Clear only the verified inactive release download archive.
    Clear {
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
            if json {
                println!(
                    "{}",
                    serde_json::json!({"release_bytes":bytes,"release_verified":verified,"shader_bytes":shader.as_ref().ok(),"shader_error":shader.err(),"active_stream_buffers":"not inspected or removed"})
                );
            } else {
                println!(
                    "Cache\nRelease download  {}{}",
                    provision::format_size(bytes),
                    if verified {
                        " · verified"
                    } else if bytes > 0 {
                        " · unverified"
                    } else {
                        ""
                    }
                );
                println!(
                    "Shader cache      {}",
                    shader.map_or_else(|e| format!("Not inspected: {e}"), provision::format_size)
                );
                println!("Stream buffers    Temporary; released by playback.");
                if verified {
                    println!("\nRun neon cache clear to remove the verified release download.");
                }
                println!(
                    "Shader and reader files are not cleared while playback could be using them."
                );
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::*;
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
        for data in [vec![b'x'; 4 * 1024 * 1024 + 1], vec![0xff, 0xfe]] {
            std::fs::write(&history_file, &data).unwrap();
            assert!(history_raw(&paths).is_err());
            assert!(clear_history(&paths, true).is_ok());
            assert!(!history_file.exists());
            assert_eq!(std::fs::read_to_string(&personal).unwrap(), "keep-open=yes");
        }
        std::fs::write(&history_file, "before").unwrap();
        let before = history_snapshot(&paths).unwrap();
        std::fs::write(&history_file, "after!").unwrap();
        assert_ne!(history_snapshot(&paths).unwrap(), before);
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
