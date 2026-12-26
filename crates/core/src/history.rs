use std::collections::HashSet;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub path: String,
    pub title: String,
    pub time_pos: f64,
    pub duration: f64,
    pub progress: f64,
}

#[derive(Debug, Deserialize)]
struct RawHistoryLine {
    path: Option<String>,
    title: Option<String>,
    #[serde(default)]
    time_pos: Option<f64>,
    #[serde(default)]
    duration: Option<f64>,
}

pub fn serialize_history_line(path: &str, title: &str, time_pos: f64, duration: f64) -> String {
    serde_json::json!({
        "path": path,
        "title": title,
        "time_pos": if time_pos.is_finite() { time_pos.max(0.0) } else { 0.0 },
        "duration": if duration.is_finite() { duration.max(0.0) } else { 0.0 },
    })
    .to_string()
}

fn history_line_path(line: &str) -> Option<String> {
    serde_json::from_str::<RawHistoryLine>(line)
        .ok()
        .and_then(|raw| raw.path)
        .filter(|p| !p.trim().is_empty())
}

pub fn validate_neon_history(jsonl: &str) -> Result<(), usize> {
    for (index, line) in jsonl.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let raw = serde_json::from_str::<RawHistoryLine>(line).map_err(|_| index + 1)?;
        if raw.path.is_none_or(|path| path.trim().is_empty())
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
    let start = lines.len().saturating_sub(max_lines);
    let mut out = lines[start..].join("\n");
    if !out.is_empty() {
        out.push('\n');
    }
    out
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
