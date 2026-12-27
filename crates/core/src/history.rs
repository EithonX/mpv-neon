use std::collections::HashSet;

use serde::{Deserialize, Serialize};

pub const HISTORY_EPOCH_FILE: &str = "neon-history.epoch";
pub const MAX_HISTORY_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_HISTORY_RECORDS: usize = 200;
pub const MAX_HISTORY_PATH_BYTES: usize = 32768;
pub const MAX_HISTORY_TITLE_BYTES: usize = 1024;

pub fn bounded_history_title(title: &str) -> &str {
    let mut end = title.len().min(MAX_HISTORY_TITLE_BYTES);
    while !title.is_char_boundary(end) {
        end -= 1;
    }
    &title[..end]
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub path: String,
    pub title: String,
    pub time_pos: f64,
    pub duration: f64,
    pub progress: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub record_id: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RawHistoryLine {
    path: Option<String>,
    #[serde(default)]
    record_id: Option<String>,
    title: Option<String>,
    #[serde(default)]
    time_pos: Option<f64>,
    #[serde(default)]
    duration: Option<f64>,
}

pub fn serialize_history_line(path: &str, title: &str, time_pos: f64, duration: f64) -> String {
    serialize_history_record(path, title, time_pos, duration, None)
}

pub fn valid_history_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit())
}

pub fn new_history_id() -> Result<String, getrandom::Error> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes)?;
    Ok(hex::encode(bytes))
}

pub fn serialize_history_record(
    path: &str,
    title: &str,
    time_pos: f64,
    duration: f64,
    id: Option<&str>,
) -> String {
    let mut record = serde_json::json!({
        "path": path,
        "title": bounded_history_title(title),
        "time_pos": if time_pos.is_finite() { time_pos.max(0.0) } else { 0.0 },
        "duration": if duration.is_finite() { duration.max(0.0) } else { 0.0 },
    });
    if let Some(id) = id {
        record["record_id"] = serde_json::json!(id);
    }
    record.to_string()
}

fn history_line_path(line: &str) -> Option<String> {
    serde_json::from_str::<RawHistoryLine>(line)
        .ok()
        .and_then(|raw| raw.path)
        .filter(|p| !p.trim().is_empty() && p.len() <= MAX_HISTORY_PATH_BYTES)
}

pub fn validate_neon_history(jsonl: &str) -> Result<(), usize> {
    for (index, line) in jsonl.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let raw = serde_json::from_str::<RawHistoryLine>(line).map_err(|_| index + 1)?;
        if raw
            .path
            .is_none_or(|path| path.trim().is_empty() || path.len() > MAX_HISTORY_PATH_BYTES)
            || raw
                .record_id
                .as_deref()
                .is_some_and(|id| !valid_history_id(id))
            || raw
                .time_pos
                .is_some_and(|value| value < 0.0 || !value.is_finite())
            || raw
                .duration
                .is_some_and(|value| value < 0.0 || !value.is_finite())
        {
            return Err(index + 1);
        }
    }
    Ok(())
}

pub fn append_capped_history(existing: &str, new_line: &str, max_lines: usize) -> String {
    if max_lines == 0 {
        return String::new();
    }
    let mut lines: Vec<&str> = existing
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let trimmed = new_line.trim();
    if !trimmed.is_empty() {
        lines.push(trimmed);
    }
    lines.reverse();
    let mut seen = HashSet::new();
    lines.retain(|line| match history_line_path(line) {
        Some(path) => seen.insert(path),
        None => false,
    });
    lines.reverse();
    let mut bytes = 0;
    let mut start = lines.len();
    for line in lines.iter().rev().take(max_lines.min(MAX_HISTORY_RECORDS)) {
        bytes += line.len() + 1;
        if bytes > MAX_HISTORY_BYTES {
            break;
        }
        start -= 1;
    }
    let mut out = lines[start..].join("\n");
    if !out.is_empty() {
        out.push('\n');
    }
    out
}

#[derive(Debug, PartialEq, Eq)]
pub struct HistoryRepair {
    pub content: String,
    pub retained: usize,
    pub discarded: usize,
    pub shortened_titles: usize,
}

