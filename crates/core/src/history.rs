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
}