pub fn repair_history(bytes: &[u8]) -> HistoryRepair {
    let mut lines = Vec::new();
    let mut seen = HashSet::new();
    let mut size = 0;
    let mut discarded = 0;
    let mut shortened_titles = 0;
    for line in bytes.rsplit(|byte| *byte == b'\n') {
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let entry = std::str::from_utf8(line)
            .ok()
            .filter(|line| validate_neon_history(line).is_ok())
            .and_then(|line| parse_watch_history(line, 1).pop());
        let Some(entry) = entry else {
            discarded += 1;
            continue;
        };
        if entry.path.len() > MAX_HISTORY_PATH_BYTES
            || !std::path::Path::new(&entry.path).is_absolute()
            || entry.path.contains("://")
            || entry.path.starts_with("//")
            || entry.path.starts_with(r"\\")
            || seen.contains(&entry.path)
            || lines.len() == MAX_HISTORY_RECORDS
        {
            discarded += 1;
            continue;
        }
        let record = serialize_history_record(
            &entry.path,
            &entry.title,
            entry.time_pos,
            entry.duration,
            entry.record_id.as_deref(),
        );
        if size + record.len() + 1 > MAX_HISTORY_BYTES {
            discarded += 1;
            continue;
        }
        size += record.len() + 1;
        seen.insert(entry.path);
        shortened_titles += usize::from(entry.title.len() > MAX_HISTORY_TITLE_BYTES);
        lines.push(record);
    }
    let retained = lines.len();
    lines.reverse();
    let mut content = lines.join("\n");
    if !content.is_empty() {
        content.push('\n');
    }
    HistoryRepair {
        content,
        retained,
        discarded,
        shortened_titles,
    }
}

/// Parses mpv's watch-history JSONL file and returns up to `limit` most recent unique entries.
pub fn parse_watch_history(jsonl: &str, limit: usize) -> Vec<HistoryEntry> {
    if limit == 0 {
        return Vec::new();
    }
    let mut seen = HashSet::new();
    let mut out = Vec::new();

    for line in jsonl.lines().rev() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(raw) = serde_json::from_str::<RawHistoryLine>(trimmed) else {
            continue;
        };
        let Some(path) = raw.path.filter(|p| !p.trim().is_empty()) else {
            continue;
        };
        if !seen.insert(path.clone()) {
            continue;
        }
        let title = raw
            .title
            .filter(|t| !t.trim().is_empty())
            .or_else(|| crate::title::clean_local_basename(&path))
            .unwrap_or_else(|| path.clone());
        let time_pos = raw.time_pos.unwrap_or(0.0).max(0.0);
        let duration = raw.duration.unwrap_or(0.0).max(0.0);
        let progress = if duration > 0.0 {
            (time_pos / duration).clamp(0.0, 1.0)
        } else {
            0.0
        };
        out.push(HistoryEntry {
            path,
            title,
            time_pos,
            duration,
            progress,
            record_id: raw.record_id.filter(|id| valid_history_id(id)),
        });
        if out.len() >= limit {
            break;
        }
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repair_preserves_record_identity_and_rejects_invalid_identity_or_oversized_path() {
        let path = if cfg!(windows) {
            "C:/movie.mkv"
        } else {
            "/movie.mkv"
        };
        let id = "a".repeat(32);
        let valid = serialize_history_record(path, "Movie", 30., 100., Some(&id));
        let invalid = serialize_history_record(path, "Movie", 40., 100., Some("not-an-id"));
        let oversized =
            serialize_history_line(&"x".repeat(MAX_HISTORY_PATH_BYTES + 1), "Movie", 30., 100.);
        assert!(validate_neon_history(&invalid).is_err());
        assert!(validate_neon_history(&oversized).is_err());
        let repaired = repair_history(format!("{valid}\n{invalid}\n{oversized}").as_bytes());
        assert_eq!((repaired.retained, repaired.discarded), (1, 2));
        assert_eq!(
            parse_watch_history(&repaired.content, 1)[0]
                .record_id
                .as_deref(),
            Some(id.as_str())
        );
    }

    #[test]
    fn writer_bounds_title_and_total_serialized_bytes() {
        let title = "🎞".repeat(2_000_000);
        let line = serialize_history_line("/media.mkv", &title, 30., 100.);
        assert!(line.len() < 2048);
        assert_eq!(
            parse_watch_history(&line, 1)[0].title.len(),
            MAX_HISTORY_TITLE_BYTES
        );
        let mut log = String::new();
        for i in 0..MAX_HISTORY_RECORDS {
            let path = format!("/{}-{i}", "x".repeat(MAX_HISTORY_PATH_BYTES - 6));
            log = append_capped_history(
                &log,
                &serialize_history_line(&path, "Film", 30., 100.),
                MAX_HISTORY_RECORDS,
            );
        }
        assert!(log.len() <= MAX_HISTORY_BYTES);
        assert_eq!(validate_neon_history(&log), Ok(()));
        assert!(
            parse_watch_history(&log, MAX_HISTORY_RECORDS)[0]
                .path
                .ends_with("-199")
        );
    }

    #[test]
    fn repair_keeps_valid_latest_rows_despite_truncated_and_non_utf8_rows() {
        let path = if cfg!(windows) {
            "C:/movie.mkv"
        } else {
            "/movie.mkv"
        };
        let other = if cfg!(windows) {
            "C:/other.mkv"
        } else {
            "/other.mkv"
        };
        let mut bytes = format!(
            "{}\n{{broken\n{}\n{}\n",
            serialize_history_line(path, "old", 10., 100.),
            serialize_history_line(other, "other", 20., 100.),
            serialize_history_line(path, "new", 30., 100.)
        )
        .into_bytes();
        bytes.extend_from_slice(b"\xff\n{\"path\":");
        let repaired = repair_history(&bytes);
        assert_eq!((repaired.retained, repaired.discarded), (2, 4));
        let entries = parse_watch_history(&repaired.content, 200);
        assert_eq!(entries[0].time_pos, 30.);
        assert_eq!(entries[1].path, other);
        assert_eq!(validate_neon_history(&repaired.content), Ok(()));
    }

    #[test]
    fn neon_history_validation_identifies_corruption_without_discarding_entries() {
        let line = serialize_history_line("/movie.mkv", "Movie", 20.0, 100.0);
        assert_eq!(validate_neon_history(&line), Ok(()));
        assert_eq!(validate_neon_history(&format!("{line}\ninvalid")), Err(2));
        assert_eq!(validate_neon_history(r#"{"path":""}"#), Err(1));
        assert_eq!(
            validate_neon_history(r#"{"path":"film","time_pos":-1}"#),
            Err(1)
        );
    }

    #[test]
    fn watch_timestamp_is_not_a_seek_position() {
        let line = r#"{"path":"movie.mkv","time":1797440009}"#;
        assert_eq!(parse_watch_history(line, 1)[0].time_pos, 0.0);
        assert!(parse_watch_history(line, 0).is_empty());
    }

    #[test]
    fn deduplicates_most_recent_watch_history_entries() {
        let data = "\
{\"path\":\"/movies/a.mkv\",\"title\":\"Movie A\",\"time_pos\":120.0,\"duration\":1200.0}
{\"path\":\"/movies/b.mkv\",\"time_pos\":600.0,\"duration\":1200.0}
{\"path\":\"/movies/a.mkv\",\"title\":\"Movie A\",\"time_pos\":900.0,\"duration\":1200.0}
not valid json
";
        let entries = parse_watch_history(data, 5);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].path, "/movies/a.mkv");
        assert!((entries[0].progress - 0.75).abs() < 0.001);
        assert_eq!(entries[1].title, "b.mkv");
    }

    #[test]
    fn append_dedupes_by_path_keeping_latest() {
        let mut content = String::new();
        content = append_capped_history(
            &content,
            &serialize_history_line("/movies/a.mkv", "A", 10.0, 100.0),
            200,
        );
        content = append_capped_history(
            &content,
            &serialize_history_line("/movies/b.mkv", "B", 20.0, 100.0),
            200,
        );
        content = append_capped_history(
            &content,
            &serialize_history_line("/movies/a.mkv", "A", 90.0, 100.0),
            200,
        );
        assert_eq!(content.lines().count(), 2);
        let parsed = parse_watch_history(&content, 10);
        assert_eq!(parsed[0].path, "/movies/a.mkv");
        assert_eq!(parsed[0].time_pos, 90.0);
        assert_eq!(parsed[1].path, "/movies/b.mkv");
    }

    #[test]
    fn append_drops_corrupt_lines_and_handles_no_newline_tail() {
        let existing =
            "not json\n{\"path\":\"/a.mkv\",\"time_pos\":1}\n{\"path\":\"/truncated.mkv\"";
        let out = append_capped_history(
            existing,
            &serialize_history_line("/b.mkv", "B", 2.0, 100.0),
            200,
        );
        assert!(!out.contains("not json"), "{out}");
        assert!(!out.contains("truncated"), "{out}");
        let parsed = parse_watch_history(&out, 10);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].path, "/b.mkv");
        assert_eq!(parsed[1].path, "/a.mkv");
        let kept = append_capped_history(
            "{\"path\":\"/a.mkv\",\"time_pos\":1}",
            &serialize_history_line("/b.mkv", "B", 2.0, 100.0),
            200,
        );
        assert_eq!(parse_watch_history(&kept, 10).len(), 2);
    }

    #[test]
    fn serialize_history_line_rejects_nonfinite_times() {
        let line = serialize_history_line("/movies/a.mkv", "A", f64::NAN, f64::INFINITY);
        let parsed = parse_watch_history(&line, 1);
        assert_eq!(parsed[0].time_pos, 0.0);
        assert_eq!(parsed[0].duration, 0.0);
    }

    #[test]
    fn serializes_and_caps_history_lines() {
        let mut content = String::new();
        for i in 0..5 {
            let p = format!("/v/{i}.mkv");
            let line = serialize_history_line(&p, &format!("V{i}"), 10.0, 100.0);
            content = append_capped_history(&content, &line, 3);
        }
        let parsed = parse_watch_history(&content, 10);
        assert_eq!(parsed.len(), 3);
        assert_eq!(parsed[0].path, "/v/4.mkv");
        assert_eq!(parsed[2].path, "/v/2.mkv");
    }
}
